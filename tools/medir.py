"""Windows 11 x64. Mede somente a sessão descartável do MCP do VectraHorizon."""

import argparse
import ctypes as c
import json
import os
import queue
import shutil
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from contextlib import contextmanager
from ctypes import wintypes as w
from itertools import pairwise
from pathlib import Path
from urllib.parse import quote, urlsplit

if sys.platform != "win32" or c.sizeof(c.c_void_p) != 8:
    raise SystemExit("Use Python de 64 bits no Windows.")

SITES = (
    ("https://www.google.com/", "google"),
    ("https://pt.wikipedia.org/wiki/Brasil", "brasil"),
    ("https://github.com/", "github"),
    ("https://www.python.org/", "python.org"),
    ("https://developer.mozilla.org/pt-BR/", "mdn"),
    ("https://www.rust-lang.org/", "rust"),
    ("https://www.w3.org/", "w3c"),
    ("https://www.mozilla.org/pt-BR/", "mozilla"),
    ("https://www.debian.org/", "debian"),
    ("https://news.ycombinator.com/", "hacker news"),
)
LOCAL = Path(os.environ["LOCALAPPDATA"]) / "VectraHorizon"
MODES = ("completo", "misto", "leitura")
ROUTING = ("artigos-completos", "artigos-automaticos")
ARTICLES = tuple(
    ("https://pt.wikipedia.org/wiki/" + quote(title), title)
    for title in (
        "Portugal", "Brasil", "Argentina", "Uruguai", "Chile",
        "Paraguai", "Peru", "Venezuela", "Equador", "Bolívia",
    )
)


class ProcessEntry(c.Structure):
    """PROCESSENTRY32W, com o alinhamento nativo de x64."""

    _fields_ = [
        ("size", w.DWORD), ("usage", w.DWORD), ("pid", w.DWORD),
        ("heap", c.c_size_t), ("module", w.DWORD), ("threads", w.DWORD),
        ("parent", w.DWORD), ("priority", w.LONG), ("flags", w.DWORD),
        ("name", w.WCHAR * 260),
    ]


class Counters(c.Structure):
    """PROCESS_MEMORY_COUNTERS_EX2. Os dois campos em MiB não se somam."""

    _fields_ = [
        ("size", w.DWORD), ("faults", w.DWORD),
        ("peak_working_set", c.c_size_t), ("working_set", c.c_size_t),
        ("peak_paged", c.c_size_t), ("paged", c.c_size_t),
        ("peak_nonpaged", c.c_size_t), ("nonpaged", c.c_size_t),
        ("pagefile", c.c_size_t), ("peak_pagefile", c.c_size_t),
        ("committed", c.c_size_t), ("resident", c.c_size_t),
        ("shared", c.c_uint64),
    ]


kernel = c.WinDLL("kernel32", use_last_error=True)
kernel.CreateToolhelp32Snapshot.argtypes = [w.DWORD, w.DWORD]
kernel.OpenProcess.argtypes = [w.DWORD, w.BOOL, w.DWORD]
kernel.CreateToolhelp32Snapshot.restype = w.HANDLE
kernel.OpenProcess.restype = w.HANDLE
kernel.CloseHandle.argtypes = [w.HANDLE]
for fn in (kernel.Process32FirstW, kernel.Process32NextW):
    fn.argtypes = [w.HANDLE, c.POINTER(ProcessEntry)]
kernel.K32GetProcessMemoryInfo.argtypes = [w.HANDLE, c.POINTER(Counters), w.DWORD]
kernel.GetProcessTimes.argtypes = [w.HANDLE] + [c.POINTER(c.c_uint64)] * 4


def descendants(root: int, child_image: str = "msedgewebview2.exe") -> set[int]:
    snapshot = kernel.CreateToolhelp32Snapshot(2, 0)  # TH32CS_SNAPPROCESS
    if snapshot == w.HANDLE(-1).value:
        raise c.WinError(c.get_last_error())
    edges = {}
    entry = ProcessEntry(size=c.sizeof(ProcessEntry))
    try:
        more = kernel.Process32FirstW(snapshot, c.byref(entry))
        while more:
            if entry.name.lower() == child_image:
                edges[entry.pid] = entry.parent
            more = kernel.Process32NextW(snapshot, c.byref(entry))
        if c.get_last_error() != 18:  # ERROR_NO_MORE_FILES
            raise c.WinError(c.get_last_error())
    finally:
        kernel.CloseHandle(snapshot)
    family = {root}
    while children := {pid for pid, parent in edges.items() if parent in family} - family:
        family.update(children)
    return family


