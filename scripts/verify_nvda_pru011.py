#!/usr/bin/env python3
"""Ensaio de teclado no Windows com NVDA de verdade. Não há participante humano."""
import argparse
from collections import Counter
from contextlib import contextmanager
import ctypes
from ctypes import wintypes as W
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import platform
import subprocess
import tempfile
import threading
import time
import unicodedata
import zipfile

from verify_native_restart import basis, mcp, sha, stop

SOURCE = '5e78d27517b588a5753d78bd72f0b675706587a3'
CHECKSUMS = {
    'native': '2d79cec0742b056b467cab991a380edde278366ae95330286097ee4fa19b1772',
    'web': 'b304a4aede4c42949f079f7cbe046b9dfae82ff92a243ac58fb1df09296db08c',
}
LOW, HIGH = 'Viga térrea', 'Viga superior'
K = dict(tab=0x09, enter=0x0D, shift=0x10, ctrl=0x11, alt=0x12, esc=0x1B, space=0x20,
         end=0x23, home=0x24, up=0x26, down=0x28, v=0x56, plus=0xBB, zero=0x30)


def expect(value, problem):
    if not value:
        raise RuntimeError(problem)
    return value


def wait_for(check, timeout, problem):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = check()
        if value:
            return value
        time.sleep(.12)
    raise RuntimeError(problem)


def normalize(value):
    decomposed = unicodedata.normalize('NFKD', value)
    return ''.join(char for char in decomposed if not unicodedata.combining(char)).casefold()


def terms(value, words):
    key = normalize(value)
    return all(normalize(word) in key for word in words)


class Mouse(ctypes.Structure):
    _fields_ = [('dx', W.LONG), ('dy', W.LONG), ('data', W.DWORD), ('flags', W.DWORD),
                ('time', W.DWORD), ('extra', W.WPARAM)]


class Keyboard(ctypes.Structure):
    _fields_ = [('vk', W.WORD), ('scan', W.WORD), ('flags', W.DWORD),
                ('time', W.DWORD), ('extra', W.WPARAM)]


class Payload(ctypes.Union):
    _fields_ = [('mouse', Mouse), ('key', Keyboard)]


class Input(ctypes.Structure):
    _fields_ = [('kind', W.DWORD), ('payload', Payload)]


