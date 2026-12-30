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
  let scans = 0;
  const window = {
    addEventListener(type, handler) { events.set(type, handler); },
    removeEventListener(type, handler) {
      if (events.get(type) === handler) events.delete(type);
    },
    AudioContext: class {
      state = suspended ? "suspended" : "running";
      destination = {};
      resumes = 0;
      attempts = 0;
      constructor() { contexts.push(this); }
      async close() { this.closed = true; }
      createGain() {
        return this.node = {
          gain: {value: 1},
          connect: output => assert.equal(output, this.destination),
        };
      }
      createMediaElementSource(element) {
        this.attempts++;
        if (element.owned) throw new DOMException("", "InvalidStateError");
        return {connect: gain => routes.push({element, gain})};
      }
      resume() {
        this.resumes++;
        return new Promise(resolve => {
          this.activate = () => { this.state = "running"; resolve(); };
        });
      }
    },
  };
  window.top = window;
  const document = {...window, querySelectorAll() { scans++; return media; }};
  const world = vm.createContext({
    window, document, URL, HTMLMediaElement: Media, location: {origin},
    AudioContext: window.AudioContext,
  });
  return {
    window, routes, contexts, events,
    get scans() { return scans; },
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

test("late approval after attenuation cannot disturb a new boost request", async () => {
  const media = new Media();
  const tab = page([media], true);
  tab.set(200);
  tab.set(50);
  assert.equal(tab.contexts[0].closed, true);
  assert.equal(media.volume, 0.4);
  tab.set(150);
  assert.equal(tab.contexts.length, 2);
  tab.contexts[0].activate();
  await new Promise(setImmediate);
  tab.fire("play", media);
  assert.equal(tab.contexts[1].resumes, 1);
  assert.equal(tab.routes.length, 0);
  tab.contexts[1].activate();
  await new Promise(setImmediate);
  assert.equal(tab.routes.length, 1);
  assert.equal(tab.routes[0].gain.gain.value, 1.5);
  assert.equal(media.volume, 0.8);
});

test("a player with its own source leaves no idle graph or repeated routing attempts", () => {
  const owned = new Media({owned: true});
  const tab = page([owned]);
  tab.set(200);
  for (let i = 0; i < 10; i++) {
    tab.fire("play", owned);
    tab.fire("playing", owned);
  }
  assert.equal(tab.contexts.length, 1);
  assert.equal(tab.contexts[0].attempts, 1);
  assert.equal(tab.contexts[0].closed, true);
  tab.set(50);
  assert.equal(owned.volume, 0.4);
  tab.set(150);
  assert.equal(owned.volume, 0.8);
  const next = new Media();
  tab.fire("playing", next);
  assert.equal(tab.contexts.length, 2);
  assert.deepEqual(tab.routes.map(route => route.element), [next]);
  assert.equal(tab.routes[0].gain.gain.value, 1.5);
});

test("one compatible player keeps the shared graph live alongside incompatible players", () => {
  const media = new Media();
  const tab = page([new Media({owned: true}), media, new Media({owned: true})]);
  tab.set(200);
  tab.set(150);
  assert.equal(tab.contexts.length, 1);
  assert.equal(tab.contexts[0].attempts, 3);
  assert.equal(!!tab.contexts[0].closed, false);
  assert.deepEqual(tab.routes.map(route => route.element), [media]);
  assert.equal(tab.routes[0].gain.gain.value, 1.5);
});

test("resetting gain skips the document scan unless attenuation needs undoing", () => {
  const media = new Media({paused: true});
  const tab = page([media]);
  tab.set(200);
  const scans = tab.scans;
  tab.fire("pagehide");
  assert.equal(tab.scans, scans);
  assert.equal(tab.events.size, 0);
  tab.set(0);
  assert.equal(media.volume, 0);
  tab.fire("pagehide");
  assert.equal(media.volume, 0.8);
});

test("a player detached during a switch to boost can still regain its volume", () => {
  const media = new Media({paused: true});
  const list = [media];
  const tab = page(list);
  tab.set(25);
  assert.equal(media.volume, 0.2);
  list.pop();
  tab.set(200);
  list.push(media);
  tab.set(100);
  assert.equal(media.volume, 0.8);
});

test("boost leaves the volume of paused players untouched across playback events", () => {
  let reads = 0;
  const media = new Media({paused: true});
  Object.defineProperty(media, "volume", {get() { reads++; return 0.8; }});
  const tab = page([media]);
  tab.set(200);
  for (let i = 0; i < 100; i++) tab.fire("loadedmetadata", media);
  tab.set(100);
  assert.equal(reads, 0);
  assert.equal(tab.contexts.length, 0);
});

test("an interrupted graph resumes once on playback and keeps its routing", async () => {
  const media = new Media();
  const tab = page([media]);
  tab.set(200);
  const context = tab.contexts[0];
  context.state = "suspended";
  media.paused = true;
  tab.set(50);
  assert.equal(context.resumes, 0);
  media.paused = false;
  tab.fire("play", media);
  tab.fire("playing", media);
  assert.equal(context.resumes, 1);
  context.activate();
  await new Promise(setImmediate);
  assert.equal(tab.contexts.length, 1);
  assert.equal(tab.routes.length, 1);
  assert.equal(tab.routes[0].gain.gain.value, 0.5);
});
