"""Quatro abas locais e três retomadas em ordem alternada. Saída JSONL por sessão."""
import argparse
import ctypes as c
import json
import time
from pathlib import Path

from comparar import Trial, fixture, secondary, user
from medir import sample, session
from testar_limite import check_memory


def measure(exe: Path) -> dict:
    check_memory(0)
    with fixture() as (pages, events), session(exe) as client:
        trial = Trial("vectra", client, pages, events)
        for index in range(4):
            trial.open(index, settle=0.2)
        if trial.memory_wait:
            raise RuntimeError("Pausa por pressão de memória durante a abertura.")
        # Só comparar retornos de documentos que realmente dormiram.
        end = time.monotonic() + 12
        while time.monotonic() < end:
            tabs = trial.states()
            if len(tabs) == 4 and all(t["state"] == "sleeping" for t in tabs[:3]):
                break
            time.sleep(0.25)
        else:
            raise RuntimeError("Suspensão não confirmada a tempo.")
        resident, commit, _, _, _ = sample(client.process, client.started)
        resumes = []
        for index in (2, 1, 0):
            tab = trial.states()[index]
            if tab["state"] != "sleeping" or tab["parked"]:
                raise RuntimeError("A aba a retomar mudou de estado.")
            resumes.append(trial.select(index))
            time.sleep(0.2)
        if trial.verify(4)["liberadas"] or not events.empty():
            raise RuntimeError("Recarregamento ou navegação inesperada.")
        return dict(versao=client.version, primeira_ms=trial.opened[0],
                    abertura_ms=trial.opened[1:], retomada_ms=resumes,
                    privada_mib=resident, comprometida_mib=commit)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("anterior", type=Path)
    parser.add_argument("atual", type=Path)
    parser.add_argument("--pares", type=int, default=4, choices=range(1, 7))
    args = parser.parse_args()
    if args.anterior.samefile(args.atual):
        parser.error("Use duas compilações distintas.")
    if not user.SetProcessDpiAwarenessContext(c.c_void_p(-4)):
        raise c.WinError(c.get_last_error())
    secondary()
    binaries = [("anterior", args.anterior), ("atual", args.atual)]
    for n in range(args.pares):
        for kind, binary in binaries if n % 2 == 0 else reversed(binaries):
            row = measure(binary)
            print(json.dumps(dict(rodada=n + 1, binario=kind, **row)), flush=True)
