"""Comparação no Windows x64 com perfis descartáveis, sem controle do teclado ou do mouse."""

import argparse
import ctypes as c
import json
import msvcrt
import os
import queue
import secrets
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from collections.abc import Iterator
from contextlib import ExitStack, contextmanager
from ctypes import wintypes as w
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlsplit

from medir import (
    ARTICLES,
    LOCAL,
    SITES,
    Session,
    counters,
    cpu_percent,
    descendants,
    sample,
    session,
)
from testar_limite import check_memory


class Monitor(c.Structure):
    _fields_ = [("size", w.DWORD), ("display", w.RECT), ("work", w.RECT), ("flags", w.DWORD)]


user = c.WinDLL("user32", use_last_error=True)
user.SetProcessDpiAwarenessContext.argtypes = [c.c_void_p]
user.GetMonitorInfoW.argtypes = [w.HMONITOR, c.POINTER(Monitor)]
user.GetWindowRect.argtypes = [w.HWND, c.POINTER(w.RECT)]
user.GetCursorPos.argtypes = [c.POINTER(w.POINT)]
user.GetWindowThreadProcessId.argtypes = [w.HWND, c.POINTER(w.DWORD)]
user.IsWindowVisible.argtypes = [w.HWND]
user.GetForegroundWindow.restype = w.HWND
user.GetWindow.argtypes = [w.HWND, w.UINT]
user.GetWindow.restype = w.HWND
user.GetWindowLongPtrW.argtypes = [w.HWND, c.c_int]
user.GetWindowLongPtrW.restype = c.c_ssize_t
user.SetWindowLongPtrW.argtypes = [w.HWND, c.c_int, c.c_ssize_t]
user.SetWindowLongPtrW.restype = c.c_ssize_t
user.SetWindowPos.argtypes = [w.HWND, w.HWND, c.c_int, c.c_int, c.c_int, c.c_int, w.UINT]
monitor_cb = c.WINFUNCTYPE(w.BOOL, w.HMONITOR, w.HDC, c.POINTER(w.RECT), w.LPARAM)
window_cb = c.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
shcore = c.WinDLL("shcore")
shcore.GetDpiForMonitor.argtypes = [w.HMONITOR, c.c_int, c.POINTER(w.UINT), c.POINTER(w.UINT)]


def secondary() -> tuple[w.RECT, int]:
    screens = []

    @monitor_cb
    def collect(handle, _dc, _bounds, _ctx):
        info = Monitor(size=c.sizeof(Monitor))
        x, y = w.UINT(), w.UINT()
        if (
            user.GetMonitorInfoW(handle, c.byref(info))
            and not info.flags & 1
            and shcore.GetDpiForMonitor(handle, 0, c.byref(x), c.byref(y)) == 0
        ):
            r = info.work
            screens.append(((r.right - r.left) * (r.bottom - r.top), r, x.value))
        return True

    if not user.EnumDisplayMonitors(None, None, collect, 0) or not screens:
        raise RuntimeError("Nenhum monitor secundário disponível.")
    _, work, dpi = max(screens, key=lambda s: s[0])
    if min((work.right - work.left) / 1200, (work.bottom - work.top) / 820) < dpi / 96:
        raise RuntimeError("Área secundária menor que a janela de ensaio.")
    return work, dpi


def window(pid: int) -> tuple[int, tuple[int, int, int, int]] | None:
    positions = []

    @window_cb
    def collect(hwnd, _ctx):
        owner = w.DWORD()
        user.GetWindowThreadProcessId(hwnd, c.byref(owner))
        if owner.value == pid and user.IsWindowVisible(hwnd):
            r = w.RECT()
            if user.GetWindowRect(hwnd, c.byref(r)) and r.right - r.left > 200 and r.bottom - r.top > 200:
                positions.append((hwnd, (r.left, r.top, r.right, r.bottom)))
        return True

    if not user.EnumWindows(collect, 0):
        raise c.WinError(c.get_last_error())
    if not positions:
        return None
    # Um aviso nativo de permissão pode aparecer como janela do próprio
    # navegador. Aceitar só se pertencer à janela principal e estiver dentro dela.
    roots = [(hwnd, rect) for hwnd, rect in positions if not user.GetWindow(hwnd, 4)]  # GW_OWNER
    if len(roots) != 1:
        raise RuntimeError("Esperada uma única janela principal de ensaio.")
    main, (x, y, right, bottom) = roots[0]
    for hwnd, (left, top, r, b) in positions:
        if hwnd != main and (
            user.GetWindow(hwnd, 4) != main or not (x <= left < r <= right and y <= top < b <= bottom)
        ):
            raise RuntimeError("Janela secundária fora da janela de ensaio.")
    return roots[0]