def counters(pid: int) -> tuple[int, int, int, int]:
    handle = kernel.OpenProcess(0x1010, False, pid)  # consulta e leitura
    if not handle:
        handle = kernel.OpenProcess(0x1000, False, pid)
    if not handle:
        raise c.WinError(c.get_last_error())
    try:
        memory = Counters(size=c.sizeof(Counters))
        stamps = [c.c_uint64() for _ in range(4)]
        if not kernel.GetProcessTimes(handle, *map(c.byref, stamps)):
            raise c.WinError(c.get_last_error())
        if not kernel.K32GetProcessMemoryInfo(handle, c.byref(memory), memory.size):
            raise c.WinError(c.get_last_error())
        cpu = stamps[2].value + stamps[3].value
        return stamps[0].value, memory.resident, memory.committed, cpu
    finally:
        kernel.CloseHandle(handle)


def sample(process: subprocess.Popen, started: int, child_image: str = "msedgewebview2.exe") -> tuple:
    if process.poll() is not None:
        raise RuntimeError("O processo de teste encerrou durante a medição.")
    for attempt in range(3):
        pids = descendants(process.pid, child_image)
        try:
            values = {pid: counters(pid) for pid in pids}
        except OSError:
            # Um renderizador pode encerrar entre o snapshot e OpenProcess.
            if attempt == 2 or pids == descendants(process.pid, child_image):
                raise
            continue
        if values[process.pid][0] != started or any(v[0] < started for v in values.values()):
            raise RuntimeError("A árvore de processos mudou de identidade.")
        resident = sum(v[1] for v in values.values()) / 2**20
        committed = sum(v[2] for v in values.values()) / 2**20
        cpu = {(pid, v[0]): v[3] for pid, v in values.items()}
        return (round(resident, 2), round(committed, 2), len(values), time.monotonic(), cpu)
    raise RuntimeError("A árvore de processos não estabilizou.")


def cpu_percent(samples: list) -> float:
    elapsed = samples[-1][3] - samples[0][3]
    ticks = sum(
        b[4][k] - a[4][k]
        for a, b in pairwise(samples)
        for k in a[4].keys() & b[4].keys()
    )
    return round(ticks / 100_000 / elapsed / (os.cpu_count() or 1), 3)


class Session:
    """Cliente restrito à instância iniciada por este script."""

    def __init__(self, process: subprocess.Popen[str], *, display: bool = True):
        if process.stdout is None or process.stdin is None:
            raise RuntimeError("O processo de teste precisa de canais de entrada e saída.")
        self.process = process
        self._stdout = process.stdout
        self._stdin = process.stdin
        self.started = counters(process.pid)[0]
        self.replies: queue.Queue[str] = queue.Queue()
        self.seq = 0
        threading.Thread(target=self._read, daemon=True).start()
        server = self._call("initialize", {
            "protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "medir", "version": "1"},
        })["serverInfo"]
        if server["name"] != "vectra-horizon-dev":
            raise RuntimeError("Servidor MCP inesperado.")
        self.version = server["version"]
        self._send({"jsonrpc": "2.0", "method": "notifications/initialized"})
        if display and not self.tool("display")["secondary"]:
            raise RuntimeError("É necessário um monitor secundário.")

    def _read(self):
        try:
            for line in self._stdout:
                self.replies.put(line)
        finally:
            self.replies.put("")

    def _send(self, msg: dict):
        self._stdin.write(json.dumps(msg) + "\n")
        self._stdin.flush()

    def _call(self, method: str, params: dict) -> dict:
        self.seq += 1
        self._send({"jsonrpc": "2.0", "id": self.seq, "method": method, "params": params})
        line = self.replies.get(timeout=30)
        if not line:
            raise RuntimeError("O MCP fechou durante a medição.")
        msg = json.loads(line)
        if msg.get("id") != self.seq or "error" in msg:
            raise RuntimeError(f"Falha no protocolo MCP ao executar {method}.")
        return msg["result"]

    def tool(self, name: str, **args) -> dict:
        result = self._call("tools/call", {"name": f"horizon_{name}", "arguments": args})
        if result.get("isError"):
            raise RuntimeError(f"Falha na ferramenta horizon_{name}.")
        return json.loads(result["content"][0]["text"])

    def wait(self) -> dict:
        deadline = time.monotonic() + 35
        while time.monotonic() < deadline:
            state = self.tool("status")
            if not any(t["loading"] for t in state["tabs"]):
                return state
            time.sleep(0.2)
        raise TimeoutError("Uma ou mais abas não terminaram de carregar.")


