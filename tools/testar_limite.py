"""Estressa abas em perfil temporário, no monitor secundário, via MCP de desenvolvimento."""

import argparse
import ctypes as c
import json
import statistics
import sys
import threading
import time
from collections import Counter
from collections.abc import Iterator
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from medir import LOCAL, Session, factory_mode, kernel, sample, session


class Memory(c.Structure):
    """MEMORYSTATUSEX do SDK do Windows."""

    _fields_ = [
        ("length", c.c_uint32), ("load", c.c_uint32),
        ("total_phys", c.c_uint64), ("avail_phys", c.c_uint64),
        ("total_page_file", c.c_uint64), ("avail_page_file", c.c_uint64),
        ("total_virtual", c.c_uint64), ("avail_virtual", c.c_uint64),
        ("avail_extended", c.c_uint64),
    ]


kernel.GlobalMemoryStatusEx.argtypes = [c.POINTER(Memory)]
kernel.GlobalMemoryStatusEx.restype = c.c_int


def check_memory(opened: int) -> int:
    memory = Memory(length=c.sizeof(Memory))
    if not kernel.GlobalMemoryStatusEx(c.byref(memory)):
        raise c.WinError(c.get_last_error())
    available = min(memory.avail_phys, memory.avail_page_file)
    if available < 3 * 1024**3:
        raise RuntimeError(f"Teste interrompido com {opened} abas e {available // 2**20} MiB "
                           "disponíveis. O ensaio exige uma reserva de 3 GiB.")
    return available // 2**20


def resources(s: Session, web: bool) -> dict:
    rows = []
    for i in range(3):
        if i:
            time.sleep(0.2)
        row = sample(s.process, s.started)
        if (row[2] > 1) != web:
            raise RuntimeError("Árvore de processos incompatível com as abas abertas.")
        rows.append(row)
    return {
        "ram_privada_mib": statistics.median(r[0] for r in rows),
        "comprometida_mib": statistics.median(r[1] for r in rows),
        "processos": statistics.median(r[2] for r in rows),
    }


def latency(times: list[float]) -> dict:
    # Inclui ida e volta da mensagem e leitura do estado. Não mede pintura.
    p95 = statistics.quantiles(times, n=100, method="inclusive")[94]
    return {"n": len(times), "p50_ms": round(statistics.median(times), 2),
            "p95_ms": round(p95, 2), "max_ms": round(max(times), 2)}


def idle_mcp(s: Session) -> dict:
    # Um cliente pode passar horas só com a conexão e o catálogo de ferramentas.
    # Enviar status/display logo ao conectar mascararia a ausência de espera inicial.
    def measure() -> float:
        time.sleep(0.3)
        before = sample(s.process, s.started)
        time.sleep(3)
        after = sample(s.process, s.started)
        if before[2] != 1 or after[2] != 1:
            raise RuntimeError("O MCP ocioso criou processos do motor web.")
        key = (s.process.pid, s.started)
        return round((after[4][key] - before[4][key]) / 10_000, 2)

    if not s._call("tools/list", {})["tools"]:
        raise RuntimeError("Catálogo MCP vazio.")
    catalog = measure()
    state = s.tool("status")
    idle(state, ["Nova aba"], 0, factory_mode(s.version))
    after = measure()
    if s._call("ping", {}) != {}:
        raise RuntimeError("O MCP não respondeu ao ping após o repouso.")
    if max(catalog, after) > 300:
        raise RuntimeError(f"Uso excessivo em 3 s ociosos. Catálogo {catalog} ms, após status {after} ms.")
    return {"versao": s.version, "cenario": "ocioso", "intervalo_s": 3,
            "cpu_catalogo_ms": catalog, "cpu_apos_status_ms": after}


def reject(s: Session, name: str, reason: str, **args) -> None:
    # Session.tool generaliza erros. Aqui um timeout não pode valer como recusa.
    result = s._call("tools/call", {"name": "horizon_" + name, "arguments": args})
    if result.get("isError") is not True or result["content"] != [{"type": "text", "text": reason}]:
        raise RuntimeError(f"A ferramenta {name} não deu a recusa esperada ({reason}).")


def check(state: dict, count: int, active: int, mode: str) -> None:
    tabs = state["tabs"]
    if len(tabs) != count or [t["index"] for t in tabs] != list(range(count)):
        raise RuntimeError("Contagem ou ordem dos índices incorreta.")
    if [t["index"] for t in tabs if t["selected"]] != [active]:
        raise RuntimeError(f"Seleção incorreta. Esperada apenas a aba de índice {active}.")
    if state["mode"] != mode or state["downloads"] or state["dns"] is not None:
        raise RuntimeError("Modo, downloads ou DNS alterados inesperadamente.")


