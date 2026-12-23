// Verify the production module's class tokens against the original DOMTokenList semantics.
const assert = require("node:assert/strict");
const {test} = require("node:test");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const dir = path.join(__dirname, "../src/shields");
const bytes = fs.readFileSync(path.join(dir, "classes.wasm"));
const js = fs.readFileSync(path.join(dir, "snapshot.js"), "utf8");
const snapshot = new vm.Script(js.replace("/*CLASS_BYTES*/", bytes.join(",")));
const htmlTokens = raw => [...new Set(raw.match(/[^\t\n\f\r ]+/g) || [])];

function run(attributes, wasm) {
    const list = attributes.map((raw, n) => ({
        // HTML has a string property. SVG exposes an animated string.
        className: n % 11 ? raw : {baseVal: raw},
        getAttribute: () => raw,
        id: n % 7 === 0 ? "á" + n : "hidden\nid",
        get classList() { return htmlTokens(raw); },
    }));
    // The initial CSS must also match late insertions on a page with no classes.
    const classes = new Set([
        "adsbygoogle", "ad-slot", "ad-banner", "ad-unit", "advertisement-slot",
        "bloco-publicidade", "sponsored", "ad-container", "ad-placeholder",
        "ad-wrapper", "publicidade", "advertising",
    ]);
    const ids = new Set();
    for (const el of list.slice(0, 3500)) {
        if (classes.size + ids.size >= 2400) break;
        if (!el.id.includes("\n")) ids.add(el.id);
        for (const name of el.classList.slice(0,24)) if (name.length < 96) classes.add(name);
    }
    let cursor = 0;
    const document = {createTreeWalker: () => ({nextNode: () => list[cursor++]})};
    const result = snapshot.runInNewContext({document, NodeFilter: {SHOW_ELEMENT: 1}, WebAssembly: wasm});
    assert.deepEqual(Array.from(result), [[...classes].join("\n"), [...ids].join("\n")]);
}

test("an empty document still prepares late slots without Wasm", () => {
    run([], undefined);
});

test("long utility rows count unique tokens before excluding oversized names", () => {
    const row = Array.from({length: 25}, (_, i) => "utility-" + i);
    run([row.join(" "), "a ".repeat(55) + "tail",
        "x".repeat(96) + " " + row.join(" "), "prefix\t" + "ç".repeat(200) + "\fok",
        "z".repeat(5000) + " last"], WebAssembly);
});

test("short and duplicate attributes avoid compiling", () => {
    let compiled = 0;
    run(Array(3600).fill("a b c d e f g h i j"), {
        Module: class {constructor() { compiled++; throw Error(); }},
    });
    assert.equal(compiled, 0);
});

const dense = Array.from({length: 550}, (_, i) => "x y z aa bb cc dd ee ff x" + i);
const boundary = ["a\u0000b a\u0000b", "a b", "1234567 12345678", "a\nb\rc\td\fe\vf", "ã \u00a0 😀",
    "x".repeat(95), "x".repeat(96), "x".repeat(2000), "a ".repeat(29) + "z-last",
    Array.from({length: 26}, (_, i) => "q"+i).join(" ")];

test("real Wasm, Unicode, whitespace, duplicate tokens and token limits", () => {
    let instances = 0;
    const engine = {Module: WebAssembly.Module, Instance: class extends WebAssembly.Instance {
        constructor(...args) { super(...args); instances++; }
    }};
    run([...dense, ...boundary, ...[...dense].reverse()], engine);
    assert.equal(instances, 1);
});

test("blocked compilation, absent WebAssembly and interrupted execution preserve results", () => {
    const attributes = [...dense, ...boundary, ...Array.from({length:3000},(_,i) => "q"+i)];
    run(attributes, undefined);
    run(attributes, {Module: class { constructor(){ throw Error("blocked"); } }});
    run(attributes, {Module: WebAssembly.Module, Instance: class {
        constructor(){ this.exports = {scan(){ throw Error("trap"); }}; }
    }});
});