@contextmanager
def session(exe: Path, *, ai: str | None = None, display: bool = True, webnn: bool = False,
            game_bench: bool = False, warm_lists: bool = False, webgl_2x: bool = False):
    if webgl_2x and ai is not None:
        raise ValueError("A preferência do perfil comum não se aplica ao Modo IA.")
    if game_bench and ai is not None:
        raise ValueError("O ensaio de jogos usa páginas de teste próprias.")
    if webnn and ai is None:
        raise ValueError("WebNN experimental exige um projeto local do Modo IA.")
    exe = exe.resolve(strict=True)
    if exe.name.lower() != "vectrahorizondev.exe":
        raise ValueError("Use o binário de desenvolvimento VectraHorizonDev.exe.")
    if any(os.getenv("WEBVIEW2_" + k) for k in (
        "USER_DATA_FOLDER", "ADDITIONAL_BROWSER_ARGUMENTS", "BROWSER_EXECUTABLE_FOLDER",
    )):
        raise RuntimeError("Há parâmetros externos do WebView2. Perfil de teste incerto.")
    with tempfile.TemporaryDirectory(prefix="vh-medicao-") as folder:
        root = Path(folder)
        if webgl_2x:
            profile = root / "VectraHorizon" / "DevelopmentProfile"
            profile.mkdir(parents=True)
            (profile / "vectra-webgl-2x").touch(exist_ok=False)
        filters = root / "VectraHorizon" / "Filters" / "v1"
        filters.mkdir(parents=True)
        for item in (LOCAL / "Filters" / "v1").iterdir():
            # Compiled rules are session-private, exclusively locked and
            # unusable without the originating process's in-memory digest.
            if item.suffix != ".tmp" and item.is_file() and not item.is_symlink():
                copy = shutil.copy2(item, filters)
                if warm_lists:
                    # Exercise a second open without touching the user's original
                    # or priming a compiled engine in the measured process.
                    with Path(copy).open("rb") as source:
                        while source.read(128 * 1024):
                            pass
        startup = subprocess.STARTUPINFO()
        startup.dwFlags |= subprocess.STARTF_USESHOWWINDOW
        startup.wShowWindow = 4  # SW_SHOWNOACTIVATE
        with subprocess.Popen(
            [exe, *(["--ai", ai] if ai is not None else []), *(["--webnn"] if webnn else []),
             *(["--game-bench"] if game_bench else [])],
            cwd=root, env={**os.environ, "LOCALAPPDATA": folder},
            startupinfo=startup, creationflags=subprocess.CREATE_NO_WINDOW,
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding="utf-8",
        ) as process:
            try:
                yield Session(process, display=display)
            finally:
                if process.stdin is not None:
                    process.stdin.close()
                try:
                    code = process.wait(timeout=20)
                except subprocess.TimeoutExpired:
                    # Apenas o processo criado por esta chamada, nunca por nome.
                    process.terminate()
                    process.wait(timeout=5)
                    raise
                if code:
                    raise RuntimeError(f"A sessão de medição terminou com código {code}.")
                # O WebView2 libera a pasta do perfil após fechar a última janela.
                end = time.monotonic() + 8
                while len(descendants(process.pid)) > 1 and time.monotonic() < end:
                    time.sleep(0.1)


def modern(version: str) -> bool:
    return version not in {"0.2.0", "0.3.0", "0.4.0", "0.4.1"}


def is_reader(mode: str, i: int, version: str) -> bool:
    if modern(version):
        if mode == "fabrica":
            return SITES[i][0].startswith("https://pt.wikipedia.org/wiki/")
        if mode == "artigos-automaticos":
            return True
    return mode == "leitura" or (mode in ("misto", "artigos-automaticos") and i > 0)


