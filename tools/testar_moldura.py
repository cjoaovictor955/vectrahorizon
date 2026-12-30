"""Testa a moldura da janela de desenvolvimento no monitor secundário, sem entrada global."""

import argparse
import ctypes as c
import time
from ctypes import wintypes as w
from pathlib import Path

from comparar import Monitor, user, window
from medir import Session, session


class GuiThreadInfo(c.Structure):
    _fields_ = [
        ("size", w.DWORD), ("flags", w.DWORD), ("active", w.HWND), ("focus", w.HWND),
        ("capture", w.HWND), ("menu", w.HWND), ("move", w.HWND), ("caret", w.HWND),
        ("rect", w.RECT),
    ]


user.GetGUIThreadInfo.argtypes = [w.DWORD, c.POINTER(GuiThreadInfo)]
user.FindWindowExW.argtypes = [w.HWND, w.HWND, w.LPCWSTR, w.LPCWSTR]
user.FindWindowExW.restype = w.HWND
user.MonitorFromWindow.argtypes = [w.HWND, w.DWORD]
user.MonitorFromWindow.restype = w.HMONITOR
user.GetClientRect.argtypes = [w.HWND, c.POINTER(w.RECT)]
user.ClientToScreen.argtypes = [w.HWND, c.POINTER(w.POINT)]
user.GetDpiForWindow.argtypes = [w.HWND]
user.IsIconic.argtypes = [w.HWND]
user.IsZoomed.argtypes = [w.HWND]
user.SendMessageTimeoutW.argtypes = [
    w.HWND, w.UINT, w.WPARAM, w.LPARAM, w.UINT, w.UINT, c.POINTER(c.c_size_t),
]
user.SendMessageTimeoutW.restype = c.c_ssize_t

WM_NCHITTEST, WM_NCLBUTTONDOWN = 0x84, 0xA1
WM_MOUSEMOVE, WM_LBUTTONUP, WM_CANCELMODE = 0x200, 0x202, 0x1F
WM_SYSCOMMAND, SC_RESTORE = 0x112, 0xF120
HTTRANSPARENT, HTCLIENT, HTCAPTION, HTTOP = -1, 1, 2, 12
HTMINBUTTON, HTMAXBUTTON, HTCLOSE = 8, 9, 20


def packed(x: int, y: int) -> int:
    # WM_NCHITTEST usa coordenadas de tela assinadas, inclusive à esquerda do monitor principal.
    if not (-32768 <= x <= 32767 and -32768 <= y <= 32767):
        raise ValueError("Coordenadas fora do intervalo de LPARAM.")
    return (x & 0xffff) | ((y & 0xffff) << 16)


def wait_for(condition, stage: str):
    deadline = time.monotonic() + 5
    while not condition():
        if time.monotonic() >= deadline:
            raise TimeoutError(f"A janela não concluiu a etapa {stage}.")
        time.sleep(0.03)


