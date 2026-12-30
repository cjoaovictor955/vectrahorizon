// Requer Edge e playwright disponível no Node (por exemplo, via NODE_PATH).
// node --test tools/testar_webmail.cjs
// VH_WEBMAIL_CAPTURAS opcional aponta para uma pasta nova de capturas.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const { chromium } = require("playwright");

const read = file => fs.readFileSync(path.join(__dirname, file), "utf8");
const html = read("fixtures/webmail.html");
const modern = read("../src/site_modern.js");
const dark = read("../src/site_dark.js");
const url = "https://webmail.invalid/";

// Contraste do texto sobre a célula opaca da linha selecionada (sRGB).
function contrast({ selected }) {
  const [fg, bg] = [selected[2][2], selected[1][0]].map(color => {
    assert.match(color, /^rgb\(\d+, \d+, \d+\)$/);
    const [r, g, b] = color.match(/\d+/g).map(value => {
      const c = Number(value) / 255;
      return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
    });
    return r * 0.2126 + g * 0.7152 + b * 0.0722;
  });
  return (Math.max(fg, bg) + 0.05) / (Math.min(fg, bg) + 0.05);
}

function inspect() {
  const $ = selector => document.querySelector(selector);
  const style = (selector, pseudo) => getComputedStyle($(selector), pseudo);
  const paint = selector => {
    const s = style(selector);
    return [s.backgroundColor, s.backgroundImage, s.color, s.boxShadow, s.borderRadius];
  };
  const icon = (selector, pseudo) => {
    const s = style(selector, pseudo);
    return [s.content, s.backgroundImage, s.backgroundPosition, s.backgroundSize, s.width, s.height];
  };
  const search = $("#quicksearchbox");
  const geometry = {};
  for (const selector of [
    "#topline", "#topnav", "#messagetoolbar", ".toolbar .button", "#quicksearchbox",
    "#messagessearchfilter", "#mailboxcontainer", "#mailboxlist a", "#folderlist-footer",
    ".splitter", "#mailview-top", "#messagelistcontainer", "#messagelist tr", "#messagelist th",
    "#messagelistfooter", "#mailview-bottom", "#messagecontframe",
  ]) {
    geometry[selector] = Array.from(document.querySelectorAll(selector), el => {
      const r = el.getBoundingClientRect();
      return [r.x, r.y, r.width, r.height];
    });
  }
  return {
    stable: {
      geometry, scroll: $("#messagelistcontainer").scrollTop,
      focus: document.activeElement.id, value: search.value,
      selection: [search.selectionStart, search.selectionEnd, search.selectionDirection],
      filter: $("#messagessearchfilter").value,
      selected: $("tr.selected a").hash,
      links: Array.from(document.links, a => a.href),
      icons: [icon(".checkmail", "::before"), icon(".attachment")],
      disabled: [style(".reply").pointerEvents, style(".reply").opacity],
      alert: [$(".warning").innerText, $(".warning").checkVisibility(), $(".warning").getAttribute("role")],
      preview: $("#messagecontframe").contentDocument.body.innerHTML,
      site: style("body").getPropertyValue("--test-site"),
    },
    panels: ["#mailboxcontainer", "#mailview-top", "#topnav", "#messagelistfooter"].map(paint),
    spacing: {
      left: style("tr.selected td:first-child").borderTopLeftRadius,
      right: style("tr.selected td:last-child").borderBottomRightRadius,
      gap: style("tr.selected td.subject").boxShadow,
      panel: style("#messagelist").backgroundColor,
      folder: style("#mailboxlist .selected a").boxShadow,
    },
    selected: [paint("tr.selected"), paint("tr.selected td.subject"), paint("tr.selected a")],
    ordinary: [paint("tr.odd:not(.selected)"), paint("tr.odd:not(.selected) td.subject"), paint("tr.odd:not(.selected) a")],
    unread: style("tr.unread a").fontWeight,
    alert: paint(".warning"),
    canvas: style("body").backgroundColor,
    sheets: document.adoptedStyleSheets.length,
  };
}