def set_focusable(process: subprocess.Popen, enabled: bool) -> None:
    # O Chromium pode pedir foco ao selecionar uma aba mesmo após SW_SHOWNOACTIVATE.
    # Limitar a alteração à janela recém-criada no perfil descartável.
    found = window(process.pid)
    if not found:
        raise RuntimeError("Janela de teste não encontrada.")
    hwnd, _ = found
    owner = w.DWORD()
    user.GetWindowThreadProcessId(hwnd, c.byref(owner))
    if owner.value != process.pid or process.poll() is not None:
        raise RuntimeError("A janela não pertence mais ao processo de teste.")
    exstyle, no_activate = -20, 0x08000000  # GWL_EXSTYLE, WS_EX_NOACTIVATE
    c.set_last_error(0)
    style = user.GetWindowLongPtrW(hwnd, exstyle)
    if not style and c.get_last_error():
        raise c.WinError(c.get_last_error())
    c.set_last_error(0)
    expected = style & ~no_activate if enabled else style | no_activate
    if not user.SetWindowLongPtrW(hwnd, exstyle, expected) and c.get_last_error():
        raise c.WinError(c.get_last_error())
    # SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOMOVE | SWP_NOSIZE
    if not user.SetWindowPos(hwnd, None, 0, 0, 0, 0, 0x0037):
        raise c.WinError(c.get_last_error())
    if bool(user.GetWindowLongPtrW(hwnd, exstyle) & no_activate) == enabled:
        raise RuntimeError("Não foi possível configurar o foco da janela de teste.")


def verify_display(pid: int, *, focused: bool = False) -> tuple:
    foreground = w.DWORD()
    user.GetWindowThreadProcessId(user.GetForegroundWindow(), c.byref(foreground))
    if (foreground.value == pid) != focused:
        raise RuntimeError("O foco da janela de teste mudou. Medição interrompida.")
    return verify_position(pid)


def verify_position(pid: int) -> tuple:
    area, dpi = secondary()
    found = window(pid)
    if not found:
        raise RuntimeError("Janela de medição não encontrada.")
    _, rect = found
    x, y, right, bottom = rect
    if not (area.left <= x < right <= area.right and area.top <= y < bottom <= area.bottom):
        raise RuntimeError(f"Janela fora do monitor secundário: {rect}.")
    if abs((right - x) * 96 / dpi - 1200) > 18 or abs((bottom - y) * 96 / dpi - 820) > 18:
        raise RuntimeError(f"Tamanho de janela divergente: {rect}, {dpi} dpi.")
    return rect


def fit_test_window(process: subprocess.Popen) -> None:
    # Opera can replace the size supplied to CDP on first launch. Only resize
    # the single root window of this live child, never a window found by name.
    area, dpi = secondary()
    found = window(process.pid)
    if found is None:
        raise RuntimeError("Janela de teste não encontrada.")
    hwnd, _ = found
    owner = w.DWORD()
    user.GetWindowThreadProcessId(hwnd, c.byref(owner))
    if owner.value != process.pid or process.poll() is not None:
        raise RuntimeError("Processo de ensaio divergente.")
    width, height = round(1200 * dpi / 96), round(820 * dpi / 96)
    left = (area.left + area.right - width) // 2
    top = (area.top + area.bottom - height) // 2
    # SWP_NOZORDER | SWP_NOACTIVATE
    if not user.SetWindowPos(hwnd, None, left, top, width, height, 0x14):
        raise c.WinError(c.get_last_error())


BROWSERS = {
    "brave": Path(os.environ["ProgramFiles"]) / "BraveSoftware/Brave-Browser/Application/brave.exe",
    "edge": Path(os.environ["ProgramFiles(x86)"]) / "Microsoft/Edge/Application/msedge.exe",
    "chrome": Path(os.environ["ProgramFiles"]) / "Google/Chrome/Application/chrome.exe",
    "opera": Path(os.environ["LOCALAPPDATA"]) / "Programs/Opera/opera.exe",
}


class ProtocolError(RuntimeError):
    def __init__(self, method: str, code: int):
        super().__init__(f"Falha em {method} ({code}).")
        self.code = code


class Chromium:
    """CDP por dois pipes anônimos herdados só pelo processo de ensaio."""

    def __init__(self, process: subprocess.Popen, outgoing: int, incoming: int):
        self.process = process
        self.started = counters(process.pid)[0]
        self.outgoing = outgoing
        self.responses: queue.Queue[dict] = queue.Queue(maxsize=32)
        self.version = ""
        self.serial = 0
        self.internal: set[str] = set()
        self.thread = threading.Thread(target=self.read, args=(incoming,), daemon=True)
        self.thread.start()

    def read(self, incoming: int):
        data = bytearray()
        try:
            while chunk := os.read(incoming, 65536):
                data.extend(chunk)
                if len(data) > 4 * 1024**2:
                    raise RuntimeError("Resposta CDP muito grande.")
                while 0 in data:
                    end = data.index(0)
                    msg = json.loads(data[:end])
                    del data[: end + 1]
                    if "id" in msg:
                        self.responses.put_nowait(msg)
        finally:
            os.close(incoming)
            self.responses.put_nowait({})

    def call(self, method: str, *, session_id: str | None = None, **params) -> dict:
        self.serial += 1
        msg = {"id": self.serial, "method": method, "params": params}
        if session_id is not None:
            msg["sessionId"] = session_id
        request = json.dumps(msg).encode() + b"\0"
        if os.write(self.outgoing, request) != len(request):
            raise RuntimeError("Falha no envio ao processo de teste.")
        try:
            result = self.responses.get(timeout=15)
        except queue.Empty:
            raise TimeoutError(f"Sem resposta ao comando {method}.") from None
        if result.get("id") != self.serial:
            raise RuntimeError(f"Resposta CDP inesperada em {method}.")
        if "result" not in result:
            raise ProtocolError(method, result["error"]["code"])
        return result["result"]

    def window_id(self, target: str) -> int:
        return self.call("Browser.getWindowForTarget", targetId=target)["windowId"]

    def pages(self) -> list[dict]:
        pages = []
        for target in self.call("Target.getTargets")["targetInfos"]:
            if target["type"] != "page":
                continue
            # Chromium também representa diálogos nativos do navegador como
            # páginas. Nunca excluir HTTP(S), about:blank ou abas com janela.
            if urlsplit(target["url"]).scheme in {"edge", "chrome"}:
                try:
                    self.window_id(target["targetId"])
                except ProtocolError as error:
                    if error.code != -32000:
                        raise
                    self.internal.add(target["targetId"])
                    continue
            pages.append(target)
        return pages

    def ready(self, target: str) -> bool:
        # Somente a página ativa do perfil temporário, sem inspecionar abas adormecidas.
        session_id = self.call("Target.attachToTarget", targetId=target, flatten=True)["sessionId"]
        try:
            result = self.call(
                "Runtime.evaluate",
                session_id=session_id,
                returnByValue=True,
                expression="document.readyState === 'complete' && !document.hidden && "
                "['https:', 'http:'].includes(location.protocol) && !!document.body",
            )
            return result["result"].get("value") is True
        finally:
            self.call("Target.detachFromTarget", sessionId=session_id)