def confirmed(tab: dict, url: str, marker: str) -> bool:
    # Antes de receber um título, a aba apresenta só o host. Isso não
    # confirma a navegação, mesmo quando o nome da marca aparece no domínio.
    title = tab["title"].strip().casefold()
    return (
        not tab["loading"]
        and not tab.get("errorPage")
        and not tab.get("readerError")
        and marker.casefold() in title
        and title not in (urlsplit(url).hostname, url.casefold(), url.rstrip("/").casefold())
    )


def factory_mode(version: str) -> str:
    return "adaptive" if version in {"0.2.0", "0.3.0", "0.4.0"} else "economy"


def validate(state: dict, count: int, mode: str, version: str, *, rested: bool = False):
    sites = ARTICLES if mode in ROUTING else SITES
    tabs = state["tabs"]
    if (
        len(tabs) != count or [t["index"] for t in tabs if t["selected"]] != [0]
        or tabs[0]["state"] != "awake"
    ):
        raise RuntimeError("A contagem de abas ou a seleção da primeira aba mudou.")
    prefers = modern(version) or (mode == "artigos-automaticos" and count > 1)
    if mode in ROUTING and state.get("prefersReading") is not prefers:
        raise RuntimeError("Preferência de leitura inesperada na primeira aba.")
    expected = factory_mode(version)
    if state["lists"] != 24 or state["mode"] != expected or state.get("dns") is not None:
        raise RuntimeError(f"Esperados modo {expected}, DNS padrão e 24 listas.")
    for i, tab in enumerate(tabs):
        if tab["index"] != i or not confirmed(tab, *sites[i]):
            raise RuntimeError(f"Página não confirmada na aba {i + 1} ({sites[i][1]}).")
        if is_reader(mode, i, version):
            if tab["engine"] != "reader" or not tab["blocks"] or tab["readerError"]:
                raise RuntimeError(f"Leitura incompleta na aba {i + 1}.")
        elif rested and i > 0 and tab.get("parked") and tab["engine"] == "parked":
            continue
        elif tab.get("engine", "webview2" if version == "0.2.0" else None) != "webview2":
            raise RuntimeError(f"Site completo ausente na aba {i + 1}.")


def measure(s: Session, count: int, mode: str, start: float, delay: float) -> dict:
    time.sleep(max(0, start + delay - time.monotonic()))
    initial = s.wait()
    validate(initial, count, mode, s.version, rested=delay >= 35)
    samples = [sample(s.process, s.started)]
    for _ in range(6):
        time.sleep(2)
        samples.append(sample(s.process, s.started))
    final = s.tool("status")
    validate(final, count, mode, s.version, rested=delay >= 35)
    if final.get("readerLayoutPending"):
        raise RuntimeError("O leitor ainda está organizando o texto visível.")
    if any(a["title"] != b["title"] for a, b in zip(initial["tabs"], final["tabs"])):
        raise RuntimeError("Uma página mudou durante a medição.")
    if any((r[2] == 1) != is_reader(mode, 0, s.version) for r in samples):
        raise RuntimeError("A árvore de processos diverge do modo solicitado.")
    return {
        "abas": count,
        "inicio_s": round(samples[0][3] - start, 2),
        "fim_s": round(samples[-1][3] - start, 2),
        "ram_mib": round(statistics.median(r[0] for r in samples), 1),
        "comprometida_mib": round(statistics.median(r[1] for r in samples), 1),
        "processos": statistics.median(r[2] for r in samples),
        "cpu_pct": cpu_percent(samples),
        "suspensas": [t["index"] for t in final["tabs"] if t["state"] == "sleeping"],
        "liberadas": [t["index"] for t in final["tabs"] if t.get("parked")],
        "leitura": [t["index"] for t in final["tabs"] if t.get("engine") == "reader"],
        "amostras": [r[:3] for r in samples],
    }


