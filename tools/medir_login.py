"""Mede uma confirmação sintética entre abas, sem contas, no segundo monitor.

py -3 -B tools/medir_login.py --anterior CAMINHO --executavel CAMINHO --rodadas 3

Cada linha JSON representa uma sessão descartável. Aos 5 s, o MCP observa as
abas antes de permitir o envio. A seleção volta 3 s depois da confirmação.
O relógio JS mede a entrega e um temporizador de 50 ms no documento de login.
O tempo da retomada inclui MCP, dois callbacks de quadro e a notificação HTTP.
O índice 2 identifica a aba de login nas três listas de estados.
"""

import argparse
import ctypes as c
import json
import math
import queue
import secrets
import threading
import time
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import quote

from comparar import Trial, secondary, user
from medir import LOCAL, session
from testar_limite import check_memory

COMMON = """
const prefix = 'PREFIX';
const now = () => performance.timeOrigin + performance.now();
const frames = fn => requestAnimationFrame(() => requestAnimationFrame(fn));
function mark(event, delay = 0, extra = {}) {
    return fetch(prefix + '/' + event, {
        method:'POST', credentials:'omit', headers:{'X-Delay':String(delay), ...extra}
    });
}
"""

WAIT = """
const channel = new BroadcastChannel(prefix);
const draft = document.querySelector('input');
draft.value = 'Ensaio';
let hidden = false, shown = false, result = null, finishing = false;
function finish() {
    if (!shown || !result || finishing) return;
    finishing = true;
    frames(async () => {
        if (document.hidden || draft.value !== 'Ensaio') return mark('erro');
        if ((await mark('retomada', result.delivery, result.headers)).ok)
            location.replace(prefix + '/voltar');
    });
}
channel.onmessage = ({data}) => {
    const received = now(), background = document.hidden;
    channel.close();
    // Só comunicar as medições ao voltar. A entrega da mensagem e a execução
    // da próxima tarefa podem ter políticas diferentes no mesmo documento.
    setTimeout(() => {
        result = {delivery:received - data, headers:{
            'X-Task':String(now() - received),
            'X-Hidden':Number(background) + '' + Number(document.hidden)
        }};
        finish();
    }, 50);
};
document.addEventListener('visibilitychange', () => {
    if (document.hidden) hidden = true;
    else if (hidden) { shown = true; finish(); }
});
frames(() => mark(document.hidden ? 'erro' : 'pronta'));
"""

CONFIRM = """
const channel = new BroadcastChannel(prefix);
frames(async () => {
    if (document.hidden) return mark('erro');
    if (!(await mark('aberta')).ok || document.hidden) return mark('erro');
    channel.postMessage(now());
    channel.close();
    mark('enviada');
});
"""


@contextmanager
def pages(oauth: bool):
    prefix = '/' + secrets.token_hex(12)
    release = threading.Event()
    events: queue.Queue[tuple[str, float, float, dict]] = queue.Queue(maxsize=16)

    class Handler(BaseHTTPRequestHandler):
        timeout = 4

        def log_message(self, *args: object) -> None:
            pass

        def do_GET(self) -> None:
            if self.headers.get("Host") != host:
                return self.send_error(404)
            if self.path in redirects:
                self.send_response(302)
                self.send_header("Location", redirects[self.path])
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                return
            if self.path not in documents:
                return self.send_error(404)
            title, script = documents[self.path]
            body = (f'<!doctype html><meta charset="utf-8"><title>{title}</title>'
                    f'<link rel="icon" href="data:,"><h1>{title}</h1><input aria-label="Ensaio">'
                    f'<script>{COMMON.replace("PREFIX", prefix)}{script}</script>').encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Security-Policy", "default-src 'none'; script-src 'unsafe-inline'; "
                             "connect-src 'self'; img-src data:; frame-ancestors 'none'")
            self.end_headers()
            self.wfile.write(body)

        def do_POST(self) -> None:
            when = time.monotonic()
            path, _, event = self.path.rpartition("/")
            if (self.headers.get("Host") != host or self.headers.get("Origin") != origin
                    or path != prefix or event not in {"pronta", "aberta", "enviada", "retomada", "fim", "erro"}):
                return self.send_error(404)
            def duration(header: str) -> float:
                value = self.headers.get(header, "")
                delay = float(value) if len(value) <= 24 else math.nan
                if not 0 <= delay <= 30000:
                    raise ValueError
                return delay

            details = {}
            try:
                delay = duration("X-Delay")
                if event == "retomada":
                    task = duration("X-Task")
                    hidden = self.headers.get("X-Hidden")
                    if hidden not in {"00", "10", "11"}:
                        return self.send_error(400)
                    details = {
                        "entrega_oculta": hidden[0] == "1", "tarefa_oculta": hidden[1] == "1",
                        "tarefa_js_ms": round(task, 2), "envio_ate_tarefa_js_ms": round(delay + task, 2),
                    }
            except ValueError:
                return self.send_error(400)
            events.put_nowait((event, when, delay, details))
            # A resposta libera a confirmação apenas depois da leitura de estado.
            if event == "aberta" and not release.wait(12):
                return self.send_error(504)
            self.send_response(204)
            self.end_headers()

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        host = f"127.0.0.1:{server.server_port}"
        origin = "http://" + host
        authorize = "/authorize"
        callback = "/callback"
        if oauth:
            authorize += ("?client_id=app&response_type=code&state=sample&redirect_uri="
                          + quote(origin + callback, safe=""))
            callback += "?code=example&state=sample"
        redirects = {prefix + "/inicio": authorize, authorize: prefix + "/espera", prefix + "/voltar": callback}
        documents = {
            prefix + "/a": ("Resumo A", ""), prefix + "/b": ("Resumo B", ""),
            prefix + "/espera": ("Aguardando", WAIT),
            prefix + "/confirmar": ("Confirmar", CONFIRM),
            callback: ("Concluído", "frames(() => mark(document.hidden ? 'erro' : 'fim', performance.now()));"),
        }
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield origin + prefix, events, release
        finally:
            release.set()
            server.shutdown()
            thread.join(timeout=4)


