// node --test tools/testar_escuro.cjs
// Exercise the injected script's lifecycle. The browser resolves the CSS.
const assert = require("node:assert/strict");
const {readFileSync} = require("node:fs");
const {join} = require("node:path");
const {test} = require("node:test");
const vm = require("node:vm");
const script = new vm.Script(readFileSync(join(__dirname, "../src/site_dark.js"), "utf8"));
const modern = new vm.Script(readFileSync(join(__dirname, "../src/site_modern.js"), "utf8"));
const transparent = "rgba(0, 0, 0, 0)";

function page({root = transparent, body = transparent, scheme = "normal", dark = false} = {}) {
  const window = {};
  window.top = window;
  const document = Object.assign(new EventTarget(), {
    contentType: "text/html",
    readyState: "complete",
    getElementById() { return null; },
    documentElement: {backgroundColor: root, colorScheme: scheme, backgroundImage: "none"},
    body: {backgroundColor: body, colorScheme: scheme, backgroundImage: "none"},
    adoptedStyleSheets: [],
  });
  const world = vm.createContext({
    document, window, location: {protocol: "https:"},
    getComputedStyle: element => element,
    matchMedia: query => ({matches: query === "(prefers-color-scheme: dark)" && dark}),
    CSSStyleSheet: class {
      replaceSync(css) { this.css = css; }
    },
  });
  return {window, document, location: world.location,
    set: value => script.runInContext(world)(value),
    modern: value => modern.runInContext(world)(value, true)};
}