@contextmanager
def chromium(name: str, *, allow_initial_focus: bool = False) -> Iterator[Chromium]:
    exe = BROWSERS[name].resolve(strict=True)
    area, dpi = secondary()
    x = area.left + round(((area.right - area.left) * 96 / dpi - 1200) / 2)
    y = round(area.top * 96 / dpi) + round(((area.bottom - area.top) * 96 / dpi - 820) / 2)
    width, height = (840, 600) if name == "opera" else (1200, 820)
    with tempfile.TemporaryDirectory(prefix="vh-comparar-") as folder:
        read_child, outgoing = os.pipe()
        incoming, write_child = os.pipe()
        try:
            try:
                handles = [msvcrt.get_osfhandle(fd) for fd in (read_child, write_child)]
                for handle in handles:
                    os.set_handle_inheritable(handle, True)
                startup = subprocess.STARTUPINFO()
                startup.dwFlags |= subprocess.STARTF_USESHOWWINDOW
                startup.wShowWindow = 4
                startup.lpAttributeList = {"handle_list": handles}
                args = [
                    str(exe),
                    f"--user-data-dir={folder}",
                    "--no-first-run",
                    "--no-default-browser-check",
                    "--disable-sync",
                    "--remote-debugging-pipe",
                    f"--remote-debugging-io-pipes={handles[0]},{handles[1]}",
                    *(["--edge-skip-compat-layer-relaunch"] if name == "edge" else []),
                    f"--window-position={x},{y}",
                    f"--window-size={width},{height}",
                    "--no-startup-window",
                ]
                process = subprocess.Popen(
                    args,
                    cwd=folder,
                    startupinfo=startup,
                    creationflags=subprocess.CREATE_NO_WINDOW,
                    close_fds=True,
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                )
            finally:
                os.close(read_child)
                os.close(write_child)
        except BaseException:
            os.close(incoming)
            os.close(outgoing)
            raise
        with process:
            browser = None
            try:
                browser = Chromium(process, outgoing, incoming)
                browser.version = browser.call("Browser.getVersion")["product"]
                if browser.pages():
                    raise RuntimeError("Uma aba foi aberta antes da janela de teste.")
                browser.call(
                    "Target.createTarget",
                    url="about:blank",
                    newWindow=True,
                    background=True,
                    left=x,
                    top=y,
                    width=width,
                    height=height,
                )
                end = time.monotonic() + 12
                while not window(process.pid) and time.monotonic() < end:
                    time.sleep(0.1)
                if not allow_initial_focus:
                    set_focusable(process, False)
                if name == "opera":
                    fit_test_window(process)
                if allow_initial_focus:
                    verify_position(process.pid)
                else:
                    verify_display(process.pid)
                yield browser
            finally:
                if browser is None:
                    os.close(incoming)
                elif process.poll() is None:
                    try:
                        browser.call("Browser.close")
                    except (OSError, RuntimeError) as error:
                        print(f"Encerramento do ensaio: {error} ({process.poll()})", file=sys.stderr)
                os.close(outgoing)
                try:
                    process.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    process.terminate()
                    process.wait(timeout=5)
                    raise
                if browser is not None:
                    browser.thread.join(timeout=3)
                if browser is not None and (browser.thread.is_alive() or process.returncode):
                    raise RuntimeError(f"{name} não encerrou normalmente ({process.returncode}).")
                end = time.monotonic() + 8
                while len(descendants(process.pid, exe.name)) > 1 and time.monotonic() < end:
                    time.sleep(0.1)