class Windows:
    def __init__(self):
        self.user = ctypes.WinDLL('user32', use_last_error=True)
        self.kernel = ctypes.WinDLL('kernel32', use_last_error=True)
        self.wts = ctypes.WinDLL('wtsapi32', use_last_error=True)
        self.user.OpenInputDesktop.argtypes = [W.DWORD, W.BOOL, W.DWORD]
        self.user.OpenInputDesktop.restype = W.HANDLE
        self.user.GetThreadDesktop.argtypes = [W.DWORD]
        self.user.GetThreadDesktop.restype = W.HANDLE
        self.user.GetUserObjectInformationW.argtypes = [
            W.HANDLE, W.INT, ctypes.c_void_p, W.DWORD, ctypes.POINTER(W.DWORD)]
        self.user.CloseDesktop.argtypes = [W.HANDLE]
        self.user.GetForegroundWindow.restype = W.HWND
        self.user.GetWindowTextW.argtypes = [W.HWND, W.LPWSTR, W.INT]
        self.user.IsWindowVisible.argtypes = [W.HWND]
        self.user.ShowWindow.argtypes = [W.HWND, W.INT]
        self.user.SetForegroundWindow.argtypes = [W.HWND]
        self.user.GetWindowThreadProcessId.argtypes = [W.HWND, ctypes.POINTER(W.DWORD)]
        self.user.SendInput.argtypes = [W.UINT, ctypes.POINTER(Input), ctypes.c_int]
        self.user.SendInput.restype = W.UINT
        self.kernel.ProcessIdToSessionId.argtypes = [W.DWORD, ctypes.POINTER(W.DWORD)]
        self.wts.WTSQuerySessionInformationW.argtypes = [
            W.HANDLE, W.DWORD, W.INT, ctypes.POINTER(ctypes.c_void_p), ctypes.POINTER(W.DWORD)]
        self.wts.WTSFreeMemory.argtypes = [ctypes.c_void_p]
        self.callback = ctypes.WINFUNCTYPE(W.BOOL, W.HWND, W.LPARAM)
        self.user.EnumWindows.argtypes = [self.callback, W.LPARAM]
        self.target = None

    def desktop_name(self, handle):
        buf = ctypes.create_unicode_buffer(128)
        result = self.user.GetUserObjectInformationW(
            handle, 2, ctypes.byref(buf), ctypes.sizeof(buf), None)
        return buf.value if result else None

    def preflight(self):
        session = W.DWORD()
        self.kernel.ProcessIdToSessionId(os.getpid(), ctypes.byref(session))
        state_buf = ctypes.c_void_p()
        state_len = W.DWORD()
        connection_state = None
        if self.wts.WTSQuerySessionInformationW(
                None, session.value, 8, ctypes.byref(state_buf), ctypes.byref(state_len)):
            try:
                if state_len.value >= ctypes.sizeof(W.DWORD):
                    connection_state = ctypes.cast(state_buf, ctypes.POINTER(W.DWORD)).contents.value
            finally:
                self.wts.WTSFreeMemory(state_buf)
        active = self.user.OpenInputDesktop(0, False, 0x0001)
        error = ctypes.get_last_error() if not active else None
        try:
            active_name = self.desktop_name(active) if active else None
            thread_name = self.desktop_name(self.user.GetThreadDesktop(self.kernel.GetCurrentThreadId()))
        finally:
            if active:
                self.user.CloseDesktop(active)
        return {
            'windows': platform.platform(),
            'session_id': session.value,
            'input_desktop': active_name,
            'thread_desktop': thread_name,
            'wts_session_state': connection_state,
            'wts_state_zero_is_active': True,
            'open_input_desktop_error': error,
            'unlocked_interactive_candidate':
                session.value != 0 and active_name == thread_name == 'Default'
                and connection_state in (None, 0),
            'keys_observed_by_nvda': False,
        }

    def title(self, hwnd):
        buf = ctypes.create_unicode_buffer(512)
        self.user.GetWindowTextW(hwnd, buf, len(buf))
        return buf.value

    def focus(self, pid, title):
        handles = []

        @self.callback
        def collect(hwnd, _):
            owner = W.DWORD()
            self.user.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
            if self.user.IsWindowVisible(hwnd) and owner.value == pid and title in self.title(hwnd):
                handles.append(hwnd)
            return True

        def try_match():
            handles.clear()
            self.user.EnumWindows(collect, 0)
            return handles[0] if handles else None

        hwnd = wait_for(try_match, 30, f'Janela do aplicativo não apareceu: {title}')
        self.user.ShowWindow(hwnd, 3)
        self.user.SetForegroundWindow(hwnd)
        wait_for(lambda: self.user.GetForegroundWindow() == hwnd, 6,
                 f'Window manager não liberou foco de primeiro plano: {title}')
        self.target = hwnd

    def key(self, *chord):
        expect(self.target and self.user.GetForegroundWindow() == self.target,
               'A janela esperada perdeu foco. Nenhuma tecla enviada a outra janela.')
        events = [Input(1, Payload(key=Keyboard(K[k], 0, 0, 0, 0))) for k in chord]
        events += [Input(1, Payload(key=Keyboard(K[k], 0, 2, 0, 0))) for k in reversed(chord)]
        batch = (Input * len(events))(*events)
        count = self.user.SendInput(len(events), batch, ctypes.sizeof(Input))
        expect(count == len(events), f'SendInput incompleto ({count}/{len(events)}).')


class Spoken:
    def __init__(self, win, file, audit):
        self.win, self.file, self.audit = win, file, audit
        self.last = []
        self.stage = 'inicial'

    def position(self):
        return self.file.stat().st_size if self.file.exists() else 0

    def rows(self, cursor=0):
        if not self.file.exists():
            return []
        with self.file.open('rb') as stream:
            stream.seek(cursor)
            return [line.strip() for line in stream.read().decode('utf-8-sig', 'replace').splitlines()
                    if line.lstrip().startswith('Speaking ')]

    def key(self, *chord, delay=.62):
        offset = self.position()
        self.win.key(*chord)
        time.sleep(delay)
        self.last = self.rows(offset)
        with self.audit.open('a', encoding='utf-8') as log:
            log.write(json.dumps(dict(stage=self.stage, key='+'.join(chord),
                                      speech=self.last), ensure_ascii=False) + '\n')
        return offset

    def said(self, words, cursor, timeout=7):
        return wait_for(lambda: next((r for r in self.rows(cursor) if terms(r, words)), None),
                        timeout, f'NVDA não anunciou {words!r} nesta ação.')

    def go(self, words, key=('tab',), limit=66, current=True):
        if isinstance(words, str):
            words = [words]
        for i in range(limit + 1):
            if (i or current) and any(terms(row, words) for row in self.last):
                return
            if i < limit:
                self.key(*key)
        raise RuntimeError(f'Controles não encontrados na fala após {limit} teclas {key}: {words}')

    def idle(self, duration=3):
        time.sleep(1)
        offset = self.position()
        time.sleep(duration)
        rows = self.rows(offset)
        repeats = [line for line, count in Counter(rows).items() if count > 1]
        expect(not repeats, f'O leitor repetiu falas idênticas em repouso: {repeats!r}')
        return rows


