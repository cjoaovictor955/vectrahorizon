(() => {
    if (location.href !== "https://www.cloudflare.com/cdn-cgi/trace" ||
        document.contentType !== "text/plain" || document.getElementById("vectra-status")) return;
    const raw = document.querySelector("pre");
    if (!raw) return;
    const ok = /^warp=(on|plus)\s*$/m.test(raw.textContent);
    const heading = document.createElement("h1");
    heading.id = "vectra-status";
    heading.textContent = ok ? "VectraVPN conectada" : "Conexão não confirmada";
    heading.style.color = ok ? "#75e4d1" : "#ffc88a";
    const message = document.createElement("p");
    message.textContent = ok ? "Esta aba chegou à Cloudflare pelo WARP. Você pode fechar esta verificação."
        : "Confira o WARP e tente conectar novamente pelo menu da VectraVPN.";
    const details = document.createElement("details");
    const summary = document.createElement("summary");
    summary.textContent = "Ver detalhes da conexão";
    summary.style.cursor = "pointer";
    details.append(summary, raw);
    document.body.style.cssText = "margin:12vh auto;padding:24px;max-width:620px;background:#10192b;color:#e4f0fe;font:17px/1.55 'Segoe UI',sans-serif";
    document.body.replaceChildren(heading, message, details);
})();