def idle(state: dict, expected: list[str], active: int, mode: str) -> None:
    check(state, len(expected), active, mode)
    if state["lists"]:
        raise RuntimeError("As abas em espera ativaram as listas.")
    for i, (tab, title) in enumerate(zip(state["tabs"], expected)):
        engine = "home" if title == "Nova aba" else "queued"
        if (tab["title"] != title or tab["engine"] != engine or tab["loading"]
                or tab["state"] != "awake" or tab["protected"] or tab["audio"]):
            raise RuntimeError(f"Estado inesperado na posição {i}. Esperada {engine} · {title}.")


def limit(s: Session, interval: float) -> dict:
    titles = ["Nova aba"]
    initial_mode = factory_mode(s.version)
    idle(s.tool("status"), titles, 0, initial_mode)
    baseline = resources(s, False)
    queued = []
    # Identidade observável por título, sempre em loopback. Nunca selecionar estes links.
    for i in range(1, 128):
        host = f"127.0.0.{i}"
        start = time.perf_counter()
        state = s.tool("open", url=f"http://{host}/espera", later=True)
        queued.append((time.perf_counter() - start) * 1000)
        titles.append(host)
        idle(state, titles, 0, initial_mode)
        time.sleep(interval)
    full = resources(s, False)
    reason = "Limite de 128 abas atingido."
    reject(s, "open", reason, url="http://127.0.0.128/espera", later=True)
    idle(s.tool("status"), titles, 0, initial_mode)
    reject(s, "tab", reason, action="new")
    idle(s.tool("status"), titles, 0, initial_mode)

    # A primeira remoção mantém a inicial em 0. As seguintes deslocam a nova
    # inicial de 127 para 126, sem ativar uma vizinha em espera.
    for i, active in ((127, 0), (64, 126), (1, 126), (31, 126)):
        titles.pop(i)
        idle(s.tool("tab", action="close", index=i), titles, active, initial_mode)
        titles.append("Nova aba")
        idle(s.tool("tab", action="new"), titles, 127, initial_mode)
    switches = []
    for mode in ("economy", "fast", "adaptive"):
        idle(s.tool("tab", action=mode), titles, 127, mode)
        for i in (0, 125, 126, 0, 127, 125, 0, 127):
            start = time.perf_counter()
            state = s.tool("tab", action="select", index=i)
            switches.append((time.perf_counter() - start) * 1000)
            idle(state, titles, i, mode)
            time.sleep(interval)
    # Fechar a selecionada no fim também deve ativar uma inicial.
    titles.pop()
    idle(s.tool("tab", action="close", index=127), titles, 126, "adaptive")
    idle(s.tool("tab", action="select", index=0), titles, 0, "adaptive")
    while len(titles) > 1:
        titles.pop()
        idle(s.tool("tab", action="close", index=len(titles)), titles, 0, "adaptive")
        time.sleep(interval)
    return {"versao": s.version, "cenario": "limite", "inicio": baseline,
            "abas_128": full, "apos_fechar": resources(s, False), "recusas_129": 2,
            "guardar_mcp": latency(queued), "selecionar_mcp": latency(switches)}


@contextmanager
def pages(count: int) -> Iterator[list[str]]:
    paths = {f"/aba/{i}": i for i in range(count)}
    hits: Counter[str] = Counter()
    lock = threading.Lock()

    class Handler(BaseHTTPRequestHandler):
        timeout = 3

        def log_message(self, *args) -> None:
            # Sem registrar cabeçalhos, URLs ou dados de outras conexões locais.
            return

        def do_GET(self) -> None:
            if self.headers.get("Host") != host or self.path not in paths:
                self.send_error(404)
                return
            with lock:
                hits[self.path] += 1
            # O contador vive só no documento. A volta precisa executar JS de novo.
            body = f"""<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,">
                <h1>Página local {paths[self.path]}</h1>
                <script>
                let visits = 0;
                function update() {{
                  if (!document.hidden) ++visits;
                  document.title = 'VH-{paths[self.path]}-' + visits;
                }}
                document.addEventListener('visibilitychange', update);
                update();
                </script>""".encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Security-Policy",
                             "default-src 'none'; script-src 'unsafe-inline'; img-src data:")
            self.end_headers()
            self.wfile.write(body)

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        host = f"127.0.0.1:{server.server_port}"
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield [f"http://{host}{path}" for path in paths]
        finally:
            server.shutdown()
            thread.join(timeout=3)
        with lock:
            if hits != Counter(paths.keys()):
                raise RuntimeError("Documento local ausente ou carregado mais de uma vez.")