test("dense runs skip only whole matching tokens and handle changed ends", () => {
    const prefix = "é\tcard\nblock\frow a b c d e ";
    const suffix = "  k l m n o p q r s 😀";
    const rows = Array.from({length: 128}, (_,i) => prefix + i + suffix);
    const changes = [prefix + "different" + suffix, prefix + "other", "new" + suffix,
        prefix + "z z z z z z z z z zz" + suffix,
        prefix + "1 2 3 4 5 6 7 8 9 10" + suffix + "-next", "a ".repeat(35) + "end"];
    run([...rows,...changes,...boundary], WebAssembly);
    run([...rows,...changes,...boundary], undefined);
});

test("a repeated middle or suffix keeps the 24-token budget and order", () => {
    for (const tail of [false, true]) {
        let calls = 0;
        const engine = {Module: WebAssembly.Module, Instance: class {
            constructor(module, imports) {
                const {scan} = new WebAssembly.Instance(module, imports).exports;
                this.exports = {scan(...args) { calls++; return scan(...args); }};
            }
        }};
        const shared = " a a b c d e f g h i j k";
        const rows = Array.from({length: 140}, (_,i) => "head"+i + shared + (tail ? "" : " end"+i));
        run([...rows, "x y z" + shared + " u v w q r p n o s t next",
            "extra" + shared + "tail", "q ".repeat(27) + "new" + shared, ...boundary], engine);
        assert.ok(calls >= 12);
    }
});

test("the class scanner needs no linear memory", () => {
    const sections = [];
    for (let i = 8; i < bytes.length;) {
        sections.push(bytes[i++]);
        let size = 0, shift = 0, b;
        do {
            b = bytes[i++];
            size |= (b & 127) << shift;
            shift += 7;
        } while (b & 128);
        i += size;
    }
    assert.ok(!sections.includes(5));
    assert.ok(!WebAssembly.Module.imports(new WebAssembly.Module(bytes)).some(i => i.kind === 'memory'));
});

test("dense grids tolerate changing widths, mixed separators and unrelated rows", () => {
    const head = "flex item grid col line box row active card dark ";
    const grid = Array.from({length: 640}, (_, i) => head + "px-" + i%41 + " py-" + i%23);
    const edits = [head + "end", head + "left\tright last", head + "a b c",
        head + " changed ", head + "ã\u00a0é 😀", "new text " + head + "z", ...boundary];
    for (const wasm of [WebAssembly, undefined]) run([...grid, ...edits], wasm);
});

test("recombining previously scanned ends preserves order with bounded Wasm work", () => {
    let calls = 0;
    const engine = {Module: WebAssembly.Module, Instance: class {
        constructor(module, imports) {
            const {scan} = new WebAssembly.Instance(module, imports).exports;
            this.exports = {scan(...args) { calls++; return scan(...args); }};
        }
    }};
    const middle = " a b c d e f g h i j ";
    const grid = Array.from({length: 1100}, (_, i) => "x"+i%41 + middle + "y"+i%29);
    run(grid, engine);
    assert.ok(calls > 0 && calls <= 41 + 29, "each distinct side needs one scan");
    const varies = ["left", "a b c d e", "left x y z q t u v w", "m ".repeat(26)]
        .flatMap(head => ["one two three four five six seven", "z", "n n n n n n n n n n n n n n end"]
            .map(tail => head + middle + tail));
    run([...grid, ...varies, ...boundary], engine);
    run([...grid, ...varies, ...boundary], undefined);
});

test("varying short cards keep class order, whitespace rules and the unique token cap", () => {
    const cards = Array.from({length: 680}, (_, i) => "tile v"+i+" card item w"+(i%7)+" active");
    const changes = ["tile v card item w active", "tile  card item  active",
        "tile 🙂 card item a\tb active", "tile q card item y card item z active",
        "tile y\nz card item z\fa active", "tile a card item b active-extra",
        "tile x card item a\u00a0b active", "tile " + "z ".repeat(30) + "card item tail active"];
    for (const engine of [WebAssembly, undefined]) {
        run([...cards, ...changes, ...boundary], engine);
        run([...cards.map(row => row.split(" ").slice(1,-1).join(" ")), ...changes], engine);
    }
});
