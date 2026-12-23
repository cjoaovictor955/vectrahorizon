// Return only false (keep), 1 (ordinary) or 2 (cheap to reload).
// Never send timing values, text, URLs or form values to the browser.
(() => {
  // Shared Wasm memory may hold a worker's only copy of a calculation.
  // A suspended isolated page can resume it. Recreating its view cannot.
  if (!document.hidden || document.prerendering || window.crossOriginIsolated ||
      document.readyState !== "complete" ||
      window.dispatchEvent(new Event("vh:untouched", {cancelable: true})) || scrollX || scrollY ||
      document.designMode !== "off" || history.length > 1 ||
      // Editors and drawings can have in-memory content without form edits.
      document.querySelector('iframe,frame,object,embed,canvas,textarea,[contenteditable],[role=application],[role=textbox],input[type=password],input[type=file]') ||
      document.getSelection()?.isCollapsed !== true) return false;
  for (const input of document.querySelectorAll("input, select")) {
    if (input instanceof HTMLSelectElement) {
      if (input.selectedIndex > 0) return false;
    } else if (input.type !== "hidden" &&
        (input.value !== input.defaultValue || input.checked !== input.defaultChecked)) return false;
  }
  for (const media of document.querySelectorAll("audio, video")) {
    if (!media.paused || media.currentTime > 0 || media.srcObject) return false;
  }
  // A small static page that finished quickly is a better early candidate
  // than a site that must fetch and execute scripts again. Missing timing
  // data never accelerates release. Always check user state first.
  const navigation = performance.getEntriesByType("navigation")[0];
  return !document.scripts.length && navigation?.duration > 0 &&
         navigation.duration <= 250 ? 2 : 1;
})()