class Frame:
    def __init__(self, client: Session):
        self.client = client
        found = window(client.process.pid)
        if not found:
            raise RuntimeError("Janela de ensaio ausente.")
        self.root = found[0]
        # O painel contém a barra de endereço. A outra janela STATIC é a folha de menus.
        panel = None
        while panel := user.FindWindowExW(self.root, panel, "Static", None):
            if user.FindWindowExW(panel, None, "Edit", None):
                break
        if not panel:
            raise RuntimeError("Painel da barra de endereço ausente.")
        self.panel = panel
        self.thread = self.owner(self.root)
        if self.owner(panel) != self.thread:
            raise RuntimeError("Painel fora da thread da janela de ensaio.")
        self.monitor = user.MonitorFromWindow(self.root, 0)
        info = Monitor(size=c.sizeof(Monitor))
        if not self.monitor or not user.GetMonitorInfoW(self.monitor, c.byref(info)) or info.flags & 1:
            raise RuntimeError("A janela de ensaio exige um monitor secundário.")
        self.dpi = user.GetDpiForWindow(self.root)
        if not self.dpi:
            raise RuntimeError("DPI da janela indisponível.")

    def owner(self, hwnd: int) -> int:
        pid = w.DWORD()
        thread = user.GetWindowThreadProcessId(hwnd, c.byref(pid))
        process = self.client.process
        if not thread or pid.value != process.pid or process.poll() is not None:
            raise RuntimeError("A janela deixou de pertencer à sessão de ensaio.")
        return thread

    def check(self, hwnd: int):
        if (hwnd not in (self.root, self.panel) or self.owner(hwnd) != self.thread
                or user.MonitorFromWindow(self.root, 0) != self.monitor
                or not user.IsWindowVisible(self.root)):
            raise RuntimeError("Janela ou monitor de ensaio mudou.")

    def send(self, hwnd: int, msg: int, wp=0, lp=0) -> int:
        self.check(hwnd)
        result = c.c_size_t()
        c.set_last_error(0)
        # SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT
        if not user.SendMessageTimeoutW(hwnd, msg, wp, lp, 0x22, 2000, c.byref(result)):
            code = c.get_last_error()
            if code:
                raise c.WinError(code)
            raise RuntimeError(f"Sem resposta à mensagem 0x{msg:x}.")
        return c.c_ssize_t(result.value).value

    def capture(self):
        info = GuiThreadInfo(size=c.sizeof(GuiThreadInfo))
        if not user.GetGUIThreadInfo(self.thread, c.byref(info)):
            raise c.WinError(c.get_last_error())
        return info.capture

    def width(self) -> int:
        self.check(self.root)
        rect = w.RECT()
        if not user.GetClientRect(self.root, c.byref(rect)):
            raise c.WinError(c.get_last_error())
        return rect.right

    def px(self, dip: int) -> int:
        return (dip * self.dpi + 48) // 96

    def hit(self, name: str, x: int, expected: int, y=21) -> tuple[int, int]:
        point = w.POINT(self.px(x) if x >= 0 else self.width() - self.px(-x), self.px(y))
        local = packed(point.x, point.y)
        if not user.ClientToScreen(self.root, c.byref(point)):
            raise c.WinError(c.get_last_error())
        screen = packed(point.x, point.y)
        wanted = (HTCLIENT if expected == HTCLIENT else HTTRANSPARENT, expected)
        # WM_SIZE chega antes da pintura que recompõe a lista de alvos do painel.
        deadline = time.monotonic() + 1
        while True:
            actual = tuple(self.send(h, WM_NCHITTEST, 0, screen) for h in (self.panel, self.root))
            if actual == wanted:
                return screen, local
            if time.monotonic() >= deadline:
                raise RuntimeError(f"{name} (painel, raiz) retornou {actual}, esperado {wanted}.")
            time.sleep(0.03)

    def inspect(self, stage: str, maximized=False):
        tabs = self.client.tool("status")["tabs"]
        if len(tabs) != 1 or not tabs[0]["selected"] or tabs[0]["engine"] != "home":
            raise RuntimeError("A aba inicial do ensaio mudou.")
        if user.IsIconic(self.root) or bool(user.IsZoomed(self.root)) != maximized:
            raise RuntimeError(f"Estado inesperado em {stage}.")
        self.hit("Logo", 24, HTCAPTION)
        self.hit("Aba", 76, HTCLIENT)
        self.hit("Menu", -164, HTCLIENT)
        self.hit("Minimizar", -105, HTMINBUTTON)
        self.hit("Restaurar" if maximized else "Maximizar", -63, HTMAXBUTTON)
        self.hit("Fechar", -21, HTCLOSE)
        if not maximized:
            self.hit("Borda superior", 76, HTTOP, 1)
        print(f"{stage} · {self.width()} px · {self.dpi} dpi · áreas de clique conferidas")

    def click(self, name: str, offset: int, button: int, *, cancel=False):
        screen, local = self.hit(name, offset, button)
        if self.capture():
            raise RuntimeError("A janela já tinha uma captura de mouse.")
        if cancel:
            # Soltar fora do botão. Nunca confirmar Fechar no ensaio.
            local = packed(self.px(24), self.px(21))
        try:
            self.send(self.root, WM_NCLBUTTONDOWN, button, screen)
            if self.capture() != self.root:
                raise RuntimeError(f"{name} não capturou o mouse na raiz.")
            if cancel:
                self.send(self.root, WM_MOUSEMOVE, 1, local)
            self.send(self.root, WM_LBUTTONUP, 0, local)
            if self.capture():
                raise RuntimeError(f"{name} não liberou o mouse.")
        finally:
            if self.client.process.poll() is None and self.capture() == self.root:
                self.send(self.root, WM_CANCELMODE)

    def minimum(self):
        if not self.client.tool("display", compact=True)["secondary"]:
            raise RuntimeError("Monitor secundário indisponível.")
        outer = w.RECT()
        if not user.GetWindowRect(self.root, c.byref(outer)):
            raise c.WinError(c.get_last_error())
        # A largura mínima de 560 DIP é cliente. Preservar as bordas invisíveis da sombra.
        target = self.px(560)
        width = outer.right - outer.left - self.width() + target
        self.check(self.root)
        # SWP_ASYNCWINDOWPOS | SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE
        if not user.SetWindowPos(self.root, None, 0, 0, width, outer.bottom - outer.top, 0x4016):
            raise c.WinError(c.get_last_error())
        wait_for(lambda: self.width() == target, "largura mínima de 560 DIP")


def run(exe: Path):
    if not user.SetProcessDpiAwarenessContext(c.c_void_p(-4)):
        raise c.WinError(c.get_last_error())
    with session(exe) as client:
        frame = Frame(client)
        frame.inspect("Normal")
        frame.click("Fechar", -21, HTCLOSE, cancel=True)
        frame.inspect("Fechamento cancelado")
        frame.click("Minimizar", -105, HTMINBUTTON)
        wait_for(lambda: user.IsIconic(frame.root), "minimização")
        # A faixa fica indisponível enquanto a janela está minimizada.
        frame.send(frame.root, WM_SYSCOMMAND, SC_RESTORE)
        wait_for(lambda: not user.IsIconic(frame.root), "retorno da minimização")
        frame.inspect("Retorno da minimização")
        frame.click("Maximizar", -63, HTMAXBUTTON)
        wait_for(lambda: user.IsZoomed(frame.root), "maximização")
        frame.inspect("Maximizada", maximized=True)
        frame.click("Restaurar", -63, HTMAXBUTTON)
        wait_for(lambda: not user.IsZoomed(frame.root), "restauração")
        frame.inspect("Restaurada")
        frame.minimum()
        frame.inspect("Largura mínima")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--executavel", type=Path, required=True)
    run(parser.parse_args().executavel)