def verify_package(file, role, dst):
    package_sha = sha(file.read_bytes())
    expect(package_sha == CHECKSUMS[role], f'Hash inesperado para o pacote {role}.')
    with zipfile.ZipFile(file) as archive:
        manifest = json.loads(archive.read('manifest.json'))
        expect(manifest['source'] == SOURCE, 'O pacote não corresponde ao candidato conferido.')
        expect(not manifest['source_dirty'], 'O pacote foi produzido em árvore suja.')
        for name, digest in manifest['files'].items():
            expect(sha(archive.read(name)) == digest, f'Hash inválido do arquivo {name}.')
        archive.extractall(dst)
    return {'zip_sha256': package_sha, 'commit': SOURCE, 'manifest_files': len(manifest['files'])}


def prepare(binary, fixture):
    with mcp(binary, fixture, writable=True) as call:
        model = call('prumo.project.create', {'name': 'Ensaio PRU-011 com NVDA, projeto fictício',
                                              'units': 'metre'})
        for name, a, b in [(LOW, [0, 0, 0], [4, 0, 0]), (HIGH, [0, 0, 3], [5, 3, 3])]:
            model = call('prumo.model.add_member', {'expected_revision': model['project']['revision'],
                                                   'name': name, 'start': a, 'end': b})
    return [o['id'] for o in model['project']['objects']]


def same_view_desktop(speech):
    speech.go([HIGH, 'Visível'])
    speech.key('enter')
    speech.go([HIGH, 'Selecionado', 'Visível'])
    speech.go('Ocultar seleção')
    speech.key('enter')
    speech.go([HIGH, 'Selecionado', 'Oculto'], key=('shift', 'tab'))
    speech.go('Localizar seleção')
    speech.key('enter')
    speech.go([HIGH, 'Selecionado', 'Visível'], key=('shift', 'tab'))


def desktop_tests(exe, fixture, speech, result):
    app = subprocess.Popen([str(exe), '--project', str(fixture)])
    try:
        speech.win.focus(app.pid, 'Prumo | Projeto BIM')
        speech.stage = 'desktop-100'
        speech.go('Árvore de objetos e seleção', current=False)
        speech.key('enter')
        same_view_desktop(speech)
        result['desktop-100'] = {'passed': True, 'idle_speech': speech.idle()}
        speech.stage = 'desktop-150-alto-contraste'
        speech.go('Acessibilidade e ajuda')
        speech.key('enter')
        speech.go('Alto contraste')
        speech.key('space')
        speech.go('150')
        speech.key('enter')
        same_view_desktop(speech)
        result['desktop-150-alto-contraste'] = {'passed': True, 'idle_speech': speech.idle()}
        speech.stage = 'exportar-para-chrome'
        speech.go('Exportar projeto para vista web')
        speech.key('enter')
        return wait_for(lambda: next(iter(fixture.parent.glob('*.json')), None),
                        6, 'Exportação não foi gerada pelo botão operado por teclado.')
    finally:
        stop(app)


@contextmanager
def serve(directory):
    class RejectExternal(SimpleHTTPRequestHandler):
        def reject(self):
            self.send_error(403, 'Ensaio restrito a loopback')

        do_CONNECT = do_GET = do_HEAD = do_POST = do_PUT = do_PATCH = do_DELETE = reject

    handler = partial(SimpleHTTPRequestHandler, directory=str(directory))
    with (ThreadingHTTPServer(('127.0.0.1', 0), handler) as server,
          ThreadingHTTPServer(('127.0.0.1', 0), RejectExternal) as deny_proxy):
        threads = [threading.Thread(target=http.serve_forever, daemon=True)
                   for http in (server, deny_proxy)]
        for thread in threads:
            thread.start()
        try:
            yield (f'http://127.0.0.1:{server.server_port}/index.html',
                   f'http://127.0.0.1:{deny_proxy.server_port}')
        finally:
            for http, thread in zip((server, deny_proxy), threads):
                http.shutdown()
                thread.join(timeout=3)