def visits(tab: dict) -> int:
    prefix = f"VH-{tab['index']}-"
    title = tab["title"]
    if not title.startswith(prefix) or not title[len(prefix):].isdigit():
        return -1
    return int(title[len(prefix):])


def loaded(state: dict, count: int, active: int, mode: str) -> list[int]:
    check(state, count, active, mode)
    sleeping = []
    for i, tab in enumerate(state["tabs"]):
        if (tab["engine"] != "webview2" or tab["loading"] or visits(tab) < 1
                or tab["audio"] or tab["protected"] != (i == 0)):
            raise RuntimeError(f"Documento ou proteção inesperada na aba de índice {i}.")
        if i in (0, active) and tab["state"] != "awake":
            raise RuntimeError(f"A aba protegida ou selecionada {i} deixou de estar ativa.")
        if tab["state"] == "sleeping":
            sleeping.append(i)
    return sleeping


def visible(s: Session, index: int, previous: int) -> dict:
    end = time.monotonic() + 12
    while time.monotonic() < end:
        state = s.tool("status")
        tab = state["tabs"][index]
        if tab["selected"] and not tab["loading"] and visits(tab) > previous:
            return state
        time.sleep(0.08)
    raise TimeoutError(f"A aba de índice {index} não confirmou a exibição do documento.")


