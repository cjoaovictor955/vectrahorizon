(() => {
    if (location.href !== "https://check.torproject.org/api/ip" || !document.body) return;
    const raw = document.querySelector("pre");
    let verified = false;
    try { verified = JSON.parse(raw.textContent).IsTor === true; } catch {}
    const heading = document.createElement("h1");
    heading.id = "vectra-tor";
    heading.textContent = verified ? "Saída Tor confirmada" : "Saída Tor não confirmada";
    heading.style.color = verified ? "#75e4d1" : "#ffc88a";
    const note = document.createElement("p");
    note.textContent = verified ? "O Projeto Tor confirmou apenas a saída desta aba de verificação. Entrar em contas ainda pode identificar você."
        : "O Projeto Tor não confirmou a saída desta aba. Feche a aba e tente novamente.";
    document.body.style.cssText = "margin:12vh auto;padding:24px;max-width:620px;background:#10192b;color:#e4f0fe;font:17px/1.55 'Segoe UI',sans-serif";
    document.body.replaceChildren(heading, note);
    if (raw) {
        const details = document.createElement("details");
        const summary = document.createElement("summary");
        summary.textContent = "Ver resposta do Projeto Tor";
        details.append(summary, raw);
        document.body.append(details);
    }
})();