def chrome_binary():
    for variable in ('ProgramFiles', 'ProgramFiles(x86)'):
        p = Path(os.environ.get(variable, 'C:/Program Files')) / 'Google/Chrome/Application/chrome.exe'
        if p.is_file():
            return p
    raise RuntimeError('Chrome gráfico não instalado.')


def clipboard_fixture(fixture):
    env = dict(os.environ, PRUMO_NVDA_CLIPBOARD_FIXTURE=str(fixture))
    subprocess.run(['powershell.exe', '-NoProfile', '-NonInteractive', '-Command',
                    'Set-Clipboard -Value (Get-Content -LiteralPath $env:PRUMO_NVDA_CLIPBOARD_FIXTURE -Raw -Encoding UTF8)'],
                   env=env, check=True, timeout=12)


def browser_status(speech, visible):
    speech.go('Restaurar vista gráfica')
    # NVDA lê a área de propriedades pelo cursor virtual, sem inspeção direta do DOM.
    speech.go('Oculto' if not visible else 'Visível', key=('up',), limit=22, current=False)
    speech.go(['Selecionado', HIGH], key=('up',), limit=10, current=False)


def browser_tests(web, bridge, speech, result, scratch):
    with serve(web) as (url, deny_proxy):
        app = subprocess.Popen([str(chrome_binary()), f'--user-data-dir={scratch / "chrome"}',
                                '--no-first-run', '--no-default-browser-check', '--disable-sync',
                                '--disable-background-networking', '--disable-component-update',
                                '--disable-domain-reliability', '--dns-prefetch-disable', '--disable-quic',
                                '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1',
                                f'--proxy-server={deny_proxy}', '--proxy-bypass-list=127.0.0.1',
                                '--disable-extensions', '--start-maximized', '--lang=pt-BR', url])
        try:
            speech.win.focus(app.pid, 'Vista web')
            speech.stage = 'chrome-100-importar'
            clipboard_fixture(bridge)
            speech.go('Projeto JSON copiado do Prumo', current=False)
            speech.key('ctrl', 'v', delay=1)
            speech.go('Abrir projeto JSON')
            cursor = speech.key('enter', delay=1)
            speech.said(['Projeto aberto', 'Consulta de modelagem'], cursor)
            speech.stage = 'chrome-100-selecao'
            speech.go('Objetos, inclusive ocultos')
            speech.key('alt', 'down')
            cursor = speech.key('end')
            speech.said([HIGH], cursor)
            speech.key('enter')
            speech.go('Selecionar e localizar')
            speech.key('enter')
            browser_status(speech, visible=True)
            speech.go('Ocultar seleção', key=('shift', 'tab'))
            speech.key('enter')
            browser_status(speech, visible=False)
            speech.go('Selecionar e localizar', key=('shift', 'tab'))
            speech.key('enter')
            browser_status(speech, visible=True)
            result['chrome-100'] = {'passed': True, 'idle_speech': speech.idle()}

            # Zoom real do navegador. Alternativa de alto contraste no próprio canvas
            # ainda não expõe controle no painel HTML. Não registrar esse caso como verde.
            speech.stage = 'chrome-150-zoom'
            speech.key('ctrl', 'zero')
            for _ in range(3):
                speech.key('ctrl', 'plus')
            speech.go('Ocultar seleção', key=('shift', 'tab'))
            speech.key('enter')
            browser_status(speech, visible=False)
            speech.go('Selecionar e localizar', key=('shift', 'tab'))
            speech.key('enter')
            browser_status(speech, visible=True)
            result['chrome-150-zoom'] = {'passed': True, 'idle_speech': speech.idle(),
                                         'high_contrast_tested': False,
                                         'view_scale_150_app_tested': False,
                                         'note': 'Zoom do navegador não equivale à escala nem ao contraste do aplicativo.'}
        finally:
            stop(app)


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2, ensure_ascii=False) + '\n', encoding='utf-8')


