// node --test src/audio/volume.test.cjs
const assert = require("node:assert/strict");
const {readFileSync} = require("node:fs");
const {join} = require("node:path");
const {test} = require("node:test");
const vm = require("node:vm");
const script = readFileSync(join(__dirname, "volume.js"), "utf8");
const origin = "https://example.org";

class Media {
  volume = 0.8;
  muted = true;
  paused = false;
  currentSrc = "blob:https://example.org/track";
  crossOrigin = null;
  readyState = 3;
  constructor(props) { Object.assign(this, props); }
}

function page(media, suspended = false) {
  const events = new Map();
  const routes = [];
  const contexts = [];
  const window = {
    addEventListener(type, handler) { events.set(type, handler); },
    removeEventListener(type, handler) {
      if (events.get(type) === handler) events.delete(type);
    },
    AudioContext: class {
      state = suspended ? "suspended" : "running";
      destination = {};
      constructor() { contexts.push(this); }
      async close() { this.closed = true; }
      createGain() {
        return this.node = {
          gain: {value: 1},
          connect: output => assert.equal(output, this.destination),
        };
      }
      createMediaElementSource(element) {
        if (element.owned) throw new DOMException("", "InvalidStateError");
        return {connect: gain => routes.push({element, gain})};
      }
      resume() {
        return new Promise(resolve => {
          this.activate = () => { this.state = "running"; resolve(); };
        });
      }
    },
  };
  window.top = window;
  const document = {...window, querySelectorAll: () => media};
  const world = vm.createContext({
    window, document, URL, HTMLMediaElement: Media, location: {origin},
    AudioContext: window.AudioContext,
  });
  return {
    window, routes, contexts, events,
    set(value, site = origin) {
      vm.runInContext(script + "(" + JSON.stringify(site) + "," + value + ")", world);
    },
    fire(type, target) { events.get(type)?.({target}); },
  };
}

test("default, stale origin, invalid range and subframes leave the document untouched", () => {
  const media = new Media();
  const tab = page([media]);
  tab.set(100);
  tab.set(0, "https://another.example");
  tab.set(-1);
  tab.set(501);
  tab.window.top = {};
  tab.set(500);
  assert.equal(media.volume, 0.8);
  assert.equal(tab.events.size, 0);
  assert.equal(tab.contexts.length, 0);
});

test("attenuation is relative, reversible, and independent of mute and Web Audio", () => {
  const media = new Media();
  const list = [media];
  const tab = page(list);
  tab.set(50);
  tab.set(50);
  tab.fire("playing", media);
  assert.equal(media.volume, 0.4);
  const next = new Media({volume: 0.2});
  list.push(next);
  tab.fire("play", next);
  assert.equal(next.volume, 0.1);
  tab.set(0);
  assert.equal(media.volume, 0);
  assert.equal(next.volume, 0);
  tab.set(25);
  assert.equal(media.volume, 0.2);
  next.volume = 0.75;
  tab.set(100);
  assert.equal(media.volume, 0.8);
  assert.equal(next.volume, 0.75);
  assert.equal(media.muted, true);
  assert.equal(tab.events.size, 0);
  assert.equal(tab.contexts.length, 0);
});

test("one live graph per page, unity on pagehide and no duplicate routing", () => {
  const media = new Media();
  const tab = page([media]);
  tab.set(25);
  tab.set(500);
  assert.equal(media.volume, 0.8);
  assert.equal(tab.routes[0].gain.gain.value, 5);
  tab.set(150);
  tab.fire("playing", media);
  assert.equal(tab.routes[0].gain.gain.value, 1.5);
  tab.set(50);
  assert.equal(tab.routes[0].gain.gain.value, 0.5);
  tab.fire("pagehide");
  assert.equal(tab.routes[0].gain.gain.value, 1);
  assert.equal(tab.events.size, 0);
  tab.set(300);
  assert.equal(tab.routes[0].gain.gain.value, 3);
  assert.equal(tab.contexts.length, 1);
  assert.equal(tab.routes.length, 1);
});

test("ineligible sources and paused players are not rerouted", () => {
  const paused = new Media({paused: true});
  const tab = page([
    paused, new Media({srcObject: {}}), new Media({mediaKeys: {}}),
    new Media({currentSrc: "https://cdn.invalid/audio"}),
    new Media({currentSrc: "blob:https://another.example/token"}),
    new Media({currentSrc: ""}),
  ]);
  tab.set(500);
  assert.equal(tab.contexts.length, 0);
  paused.paused = false;
  tab.fire("play", paused);
  tab.fire("playing", new Media({owned: true}));
  const cors = new Media({currentSrc: "https://cdn.invalid/song", crossOrigin: "anonymous"});
  tab.fire("playing", cors);
  assert.deepEqual(tab.routes.map(route => route.element), [paused, cors]);
});

test("a suspended context cannot take over playback, even after late approval", async () => {
  for (const cancel of [false, true]) {
    const tab = page([new Media()], true);
    tab.set(200);
    assert.equal(tab.routes.length, 0);
    if (cancel) tab.set(100);
    assert.equal(!!tab.contexts[0].closed, cancel);
    tab.contexts[0].activate();
    await new Promise(setImmediate);
    assert.equal(tab.routes.length, cancel ? 0 : 1);
  }
});

test("reset releases an unused context but preserves an active graph", () => {
  for (const owned of [false, true]) {
    const tab = page([new Media({owned})]);
    tab.set(200);
    tab.set(100);
    assert.equal(!!tab.contexts[0].closed, owned);
  }
});
