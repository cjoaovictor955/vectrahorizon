// Run the actual inspection against controlled DOM states. The WebView2
// timing, suspension and resume path is covered separately by medir_ritmo.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const test = require("node:test");

const probe = new vm.Script(fs.readFileSync(path.join(__dirname, "../src/cold.js"), "utf8"));
function inspect(duration, changes = {}, controls = [], metrics = {}) {
  return probe.runInNewContext({
    Event, scrollX: 0, scrollY: 0, history: { length: 1 },
    HTMLSelectElement,
    window: { dispatchEvent: () => false },
    document: {
      hidden: true, readyState: "complete", designMode: "off", scripts: [],
      querySelector: () => null,
      querySelectorAll: selector => {
        metrics.lists = (metrics.lists || 0) + 1;
        const names = selector.split(/,\s*/);
        const matches = controls.filter(node => names.includes(node.localName) ||
          (node.localName === "input" && names.includes("input:not([type=hidden])") &&
           node.type !== "hidden"));
        metrics.nodes = matches.length;
        return matches;
      },
      getSelection: () => ({ isCollapsed: true }),
      ...changes,
    },
    performance: { getEntriesByType: type => {
      assert.equal(type, "navigation");
      metrics.timing = (metrics.timing || 0) + 1;
      return duration === undefined ? [] : [{ duration }];
    } },
  });
}

class HTMLSelectElement {
  localName = "select";
  selectedIndex = 0;
  querySelector() { return null; }
}

test("só uma navegação estática rápida antecipa a liberação", () => {
  assert.equal(inspect(250), 2);
  for (const duration of [undefined, 0, -1, 250.01, 1000]) {
    assert.equal(inspect(duration), 1);
  }
  const metrics = {};
  assert.equal(inspect(25, { scripts: [{}] }, [], metrics), 1);
  assert.deepEqual(metrics, { lists: 1, nodes: 0 });
});

test("basta o primeiro script para manter o prazo comum", () => {
  let counts = 0;
  const scripts = { 0: {}, get length() { counts++; return 4096; } };
  assert.equal(inspect(25, { scripts }), 1);
  assert.equal(counts, 0);
});

test("campos de tipo hidden ficam fora da lista, mas o rascunho ao final impede descarte", () => {
  const controls = Array.from({ length: 4096 }, () => ({ localName: "input", type: "hidden" }));
  const metrics = {};
  assert.equal(inspect(25, {}, controls, metrics), 2);
  assert.equal(metrics.nodes, 0);
  // A text input hidden from view can still contain a draft.
  controls.push({ localName: "input", type: "text", hidden: true, value: "texto", defaultValue: "" });
  const withDraft = {};
  assert.equal(inspect(25, { scripts: [{}] }, controls, withDraft), false);
  assert.deepEqual(withDraft, { lists: 1, nodes: 1 });
});

test("documentos visíveis, incompletos ou com conteúdo em uso permanecem", () => {
  for (const changes of [
    { hidden: false },
    { readyState: "loading" },
    { querySelector: selector => selector.includes("canvas") },
    { getSelection: () => ({ isCollapsed: false }) },
  ]) {
    assert.equal(inspect(25, changes), false);
  }
});

test("campos e mídia são inspecionados juntos, inclusive nas páginas com scripts", () => {
  const blank = { localName: "input", type: "text", value: "", defaultValue: "" };
  const idle = { localName: "audio", paused: true, currentTime: 0 };
  const metrics = {};
  assert.equal(inspect(25, {}, [blank, idle, new HTMLSelectElement()], metrics), 2);
  assert.deepEqual(metrics, { lists: 1, nodes: 3, timing: 1 });
  for (const node of [
    { ...blank, value: "draft" },
    { ...blank, type: "checkbox", checked: true, defaultChecked: false },
    { ...blank, type: "checkbox", indeterminate: true },
    { ...idle, paused: false },
    { ...idle, localName: "video", currentTime: 3 },
    { ...idle, srcObject: {} },
  ]) {
    assert.equal(inspect(25, {}, [blank, idle, node]), false);
    assert.equal(inspect(25, { scripts: [{}] }, [blank, idle, node]), false);
  }
});

test("seleções alteradas ou ambíguas impedem descarte", () => {
  for (const state of [
    { multiple: true }, { selectedIndex: -1 }, { selectedIndex: 1 },
    { size: 3 }, { querySelector: selector => selector === "option[selected]:not(:checked)" },
  ]) {
    const select = Object.assign(new HTMLSelectElement(), state);
    assert.equal(inspect(25, {}, [select]), false);
  }
});
