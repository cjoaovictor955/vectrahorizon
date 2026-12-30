// node --test tools/testar_escuro.cjs
// Exercise the injected script's lifecycle. The browser resolves the CSS.
const assert = require("node:assert/strict");
const {readFileSync} = require("node:fs");
const {join} = require("node:path");
const {test} = require("node:test");
const vm = require("node:vm");
const script = new vm.Script(readFileSync(join(__dirname, "../src/site_dark.js"), "utf8"));
const transparent = "rgba(0, 0, 0, 0)";

function page({root = transparent, body = transparent, scheme = "normal", dark = false} = {}) {
  const window = {};
  window.top = window;
  const document = Object.assign(new EventTarget(), {
    contentType: "text/html",
    readyState: "complete",
    documentElement: {backgroundColor: root, colorScheme: scheme},
    body: {backgroundColor: body},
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
  return {window, document, location: world.location, set: value => script.runInContext(world)(value)};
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
