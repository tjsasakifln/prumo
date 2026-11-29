#!/usr/bin/env python3
"""Ensaio administrativo Linux: reabre o Prumo após a queda real de um servidor X isolado."""
import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import queue
import re
import select
import subprocess
import tempfile
import threading
import time


def sha(data):
    return hashlib.sha256(data).hexdigest()


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def stop(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=5)


@contextmanager
def mcp(binary, project, writable=False):
    args = [str(binary), '--project', str(project)]
    if writable:
        args.append('--allow-write')
    with subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as process:
        messages = queue.Queue()

        def read():
            for line in process.stdout:
                messages.put(line)
            messages.put(None)

        reader = threading.Thread(target=read, daemon=True)
        reader.start()
        next_id = 0

        def send(method, params):
            nonlocal next_id
            next_id += 1
            message = {'jsonrpc': '2.0', 'id': next_id, 'method': method,
                       'params': {**params, '_meta': {
                           'io.modelcontextprotocol/protocolVersion': '2026-07-28',
                           'io.modelcontextprotocol/clientInfo': {
                               'name': 'prumo-native-restart', 'version': '1'},
                           'io.modelcontextprotocol/clientCapabilities': {},
                       }}}
            process.stdin.write(json.dumps(message) + '\n')
            process.stdin.flush()
            deadline = time.monotonic() + 10
            while True:
                row = messages.get(timeout=max(0, deadline - time.monotonic()))
                require(row is not None, f'MCP encerrou antes de responder a {method}.')
                response = json.loads(row)
                if response.get('id') == next_id:
                    require('result' in response, f'{method}: {response}')
                    return response['result']

        def call(name, arguments=None):
            response = send('tools/call', {'name': name, 'arguments': arguments or {}})
            require(not response.get('isError') and 'structuredContent' in response,
                    f'{name}: {response}')
            return response['structuredContent']

        try:
            discovered = send('server/discover', {})
            require('2026-07-28' in discovered.get('supportedVersions', []),
                    'O processo MCP não anunciou o protocolo deste ensaio.')
            yield call
        finally:
            stop(process)
            reader.join(timeout=5)


@contextmanager
def display(log):
    with log.open('wb') as stream:
        read_fd, write_fd = os.pipe()
        try:
            try:
                server = subprocess.Popen(
                    ['Xvfb', '-displayfd', str(write_fd), '-screen', '0', '1500x1200x24',
                     '-nolisten', 'tcp', '-noreset'], pass_fds=(write_fd,),
                    stdout=stream, stderr=stream)
            finally:
                os.close(write_fd)
            try:
                require(select.select([read_fd], [], [], 12)[0], 'Xvfb não abriu uma tela em 12 s.')
                display_id = os.read(read_fd, 32).decode('ascii').strip()
                require(display_id.isascii() and display_id.isdigit(),
                        f'Xvfb não retornou o número da tela. Consulte {log.name}.')
                env = os.environ.copy()
                for key in ('WAYLAND_DISPLAY', 'WAYLAND_SOCKET', 'XAUTHORITY'):
                    env.pop(key, None)
                env.update(DISPLAY=f':{display_id}', XDG_SESSION_TYPE='x11',
                           WINIT_UNIX_BACKEND='x11', LIBGL_ALWAYS_SOFTWARE='1')
                yield server, env
            finally:
                stop(server)
        finally:
            os.close(read_fd)


def start_desktop(binary, project, env, log):
    with log.open('wb') as stream:
        return subprocess.Popen([str(binary), '--project', str(project)], env=env,
                                stdout=stream, stderr=stream)


def paint(process, env, screenshot):
    deadline = time.monotonic() + 18
    previous = None
    last_capture_error = None
    while time.monotonic() < deadline:
        require(process.poll() is None, f'Prumo encerrou antes de pintar: {process.returncode}.')
        tree = subprocess.check_output(['xwininfo', '-root', '-tree'], env=env, timeout=4, text=True)
        window = re.search(r'(0x[\da-fA-F]+)\s+"Prumo \| Projeto BIM"', tree)
        if window:
            info = subprocess.check_output(['xwininfo', '-id', window[1]], env=env,
                                           timeout=4, text=True)
            if 'Map State: IsViewable' in info:
                capture = subprocess.run(['import', '-silent', '-window', window[1], 'PNG:-'],
                                         env=env, timeout=5, capture_output=True)
                if capture.returncode == 0:
                    # Compare pixels da imagem salva, sem o horário e os metadados do PNG.
                    pixels = subprocess.check_output(['convert', 'PNG:-', '-depth', '8', 'RGB:-'],
                                                     env=env, input=capture.stdout, timeout=5)
                    if len(pixels) >= 760 * 600 * 3 and len(set(pixels[::17])) >= 32:
                        digest = sha(pixels)
                        if digest == previous:
                            screenshot.write_bytes(capture.stdout)
                            return {'rgb_sha256': digest, 'png_sha256': sha(capture.stdout),
                                    'rgb_bytes': len(pixels)}
                        previous = digest
                else:
                    last_capture_error = capture.stderr.decode(errors='replace').strip()
        time.sleep(0.2)
    raise RuntimeError('Não houve dois quadros não vazios e estáveis na janela nativa. '
                       f'Último erro de captura: {last_capture_error or "nenhum"}.')


