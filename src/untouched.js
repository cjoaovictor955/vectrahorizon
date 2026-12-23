// A single document-local bit. No input data crosses to the host.
(() => {
  if (window !== window.top || location.protocol !== "https:") return;
  const guard = new AbortController();
  const options = { capture: true, passive: true, signal: guard.signal };
  const touched = () => guard.abort();
  for (const type of ["pointerdown", "keydown", "wheel", "beforeinput", "input",
                      "change", "paste", "drop", "submit", "play"]) {
    window.addEventListener(type, touched, options);
  }
  // Missing installation or any interaction leaves the probe uncancelled.
  window.addEventListener("vh:untouched", event => event.preventDefault(),
      {signal: guard.signal, capture: true});
})();
