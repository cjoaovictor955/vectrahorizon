// Exercise the shipped fixtures without starting the browser or a server.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");

function load(name) {
    return new WebAssembly.Module(fs.readFileSync(path.join(__dirname, name)));
}

const state = load("state.wasm");
const parallel = load("parallel.wasm");

test("state belongs to the individual module instance", () => {
    const a = new WebAssembly.Instance(state).exports;
    const b = new WebAssembly.Instance(state).exports;
    assert.equal(a.add(37), 37);
    assert.equal(b.add(5), 5);
    assert.equal(a.add(5), 42);
});

function shared() {
    const mem = new WebAssembly.Memory({initial: 1, maximum: 1, shared: true});
    const {sum} = new WebAssembly.Instance(parallel, {env: {mem}}).exports;
    return {sum, counters: new Int32Array(mem.buffer, 0, 2), bytes: new Uint8Array(mem.buffer)};
}

test("empty intervals and both ends of a page use unsigned bytes", () => {
    const {sum, counters, bytes} = shared();
    bytes[8] = 255;
    bytes[9] = 129;
    bytes[bytes.length - 1] = 1;
    assert.equal(sum(8, 8), 0);
    assert.equal(sum(8, 9), 1);
    assert.equal(sum(9, bytes.length), 2);
    assert.deepEqual([...counters], [3, 385]);
});

test("invalid bounds trap without publishing a partial result", () => {
    const {sum, counters, bytes} = shared();
    for (const bounds of [[0, 8], [7, 8], [20, 10], [-1, 20], [8, bytes.length + 1]]) {
        assert.throws(() => sum(...bounds), WebAssembly.RuntimeError);
        assert.deepEqual([...counters], [0, 0]);
    }
});

test("the parallel module rejects private memory", () => {
    const mem = new WebAssembly.Memory({initial: 1, maximum: 1});
    assert.throws(() => new WebAssembly.Instance(parallel, {env: {mem}}), WebAssembly.LinkError);
});