def fixture(mcp_binary, path):
    with mcp(mcp_binary, path, writable=True) as call:
        model = call('prumo.project.create', {'name': 'Queda gráfica, sem cálculo', 'units': 'metre'})
        for name, start, end in [
            ('Viga térrea', [0, 0, 0], [4, 0, 0]),
            ('Viga superior', [0, 0, 3], [5, 3, 3]),
        ]:
            model = call('prumo.model.add_member',
                         {'expected_revision': model['project']['revision'], 'name': name,
                          'start': start, 'end': end})
    return [obj['id'] for obj in model['project']['objects']]


def basis(mcp_binary, path, expected_ids):
    with mcp(mcp_binary, path) as call:
        view = call('prumo.view.read')
    require({obj['id'] for obj in view['objects']} == set(expected_ids), 'UUIDs da fixture divergentes.')
    return {**{key: view[key] for key in ('project_id', 'source_revision', 'snapshot_sha256')},
            'package_sha256': sha(path.read_bytes())}


def verify(binary_dir, out):
    desktop = (binary_dir / 'prumo-desktop').resolve(strict=True)
    mcp_binary = (binary_dir / 'prumo-mcp').resolve(strict=True)
    out = out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='prumo-native-restart-') as tmp:
        path = Path(tmp) / 'queda.prumo'
        expected_ids = fixture(mcp_binary, path)
        initial_basis = basis(mcp_binary, path, expected_ids)
        with display(out / 'restart-xvfb-before.log') as (server, env):
            app = start_desktop(desktop, path, env, out / 'restart-desktop-before.log')
            try:
                before = paint(app, env, out / 'restart-before.png')
                interrupted_at = time.monotonic()
                # Remove o servidor gráfico efetivamente, sem injetar estado na aplicação.
                server.terminate()
                server.wait(timeout=10)
                interrupted_exit = app.wait(timeout=12)
                interruption_s = time.monotonic() - interrupted_at
            finally:
                stop(app)

        after_interruption = basis(mcp_binary, path, expected_ids)
        require(after_interruption == initial_basis, 'A queda gráfica alterou o projeto persistido.')
        started = time.monotonic()
        with display(out / 'restart-xvfb-after.log') as (_, env):
            app = start_desktop(desktop, path, env, out / 'restart-desktop-after.log')
            try:
                after = paint(app, env, out / 'restart-after.png')
                reopen_s = time.monotonic() - started
                require(after['rgb_sha256'] == before['rgb_sha256'],
                        'O quadro reaberto difere do quadro que antecedeu a queda.')
                require(basis(mcp_binary, path, expected_ids) == initial_basis,
                        'A reabertura não preservou o arquivo e o snapshot.')
            finally:
                stop(app)
    return {'suite': 'PRU-011-native-display-restart', 'passed': True,
            'source_commit': os.environ.get('GITHUB_SHA'), 'desktop_sha256': sha(desktop.read_bytes()),
            'mcp_sha256': sha(mcp_binary.read_bytes()), 'backend': 'Linux X11/Xvfb, Glow/Mesa software',
            'display_server_interrupted': True, 'application_exit_status': interrupted_exit,
            'interruption_s': round(interruption_s, 3), 'reopen_s': round(reopen_s, 3),
            'gpu_reset_in_same_process_tested': False, 'human_screen_reader_tested': False,
            'basis_before_and_after': initial_basis, 'objects': expected_ids,
            'before': before, 'after': after}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary-dir', type=Path, default=Path('target/debug'))
    parser.add_argument('--out', type=Path, default=Path('dist/native-evidence'))
    args = parser.parse_args()
    serialized = json.dumps(verify(args.binary_dir, args.out), ensure_ascii=False, indent=2)
    (args.out / 'restart-report.json').write_text(serialized + '\n', encoding='utf-8')
    print(serialized)


if __name__ == '__main__':
    main()