def run(opt, win, preflight):
    report = {'kind': 'agent-operated keyboard with real NVDA speech log',
              'human_screen_reader_tested': False, 'nvda_version_pin': '2026.3.1',
              'environment': preflight, 'cases': {}, 'errors': []}
    transcript = opt.out / 'actions-and-real-speech.ndjson'
    log = opt.out / 'nvda.log'
    spoken = Spoken(win, log, transcript)
    with tempfile.TemporaryDirectory(prefix='prumo-nvda-') as isolated:
        folder = Path(isolated)
        native, web = folder / 'native', folder / 'web'
        project = folder / 'pru011-ensaio.prumo'
        native.mkdir()
        web.mkdir()
        try:
            report['packages'] = {'native': verify_package(opt.native, 'native', native),
                                  'web': verify_package(opt.web, 'web', web)}
            binary = native / 'prumo-mcp.exe'
            ids = prepare(binary, project)
            original = basis(binary, project, ids)
            profile = folder / 'nvda-config'
            profile.mkdir()
            (profile / 'nvda.ini').write_text(
                '[general]\nlanguage = pt_BR\nsaveConfigurationOnExit = False\n'
                'showWelcomeDialogAtStartup = False\n[speech]\nsynth = espeak\n'
                '[keyboard]\nspeakTypedCharacters = 0\nspeakTypedWords = 0\n',
                encoding='utf-8')
            reader = subprocess.Popen([str(opt.nvda), f'--config-path={profile}', f'--log-file={log}',
                                       '--debug-logging', '--disable-addons', '--minimal'])
            try:
                wait_for(lambda: log.exists() and log.stat().st_size > 0, 30,
                         'O NVDA portátil não abriu um log próprio.')
                time.sleep(4)
                try:
                    bridge = desktop_tests(native / 'prumo-desktop.exe', project, spoken, report['cases'])
                    report['fixture_export'] = 'desktop, botão operado por teclado'
                except Exception as exc:
                    report['errors'].append(f'desktop: {exc}')
                    # Prepara apenas a fixture para testar o segundo destino de forma independente.
                    # Não é uma ação do usuário nem comprova exportação por teclado.
                    with mcp(binary, project, writable=True) as call:
                        exported = call('prumo.view.export')
                    bridge = folder / exported['file_name']
                    report['fixture_export'] = 'preparação pelo MCP após falha do desktop'
                view = json.loads(bridge.read_text(encoding='utf-8'))
                expect(view['revision'] == original['source_revision'] and view['id'] == original['project_id'],
                       'A exportação não é do mesmo projeto e revisão.')
                try:
                    browser_tests(web, bridge, spoken, report['cases'], folder)
                except Exception as exc:
                    report['errors'].append(f'Chrome: {exc}')
                report['revision_and_fixture_hash_unchanged'] = basis(binary, project, ids) == original
                expect(report['revision_and_fixture_hash_unchanged'], 'O ensaio alterou o arquivo de origem.')
            finally:
                stop(reader)
                report['real_speech_rows'] = len(spoken.rows())
        except Exception as exc:
            report['errors'].append(str(exc))
    report['complete_acceptance'] = False
    write_json(opt.out / 'report.json', report)
    print(json.dumps(report, ensure_ascii=False, indent=2))
    expect(not report['errors'], 'O roteiro constatou impedimentos. Consulte o relatório e a fala.')


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--preflight', action='store_true')
    for arg in ['out', 'native', 'web', 'nvda']:
        parser.add_argument('--' + arg, type=Path, required=arg == 'out')
    opt = parser.parse_args()
    expect(os.name == 'nt', 'Este roteiro exige um Windows com desktop desbloqueado.')
    opt.out = opt.out.resolve()
    opt.out.mkdir(parents=True, exist_ok=True)
    win = Windows()
    meta = win.preflight()
    write_json(opt.out / 'input-desktop.json', meta)
    print(json.dumps(meta, ensure_ascii=False))
    expect(meta['unlocked_interactive_candidate'],
           'Resultado não ensaiado: sem desktop Windows ativo e acessível ao processo de teclado.')
    if not opt.preflight:
        expect(all([opt.native, opt.web, opt.nvda]), 'Informe ao ensaio os dois pacotes e o executável NVDA.')
        run(opt, win, meta)


if __name__ == '__main__':
    main()
