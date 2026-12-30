// Execute the injected PiP script with synthetic WebView2 events and ranges.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");
const script = new vm.Script(fs.readFileSync(path.join(__dirname, "../src/picture.js"), "utf8"));

function fixture(unsupported) {
  const handlers = new Map();
  const session = {
    setActionHandler(action, handler) {
      if (action === unsupported) throw new TypeError(action);
      if (handler) handlers.set(action, handler);
      else handlers.delete(action);
    }
  };
  class Video extends EventTarget {
    currentTime = 20;
    duration = 120;
    seekable = {length: 2, start: i => [5, 70][i], end: i => [50, 120][i]};
    closest() { return this.ad; }
  }
  const window = new EventTarget();
  const document = {
    pictureInPictureEnabled: true,
    addEventListener(type, listener) {
      assert.equal(type, "enterpictureinpicture");
      this.enter = (target, isTrusted = true) => {
        this.pictureInPictureElement = target;
        listener({target, isTrusted});
      };
    }
  };
  script.runInNewContext({
    window, document, navigator: {mediaSession: session}, HTMLVideoElement: Video,
    location: new URL("https://www.youtube.com/"), AbortController, TypeError
  });
  const video = new Video();
  const act = (action, details) => handlers.get(action)({action, ...details});
  return {video, window, document, session, handlers, act};
}

test("Saltos do PiP respeitam o intervalo solicitado, o padrão e a faixa atual", () => {
  const {document, video, act} = fixture();
  document.enter(video);
  act("seekforward", {seekOffset: 15});
  assert.equal(video.currentTime, 35);
  act("seekbackward", {seekOffset: 2.5});
  assert.equal(video.currentTime, 32.5);
  act("seekforward");
  assert.equal(video.currentTime, 42.5);
  for (const seekOffset of [0, -5, Infinity, NaN]) {
    act("seekforward", {seekOffset});
    assert.equal(video.currentTime, 42.5);
  }
  act("seekforward", {seekOffset: 60});
  assert.equal(video.currentTime, 50);
  act("seekbackward", {seekOffset: 60});
  assert.equal(video.currentTime, 5);
  act("nexttrack");
  assert.equal(video.currentTime, 15);
  act("previoustrack");
  assert.equal(video.currentTime, 5);
});

test("A busca acompanha a disponibilidade do vídeo sem reaproveitar uma sessão anterior", () => {
  const {document, video, handlers, act} = fixture();
  video.seekable.length = 0;
  document.enter(video);
  assert.equal(handlers.size, 0);
  video.seekable.length = 2;
  video.dispatchEvent(new Event("progress"));
  const stale = handlers.get("seekto");
  document.enter(video);
  stale({action: "seekto", seekTime: 80});
  assert.equal(video.currentTime, 20);
  act("seekto", {seekTime: 80});
  assert.equal(video.currentTime, 80);
  video.duration = Infinity;
  video.dispatchEvent(new Event("durationchange"));
  assert.equal(handlers.size, 0);
});

test("Busca por posição aceita outra faixa disponível e recusa lacunas e valores inválidos", () => {
  const {document, video, act} = fixture();
  document.enter(video);
  act("seekto", {seekTime: 91.5});
  assert.equal(video.currentTime, 91.5);
  for (const seekTime of [undefined, NaN, Infinity, -1, 0, 59, 121]) {
    act("seekto", {seekTime});
    assert.equal(video.currentTime, 91.5);
  }
  video.ad = {};
  act("seekto", {seekTime: 30});
  assert.equal(video.currentTime, 91.5);
  video.ad = null;
  video.duration = Infinity;
  act("seekto", {seekTime: 30});
  assert.equal(video.currentTime, 91.5);
});

test("O comando do site tem prioridade e a saída restaura o último registro", () => {
  const {document, session, video, handlers, act} = fixture();
  let position;
  session.setActionHandler("seekto", details => { position = details.seekTime; });
  document.enter(video);
  act("seekto", {seekTime: 90});
  assert.equal(position, 90);
  assert.equal(video.currentTime, 20);
  const next = () => { position = 70; };
  session.setActionHandler("seekto", next);
  act("seekto", {seekTime: 85});
  assert.equal(position, 70);
  const stale = handlers.get("seekforward");
  video.dispatchEvent(new Event("leavepictureinpicture"));
  stale({seekOffset: 20});
  assert.equal(video.currentTime, 20);
  assert.equal(handlers.size, 1);
  assert.equal(handlers.get("seekto"), next);
});

test("Ações não suportadas e eventos sintéticos não deixam controles residuais", () => {
  const {document, window, video, handlers, act} = fixture("seekto");
  document.enter(video, false);
  assert.equal(handlers.size, 0);
  document.enter(video);
  assert.equal(handlers.has("seekto"), false);
  act("seekforward");
  assert.equal(video.currentTime, 30);
  window.dispatchEvent(new Event("pagehide"));
  video.dispatchEvent(new Event("timeupdate"));
  assert.equal(handlers.size, 0);
});
