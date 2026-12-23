(origin, request) => {
    "use strict";
    const current = new URL(location.href);
    if (window !== window.top || location.origin !== origin || current.username || current.password ||
        !/^https?:$/.test(location.protocol) || !document.body ||
        document.readyState === "loading" || document.hidden) {
        return {error: "origin"};
    }

    // References belong only to the last snapshot of this document. No selectors,
    // attributes on application nodes, input values or cross-frame access.
    const key = Symbol.for("vectra-horizon.dev.snapshot");
    const visible = el => el && !el.closest('[hidden],[inert],[aria-hidden="true"]') &&
        el.checkVisibility({checkOpacity: true, checkVisibilityCSS: true}) &&
        el.getClientRects().length > 0;
    const short = s => (s || "").slice(0, 160).replace(/\s+/g, " ").trim();
    function local(url) {
        if (!URL.canParse(url, document.baseURI)) return false;
        const target = new URL(url, document.baseURI);
        return /^https?:$/.test(target.protocol) && target.origin === origin &&
            !target.username && !target.password;
    }

    function describe(el) {
        if (!(el instanceof HTMLElement) || !visible(el)) return null;
        const tag = el.localName;
        const field = tag === "input" || tag === "textarea";
        const type = field || tag === "button" ? el.type : "";
        const textbox = field && /^(text|search|email|tel|url|textarea)$/.test(type);
        if (field && !textbox && !/^(checkbox|radio|button|submit|reset)$/.test(type)) return null;
        if (field && /password|one-time-code|cc-/i.test(el.autocomplete)) return null;
        const label = el.labels?.[0];
        const name = short(el.getAttribute("aria-label") ||
            (visible(label) && label.innerText) ||
            (field ? el.placeholder : el.innerText) || el.title);
        const role = short(el.getAttribute("role")) ||
            (textbox ? "textbox" : tag === "a" ? "link" : /^h[1-6]$/.test(tag) ? "heading" :
                ["checkbox", "radio"].includes(type) ? type : "button");
        const result = {role, name, type, actions: []};
        if (type === "checkbox" || type === "radio") result.checked = el.checked;
        if (/^h[1-6]$/.test(tag) || el.matches(':disabled,[aria-disabled="true"]')) return result;
        if (textbox) {
            if (!el.readOnly) result.actions.push("fill");
        } else if (tag === "a" ? !el.hasAttribute("download") && local(el.href) :
            type !== "submit" || !el.form || local(el.hasAttribute("formaction") ? el.formAction : el.form.action)) {
            result.actions.push("click");
        }
        return result;
    }

    if (request.action === "snapshot") {
        const refs = new Map();
        const id = crypto.randomUUID();
        const elements = [];
        const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT);
        const selector = 'a[href],button,input,textarea,h1,h2,h3,h4,h5,h6,div[role="button"],span[role="button"]';
        let text = "", visited = 0, truncated = false;
        while (walker.nextNode()) {
            if (++visited > 5000 || elements.length >= 80) {
                truncated = true;
                break;
            }
            const node = walker.currentNode;
            if (node.nodeType === Node.TEXT_NODE) {
                const parent = node.parentElement;
                if (text.length < 4096 && !parent.closest("textarea,select,[contenteditable]") && visible(parent)) {
                    const chunk = node.data.trim();
                    if (chunk) text += chunk.slice(0, 4096) + "\n";
                }
            } else if (node.matches(selector)) {
                const info = describe(node);
                if (!info) continue;
                if (info.actions.length) {
                    const ref = id + "-" + elements.length;
                    refs.set(ref, {node, signature: JSON.stringify(info), href: node.href});
                    info.ref = ref;
                }
                elements.push(info);
            }
        }
        document[key] = {refs, url: location.href};
        return {ok: true, text: text.slice(0, 4096), elements, truncated: truncated || text.length >= 4096};
    }

    const snapshot = document[key];
    const entry = snapshot?.refs.get(request.ref);
    if (!entry || location.href !== snapshot.url || !document.contains(entry.node)) return {error: "stale"};
    const el = entry.node;
    const info = describe(el);
    if (!info || JSON.stringify(info) !== entry.signature || el.href !== entry.href) return {error: "stale"};
    if (!info.actions.includes(request.action)) return {error: "blocked"};
    delete document[key];
    if (request.action === "click") {
        el.click();
    } else {
        // The native setter also works with frameworks that wrap the instance property.
        const proto = el instanceof HTMLInputElement ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype;
        Object.getOwnPropertyDescriptor(proto, "value").set.call(el, request.text);
        el.dispatchEvent(new Event("input", {bubbles: true}));
        el.dispatchEvent(new Event("change", {bubbles: true}));
    }
    return {ok: true};
}
