// Run the actual inspection against controlled DOM states. The WebView2
// timing, suspension and resume path is covered separately by medir_ritmo.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const probe = new vm.Script(fs.readFileSync(path.join(__dirname, "../src/cold.js"), "utf8"));
function inspect(duration, changes = {}) {
  return probe.runInNewContext({
    Event, scrollX: 0, scrollY: 0, history: { length: 1 },
    HTMLSelectElement: class {},
    window: { dispatchEvent: () => false },
    document: {
      hidden: true, readyState: "complete", designMode: "off", scripts: [],
      querySelector: () => null, querySelectorAll: () => [],
      getSelection: () => ({ isCollapsed: true }),
      ...changes,
    },
    performance: { getEntriesByType: type => {
      assert.equal(type, "navigation");
      return duration === undefined ? [] : [{ duration }];
    } },
  });
}

assert.equal(inspect(250), 2);
for (const duration of [undefined, 0, -1, 250.01, 1000]) {
  assert.equal(inspect(duration), 1);
}
assert.equal(inspect(25, { scripts: [{}] }), 1);
for (const changes of [
  { hidden: false },
  { readyState: "loading" },
  { querySelector: selector => selector.includes("canvas") },
  { querySelectorAll: selector => selector.includes("input")
    ? [{ type: "text", value: "draft", defaultValue: "" }] : [] },
  { querySelectorAll: selector => selector.includes("audio") ? [{ paused: false }] : [] },
  { getSelection: () => ({ isCollapsed: false }) },
]) {
  assert.equal(inspect(25, changes), false);
}
console.log("13 cenários de inspeção passaram.");
