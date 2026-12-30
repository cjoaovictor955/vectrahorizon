// Exercise the real early player script. Only the browser APIs are stand-ins.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");
const script = new vm.Script(fs.readFileSync(path.join(__dirname, "../src/shields/youtube.js"), "utf8"));

function fixture() {
  let reads = 0;
  const player = "https://www.youtube.com/youtubei/v1/player";
  class Xhr {
    readyState = 4;
    responseURL = player;
    get responseText() { return this.body; }
    get response() { return this.body; }
  }
  const window = {addEventListener() {}};
  script.runInNewContext({
    location: new URL(player), window, top: window, document: {addEventListener() {}},
    Response: class {}, XMLHttpRequest: Xhr, queueMicrotask,
    JSON: { parse(text) { reads++; return JSON.parse(text); }, stringify: JSON.stringify }
  });
  return { xhr: new Xhr(), reads: () => reads, player };
}

test("Leituras consecutivas da mesma resposta filtram uma vez, só até a próxima microtarefa", async () => {
  const {xhr, reads} = fixture();
  xhr.body = '{"videoDetails":{"videoId":"a"},"adSlots":[1]}';
  const expected = '{"videoDetails":{"videoId":"a"}}';
  assert.equal(xhr.responseText, expected);
  assert.equal(xhr.response, expected);
  assert.equal(xhr.responseText, expected);
  assert.equal(reads(), 1);
  await Promise.resolve();
  assert.equal(xhr.response, expected);
  assert.equal(reads(), 2);
});

test("Mudanças de texto, rota e tipo da resposta não reutilizam um vídeo antigo", () => {
  const {xhr, player} = fixture();
  xhr.body = '{"videoDetails":{"videoId":"a"},"adSlots":[1]}';
  assert.equal(JSON.parse(xhr.responseText).videoDetails.videoId, "a");
  xhr.body = xhr.body.replace('"a"', '"b"');
  assert.deepEqual(JSON.parse(xhr.response), {videoDetails: {videoId:"b"}});
  xhr.responseURL = "https://www.youtube.com/feed";
  assert.equal(xhr.responseText, xhr.body);
  xhr.responseURL = player;
  xhr.readyState = 3;
  assert.equal(xhr.responseText, xhr.body);
  xhr.readyState = 4;
  xhr.body = JSON.parse(xhr.body);
  assert.deepEqual(xhr.response, {videoDetails: {videoId:"b"}});
  assert.equal(xhr.response, xhr.body);
});

test("Respostas grandes, incompletas ou neutras mantêm a política de filtragem", () => {
  const {xhr, reads} = fixture();
  xhr.body = '{"adSlots":[';
  assert.equal(xhr.responseText, xhr.body);
  xhr.body = '{"comments":{"adSlots":["keep"]}}';
  assert.equal(xhr.response, xhr.body);
  const before = reads();
  xhr.body = JSON.stringify({videoDetails: {title: "a".repeat(512 * 1024)}, adSlots:[1]});
  assert.ok(!xhr.responseText.includes("adSlots"));
  assert.ok(!xhr.response.includes("adSlots"));
  assert.equal(reads(), before + 2);
});
