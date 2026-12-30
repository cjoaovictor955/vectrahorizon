// Exercise the injected expression with the stylesheet boundary only.
// Layout, focus and cascade require a browser.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");
const script = new vm.Script(fs.readFileSync(path.join(__dirname, "../src/site_modern.js"), "utf8"));

function fixture({ style, frame = false, protocol = "https:", contentType = "text/html" } = {}) {
  class CSSStyleSheet {
    replaceSync(css) { this.css = css; }
  }
  const window = {};
  window.top = frame ? {} : window;
  const document = { contentType, adoptedStyleSheets: [], getElementById: () => null };
  const reads = { styles: 0, queries: 0 };
  const context = vm.createContext({
    window, document, location: { protocol }, CSSStyleSheet,
    getComputedStyle(element) { reads.styles++; return element.computedStyle ?? style; },
  });
  return { document, reads, toggle: (enabled, auto) => script.runInContext(context)(enabled, auto) };
}

test("Ativa antes do head e preserva as folhas de outros modos e do site ao desligar", () => {
  const { document, toggle } = fixture();
  const before = {}, after = {};
  document.adoptedStyleSheets.push(before);
  toggle(true);
  const applied = document.adoptedStyleSheets;
  assert.equal(applied.length, 2);
  assert.equal(applied[0], before);
  assert.match(applied[1].css, /font-family:\s*system-ui/);
  assert.doesNotMatch(applied[1].css, /!important|url\(|@import|color-scheme|background/i);
  toggle(true);
  assert.equal(document.adoptedStyleSheets, applied);
  document.adoptedStyleSheets.unshift(after);
  toggle(false);
  const restored = document.adoptedStyleSheets;
  assert.equal(restored.length, 2);
  assert.equal(restored[0], after);
  assert.equal(restored[1], before);
  toggle(false);
  assert.equal(document.adoptedStyleSheets, restored);
});

test("Leitura troca a folha sem analisar o conteúdo e preserva os demais estilos", () => {
  const { document, toggle, reads } = legacy(["h1", "hr", "p"]);
  const site = {}, dark = {};
  document.adoptedStyleSheets.push(site);
  toggle(true, "reading");
  const reading = document.adoptedStyleSheets[1];
  assert.deepEqual(reads, { styles: 0, queries: 0 });
  assert.match(reading.css, /line-height:\s*1\.8/);
  assert.match(reading.css, /overflow-wrap:\s*anywhere/);
  assert.match(reading.css, /contenteditable/);
  assert.doesNotMatch(reading.css, /background|color:|@import|url\(/);
  document.adoptedStyleSheets.push(dark);
  toggle(true, "reading");
  assert.deepEqual(Array.from(document.adoptedStyleSheets), [site, reading, dark]);
  toggle(true, true);
  assert.equal(document.adoptedStyleSheets.length, 3);
  assert.match(document.adoptedStyleSheets[2].css, /--vh-paper/);
  toggle(true, "reading");
  assert.equal(document.adoptedStyleSheets.length, 3);
  assert.equal(document.adoptedStyleSheets[2].css, reading.css);
  toggle(false);
  assert.deepEqual(Array.from(document.adoptedStyleSheets), [site, dark]);
});

test("O visual editorial se limita a documentos simples e respeita alto contraste", () => {
  const article = { querySelector: query => query.endsWith("h1") ? {} : null };
  const body = {
    childElementCount: 3, matches: () => false,
    querySelector: query => query.includes("main,article):not") ? article : null,
  };
  for (const [display, colorScheme, rich] of [
    ["block", "normal", true], ["grid", "normal", false], ["block", "dark", false]
  ]) {
    const { document, toggle } = fixture({ style: { display, colorScheme, position: "static" } });
    Object.assign(document, { body, documentElement: { matches: () => false } });
    toggle(true);
    const css = document.adoptedStyleSheets[0].css;
    assert.equal(css.includes("--vh-accent"), rich);
    if (rich) assert.match(css, /forced-colors: none/);
    assert.doesNotMatch(css, /!important|url\(|@import/);
    toggle(false);
    assert.equal(document.adoptedStyleSheets.length, 0);
  }
});

test("Uma nova ativação recupera o estilo se o site substituiu as folhas", () => {
  const { document, toggle } = fixture({ protocol: "http:", contentType: "application/xhtml+xml" });
  toggle(true);
  assert.equal(document.adoptedStyleSheets.length, 1);
  const other = {};
  document.adoptedStyleSheets = [other];
  toggle(true);
  assert.equal(document.adoptedStyleSheets.length, 2);
  toggle(false);
  assert.equal(document.adoptedStyleSheets.length, 1);
  assert.equal(document.adoptedStyleSheets[0], other);
});

test("Ignora subquadros, outros formatos, esquemas internos e comandos inválidos", () => {
  for (const options of [{ frame: true }, { contentType: "image/svg+xml" }, { protocol: "about:" }]) {
    const { document, toggle } = fixture(options);
    toggle(true);
    assert.equal(document.adoptedStyleSheets.length, 0);
  }
  const { document, toggle } = fixture();
  toggle("false");
  assert.equal(document.adoptedStyleSheets.length, 0);
});

function legacy(tags, { nested = "", forms = 0, backgroundColor = "rgb(255, 255, 255)" } = {}) {
  const f = fixture({ style: { display: "block", position: "static", backgroundImage: "none", backgroundColor } });
  const elements = tags.map(localName => ({ localName, matches: () => false }));
  elements.forEach((el, index) => el.nextElementSibling = elements[index + 1]);
  Object.assign(f.document, {
    forms: { length: forms }, styleSheets: [],
    body: {
      firstElementChild: elements[0], childElementCount: elements.length,
      matches: () => false, hasAttribute: () => false,
      querySelector(selector) {
        f.reads.queries++;
        return nested && selector.includes(nested) ? {} : null;
      }
    }
  });
  return f;
}

test("Automático só estiliza documentos reconhecidos e não altera os demais", () => {
  const tags = ["h2", "hr", "p", "a"];
  for (const config of [{}, { nested: "textarea" }, { forms: 1 }, { backgroundColor: "rgb(20, 25, 45)" }]) {
    const { document, toggle } = legacy(tags, config);
    const original = {};
    document.adoptedStyleSheets = [original];
    toggle(true, true);
    const expected = Object.keys(config).length ? 1 : 2;
    assert.equal(document.adoptedStyleSheets.length, expected);
    if (expected === 2) assert.match(document.adoptedStyleSheets[1].css, /--vh-paper/);
    toggle(true, true);
    assert.equal(document.adoptedStyleSheets.length, expected);
    toggle(false);
    assert.deepEqual(Array.from(document.adoptedStyleSheets), [original]);
  }
});

test("Automático respeita o fundo da raiz sob um corpo transparente", () => {
  for (const [backgroundColor, root, expected, backgroundImage = "none"] of [
    ["rgba(0, 0, 0, 0)", "rgb(20, 22, 25)", 0],
    ["rgba(255, 255, 255, 0.05)", "rgb(20, 22, 25)", 0],
    ["rgba(0, 0, 0, 0)", "rgba(0, 0, 0, 0)", 1],
    ["rgba(0, 0, 0, 0)", "rgb(245, 245, 245)", 1],
    ["rgba(0, 0, 0, 0)", "rgb(245, 245, 245)", 0, "linear-gradient(black, navy)"],
    ["rgba(0, 0, 0, 0)", "color(display-p3 0 0 0)", 0],
  ]) {
    const { document, toggle } = legacy(["h2", "hr"], { backgroundColor });
    document.documentElement = { computedStyle: { backgroundColor: root, backgroundImage } };
    toggle(true, true);
    assert.equal(document.adoptedStyleSheets.length, expected, root);
    toggle(false);
    assert.equal(document.adoptedStyleSheets.length, 0);
  }
});

test("Automático distingue fundos OKLCH claros e escuros independentemente do matiz", () => {
  for (const [backgroundColor, expected] of [
    ["oklch(0.95 0.02 140)", 1], ["oklch(0.2 0.02 140)", 0],
  ]) {
    const { document, toggle } = legacy(["h2", "hr"], { backgroundColor });
    toggle(true, true);
    assert.equal(document.adoptedStyleSheets.length, expected, backgroundColor);
  }
});

test("Trocar o manual pelo automático retira o ajuste leve de páginas não reconhecidas", () => {
  const { document, toggle } = legacy(["div", "p"]);
  toggle(true);
  assert.equal(document.adoptedStyleSheets.length, 1);
  toggle(true, true);
  assert.equal(document.adoptedStyleSheets.length, 0);
  toggle(true);
  assert.equal(document.adoptedStyleSheets.length, 1);
  toggle(false);
  assert.equal(document.adoptedStyleSheets.length, 0);
});

function shell() {
  const f = fixture();
  const nodes = new Map();
  f.document.getElementById = id => nodes.get(id) ?? null;
  function add(id, parent = null, localName = "div") {
    const node = {
      id, parent, localName,
      get textContent() { assert.fail("Não deve ler o conteúdo"); },
      contains(child) {
        for (; child; child = child.parent) if (child === this) return true;
        return false;
      },
      matches(selector) { return selector === ".toolbar" && id === "messagetoolbar"; },
    };
    nodes.set(id, node);
    return node;
  }
  f.document.body = add("body");
  f.document.body.computedStyle = { backgroundColor: "rgb(204, 215, 225)" };
  return { ...f, add, nodes };
}

test("Webmail reconhece a estrutura sem ler mensagens ou alterar tamanhos", () => {
  for (const variant of [true, false]) {
    const { document, toggle, reads, add, nodes } = shell();
    const screen = add("mainscreen", document.body);
    add("messagetoolbar", screen);
    add("mailboxlist", add("mailboxcontainer", screen), "ul");
    const list = add("messagelistcontainer", screen);
    add("messagelist", document.body, "table");
    toggle(true, true);
    assert.equal(document.adoptedStyleSheets.length, 0);
    add("messagelist", list, "table");
    add("composebody", screen);
    toggle(true, variant);
    assert.equal(document.adoptedStyleSheets.length, 0);
    nodes.delete("composebody");
    assert.deepEqual(reads, { styles: 0, queries: 0 });
    document.body.computedStyle.backgroundColor = "rgb(16, 18, 26)";
    toggle(true, variant);
    assert.equal(document.adoptedStyleSheets.length, 0);
    document.body.computedStyle.backgroundColor = "rgb(204, 215, 225)";
    const original = {};
    document.adoptedStyleSheets.push(original);
    toggle(true, variant);
    const sheet = document.adoptedStyleSheets[1];
    assert.match(sheet.css, /--vh-panel/);
    assert.match(sheet.css, /\.unread/);
    assert.match(sheet.css, /\.selected/);
    assert.match(sheet.css, /:focus-visible/);
    assert.match(sheet.css, /forced-colors: none/);
    assert.doesNotMatch(sheet.css, /(?:padding|margin|height|width|display|position|background|background-image|font-size|line-height)\s*:|iframe|messagebody|contenteditable|url\(/);
    assert.deepEqual(reads, { styles: 2, queries: 0 });
    toggle(true, variant);
    assert.equal(document.adoptedStyleSheets[1], sheet);
    toggle(false);
    assert.deepEqual(Array.from(document.adoptedStyleSheets), [original]);
  }
});

test("Portal exige navegação, topo, conteúdo e rodapé distintos", () => {
  const { document, toggle, add, reads } = shell();
  for (const id of ["topo", "menu", "conteudo"]) add(id, document.body);
  toggle(true, true);
  assert.equal(document.adoptedStyleSheets.length, 0);
  add("rodape", document.body);
  toggle(true, true);
  const { css } = document.adoptedStyleSheets[0];
  assert.match(css, /#conteudo/);
  assert.match(css, /:focus-visible/);
  assert.doesNotMatch(css, /url\(|@import|line-height:|padding:|margin:|display:/);
  assert.deepEqual(reads, { styles: 0, queries: 0 });
  toggle(false);
  assert.equal(document.adoptedStyleSheets.length, 0);
});

test("O reconhecimento inicial limita a análise de irmãos em páginas extensas", () => {
  const { document, toggle } = legacy([...Array(96).fill("div"), "h2", "hr"]);
  toggle(true, true);
  assert.equal(document.adoptedStyleSheets.length, 0);
});

test("Texto longo verifica descendentes uma vez e descarta formulários antes da consulta", () => {
  const tags = ["h1", ...Array(1000).fill("p")];
  for (const forms of [0, 1]) {
    const { document, reads, toggle } = legacy(tags, { forms });
    toggle(true, true);
    assert.equal(document.adoptedStyleSheets.length, forms ? 0 : 1);
    assert.deepEqual(reads, forms ? { queries: 0, styles: 0 } : { queries: 1, styles: 1 });
  }
});

test("Controles e mídia aninhados impedem o automático antes de ler estilos", () => {
  for (const nested of ["iframe", "video", "button", "textarea", "canvas"]) {
    const { document, reads, toggle } = legacy(["h1", "hr", "div"], { nested });
    toggle(true, true);
    assert.equal(document.adoptedStyleSheets.length, 0, nested);
    assert.equal(reads.styles, 0, nested);
  }
});

test("O diretório com busca exige oito linhas, duas colunas e ausência de mídia aninhada", () => {
  for (const [rows, columns, nested, expected] of [
    [8, 2, "", true], [7, 2, "", false], [8, 1, "", false],
    [8, 2, "iframe", false], [8, 2, "video", false], [8, 2, "textarea", false]
  ]) {
    const { document, toggle } = legacy(["table"], { forms: 1, nested });
    const table = document.body.firstElementChild;
    table.hasAttribute = () => false;
    table.rows = Array.from({ length: rows }, (_, i) => ({
      cells: Array.from({ length: columns }, () => ({})),
      querySelector: selector => selector === (i ? "td a[href]" : "th a[href]") ? {} : null
    }));
    toggle(true, true);
    assert.equal(document.adoptedStyleSheets.length, expected ? 1 : 0, `${rows}x${columns} ${nested}`);
    if (expected) assert.match(document.adoptedStyleSheets[0].css, /body > table:not\(\[role\]\)/);
  }
});