HEAVY = (
    ("https://www.google.com/maps/@-23.5505,-46.6333,13z?hl=pt-BR", "google maps"),
    ("https://www.youtube.com/@NASA/videos", "nasa"),
    ("https://www.apple.com/br/iphone/", "iphone"),
    ("https://store.steampowered.com/", "steam"),
    ("https://www.globo.com/", "globo"),
    ("https://excalidraw.com/", "excalidraw"),
    ("https://www.photopea.com/", "photopea"),
    ("https://vscode.dev/", "workspace"),
    ("https://threejs.org/examples/#webgl_animation_keyframes", "three.js"),
    ("https://www.openstreetmap.org/#map=15/-23.5505/-46.6333", "openstreetmap"),
)


# Local, deterministic workload. A lost context, an unexpected resize, a
# navigation or a discarded drawing buffer must invalidate the measurement.
GRAPHICS = """
    const field = document.createElement('input');
    field.value = 'v' + n;
    const surface = document.createElement('canvas');
    surface.width = 1600;
    surface.height = 900;
    document.querySelector('section').before(field, surface);
    let failed = false;
    const fail = () => {
        if (!failed) fetch(location.pathname+'/error', {method:'POST',body:''});
        failed = true;
    };
    const gl = surface.getContext('webgl2', {preserveDrawingBuffer:true});
    if (!gl) {
        fail();
        throw Error('WebGL2 indisponível');
    }
    surface.addEventListener('webglcontextlost', fail);
    gl.disable(gl.DITHER);
    gl.clearColor(0,0,0,1);
    gl.clear(gl.COLOR_BUFFER_BIT);
    gl.enable(gl.SCISSOR_TEST);
    for(let j=0;j<40;j++){
        gl.scissor(j*40,0,40,460+Math.floor(Math.sin(j/5+n)*280));
        gl.clearColor((n+1)/16,j/40,1,1);
        gl.clear(gl.COLOR_BUFFER_BIT);
    }
    const px = new Uint8Array(4);
    function checkFrame() {
        if (gl.isContextLost() || gl.drawingBufferWidth !== 1600 || gl.drawingBufferHeight !== 900 ||
            field.value !== 'v' + n) return false;
        gl.readPixels(16,12,1,1,gl.RGBA,gl.UNSIGNED_BYTE,px);
        if (Math.abs(px[0] - (n+1)*255/16)>1 || px[1]!==0 || px[2]!==255 || px[3]!==255)
            return false;
        gl.readPixels(16,884,1,1,gl.RGBA,gl.UNSIGNED_BYTE,px);
        return px[0]===0 && px[1]===0 && px[2]===0 && px[3]===255 && gl.getError()===gl.NO_ERROR;
    }
    let size;
    const viewport = () => [innerWidth, innerHeight, devicePixelRatio].join(',');
    window.addEventListener('resize', () => {if (size && viewport() !== size) fail()});
"""
VERIFY_GRAPHICS = """
    if (!size) size = viewport();
    if (failed || size !== viewport() || !checkFrame()) { fail(); return; }
"""
# Simulate a dashboard which redraws on a timer, even off screen. Keep
# page zero static and the leftmost test pixels untouched. Report the count
# only on return so the measurement does not wake the hidden renderer.
ANIMATED = """
    let backgroundDraws = 0;
    if (n > 0) setInterval(() => {
        gl.scissor(40,0,1560,900);
        gl.clearColor(0.12,0.16,0.32 + 0.1*Math.sin(performance.now()/900),1);
        gl.clear(gl.COLOR_BUFFER_BIT);
        gl.flush();
        if (document.hidden) ++backgroundDraws;
    }, 50);
"""
# A dedicated worker can keep drawing at full speed while the document's
# timers are throttled. Send no telemetry or messages while it is hidden.
WORKER = """
    let backgroundDraws = 0;
    let ready = Promise.resolve();
    if (n > 0) {
        const chart = document.createElement('canvas');
        chart.width = 1600;
        chart.height = 900;
        surface.before(chart);
        const source = `
            self.onmessage = ({data}) => {
                const gl = data.getContext("webgl2");
                if (!gl) throw Error("WebGL2");
                gl.enable(gl.SCISSOR_TEST);
                let frame = 0, hidden = false, draws = 0;
                function paint() {
                    if (gl.isContextLost()) throw Error("Context");
                    ++frame;
                    gl.scissor(0,0,1600,900);
                    gl.clearColor(.03,.07,.15,1);
                    gl.clear(gl.COLOR_BUFFER_BIT);
                    for (let j=0;j<80;j++) {
                        gl.scissor(j*20,0,18,460+Math.floor(Math.sin(j/7+frame/13)*280));
                        gl.clearColor(.4+j/300,j/80,.98,1);
                        gl.clear(gl.COLOR_BUFFER_BIT);
                    }
                    gl.flush();
                    if (hidden) ++draws;
                }
                function verify() {
                    paint();
                    const px = new Uint8Array(4);
                    gl.readPixels(10,10,1,1,gl.RGBA,gl.UNSIGNED_BYTE,px);
                    if (gl.getError()!==gl.NO_ERROR || Math.abs(px[0]-102)>1 ||
                        px[1]!==0 || Math.abs(px[2]-250)>1 || px[3]!==255) throw Error("Pixels");
                    postMessage(draws);
                }
                self.onmessage = event => {
                    hidden = event.data;
                    if (hidden) draws = 0;
                    else verify();
                };
                verify();
                setInterval(paint,33);
            };
        `;
        const url = URL.createObjectURL(new Blob([source], {type:"text/javascript"}));
        const worker = new Worker(url);
        worker.onerror = fail;
        function expectFrame() {
            ready = new Promise(resolve => {
                worker.onmessage = event => {
                    backgroundDraws = event.data;
                    resolve();
                };
            });
        }
        expectFrame();
        const offscreen = chart.transferControlToOffscreen();
        worker.postMessage(offscreen, [offscreen]);
        ready.then(() => URL.revokeObjectURL(url));
        document.addEventListener('visibilitychange', () => {
            if (!document.hidden) expectFrame();
            worker.postMessage(document.hidden);
        });
    }
"""


