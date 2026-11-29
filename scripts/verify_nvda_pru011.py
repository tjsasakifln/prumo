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
import re
import shutil
import subprocess
import tempfile
import threading
import time
import unicodedata
import zipfile

from verify_native_restart import basis, mcp, sha, stop

LOW, HIGH = 'Viga térrea', 'Viga superior'
# Códigos físicos set 1. O bit E0 marca as teclas do grupo de navegação separado.
SCAN = dict(tab=0x0F, enter=0x1C, shift=0x2A, ctrl=0x1D, alt=0x38, esc=0x01, space=0x39,
            end=0xE04F, home=0xE047, up=0xE048, down=0xE050, capslock=0x3A,
            b=0x30, v=0x2F, plus=0x0D, zero=0x0B, f2=0x3C)
MODIFIER_VK = dict(shift_left=0xA0, shift_right=0xA1, ctrl_left=0xA2, ctrl_right=0xA3,
                   alt_left=0xA4, alt_right=0xA5, capslock=0x14)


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
        self.psapi = ctypes.WinDLL('psapi', use_last_error=True)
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
        self.user.GetAsyncKeyState.argtypes = [W.INT]
        self.user.GetAsyncKeyState.restype = ctypes.c_short
        self.kernel.ProcessIdToSessionId.argtypes = [W.DWORD, ctypes.POINTER(W.DWORD)]
        self.kernel.OpenProcess.argtypes = [W.DWORD, W.BOOL, W.DWORD]
        self.kernel.OpenProcess.restype = W.HANDLE
        self.kernel.CloseHandle.argtypes = [W.HANDLE]
        self.psapi.EnumProcessModulesEx.argtypes = [
            W.HANDLE, ctypes.POINTER(W.HMODULE), W.DWORD, ctypes.POINTER(W.DWORD), W.DWORD]
        self.psapi.GetModuleFileNameExW.argtypes = [W.HANDLE, W.HMODULE, W.LPWSTR, W.DWORD]
        self.psapi.GetModuleFileNameExW.restype = W.DWORD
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

    def modifiers(self):
        return {key: bool(self.user.GetAsyncKeyState(vk) & 0x8000)
                for key, vk in MODIFIER_VK.items()}

    def key(self, *chord):
        expect(self.target and self.user.GetForegroundWindow() == self.target,
               'A janela esperada perdeu foco. Nenhuma tecla enviada a outra janela.')

        def event(key, up):
            scan = SCAN[key]
            flags = 0x0008 | (0x0001 if scan > 0xFF else 0) | (0x0002 if up else 0)
            value = Input(1, Payload(key=Keyboard(0, scan & 0xFF, flags, 0, 0)))
            expect(self.user.SendInput(1, ctypes.byref(value), ctypes.sizeof(Input)) == 1,
                   f'SendInput não registrou o scan code físico {key} ({"soltar" if up else "pressionar"}).')
            # Eventos separados e com pausa permitem que o hook do leitor termine cada um.
            time.sleep(.065)

        down = []
        try:
            for key in chord:
                event(key, False)
                down.append(key)
        finally:
            for key in reversed(down):
                event(key, True)

    def loaded_libraries(self, pid, names):
        proc = self.kernel.OpenProcess(0x0410, False, pid)
        expect(proc, 'Não foi possível consultar bibliotecas carregadas pelo próprio aplicativo de teste.')
        try:
            modules = (W.HMODULE * 512)()
            used = W.DWORD()
            expect(self.psapi.EnumProcessModulesEx(
                proc, modules, ctypes.sizeof(modules), ctypes.byref(used), 0x03),
                   'Enumeração de bibliotecas carregadas indisponível.')
            expect(used.value <= ctypes.sizeof(modules), 'Enumeração de bibliotecas truncada.')
            paths = {}
            for module in modules[:used.value // ctypes.sizeof(W.HMODULE)]:
                path = ctypes.create_unicode_buffer(2048)
                if self.psapi.GetModuleFileNameExW(proc, module, path, len(path)):
                    name = Path(path.value).name.casefold()
                    if name in names:
                        paths[name] = Path(path.value)
            return paths
        finally:
            self.kernel.CloseHandle(proc)

    def capture(self, file):
        expect(self.target and self.user.GetForegroundWindow() == self.target,
               'Somente a janela ativa de ensaio pode ser capturada.')
        capture = """
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing,System.Windows.Forms
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class PrumoWindow {
  [StructLayout(LayoutKind.Sequential)]
  public struct RECT { public int Left, Top, Right, Bottom; }
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hwnd, out RECT r);
}
'@
$hwnd=[IntPtr]::new([Int64]$env:PRUMO_EVIDENCE_HWND)
if ([PrumoWindow]::GetForegroundWindow() -ne $hwnd) { throw 'Janela diferente em primeiro plano' }
$r=New-Object PrumoWindow+RECT
if (-not [PrumoWindow]::GetWindowRect($hwnd,[ref]$r)) { throw 'Janela sem limites' }
$window=[Drawing.Rectangle]::FromLTRB($r.Left,$r.Top,$r.Right,$r.Bottom)
$b=[Drawing.Rectangle]::Intersect($window,[Windows.Forms.SystemInformation]::VirtualScreen)
if ($b.Width -le 0 -or $b.Height -le 0) { throw 'Janela fora da tela' }
$bitmap=[Drawing.Bitmap]::new($b.Width,$b.Height)
try {
  $g=[Drawing.Graphics]::FromImage($bitmap)
  try { $g.CopyFromScreen($b.Location,[Drawing.Point]::Empty,$b.Size) }
  finally { $g.Dispose() }
  $bitmap.Save($env:PRUMO_EVIDENCE_PNG,[Drawing.Imaging.ImageFormat]::Png)
}
finally { $bitmap.Dispose() }
"""
        env = dict(os.environ, PRUMO_EVIDENCE_HWND=str(self.target), PRUMO_EVIDENCE_PNG=str(file))
        subprocess.run(['powershell.exe', '-NoProfile', '-NonInteractive', '-Command', capture],
                       env=env, check=True, timeout=18, creationflags=subprocess.CREATE_NO_WINDOW)
        expect(file.is_file(), 'A imagem da janela não foi gravada.')
        return file.name


class Spoken:
    def __init__(self, win, file, audit):
        self.win, self.file, self.audit = win, file, audit
        self.last = []
        self.stage = 'inicial'

    def position(self):
        return self.file.stat().st_size if self.file.exists() else 0

    def log_rows(self, cursor=0):
        if not self.file.exists():
            return []
        with self.file.open('rb') as stream:
            stream.seek(cursor)
            return stream.read().decode('utf-8-sig', 'replace').splitlines()

    def rows(self, cursor=0):
        return [line.strip() for line in self.log_rows(cursor) if line.lstrip().startswith('Speaking ')]

    def keyboard_input(self, cursor=0):
        return [match.group(1).strip().casefold() for line in self.log_rows(cursor)
                if (match := re.search(r'Input: kb\([^)]*\):([^\r\n]+)', line))]

    def key(self, *chord, delay=.62):
        offset = self.position()
        before = self.win.modifiers()
        self.win.key(*chord)
        time.sleep(delay)
        after = self.win.modifiers()
        self.last = self.rows(offset)
        inputs = self.keyboard_input(offset)
        label = '+'.join(chord)
        with self.audit.open('a', encoding='utf-8') as log:
            log.write(json.dumps(dict(stage=self.stage, key=label, nvda_keyboard_inputs=inputs,
                                      windows_modifiers_before=before, windows_modifiers_after=after,
                                      event_source='Windows SendInput scan codes', speech=self.last),
                                 ensure_ascii=False) + '\n')
        expect(not any(before.values()) and not any(after.values()),
               f'Modificador pressionado fora da ação {label}: antes={before}, depois={after}.')
        if 'shift' not in chord:
            expect(not any('shift' in key.split('+') for key in inputs),
                   f'O NVDA leu Shift em uma ação sem Shift ({label}): {inputs!r}.')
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


def verify_package(file, role, dst, expected_version, expected_hash):
    package_sha = sha(file.read_bytes())
    expect(package_sha == expected_hash, f'Hash inesperado para o pacote {role}.')
    with zipfile.ZipFile(file) as archive:
        manifest = json.loads(archive.read('manifest.json'))
        expect(manifest['source'] == expected_version, 'O pacote não corresponde ao candidato conferido.')
        expect(not manifest['source_dirty'], 'O pacote foi produzido em árvore suja.')
        for name, digest in manifest['files'].items():
            expect(sha(archive.read(name)) == digest, f'Hash inválido do arquivo {name}.')
        archive.extractall(dst)
    return {'zip_sha256': package_sha, 'commit': expected_version, 'manifest_files': len(manifest['files'])}


def stage_mesa(native, stage, hashes):
    # Called after package verification. Restore neither global registry nor SDK.
    # Copy only hash-listed DLLs beside the exact signed-package executable.
    manifest = {}
    for entry in hashes.read_text(encoding='utf-8').splitlines():
        match = re.fullmatch(r'([0-9a-f]{64}) [ *][.]\/([A-Za-z0-9_.+-]+[.]dll)', entry)
        expect(match, 'Inventário Mesa contém entrada inválida.')
        checksum, name = match.groups()
        expect(name.casefold() not in manifest, f'Duplicata no inventário Mesa: {name}')
        manifest[name.casefold()] = (name, checksum)
    expect({'opengl32.dll', 'libgallium_wgl.dll'} <= manifest.keys(),
           'Mesa app-local precisa das duas DLLs documentadas.')
    exe = native / 'prumo-desktop.exe'
    before = sha(exe.read_bytes())
    transfers = []
    for name, checksum in manifest.values():
        origin, dest = stage / name, native / name
        expect(not dest.exists(), f'A DLL do pacote não pode ser sobrescrita: {name}')
        expect(origin.is_file() and sha(origin.read_bytes()) == checksum,
               f'Arquivo Mesa difere do inventário: {name}')
        transfers.append((origin, dest))
    try:
        for origin, dest in transfers:
            shutil.copyfile(origin, dest)
    except Exception:
        for _, dest in transfers:
            dest.unlink(missing_ok=True)
        raise
    expect(sha(exe.read_bytes()) == before, 'O executável precisa permanecer idêntico ao artefato.')
    return {'mesa_files': len(manifest), 'untouched_desktop_sha256': before,
            'requested_driver': 'llvmpipe', 'app_local': True}


def prepare(binary, fixture):
    with mcp(binary, fixture, writable=True) as call:
        model = call('prumo.project.create', {'name': 'Ensaio PRU-011 com NVDA, projeto fictício',
                                              'units': 'metre'})
        for name, a, b in [(LOW, [0, 0, 0], [4, 0, 0]), (HIGH, [0, 0, 3], [5, 3, 3])]:
            model = call('prumo.model.add_member', {'expected_revision': model['project']['revision'],
                                                   'name': name, 'start': a, 'end': b})
    return [o['id'] for o in model['project']['objects']]


def same_view_desktop(speech, backward=False):
    speech.go([HIGH, 'Visível'], key=('shift', 'tab') if backward else ('tab',))
    speech.key('enter')
    speech.go([HIGH, 'Selecionado', 'Visível'])
    speech.go('Ocultar seleção')
    speech.key('enter')
    speech.go([HIGH, 'Selecionado', 'Oculto'], key=('shift', 'tab'))
    speech.go('Localizar seleção')
    speech.key('enter')
    speech.go([HIGH, 'Selecionado', 'Visível'], key=('shift', 'tab'))


def desktop_tests(exe, fixture, speech, result, mesa_record):
    env = dict(os.environ)
    if mesa_record:
        for key in ('MESA_GL_VERSION_OVERRIDE', 'MESA_GLSL_VERSION_OVERRIDE', 'MESA_EXTENSION_OVERRIDE',
                    'MESA_LOADER_DRIVER_OVERRIDE', 'GALLIUM_OVERRIDE_CPU_CAPS', 'GALLIUM_NOSSE',
                    'LP_FORCE_SSE2'):
            env.pop(key, None)
        env.update(GALLIUM_DRIVER='llvmpipe', LIBGL_ALWAYS_SOFTWARE='1',
                   GLUTIN_WGL_OPENGL_DLL=str(exe.parent / 'opengl32.dll'))
    app = subprocess.Popen([str(exe), '--project', str(fixture)], env=env)
    try:
        speech.win.focus(app.pid, 'Prumo | Projeto BIM')
        if mesa_record:
            required_dlls = {'opengl32.dll', 'libgallium_wgl.dll'}
            loaded = speech.win.loaded_libraries(app.pid, required_dlls)
            expect(set(loaded) == required_dlls and all(p.parent.resolve() == exe.parent.resolve()
                                                        for p in loaded.values()),
                   'GL não carregou ambas as DLLs Mesa do procedimento app-local.')
            mesa_record['loaded_libraries'] = {name: sha(path.read_bytes()) for name, path in loaded.items()}
        speech.stage = 'desktop-100'
        speech.go('Árvore de objetos e seleção', current=False)
        speech.key('enter')
        same_view_desktop(speech)
        result['desktop-100'] = {
            'passed': True, 'idle_speech': speech.idle(),
            'focus_capture': speech.win.capture(speech.file.parent / 'desktop-100-focus.png'),
        }
        speech.stage = 'desktop-150-alto-contraste'
        speech.go('Acessibilidade e ajuda')
        speech.key('enter')
        speech.go('Alto contraste')
        speech.key('space')
        speech.go('150')
        speech.key('enter')
        same_view_desktop(speech, backward=True)
        result['desktop-150-alto-contraste'] = {
            'passed': True, 'idle_speech': speech.idle(),
            'focus_capture': speech.win.capture(speech.file.parent / 'desktop-150-focus.png'),
        }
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


REPORT_READER = r"""
const [port, pageURL] = process.argv.slice(1);
const base = 'http://127.0.0.1:' + port;
const pages = await (await fetch(base + '/json/list')).json();
const current = pages.find(p => p.type === 'page' && p.url === pageURL);
if (!current) throw Error('A página local esperada não foi encontrada.');
const ws = new WebSocket(current.webSocketDebuggerUrl);
await new Promise((resolve, reject) => {
  ws.addEventListener('open', resolve, {once: true});
  ws.addEventListener('error', reject, {once: true});
});
const result = await new Promise((resolve, reject) => {
  ws.addEventListener('message', e => {
    const response = JSON.parse(e.data);
    if (response.id !== 1) return;
    if (response.error || response.result.exceptionDetails) {
      reject(Error(JSON.stringify(response.error ?? response.result.exceptionDetails)));
      return;
    }
    resolve(response.result.result.value);
  });
  ws.addEventListener('error', reject, {once: true});
  ws.send(JSON.stringify({id: 1, method: 'Runtime.evaluate', params: {
    expression: "import(new URL('./pkg/prumo_web.js', document.location.href)).then(m => ({ report: document.getElementById('view-appearance').disabled ? null : JSON.parse(m.view_report()), focused: document.activeElement?.id || null, canvasFocus: !!document.activeElement?.matches('#prumo-canvas, #prumo-canvas + input[type=text]') }))",
    awaitPromise: true, returnByValue: true
  }}));
});
ws.close();
console.log(JSON.stringify(result));
"""


def observe_web(profile, url):
    # Consulta diagnóstica, nunca envia tecla, foco, comando ou mutação ao aplicativo.
    devtools = profile / 'DevToolsActivePort'
    wait_for(lambda: devtools.is_file(), 8, 'Diagnóstico local do Chrome indisponível.')
    port = devtools.read_text(encoding='utf-8').splitlines()[0]
    expect(port.isascii() and port.isdecimal(), 'Porta de diagnóstico inválida.')
    return json.loads(subprocess.check_output(
        ['node', '--input-type=module', '-e', REPORT_READER, port, url],
        text=True, encoding='utf-8', timeout=12,
        creationflags=subprocess.CREATE_NO_WINDOW))


def web_state(profile, url, basis_record, visible, scale, contrast):
    observation = observe_web(profile, url)
    state = observation['report']
    selection = next((item for item in state['objects'] if item['selected']), None)
    expect(bool(selection) and selection['name'] == HIGH and selection['visible'] is visible,
           'A peça efetivamente selecionada não corresponde ao que NVDA anunciou.')
    for key in ('project_id', 'source_revision', 'snapshot_sha256'):
        expect(state[key] == basis_record[key], f'A origem do projeto no navegador mudou: {key}')
    expect(state['state']['scale'] == scale and state['state']['high_contrast'] is contrast,
           'A preferência efetiva no aplicativo não corresponde à tecla aplicada.')
    return {'selected_id': selection['id'], 'visible': visible, 'scale': scale,
            'high_contrast': contrast, 'revision': state['source_revision'],
            'snapshot_sha256': state['snapshot_sha256'],
            'focused_element': observation['focused'],
            'canvas_has_focus': observation['canvasFocus']}


def chrome_focus_observed(speech, profile, url, target, label, allow_mode_change=False):
    trace_file = speech.file.parent / 'chrome-focus-after-key.ndjson'

    def observe(chord='estado inicial'):
        data = observe_web(profile, url)
        record = {'stage': speech.stage, 'key': chord, 'dom_focus': data['focused'],
                  'canvas_focus': data['canvasFocus'], 'nvda_fala': speech.last}
        with trace_file.open('a', encoding='utf-8') as out:
            out.write(json.dumps(record, ensure_ascii=False) + '\n')
        return data['focused']

    def seek():
        recent = []
        for i in range(15):
            position = observe('tab' if i else 'estado inicial')
            if position == target:
                if not any(terms(row, [label]) for row in speech.last):
                    # A pessoa pode consultar o foco; nunca movê-lo com CDP/UIA.
                    cursor = speech.key('capslock', 'tab', delay=1.2)
                    observe('NVDA+Tab')
                    speech.said([label], cursor)
                return True
            recent.append(position)
            if (len(recent) >= 6 and recent[-6:-4] == recent[-4:-2] == recent[-2:]):
                break
            if i < 14:
                speech.key('tab', delay=.8)
        return False

    if seek():
        return {'used_nvda_focus_mode_shortcut': False}
    if allow_mode_change:
        attempted_mode = False
        mode = []
        if target == 'high-contrast':
            where = observe('origem do acorde')
            if where == 'object-list':
                speech.key('tab', delay=.85)
                where = observe('único Tab para retornar ao botão')
            if where == 'select-object':
                # Não pressione B nem Espaço antes de tentar a troca neste botão.
                attempted_mode = True
                cursor = speech.key('capslock', 'space', delay=1.4)
                observe('CapsLock+Espaço (NVDA+Espaço) em Selecionar e localizar')
                mode = speech.rows(cursor)
                if any(terms(row, ['Modo de foco']) for row in mode):
                    if seek():
                        return {'route': 'CapsLock+Espaço então Tab', 'nvda_on_mode_change': mode,
                                'used_nvda_focus_mode_shortcut': True}
                    # A contraprova B requer modo navegação, restabelecido também pelo teclado.
                    back = speech.key('capslock', 'space', delay=1.4)
                    observe('CapsLock+Espaço para voltar a navegar')
                    expect(any(terms(row, ['Modo de navegação']) for row in speech.rows(back)),
                           'A troca de volta para modo de navegação não foi confirmada pelo NVDA.')
        # Via independente, sem foco programático. B percorre botões no cursor virtual.
        for _ in range(18):
            speech.key('b', delay=.85)
            position = observe('B (próximo botão em modo navegação)')
            if target == 'high-contrast' and (
                    position == 'fit' or any(terms(row, ['Enquadrar tudo']) for row in speech.last)):
                speech.key('tab', delay=.85)
                position = observe('Tab depois de Enquadrar tudo')
            if position == target:
                if not any(terms(row, [label]) for row in speech.last):
                    cursor = speech.key('capslock', 'tab', delay=1.2)
                    observe('NVDA+Tab no controle esperado')
                    speech.said([label], cursor)
                return {'route': 'B em modo navegação, Tab após Enquadrar tudo',
                        'used_nvda_focus_mode_shortcut': False, 'attempted_mode': attempted_mode,
                        'nvda_on_mode_change': mode}
    raise RuntimeError(f'Não foi possível atingir {label} pelo teclado. Consulte a sequência de foco e fala.')


def browser_tests(web, bridge, speech, result, scratch, original):
    profile = scratch / 'chrome'
    with serve(web) as (url, deny_proxy):
        app = subprocess.Popen([str(chrome_binary()), f'--user-data-dir={profile}',
                                '--no-first-run', '--no-default-browser-check', '--disable-sync',
                                '--disable-background-networking', '--disable-component-update',
                                '--disable-domain-reliability', '--dns-prefetch-disable', '--disable-quic',
                                '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1',
                                f'--proxy-server={deny_proxy}', '--proxy-bypass-list=127.0.0.1',
                                '--remote-debugging-address=127.0.0.1', '--remote-debugging-port=0',
                                '--disable-extensions', '--start-maximized', '--lang=pt-BR', url])
        try:
            speech.win.focus(app.pid, 'Vista web')
            speech.stage = 'chrome-100-importar'
            clipboard_fixture(bridge)
            speech.go('Projeto JSON copiado do Prumo', current=False)
            # O próprio NVDA precisa distinguir Shift+Tab de um Tab posterior, além do estado no OS.
            speech.stage = 'chrome-prova-shift-e-tab'
            expect(observe_web(profile, url)['focused'] == 'project-json',
                   'O campo correto não está focado para a prova do teclado.')
            backward = speech.key('shift', 'tab')
            backward_input = speech.keyboard_input(backward)
            backward_focus = observe_web(profile, url)['focused']
            expect('shift+tab' in backward_input and backward_focus == 'project-file',
                   f'NVDA não confirmou Shift+Tab ou o foco anterior: {backward_input!r}, {backward_focus!r}.')
            forward = speech.key('tab')
            forward_input = speech.keyboard_input(forward)
            forward_focus = observe_web(profile, url)['focused']
            expect('tab' in forward_input and 'shift+tab' not in forward_input and forward_focus == 'project-json',
                   f'NVDA não confirmou Tab sem Shift ou o foco seguinte: {forward_input!r}, {forward_focus!r}.')
            write_json(speech.file.parent / 'keyboard-witness.json', {
                'event_source': 'Windows SendInput scan codes', 'inter_event_seconds': .065,
                'shift_tab': {'nvda_inputs': backward_input, 'dom_focus': backward_focus},
                'tab': {'nvda_inputs': forward_input, 'dom_focus': forward_focus},
                'modifier_timing': 'Windows GetAsyncKeyState antes e depois, por ação no NDJSON',
            })
            speech.stage = 'chrome-100-importar'
            speech.key('ctrl', 'v', delay=1)
            speech.go('Abrir projeto JSON')
            cursor = speech.key('enter', delay=1)
            speech.said(['Projeto aberto', 'Consulta de modelagem'], cursor)
            speech.stage = 'chrome-100-selecao'
            speech.go('Próximo')
            speech.said(['Selecionado', LOW, 'Visível'], speech.key('enter'))
            speech.said(['Selecionado', HIGH, 'Visível'], speech.key('enter'))
            initial = web_state(profile, url, original, True, 1., False)

            def hide_and_relocate(scale, contrast, reverse=False):
                speech.go('Ocultar seleção', key=('shift', 'tab') if reverse else ('tab',))
                hidden_speech = speech.said(
                    ['Selecionado', HIGH, 'Oculto pelo usuário'], speech.key('enter'))
                hidden = web_state(profile, url, original, False, scale, contrast)
                speech.go('Objetos, inclusive ocultos', key=('shift', 'tab'))
                # É a mesma escolha que estava na lista, não outra peça distante.
                speech.go('Selecionar e localizar')
                revealed_speech = speech.said(
                    ['Selecionado', HIGH, 'Visível'], speech.key('enter'))
                revealed = web_state(profile, url, original, True, scale, contrast)
                expect(initial['selected_id'] == hidden['selected_id'] == revealed['selected_id'],
                       'A identidade da peça mudou ao ocultar/localizar.')
                return {'passed': True, 'ocultar_fala': hidden_speech,
                        'localizar_fala': revealed_speech, 'oculto': hidden, 'revelado': revealed,
                        'idle_speech': speech.idle(),
                        'focus_capture': speech.win.capture(
                            speech.file.parent / f'chrome-{int(scale*100)}-focus.png')}

            result['chrome-100'] = hide_and_relocate(1., False)
            speech.stage = 'chrome-150-alto-contraste'
            mode = chrome_focus_observed(speech, profile, url, 'high-contrast', 'Alto contraste',
                                         allow_mode_change=True)
            speech.key('enter')
            chrome_focus_observed(speech, profile, url, 'scale-150', '150')
            speech.key('enter')
            result['chrome-150-alto-contraste'] = hide_and_relocate(1.5, True, reverse=True)
            result['chrome-150-alto-contraste']['nvda_mode_route'] = mode
            speech.stage = 'chrome-teclado-saida-canvas'
            chrome_focus_observed(speech, profile, url, 'restore-graphics', 'Restaurar vista gráfica',
                                  allow_mode_change=True)
            # Tab e Shift+Tab são as próprias teclas da pessoa, não comandos CDP.
            speech.key('tab')
            on_canvas = web_state(profile, url, original, True, 1.5, True)
            expect(on_canvas['canvas_has_focus'], 'Tab a partir do último botão não entrou na vista.')
            back = speech.said(['Restaurar vista gráfica'], speech.key('shift', 'tab'))
            final_focus = web_state(profile, url, original, True, 1.5, True)
            expect(final_focus['focused_element'] == 'restore-graphics' and
                   not final_focus['canvas_has_focus'],
                   'Shift+Tab da vista não devolveu foco ao último controle textual.')
            result['chrome-150-alto-contraste']['canvas_exit'] = {
                'passed': True, 'key_to_enter': 'Tab', 'key_to_leave': 'Shift+Tab',
                'nvda_on_return': back, 'focused_element': final_focus['focused_element'],
            }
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
            report['packages'] = {
                'native': verify_package(opt.native, 'native', native, opt.commit, opt.native_sha256),
                'web': verify_package(opt.web, 'web', web, opt.commit, opt.web_sha256),
            }
            report['mesa'] = None
            if opt.mesa_dlls is not None:
                try:
                    report['mesa'] = stage_mesa(native, opt.mesa_dlls, opt.mesa_hashes)
                except Exception as exc:
                    report['errors'].append(f'Mesa não aplicado: {exc}')
            binary = native / 'prumo-mcp.exe'
            ids = prepare(binary, project)
            original = basis(binary, project, ids)
            profile = folder / 'nvda-config'
            profile.mkdir()
            (profile / 'nvda.ini').write_text(
                '[general]\nlanguage = pt_BR\nsaveConfigurationOnExit = False\n'
                'showWelcomeDialogAtStartup = False\n[speech]\nsynth = espeak\n'
                '[keyboard]\nNVDAModifierKeys = 1\nspeakTypedCharacters = 0\nspeakTypedWords = 0\n'
                '[virtualBuffers]\npassThroughAudioIndication = False\n',
                encoding='utf-8')
            reader = subprocess.Popen([str(opt.nvda), f'--config-path={profile}', f'--log-file={log}',
                                       '--debug-logging', '--disable-addons', '--minimal'])
            try:
                wait_for(lambda: log.exists() and log.stat().st_size > 0, 30,
                         'O NVDA portátil não abriu um log próprio.')
                time.sleep(4)
                if opt.chrome_only:
                    with mcp(binary, project, writable=True) as call:
                        exported = call('prumo.view.export')
                    bridge = folder / exported['file_name']
                    report['fixture_export'] = 'preparação pelo MCP nesta repetição apenas no Chrome'
                else:
                    try:
                        bridge = desktop_tests(native / 'prumo-desktop.exe', project, spoken,
                                               report['cases'], report['mesa'])
                        report['fixture_export'] = 'desktop, botão operado por teclado'
                    except Exception as exc:
                        report['errors'].append(f'desktop: {exc}')
                        # Prepara só a fixture, sem afirmar exportação pela interface.
                        with mcp(binary, project, writable=True) as call:
                            exported = call('prumo.view.export')
                        bridge = folder / exported['file_name']
                        report['fixture_export'] = 'preparação pelo MCP após falha do desktop'
                view = json.loads(bridge.read_text(encoding='utf-8'))
                expect(view['revision'] == original['source_revision'] and view['id'] == original['project_id'],
                       'A exportação não é do mesmo projeto e revisão.')
                if opt.native_only:
                    report['browser'] = 'não ensaiado nesta rodada de diagnóstico nativo'
                else:
                    try:
                        browser_tests(web, bridge, spoken, report['cases'], folder, original)
                    except Exception as exc:
                        report['errors'].append(f'Chrome: {exc}')
                report['revision_and_fixture_hash_unchanged'] = basis(binary, project, ids) == original
                expect(report['revision_and_fixture_hash_unchanged'], 'O ensaio alterou o arquivo de origem.')
            finally:
                stop(reader)
                report['real_speech_rows'] = len(spoken.rows())
                reader_log = (log.read_text(encoding='utf-8-sig', errors='replace')
                              if log.exists() else '')
                report['nvda_output'] = {
                    'drivers_loaded': re.findall(r'Loaded synthDriver (\w+)', reader_log),
                    'audio_endpoint_unavailable':
                        'Couldn\'t open specified or default audio device' in reader_log,
                    'logged_announcements': 'saída de fala do NVDA, não confirmação de áudio ouvido',
                    'physical_audio_verified': False,
                }
        except Exception as exc:
            report['errors'].append(str(exc))
    report['agent_execution_complete'] = (
        not opt.native_only and not report['errors'] and len(report['cases']) == (2 if opt.chrome_only else 4))
    report['environment']['app_keyboard_effect_observed'] = any(
        case.get('passed', False) for case in report['cases'].values())
    report['environment']['keys_observed_by_nvda'] = (opt.out / 'keyboard-witness.json').is_file()
    report['human_acceptance'] = False
    write_json(opt.out / 'report.json', report)
    print(json.dumps(report, ensure_ascii=False, indent=2))
    expect(not report['errors'], 'O roteiro constatou impedimentos. Consulte o relatório e a fala.')


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--preflight', action='store_true')
    parser.add_argument('--native-only', action='store_true')
    parser.add_argument('--chrome-only', action='store_true')
    for arg in ['out', 'native', 'web', 'nvda', 'mesa-dlls', 'mesa-hashes']:
        parser.add_argument('--' + arg, type=Path, required=arg == 'out')
    for arg in ['commit', 'native-sha256', 'web-sha256']:
        parser.add_argument('--' + arg)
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
        expect(not (opt.native_only and opt.chrome_only), 'Escolha apenas um recorte.')
        expect(all([opt.native, opt.web, opt.nvda, opt.commit, opt.native_sha256, opt.web_sha256]),
               'Informe os dois pacotes, o leitor e a identidade e hashes do novo candidato.')
        for value, length in [(opt.commit, 40), (opt.native_sha256, 64), (opt.web_sha256, 64)]:
            expect(len(value) == length and all(ch in '0123456789abcdef' for ch in value),
                   'Identidade ou hash não está no formato esperado.')
        expect((opt.mesa_dlls is None) == (opt.mesa_hashes is None),
               'Informe as DLLs e o inventário Mesa juntos, ou omita os dois.')
        run(opt, win, meta)


if __name__ == '__main__':
    main()