def marker(events: queue.Queue, expected: str, start: float) -> tuple[float, float, dict]:
    try:
        event, when, delay, details = events.get(timeout=15)
    except queue.Empty:
        raise TimeoutError(f"Marcador ausente na etapa {expected}.") from None
    if event != expected or when < start:
        raise RuntimeError(f"Documento ou sequência incorreta na etapa {expected}.")
    return when, round(delay, 2), details


def waiting_states(trial: Trial) -> list[str]:
    trial.check_window()
    tabs = trial.states()
    if ([t["title"] for t in tabs] != ["Resumo A", "Resumo B", "Aguardando", "Confirmar"]
            or tabs[3]["state"] != "awake" or tabs[2]["state"] not in {"awake", "sleeping"}
            or any(t["engine"] != "webview2" or t["loading"] or t["errorPage"] or t["protected"]
                   or t["selected"] != (i == 3) or t["webVisible"] != (i == 3) for i, t in enumerate(tabs))):
        raise RuntimeError("Estado inesperado durante a espera da confirmação.")
    return [t["state"] for t in tabs]


def measure(exe: Path, oauth: bool) -> dict:
    with pages(oauth) as (base, events, release), session(exe) as client:
        # Três visitas breves antes da confirmação exercitam a suspensão rápida.
        trial = Trial("vectra", client, ((base + "/a", "Resumo A"), (base + "/b", "Resumo B")), None)
        for i in range(2):
            trial.open(i, settle=0.05)
        check_memory(2)
        start = time.monotonic()
        client.tool("open", url=base + "/inicio", full=True)
        ready, _, _ = marker(events, "pronta", start)
        tabs = client.wait()["tabs"]
        if len(tabs) != 3 or not tabs[2]["selected"] or tabs[2]["title"] != "Aguardando":
            raise RuntimeError("A aba de espera não completou os redirecionamentos.")
        check_memory(3)
        client.tool("open", url=base + "/confirmar", full=True)
        opened, _, _ = marker(events, "aberta", ready)
        if opened - start > 2 or trial.memory_wait:
            raise RuntimeError("Visitas demoradas demais para comparar a sequência rápida.")
        trial.check_window()
        time.sleep(max(0, opened + 5 - time.monotonic()))
        before = waiting_states(trial)
        trigger = time.monotonic()
        release.set()
        sent, _, _ = marker(events, "enviada", trigger)
        after = waiting_states(trial)
        if sent - opened > 5.3 or time.monotonic() - trigger > 0.3:
            raise RuntimeError("A confirmação saiu fora do intervalo de teste.")
        time.sleep(max(0, sent + 3 - time.monotonic()))
        states = waiting_states(trial)
        select = time.monotonic()
        if select - sent > 3.3:
            raise RuntimeError("Atraso excessivo na seleção de retorno.")
        client.tool("tab", action="select", index=2)
        resumed, delivery, details = marker(events, "retomada", select)
        end, callback, _ = marker(events, "fim", resumed)
        status = client.wait()
        trial.check_window()
        final = status["tabs"]
        if (status["lists"] != 24 or len(final) != 4 or not final[2]["selected"]
                or final[2]["title"] != "Concluído" or final[2]["state"] != "awake"
                or final[2]["errorPage"] or not events.empty()):
            raise RuntimeError("O retorno à aplicação local não foi confirmado.")
        return {
            "versao": client.version, "cenario": "oauth" if oauth else "controle", "foco": False,
            "estados_pre_envio": before, "estados_pos_envio": after, "estados_antes": states,
            "ida_ms": round((ready - start) * 1000, 2),
            "espera_ms": round((select - opened) * 1000, 2),
            "envio_ms": round((sent - opened) * 1000, 2),
            "entrega_js_ms": delivery, **details, "retomada_ms": round((resumed - select) * 1000, 2),
            "callback_js_ms": callback, "retorno_total_ms": round((end - select) * 1000, 2),
        }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--executavel", type=Path, default=LOCAL / "VectraHorizonDev.exe")
    parser.add_argument("--anterior", type=Path)
    parser.add_argument("--rodadas", type=int, choices=range(1, 7), default=1)
    args = parser.parse_args()
    builds = [("atual", args.executavel.resolve(strict=True))]
    if args.anterior:
        if args.anterior.samefile(args.executavel):
            parser.error("Use duas compilações distintas.")
        builds.insert(0, ("anterior", args.anterior.resolve(strict=True)))
    if not user.SetProcessDpiAwarenessContext(c.c_void_p(-4)):
        raise c.WinError(c.get_last_error())
    secondary()
    for run in range(args.rodadas):
        for oauth in ((True, False) if run % 2 == 0 else (False, True)):
            for label, exe in builds if run % 2 == 0 else reversed(builds):
                result = measure(exe, oauth)
                print(json.dumps({"rodada": run + 1, "binario": label, **result}), flush=True)


if __name__ == "__main__":
    main()