DENSE_GRID = """
    // Test-only observation in this local document. Count successful calls
    // to the production Wasm export, not just the availability of the API.
    let scans=0;
    const Instance=WebAssembly.Instance;
    WebAssembly.Instance=class extends Instance {
        constructor(module, imports) {
            super(module, imports);
            if (!imports?.tokens || !this.exports.scan) return;
            const call=this.exports.scan;
            return {exports:{scan(...args) {
                const result=call(...args);
                if(result) scans++;
                return result;
            }}};
        }
    };
    const cards=document.querySelector('section');
    for(let j=0;j<2800;j++){
        const el=document.createElement('div');
        el.className='flex grid item row col my-1 mb-2 text-sm px-2 gap-4 mt-2 hidden btn px-'+(j%73)+' py-'+(j%29);
        cards.append(el);
    }
"""


@contextmanager
def fixture(
    *, graphics: bool = False, draws: dict[int, int] | None = None, worker: bool = False,
    scanners: set[int] | None = None, control: bool = False,
    samples: dict[int, int] | None = None,
) -> Iterator[tuple[tuple[tuple[str, str], ...], queue.Queue]]:
    if samples is not None and not graphics:
        raise ValueError("A contagem de amostras requer WebGL2.")
    if worker and draws is None:
        raise ValueError("O teste com worker depende da contagem de desenhos.")
    if draws is not None and not graphics:
        raise ValueError("A contagem de desenhos requer WebGL2.")
    events: queue.Queue[tuple[int, float]] = queue.Queue(maxsize=64)
    key = secrets.token_hex(12)
    routes = {f"/{key}/{i}": i for i in range(10)}

    class Handler(BaseHTTPRequestHandler):
        timeout = 4

        def log_message(self, *args):
            return

        def do_GET(self):
            if self.headers.get("Host") != host or self.path not in routes:
                self.send_error(404)
                return
            index = routes[self.path]
            body = f"""<!doctype html><html lang="pt-BR"><meta charset="utf-8">
            <title>Relatório local {index}</title><link rel="icon" href="data:,">
            <style>
             body{{font:16px system-ui;background:#0a1323;color:#f4f7ff;margin:32px}}
             canvas{{width:100%;height:240px;background:#141f36;border-radius:20px}}
             section{{display:grid;grid-template-columns:repeat(5,1fr);gap:8px}}
             article{{padding:16px;border-radius:12px;background:#162845}}b{{display:block;color:#8afccb}}
            </style>
            <h1>Relatório local {index}</h1><canvas width="1600" height="480"></canvas><section></section>
            <script>
            const n = {index};
            {DENSE_GRID if scanners is not None else ""}
            const ctx = document.querySelector("canvas").getContext("2d");
            for(let i=0;i<20;i++){{
                ctx.beginPath();ctx.lineWidth=3;ctx.strokeStyle='hsl('+(150+i*5)+' 76% 71%)';
                for(let x=0;x<=1600;x+=4) ctx.lineTo(x,240 + 160*Math.sin(x/261+n+i/13)+36*Math.sin(x/41+i/7));
                ctx.stroke();
            }}
            const grid=document.querySelector("section");
            for(let i=0;i<360;i++){{
                const card=document.createElement('article');
                const metric=document.createElement('b');
                metric.textContent=(i+1)*(n+1);
                card.append("Amostra "+(i+1),metric);
                grid.append(card);
            }}
            {GRAPHICS if graphics else ""}
            {"const samples = gl.getParameter(gl.SAMPLES);" if samples is not None else ""}
            {WORKER if worker else ANIMATED if draws is not None else ""}
            let first=true;
            function visible(){{
                if(document.hidden) return;
                const op = first ? 'start' : 'show';
                first=false;
                requestAnimationFrame(()=>requestAnimationFrame({"async " if worker else ""}()=>{{
                    {"await ready;" if worker else ""}
                    if(document.hidden) return;
                    {VERIFY_GRAPHICS if graphics else ""}
                    fetch(location.pathname+'/'+op,{{method:'POST',body:'',
                        headers:{{
                            {"'X-Draws':String(backgroundDraws),'X-Scans':String(typeof scans==='undefined'?0:scans)," if draws is not None else ""}
                            {"'X-Samples':String(samples)" if samples is not None else ""}
                        }}
                    }});
                    {"backgroundDraws=0;" if draws is not None else ""}
                }}));
            }}
            document.addEventListener('visibilitychange', visible); visible();
            </script></html>""".encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.send_header(
                "Content-Security-Policy",
                "default-src 'none'; script-src 'unsafe-inline'"
                + (" 'wasm-unsafe-eval'" if scanners is not None else "")
                + "; style-src 'unsafe-inline'; "
                "img-src data:; connect-src 'self'; frame-ancestors 'none'"
                + ("; worker-src blob:" if worker else ""),
            )
            self.end_headers()
            self.wfile.write(body)

        def do_POST(self):
            path, _, event = self.path.rpartition("/")
            if (
                self.headers.get("Host") != host
                or self.headers.get("Origin") != origin
                or path not in routes
                or (event not in {"start", "show"} and not (graphics and event == "error"))
            ):
                self.send_error(404)
                return
            if samples is not None and event != "error":
                aa = self.headers.get("X-Samples", "")
                if (not 1 <= len(aa) <= 3 or not aa.isascii() or not aa.isdecimal()
                        or samples.setdefault(routes[path], int(aa)) != int(aa)):
                    event = "error"
            if draws is not None and event == "show":
                if scanners is not None and int(self.headers.get("X-Scans", "0")) > 0:
                    scanners.add(routes[path])
                value = self.headers.get("X-Draws", "")
                if not (1 <= len(value) <= 7 and value.isascii() and value.isdecimal()):
                    event = "error"
                else:
                    draws.setdefault(routes[path], int(value))
            code = -1 if event == "error" else routes[path] + (10 if event == "show" else 0)
            events.put_nowait((code, time.monotonic()))
            self.send_response(204)
            self.end_headers()

    # The normal filter lists exempt 127.0.0.1 from generic cosmetic rules.
    # Keep that control unchanged. Use another local address to exercise
    # generic selectors without editing the user's lists or the host file.
    loopback = "127.0.0.2" if scanners is not None and not control else "127.0.0.1"
    with ThreadingHTTPServer((loopback, 0), Handler) as server:
        host = f"{loopback}:{server.server_port}"
        origin = f"http://{host}"
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield tuple((origin + p, f"relatório local {i}") for p, i in routes.items()), events
        finally:
            server.shutdown()
            thread.join(timeout=4)


