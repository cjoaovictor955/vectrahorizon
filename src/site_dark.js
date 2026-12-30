(enabled => {
  if (window !== window.top || typeof enabled !== "boolean" ||
      (location.protocol !== "https:" && location.protocol !== "http:") ||
      !["text/html", "application/xhtml+xml"].includes(document.contentType)) return;

  const key = Symbol.for("VectraHorizon.siteDark");
  const current = window[key];
  if (!enabled) {
    if (!current) return;
    if (current.apply) document.removeEventListener("DOMContentLoaded", current.apply);
    if (current.sheet) {
      document.adoptedStyleSheets = document.adoptedStyleSheets.filter(sheet => sheet !== current.sheet);
    }
    delete window[key];
    return;
  }
  if (current) return;

  // Sample the page canvas once, before adding our own colors. A transparent
  // body lets the root show through. Modern palettes often use OKLCH.
  function darkPage() {
    const root = getComputedStyle(document.documentElement);
    const scheme = root.colorScheme.split(/\s+/);
    let shade = scheme.includes("dark") && (!scheme.includes("light") ||
      matchMedia("(prefers-color-scheme: dark)").matches) ? 0 : 255;
    for (const style of [root, getComputedStyle(document.body)]) {
      const color = style.backgroundColor;
      const values = color.match(/[\d.]+/g)?.map(Number);
      if (!values) continue;
      const [r, g, b, alpha = 1] = values;
      if (color.startsWith("rgb")) {
        shade += alpha * (0.213 * r + 0.715 * g + 0.072 * b - shade);
      } else if (color.startsWith("okl")) {
        shade += alpha * (255 * r - shade);
      }
    }
    return shade < 110;
  }

  function apply() {
    if (window[key] !== state || state.sheet) return;
    delete state.apply;
    if (!document.body || darkPage()) return;
    // Recolor surfaces instead of filtering the composited page. Leave
    // images, video, canvas, background images and the system palette alone.
    const sheet = new CSSStyleSheet();
    sheet.replaceSync(`
      @media screen and (forced-colors: none) {
        @layer {
          :root, body {
            color-scheme: dark !important;
            background-color: var(--vh-canvas, #15181e) !important;
            color: #e9edf4 !important;
          }
          :where(main, article, section, div, span, p, blockquote, figure, figcaption,
                 h1, h2, h3, h4, h5, h6, small, strong, b, em, i, label, legend, fieldset,
                 ul, ol, li, dl, dt, dd, details, summary, form, table, tr, td, tbody, a) {
            background-color: transparent !important;
            color: inherit !important;
            border-color: #596473 !important;
          }
          :where(header, footer, nav, aside, dialog, [popover], [role="dialog"],
                 [role="alertdialog"], [role="menu"], [role="listbox"], [role="tooltip"],
                 th, thead, tfoot, pre, code, kbd, input, textarea, select, option) {
            background-color: var(--vh-paper, #222832) !important;
            color: #e9edf4 !important;
            border-color: #78869b !important;
          }
          :where(a:any-link) { color: var(--vh-accent, #91c9ff) !important; }
          :where(a:visited) { color: #d4b5ff !important; }
          :where(button, [role="button"], input:is([type="button"], [type="submit"], [type="reset"])) {
            background-color: var(--vh-accent, #30435c) !important;
            color: var(--vh-on-accent, #f5f8ff) !important;
            border-color: #91abcd !important;
          }
          :where(main,article) > :where(table:has(> thead), form > fieldset) {
            background-color: var(--vh-paper, transparent) !important;
            border-color: var(--vh-line, #596473) !important;
          }
          :where(thead, thead th) { background-color: var(--vh-tint, #222832) !important; }
          :where(mark, [aria-selected="true"], [aria-pressed="true"]), ::selection {
            background-color: #315883 !important;
            color: #fff !important;
          }
          :disabled, ::placeholder { color: #aebccf !important; }
        }
      }`);
    document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
    state.sheet = sheet;
  }

  const state = {};
  Object.defineProperty(window, key, {value: state, configurable: true});
  if (document.readyState === "loading") {
    state.apply = apply;
    document.addEventListener("DOMContentLoaded", apply, {once: true});
  } else {
    apply();
  }
})