def complete(s: Session, urls: list[str], interval: float, profile: str,
             compact: bool, batches: bool) -> dict:
    count = len(urls)
    factory = profile == "factory"
    mode = factory_mode(s.version) if factory else profile
    initial = remaining = check_memory(0)
    if compact and not s.tool("display", compact=True)["secondary"]:
        raise RuntimeError("A janela compacta precisa de um monitor secundário.")
    checkpoints = []

    def rest_batch(opened: int, active: int, stage: str) -> None:
        nonlocal remaining
        # Aguarde também a redução de memória que ocorre depois de TrySuspend.
        # O limite de segurança continua valendo durante as pausas.
        for _ in range(35):
            remaining = min(remaining, check_memory(opened))
            time.sleep(1)
        asleep = loaded(s.tool("status"), opened, active, mode)
        point = {"etapa": stage, "abas": opened, "suspensas": len(asleep), **resources(s, True)}
        checkpoints.append(point)
        print(f"Lote {len(checkpoints)} em {stage}, {opened} abas, {len(asleep)} suspensas, "
              f"{point['ram_privada_mib']} MiB de RAM privada.", file=sys.stderr, flush=True)

    if not factory:
        s.tool("tab", action=mode)
    for i, url in enumerate(urls):
        remaining = min(remaining, check_memory(i))
        s.tool("open", url=url)
        state = visible(s, i, 0)
        if i == 0:
            state = s.tool("tab", action="protect")
        loaded(state, i + 1, i, mode)
        time.sleep(max(0.2, interval))
        if batches and (i + 1) % 32 == 0 and i + 1 < count:
            rest_batch(i + 1, i, "abertura")
    remaining = min(remaining, check_memory(count))
    full = resources(s, True)
    already_asleep = loaded(s.tool("status"), count, count - 1, mode)
    if count == 128:
        reject(s, "tab", "Limite de 128 abas atingido.", action="new")
        loaded(s.tool("status"), count, count - 1, mode)
    reject(s, "tab", "Aba não elegível", action="suspend", index=0)
    reject(s, "tab", "Aba não elegível", action="suspend", index=count - 1)
    # Sem mudar o modo de fábrica, confira também a suspensão da favorita.
    automatic = factory and mode == "economy"
    state = s.tool("status") if automatic else s.tool("tab", action="economy")
    deadline = time.monotonic() + (25 if automatic else 15)
    required = count - (2 if automatic else 3)
    while True:
        remaining = min(remaining, check_memory(count))
        sleeping = loaded(state, count, count - 1, "economy")
        if len(sleeping) >= required and not any(t["state"] == "pending" for t in state["tabs"]):
            break
        if time.monotonic() >= deadline:
            raise TimeoutError(f"Só {len(sleeping)} suspensões confirmadas em {count} abas.")
        time.sleep(0.2)
        state = s.tool("status")
    rest = resources(s, True)
    after_rest = {}
    if count > 24:
        for _ in range(15):
            time.sleep(2)
            remaining = min(remaining, check_memory(count))
        stable = loaded(s.tool("status"), count, count - 1, "economy")
        if not set(sleeping).issubset(stable):
            raise RuntimeError("Uma aba acordou durante o repouso sem ser selecionada.")
        after_rest = {"apos_30s": resources(s, True), "suspensas_30s": len(stable)}
    state = s.tool("status") if automatic else s.tool("tab", action=mode)
    target = sleeping[0]
    previous = visits(state["tabs"][target])
    start = time.perf_counter()
    loaded(s.tool("tab", action="select", index=target), count, target, mode)
    state = visible(s, target, previous)
    resumed = round((time.perf_counter() - start) * 1000, 2)
    loaded(state, count, target, mode)
    times = []
    sequence = [*range(count - 1, -1, -1), *range(1, count), 0]
    for step, i in enumerate(sequence, start=1):
        remaining = min(remaining, check_memory(count))
        previous = visits(state["tabs"][i])
        start = time.perf_counter()
        state = s.tool("tab", action="select", index=i)
        times.append((time.perf_counter() - start) * 1000)
        loaded(state, count, i, mode)
        if visits(state["tabs"][i]) <= previous:
            state = visible(s, i, previous)
            loaded(state, count, i, mode)
        time.sleep(interval)
        if batches and step % 32 == 0 and step < len(sequence):
            rest_batch(count, i, "trocas")
    loaded(s.tool("tab", action="adaptive"), count, 0, "adaptive")
    return {"versao": s.version, "cenario": "webview2_local", "abas": count,
            "compacto": compact, "lotes": checkpoints,
            "abertura_e_trocas": mode, "suspensas_ao_abrir": len(already_asleep),
            "disponibilidade_inicial_mib": initial, "menor_disponibilidade_mib": remaining,
            "carregadas": full, "apos_suspender": rest, "suspensas": len(sleeping),
            "retorno_ate_titulo_js_ms": resumed, "selecionar_mcp": latency(times), **after_rest}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog=(
        "Por padrão usa 128 abas iniciais ou em espera, sem navegar. O cenário opcional "
        "só abre URLs em 127.0.0.1. O tráfego interno do WebView2 e a atualização de "
        "filtros não são bloqueados. As latências MCP incluem o protocolo e não medem pintura."
    ))
    parser.add_argument("--executavel", type=Path, default=LOCAL / "VectraHorizonDev.exe")
    parser.add_argument("--ocioso", action="store_true",
                        help="Mede CPU do MCP oculto antes e depois da primeira consulta à interface.")
    parser.add_argument("--completas", type=int, nargs="?", const=12, choices=range(6, 129),
                        metavar="N", help="6 a 128 páginas locais (padrão 12). Acima de 24 inclui "
                        "30 s de repouso. O teste exige 3 GiB de memória disponível.")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--adaptativo", dest="profile", action="store_const", const="adaptive",
                       default="fast", help="Abre e alterna em Adaptativo em vez de Desempenho.")
    modes.add_argument("--fabrica", dest="profile", action="store_const", const="factory",
                       help="Testa a suspensão automática no modo inicial da versão 0.4.1.")
    parser.add_argument("--compacto", action="store_true",
                        help="Usa uma janela menor no monitor secundário em --completas.")
    parser.add_argument("--em-lotes", action="store_true",
                        help="Em --completas, faz pausas de 35 s entre grupos de 32 aberturas "
                        "ou trocas para medir o consumo após a estabilização.")
    parser.add_argument("--intervalo-ms", type=int, default=40, choices=range(20, 251),
                        metavar="MS", help="Pausa entre comandos rápidos, de 20 a 250 ms (padrão 40).")
    args = parser.parse_args()
    if (args.profile != "fast" or args.compacto or args.em_lotes) and args.completas is None:
        parser.error("--fabrica, --adaptativo, --compacto e --em-lotes exigem --completas.")
    interval = args.intervalo_ms / 1000
    if args.ocioso:
        if args.completas is not None:
            parser.error("--ocioso não aceita --completas.")
        with session(args.executavel, display=False) as s:
            result = idle_mcp(s)
    elif args.completas is None:
        with session(args.executavel) as s:
            result = limit(s, interval)
    else:
        with pages(args.completas) as urls, session(args.executavel) as s:
            result = complete(s, urls, interval, args.profile, args.compacto, args.em_lotes)
    print(json.dumps(result, ensure_ascii=False), flush=True)


if __name__ == "__main__":
    main()