def elapsed(events: queue.Queue, expected: int, start: float) -> float:
    index, when = events.get(timeout=20)
    if index == -1:
        raise RuntimeError("WebGL2, pixels, estado ou dimensões divergentes na página local.")
    if index != expected or when < start:
        raise RuntimeError(f"Evento inesperado {index}, esperado {expected}.")
    return round((when - start) * 1000, 2)


class UnconfirmedPage(RuntimeError):
    """A página não concluiu a navegação com o título e o conteúdo esperados."""


class Trial:
    def __init__(self, name: str, client: Session | Chromium, sites: tuple, events: queue.Queue | None):
        self.name, self.client, self.sites, self.events = name, client, sites, events
        self.image = BROWSERS[name].name if name in BROWSERS else "msedgewebview2.exe"
        self.ids: list[str] = []
        self.opened: list[float] = []
        self.available: list[int] = []
        self.memory_wait = 0
        self.focused = False
        self.process = client.process
        self.rect = verify_display(self.process.pid)
        if isinstance(client, Chromium):
            pages = client.pages()
            if len(pages) != 1 or pages[0]["url"] != "about:blank":
                raise RuntimeError("O perfil descartável precisa conter somente a aba vazia.")
            self.blank = pages[0]["targetId"]
            self.window_id = client.window_id(self.blank)

    def states(self) -> list[dict]:
        client = self.client
        if isinstance(client, Session):
            state = client.tool("status")
            if state["mode"] != "economy" or state["dns"] is not None:
                raise RuntimeError("As configurações de fábrica do Vectra foram alteradas.")
            return state["tabs"]
        pages = {t["targetId"]: t for t in client.pages()}
        if set(pages) != set(self.ids):
            raise RuntimeError("Contagem das abas de teste divergente.")
        return [pages[i] for i in self.ids]

    def valid(self, index: int, tab: dict) -> bool:
        address, marker = self.sites[index]
        title = tab["title"].strip().casefold()
        if (
            tab.get("loading")
            or tab.get("errorPage")
            or tab.get("readerError")
            or tab.get("engine") == "reader"
            and not tab["blocks"]
            or marker.casefold() not in title
            or title in {address.casefold(), address.rstrip("/").casefold(), urlsplit(address).hostname}
            or any(
                e in title
                for e in (
                    "captcha",
                    "access denied",
                    "acesso negado",
                    "forbidden",
                    "verificação de segurança",
                    "just a moment",
                    "não é possível",
                    "consent required",
                    "unavailable",
                    "404 not found",
                    "403 ",
                )
            )
        ):
            return False
        if "url" in tab:
            expected, final = urlsplit(address), urlsplit(tab["url"])
            # Allowed canonical redirects for the public set only.
            return final.scheme == expected.scheme and (
                final.hostname == expected.hostname
                or (expected.hostname, final.hostname)
                in {("www.rust-lang.org", "rust-lang.org"), ("www.mozilla.org", "mozilla.org")}
            )
        return tab["engine"] in {"webview2", "reader", "parked"}

    def open(self, index: int, *, settle: float | None = None):
        # Never start another load below the same 3 GiB reserve as testar_limite.
        # A renderer may still be freeing transient allocations from the last tab.
        for attempt in range(5):
            try:
                self.available.append(check_memory(index))
                break
            except RuntimeError:
                if attempt == 4:
                    raise
                time.sleep(3)
                self.memory_wait += 3
        address = self.sites[index][0]
        client = self.client
        start = time.monotonic()
        if isinstance(client, Session):
            client.tool("open", url=address)
        else:
            tab = client.call("Target.createTarget", url=address, background=False)
            self.ids.append(tab["targetId"])
            if index == 0:
                client.call("Target.closeTarget", targetId=self.blank)
        if self.events:
            self.opened.append(elapsed(self.events, index, start))
        else:
            end = start + 35
            while time.monotonic() < end:
                time.sleep(0.15)
                state = self.states()
                if (
                    len(state) == index + 1
                    and self.valid(index, state[index])
                    and (not isinstance(client, Chromium) or client.ready(self.ids[index]))
                ):
                    break
            else:
                raise UnconfirmedPage(f"{self.name}: não confirmado o conteúdo {self.sites[index][1]}.")
        time.sleep(settle if settle is not None else (2.5 if self.sites == HEAVY else 0.65))
        self.check_window()
        if isinstance(client, Chromium) and client.window_id(self.ids[index]) != self.window_id:
            raise RuntimeError("A página não pertence à janela de teste.")

    def select(self, index: int) -> float:
        start = time.monotonic()
        if isinstance(self.client, Session):
            self.client.tool("tab", action="select", index=index)
        else:
            self.client.call("Target.activateTarget", targetId=self.ids[index])
        duration = elapsed(self.events, index + 10, start) if self.events else 0.0
        self.check_window()
        return duration

    def check_window(self):
        if verify_display(self.process.pid, focused=self.focused) != self.rect:
            raise RuntimeError("A janela mudou durante o teste.")

    def verify(self, count: int) -> dict:
        self.check_window()
        tabs = self.states()
        if len(tabs) != count:
            raise RuntimeError("Quantidade inesperada de abas.")
        for i, tab in enumerate(tabs):
            if not self.valid(i, tab):
                raise RuntimeError(
                    f"{self.name}: página não confirmada na aba {i + 1} ({self.sites[i][1]})."
                )
        if isinstance(self.client, Session):
            if (
                self.client.tool("status")["lists"] != 24
                or [t["index"] for t in tabs if t["selected"]] != [0]
                or tabs[0]["state"] != "awake"
                or tabs[0]["parked"]
            ):
                raise RuntimeError("Seleção ou proteção divergente no Vectra.")
            readers = sum(t["engine"] == "reader" for t in tabs)
            if self.sites == ARTICLES and readers != count:
                raise RuntimeError("Nem todos os artigos abriram em Leitura Rust.")
            if self.sites == HEAVY and readers:
                raise RuntimeError("Uma página pesada abriu no leitor.")
            return {
                "suspensas": sum(t["state"] == "sleeping" for t in tabs),
                "liberadas": [i for i, t in enumerate(tabs) if t["parked"]],
                "leitura": readers,
            }
        if not self.client.ready(self.ids[0]):
            raise RuntimeError("A primeira página não está visível e carregada.")
        return {}

    def collect(self, count: int, since: float, delay: int) -> dict:
        samples = []
        for i in range(7):
            time.sleep(max(0, since + delay + 2 * i - time.monotonic()))
            self.check_window()
            check_hover(self)
            if i == 0:
                self.verify(count)
            snapshot = sample(self.process, self.client.started, self.image)
            reader_only = self.name == "vectra" and self.sites == ARTICLES
            if (snapshot[2] == 1) != reader_only:
                raise RuntimeError("Quantidade de processos incompatível com o motor em teste.")
            samples.append(snapshot)
        return {**self.summary(samples), **self.verify(count)}

    @staticmethod
    def summary(samples: list[tuple]) -> dict:
        return {
            "ram_mib": statistics.median(v[0] for v in samples),
            "maior_amostra_mib": max(v[0] for v in samples),
            "comprometida_mib": statistics.median(v[1] for v in samples),
            "processos": statistics.median(v[2] for v in samples),
            "cpu_pct": cpu_percent(samples),
        }

    def revisit_sites(self) -> dict:
        # Bring every site back, including any parked document. Start the CPU
        # interval before the first switch, but sample RAM only after returns.
        self.verify(10)
        first = sample(self.process, self.client.started, self.image)
        samples = []
        for index in [1, 4, 7, 3, 9, 6, 5, 8, 2, 0]:
            check_memory(10)
            check_hover(self)
            self.select(index)
            deadline = time.monotonic() + 35
            time.sleep(1.5)
            while True:
                self.check_window()
                check_hover(self)
                tabs = self.states()
                if len(tabs) != 10:
                    raise RuntimeError("Quantidade de abas mudou durante as trocas.")
                tab = tabs[index]
                if self.valid(index, tab):
                    if isinstance(self.client, Chromium):
                        ready = self.client.ready(self.ids[index])
                    else:
                        ready = tab["selected"] and tab["state"] == "awake" and not tab["parked"]
                    if ready:
                        break
                if time.monotonic() >= deadline:
                    raise UnconfirmedPage(f"{self.name} não confirmou o retorno à aba {index + 1}.")
                time.sleep(0.15)
            samples.append(sample(self.process, self.client.started, self.image))
        return {
            **self.summary(samples),
            "cpu_pct": cpu_percent([first, *samples]),
            "segundos": round(samples[-1][3] - first[3], 3),
            **self.verify(10),
        }

    def run(self, scenario: str, iteration: int, *, revisit: bool = False) -> dict:
        self.open(0)
        data: dict = {
            "navegador": self.name,
            "versao": self.client.version,
            "rodada": iteration,
            "cenario": scenario,
            "foco": self.focused,
            "uma": self.collect(1, time.monotonic(), 9),
        }
        for i in range(1, len(self.sites)):
            self.open(i)
        self.select(0)
        start = time.monotonic()
        data["dez"] = self.collect(10, start, 9)
        data["repouso"] = self.collect(10, start, 35)
        if revisit:
            data["uso"] = self.revisit_sites()
        data["minimo_disponivel_antes_de_abrir_mib"] = min(self.available)
        data["pausa_memoria_s"] = self.memory_wait
        if isinstance(self.client, Chromium):
            data["alvos_internos_sem_janela"] = len(self.client.internal)
        if self.events:
            times = []
            for i in [1, 4, 7, 3, 9, 6, 5, 8, 2, 0]:
                times.append(self.select(i))
                time.sleep(0.35)
            self.verify(10)
            data["primeira_ms"] = self.opened[0]
            data["novas_ms"] = self.opened[1:]
            data["retornos_ms"] = times
        return data