test("aplica uma vez e preserva as folhas adicionadas antes e depois", () => {
  const {document, set} = page();
  const other = {}, later = {};
  document.adoptedStyleSheets.push(other);
  set(false);
  set(true);
  const sheet = document.adoptedStyleSheets[1];
  set(true);
  assert.equal(document.adoptedStyleSheets.length, 2);
  assert.equal(document.adoptedStyleSheets[1], sheet);
  assert.match(sheet.css, /forced-colors:\s*none/);
  assert.doesNotMatch(sheet.css, /filter\s*:|url\(|@import/i);
  document.adoptedStyleSheets.push(later);
  set(false);
  set(false);
  assert.equal(document.adoptedStyleSheets.length, 2);
  assert.equal(document.adoptedStyleSheets[0], other);
  assert.equal(document.adoptedStyleSheets[1], later);
});

test("aguarda o documento, aceita cancelamento e relê as cores ao reativar", () => {
  const {document, set} = page();
  document.readyState = "loading";
  document.body = null;
  set(true);
  set(false);
  document.body = {backgroundColor: transparent};
  document.readyState = "interactive";
  document.dispatchEvent(new Event("DOMContentLoaded"));
  assert.equal(document.adoptedStyleSheets.length, 0);
  set(true);
  assert.equal(document.adoptedStyleSheets.length, 1);
  set(false);
  document.body.backgroundColor = "rgb(15, 16, 17)";
  set(true);
  assert.equal(document.adoptedStyleSheets.length, 0);
});

test("a chamada no início do documento usa a cor encontrada no DOMContentLoaded", () => {
  const {document, set} = page({body: "rgb(11, 12, 13)"});
  document.readyState = "loading";
  set(true);
  set(true);
  assert.equal(document.adoptedStyleSheets.length, 0);
  document.body.backgroundColor = "rgb(255, 255, 255)";
  document.readyState = "interactive";
  document.dispatchEvent(new Event("DOMContentLoaded"));
  assert.equal(document.adoptedStyleSheets.length, 1);
});

test("respeita fundos escuros e resolve transparência e esquema preferido", () => {
  for (const [colors, expected] of [
    [{body: "oklch(0.2 0.02 240)"}, 0],
    [{root: "rgb(15, 23, 31)", body: "rgba(255, 255, 255, 0.05)"}, 0],
    [{root: "rgb(15, 23, 31)", body: "rgb(255, 255, 255)"}, 1],
    [{scheme: "only dark"}, 0],
    [{scheme: "light dark", dark: true}, 0],
    [{scheme: "light dark", dark: false}, 1],
    [{scheme: "dark", body: "rgb(240, 241, 242)"}, 1],
  ]) {
    const {document, set} = page(colors);
    set(true);
    assert.equal(document.adoptedStyleSheets.length, expected, JSON.stringify(colors));
  }
});

test("ignora valores inválidos, subquadros e recursos fora da web", () => {
  const {window, document, location, set} = page();
  set("true");
  window.top = {};
  set(true);
  window.top = window;
  location.protocol = "file:";
  set(true);
  location.protocol = "http:";
  document.contentType = "image/svg+xml";
  set(true);
  assert.equal(document.adoptedStyleSheets.length, 0);
  document.contentType = "application/xhtml+xml";
  set(true);
  assert.equal(document.adoptedStyleSheets.length, 1);
});

function mailbox(colors) {
  const tab = page(colors);
  const nodes = Object.create(null);
  function element(id, parent, tag = "div") {
    nodes[id] = {
      localName: tag, parent,
      get textContent() { assert.fail("Não deve ler o conteúdo da caixa"); },
      contains(other) {
        for (; other; other = other.parent) if (other === this) return true;
        return false;
      },
      matches(selector) {
        return selector === ".toolbar" && id === "messagetoolbar";
      },
    };
  }
  element("mainscreen");
  element("messagetoolbar", nodes.mainscreen);
  element("mailboxcontainer", nodes.mainscreen);
  element("mailboxlist", nodes.mailboxcontainer, "ul");
  element("messagelistcontainer", nodes.mainscreen);
  element("messagelist", nodes.messagelistcontainer, "table");
  tab.document.getElementById = id => nodes[id] ?? null;
  return {...tab, nodes};
}

test("Webmail escuro limita as cores aos painéis e mantém imagens, edição e folhas externas", () => {
  const {document, set} = mailbox();
  const site = {};
  document.adoptedStyleSheets.push(site);
  set(true);
  const {css} = document.adoptedStyleSheets[1];
  assert.match(css, /@layer vh-modern, vh-dark;/);
  assert.match(css, /forced-colors:\s*none/);
  assert.match(css, /#messagelist\b/);
  assert.match(css, /#mailboxlist\b/);
  assert.match(css, /:focus-visible/);
  assert.doesNotMatch(css, /background(?:-image)?\s*:|filter\s*:|url\(|@import|\barticle\b/);
  set(false);
  assert.deepEqual(Array.from(document.adoptedStyleSheets), [site]);
});

test("A paleta de webmail exige a estrutura completa e respeita a página já escura", () => {
  for (const change of [
    nodes => { nodes.messagelist.localName = "div"; },
    nodes => { nodes.mailboxlist.parent = nodes.mainscreen; },
    nodes => { nodes.messagetoolbar.parent = null; },
    nodes => { nodes.composeform = {}; },
    nodes => { nodes.composebody = {}; },
    nodes => { nodes.messagebody = {}; },
  ]) {
    const {nodes, document, set} = mailbox();
    change(nodes);
    set(true);
    assert.equal(document.adoptedStyleSheets.length, 0);
  }
  for (const editing of ["designMode", "isContentEditable"]) {
    const {document, set} = mailbox();
    if (editing === "designMode") document.designMode = "on";
    else document.body.isContentEditable = true;
    set(true);
    assert.equal(document.adoptedStyleSheets.length, 0);
  }
  const dark = mailbox({body: "rgb(20, 20, 20)"});
  dark.set(true);
  assert.equal(dark.document.adoptedStyleSheets.length, 0);
});

test("Webmail mantém as camadas independentes nas quatro ordens de ativação e saída", () => {
  for (const startDark of [false, true]) {
    for (const stopDark of [false, true]) {
      const {document, set, modern} = mailbox();
      const site = {};
      document.adoptedStyleSheets.push(site);
      (startDark ? set : modern)(true);
      (startDark ? modern : set)(true);
      const sheets = document.adoptedStyleSheets;
      assert.equal(sheets.length, 3);
      const darkSheet = sheets[startDark ? 1 : 2];
      const modernSheet = sheets[startDark ? 2 : 1];
      assert.match(darkSheet.css, /color-scheme:\s*dark\s*!important/);
      assert.match(modernSheet.css, /light-dark\(/);
      for (const sheet of [darkSheet, modernSheet]) {
        assert.match(sheet.css, /@layer vh-modern, vh-dark;/);
      }
      (stopDark ? set : modern)(false);
      assert.equal(document.adoptedStyleSheets[1], stopDark ? modernSheet : darkSheet);
      (stopDark ? modern : set)(false);
      assert.deepEqual(Array.from(document.adoptedStyleSheets), [site]);
    }
  }
});