test("Webmail mantém controles, geometria e seleção nas duas ordens de ativação", async t => {
  const output = process.env.VH_WEBMAIL_CAPTURAS;
  if (output) fs.mkdirSync(output);
  const browser = await chromium.launch({ channel: "msedge", headless: true });
  t.after(() => browser.close());
  t.diagnostic("Edge " + browser.version());
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 }, serviceWorkers: "block" });
  page.setDefaultTimeout(5000);
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.route("**/*", route => route.request().url() === url
    ? route.fulfill({ contentType: "text/html; charset=utf-8", body: html })
    : route.abort());
  await page.goto(url);
  await page.evaluate(() => {
    const sheet = new CSSStyleSheet();
    sheet.replaceSync("body { --test-site: ativo }");
    document.adoptedStyleSheets = [sheet];
    document.querySelector("#messagelistcontainer").scrollTop = 27;
  });
  await page.getByLabel("Filtro").selectOption({ label: "Não lidas" });
  await page.keyboard.press("Tab");
  const search = page.getByLabel("Pesquisar");
  await search.fill("amostra técnica");
  await search.evaluate(input => input.setSelectionRange(2, 8, "backward"));
  const shot = async name => page.screenshot({
    caret: "hide", path: output ? path.join(output, name + ".png") : undefined,
  });
  const baseline = await page.evaluate(inspect);
  assert.equal(baseline.stable.focus, "quicksearchbox");
  assert.deepEqual(baseline.stable.selection, [2, 8, "backward"]);
  assert.equal(baseline.stable.scroll, 27);
  assert.equal(baseline.stable.alert[1], true);
  assert.ok(baseline.stable.icons.every(icon => icon[1].startsWith("url(")));
  const original = await shot("original");
  const toggle = async (source, enabled) => {
    await page.evaluate(source + (enabled ? "(true,true)" : "(false)"));
    const snapshot = await page.evaluate(inspect);
    assert.deepEqual(snapshot.stable, baseline.stable);
    return snapshot;
  };
  const light = await toggle(modern, true);
  const changed = await shot("moderno");
  assert.ok(!original.equals(changed), "Nenhum pixel alterado pelo modo automático");
  assert.notDeepEqual(light.panels, baseline.panels, "Painéis sem alteração visual");
  assert.notDeepEqual(light.selected, baseline.selected, "Seleção sem alteração visual");
  assert.notDeepEqual(light.selected, light.ordinary, "Seleção indistinguível");
  assert.ok(Number(light.unread) >= 600);
  assert.deepEqual(light.alert, baseline.alert);
  assert.deepEqual(await toggle(modern, true), light);

  const combined = await toggle(dark, true);
  for (const { spacing, ordinary } of [light, combined]) {
    assert.ok(parseFloat(spacing.left) >= 8 && parseFloat(spacing.right) >= 8);
    assert.notEqual(ordinary[1][0], spacing.panel, "Linhas comuns coladas ao fundo");
    assert.ok(spacing.gap.includes(spacing.panel));
    assert.match(spacing.gap, /1px .*inset/);
    assert.match(spacing.gap, /-1px .*inset/);
    assert.match(spacing.folder, /3px inset/);
  }
  assert.notEqual(combined.canvas, light.canvas);
  assert.notDeepEqual(combined.selected, combined.ordinary);
  assert.ok(contrast(light) > contrast(baseline));
  assert.ok(contrast(light) >= 4.5 && contrast(combined) >= 4.5);
  t.diagnostic("Contraste da linha selecionada (original, moderno, moderno + escuro) " +
    [baseline, light, combined].map(s => contrast(s).toFixed(2)).join(" / "));
  await shot("moderno-escuro");
  const darkOnly = await toggle(modern, false);
  assert.notDeepEqual(combined.panels, darkOnly.panels);
  assert.deepEqual(combined.alert, darkOnly.alert);
  assert.deepEqual(await toggle(dark, false), baseline);
  assert.deepEqual(await toggle(dark, true), darkOnly);
  assert.deepEqual(await toggle(modern, true), combined);
  assert.deepEqual(await toggle(dark, false), light);
  assert.deepEqual(await toggle(modern, false), baseline);
  assert.ok(original.equals(await shot("restaurado")), "Desligar deixou resíduos visuais");

  await toggle(modern, true);
  await page.getByRole("link", { name: "Amostra sintética 4", exact: true }).click();
  assert.equal(page.url(), url + "#amostra-4");
  assert.equal(await page.locator("tr.selected a").getAttribute("href"), "#amostra-4");
  await page.getByRole("link", { name: "Entrada" }).focus();
  await page.keyboard.press("Tab");
  assert.ok(await page.getByRole("link", { name: "Rascunhos" }).evaluate(link =>
    link.matches(":focus-visible") && parseFloat(getComputedStyle(link).outlineWidth) >= 2));
  await page.keyboard.press("Enter");
  assert.equal(page.url(), url + "#rascunhos");
  await page.getByRole("link", { name: "Escrever" }).click();
  assert.equal(page.url(), url + "#novo");
  await page.goBack();
  assert.equal(page.url(), url + "#rascunhos");
  await page.evaluate(modern + "(false)");
  await page.evaluate(() => {
    const editor = document.createElement("textarea");
    editor.id = "composebody";
    document.querySelector("#mainscreen").append(editor);
    editor.focus();
  });
  const compose = await page.evaluate(inspect);
  await page.evaluate(modern + "(true,true)");
  assert.deepEqual(await page.evaluate(inspect), compose, "A composição recebeu o tema da lista");
  assert.deepEqual(errors, []);
});
