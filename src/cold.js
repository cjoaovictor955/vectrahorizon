// Return only false (keep), 1 (ordinary) or 2 (cheap to reload).
// Never send timing values, text, URLs or form values to the browser.
(() => {
  // Shared Wasm memory may hold a worker's only copy of a calculation.
  // A suspended isolated page can resume it. Recreating its view cannot.
  if (!document.hidden || document.prerendering || window.crossOriginIsolated ||
      document.readyState !== "complete" ||
      window.dispatchEvent(new Event("vh:untouched", {cancelable: true})) || scrollX || scrollY ||
      document.designMode !== "off" || history.length > 1 ||
      document.getSelection()?.isCollapsed !== true ||
      // Editors and drawings can have in-memory content without form edits.
      document.querySelector('iframe,frame,object,embed,canvas,textarea,[contenteditable],[role=application],[role=textbox],input[type=password],input[type=file]')) return false;
  // Exclude hidden-type fields before building the list. An editable
  // input hidden by CSS or the hidden attribute still needs inspection.
  for (const node of document.querySelectorAll("input:not([type=hidden]), select, audio, video")) {
    const name = node.localName;
    if (name === "select") {
      // Index zero alone can't rule out additional selections or a changed default.
      if (node.multiple || node.size > 1 || node.selectedIndex !== 0 ||
          node.querySelector("option[selected]:not(:checked)")) return false;
    } else if (name === "input") {
      if (node.indeterminate || node.value !== node.defaultValue ||
          node.checked !== node.defaultChecked) return false;
    } else if (!node.paused || node.currentTime > 0 || node.srcObject) return false;
  }
  // A small static page that finished quickly is a better early candidate
  // than a site that must fetch and execute scripts again. Missing timing
  // data never accelerates release. Always check user state first.
  if (document.scripts[0]) return 1;
  const navigation = performance.getEntriesByType("navigation")[0];
  return navigation?.duration > 0 &&
         navigation.duration <= 250 ? 2 : 1;
})()