def run(s: Session, mode: str, iteration: int, rest: bool) -> dict:
    profile = s.tool("status")["mode"]
    if profile != factory_mode(s.version):
        raise RuntimeError(f"Modo inicial inesperado na versão {s.version}: {profile}.")
    sites = ARTICLES if mode in ROUTING else SITES

    def navigate(i: int):
        manual = mode in ("misto", "leitura") and is_reader(mode, i, s.version)
        full = modern(s.version) and mode in ("completo", "artigos-completos")
        options = {"reader": True} if manual else {"full": True} if full else {}
        s.tool("open", url=sites[i][0], **options)

    navigate(0)
    first = measure(s, 1, mode, time.monotonic(), 9)
    if mode == "artigos-automaticos" and not modern(s.version):
        state = s.tool("tab", action="prefer-reading")
        if state["prefersReading"] is not True or state["tabs"][0]["engine"] != "webview2":
            raise RuntimeError("A preferência substituiu a aba original ou não foi ativada.")
    for i in range(1, len(sites)):
        navigate(i)
        time.sleep(1.0 if mode in ROUTING else 0.55)
    s.tool("tab", action="select", index=0)
    start_all = time.monotonic()
    results = [first, measure(s, len(sites), mode, start_all, 9)]
    if rest:
        results.append(measure(s, len(sites), mode, start_all, 35))
    delays = []
    paints = []
    reloads = []
    for i in range(1, len(sites)):
        start = time.perf_counter()
        response = s.tool("tab", action="select", index=i)
        tab = response["tabs"][i]
        if i in results[-1]["liberadas"]:
            response = s.wait()
            tab = response["tabs"][i]
            if tab["engine"] != "webview2" or not confirmed(tab, *sites[i]):
                raise RuntimeError(f"Falha ao reabrir a aba {i + 1}.")
            reloads.append(round((time.perf_counter() - start) * 1000, 2))
        else:
            delays.append(round((time.perf_counter() - start) * 1000, 2))
        if not tab["selected"] or tab["state"] != "awake" or tab["loading"]:
            raise RuntimeError(f"A aba {i + 1} não retomou o estado ativo.")
        if is_reader(mode, i, s.version):
            while response.get("readerPaintUs") is None:
                if time.perf_counter() - start > 3:
                    raise TimeoutError(f"A aba {i + 1} não foi desenhada.")
                time.sleep(0.008)
                response = s.tool("status")
            paints.append(round(response["readerPaintUs"] / 1000, 2))
        time.sleep(0.35)
    return {
        "versao": s.version, "rodada": iteration, "modo": mode, "perfil": profile,
        "cenarios": results, "selecao_mcp_ms": delays, "pintura_leitor_ms": paints,
        "reabertura_ms": reloads,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--executavel", type=Path, default=LOCAL / "VectraHorizonDev.exe")
    parser.add_argument("--referencia", type=Path,
                        help="Outro VectraHorizonDev.exe para intercalar no modo completo.")
    parser.add_argument("--rodadas", type=int, default=3, choices=range(1, 11))
    parser.add_argument("--modo", choices=("todos", "fabrica", "roteamento", *MODES), default="todos",
                        help="Roteamento compara os mesmos dez artigos com e sem a preferência por site.")
    parser.add_argument("--intervalo", type=int, default=10, metavar="SEGUNDOS",
                        help="Pausa entre perfis independentes, 10 s por padrão.")
    parser.add_argument("--repouso", action="store_true",
                        help="Mede as mesmas dez abas também entre 35 e 47 segundos.")
    args = parser.parse_args()
    if args.intervalo < 0:
        parser.error("O intervalo não pode ser negativo.")
    if args.referencia and args.modo != "todos":
        parser.error("A comparação entre versões exige --modo todos.")
    modes = ROUTING if args.modo == "roteamento" else MODES if args.modo == "todos" else (args.modo,)
    first = True
    for n in range(args.rodadas):
        start = n % len(modes)
        tasks = [(args.executavel, mode) for mode in modes[start:] + modes[:start]]
        if args.referencia:
            # Alterna qual versão inicia o par de sites completos.
            pair = tasks.index((args.executavel, "completo"))
            tasks.insert(pair + n % 2, (args.referencia, "completo"))
        for exe, mode in tasks:
            if not first:
                time.sleep(args.intervalo)
            first = False
            with session(exe) as active:
                result = run(active, mode, n + 1, args.repouso)
            print(json.dumps(result, ensure_ascii=False), flush=True)


if __name__ == "__main__":
    main()