def check_hover(trial: Trial) -> None:
    # The map can play a live preview from a stationary pointer after a
    # switch. Read only to reject that run. Do not log or move the pointer.
    if trial.sites != HEAVY:
        return
    point = w.POINT()
    if not user.GetCursorPos(c.byref(point)):
        raise c.WinError(c.get_last_error())
    x, y, right, bottom = trial.rect
    if x <= point.x < right and y + 80 <= point.y < bottom:
        raise RuntimeError("Ponteiro sobre a área do site. Evite prévias automáticas no mapa.")


def wait_for_focus(trial: Trial) -> None:
    set_focusable(trial.process, True)
    print("Aguardando a ativação da janela de teste no monitor secundário.", flush=True)
    end = time.monotonic() + 120
    while time.monotonic() < end and trial.process.poll() is None:
        owner = w.DWORD()
        user.GetWindowThreadProcessId(user.GetForegroundWindow(), c.byref(owner))
        if owner.value == trial.process.pid:
            trial.focused = True
            # Let the activating client disconnect its accessibility queries
            # before creating WebViews and measuring an otherwise idle page.
            time.sleep(4)
            trial.check_window()
            check_hover(trial)
            return
        time.sleep(0.1)
    raise RuntimeError("A janela não foi ativada.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--executavel", type=Path, default=LOCAL / "VectraHorizonDev.exe")
    parser.add_argument("--cenario", choices=["comum", "pesado", "local", "leitura"], default="local")
    parser.add_argument("--foco", action="store_true", help="Esperar a ativação da janela no monitor secundário")
    parser.add_argument("--alternar", action="store_true", help="Revisitar os dez sites pesados com a janela ativa")
    parser.add_argument("--rodadas", type=int, choices=range(1, 6), default=1)
    parser.add_argument(
        "--navegadores", nargs="+", choices=["vectra", *BROWSERS], default=["vectra", "brave", "edge"]
    )
    args = parser.parse_args()
    if args.alternar and (not args.foco or args.cenario != "pesado"):
        parser.error("--alternar requer --foco e --cenario pesado.")
    if len(set(args.navegadores)) != len(args.navegadores):
        parser.error("Use cada navegador uma vez. Para repetir, escolha --rodadas.")
    if not user.SetProcessDpiAwarenessContext(c.c_void_p(-4)):
        raise c.WinError(c.get_last_error())
    secondary()
    for iteration in range(args.rodadas):
        names = args.navegadores
        at = iteration % len(names)
        for name in names[at:] + names[:at]:
            check_memory(0)
            with ExitStack() as stack:
                events = None
                sites: tuple[tuple[str, str], ...] = HEAVY if args.cenario == "pesado" else SITES
                if args.cenario == "leitura":
                    sites = ARTICLES
                if args.cenario == "local":
                    sites, events = stack.enter_context(fixture())
                client = stack.enter_context(
                    session(args.executavel) if name == "vectra" else chromium(name)
                )
                try:
                    trial = Trial(name, client, sites, events)
                    if args.foco:
                        wait_for_focus(trial)
                    result = trial.run(args.cenario, iteration + 1, revisit=args.alternar)
                except (RuntimeError, TimeoutError, OSError, queue.Empty) as exc:
                    raise RuntimeError(
                        f"Rodada {iteration + 1}, {name}, {args.cenario} interrompida: {exc}"
                    ) from exc
            print(json.dumps(result, ensure_ascii=False), flush=True)
            time.sleep(10)


if __name__ == "__main__":
    main()
