// Evaluated only on explicit opt-in, in the top-level document of this origin.
((origin, percent) => {
  if (window !== window.top || location.origin !== origin ||
      !Number.isInteger(percent) || percent < 0 || percent > 500) return;

  const key = Symbol.for("VectraHorizon.volume");
  if (window[key]) return window[key](percent);
  if (percent === 100) return;

  const routed = new WeakSet();
  const reduced = new WeakMap();
  let factor = 1;
  let attached = false;
  let context, gain, resuming;
  const events = ["loadedmetadata", "play", "playing"];

  function boostable(media) {
    // createMediaElementSource permanently reroutes the element. A no-CORS
    // network response can become silent, including after a redirect.
    if (media.srcObject || media.mediaKeys || !media.currentSrc ||
        media.readyState < 1 || media.paused || !window.AudioContext) return false;
    const url = new URL(media.currentSrc);
    return url.protocol === "data:" || (url.protocol === "blob:" && url.origin === origin) ||
      (media.crossOrigin !== null && /^https?:$/.test(url.protocol));
  }

  function connect(media) {
    if (!context) {
      context = new AudioContext();
      gain = context.createGain();
      gain.gain.value = factor;
      gain.connect(context.destination);
    }
    // Never take over playback while autoplay policy blocks this context.
    if (context.state !== "running") {
      if (!resuming) {
        resuming = context.resume().then(() => {
          resuming = null;
          if (factor > 1 && context?.state === "running") scan();
        }, () => { resuming = null; });
      }
      return;
    }
    context.createMediaElementSource(media).connect(gain);
    routed.add(media);
    attached = true;
  }

  function adjust(media) {
    if (!(media instanceof HTMLMediaElement) || routed.has(media)) return;
    // Preserve the player's own level, including changes since our last edit.
    const previous = reduced.get(media);
    const base = previous?.applied === media.volume ? previous.base : media.volume;
    const applied = base * Math.min(factor, 1);
    if (media.volume !== applied) media.volume = applied;
    if (factor < 1) reduced.set(media, {base, applied});
    else reduced.delete(media);
    if (factor > 1 && boostable(media)) {
      try {
        connect(media);
      } catch (error) {
        // Players already using their own source node cannot be rerouted.
        if (error.name !== "InvalidStateError") console.warn("Web Audio", error.name);
      }
    }
  }

  function scan() {
    for (const media of document.querySelectorAll("audio,video")) adjust(media);
  }
  function changed(event) { adjust(event.target); }
  function reset() { set(100); }
  function set(value) {
    if (!Number.isInteger(value) || value < 0 || value > 500) return;
    factor = value / 100;
    // A previously routed element needs the live graph even at unity gain.
    if (gain) gain.gain.value = factor;
    if (factor === 1) {
      for (const type of events) document.removeEventListener(type, changed, true);
      window.removeEventListener("pagehide", reset);
      if (!attached) {
        context?.close();
        delete window[key];
      }
    } else {
      for (const type of events) document.addEventListener(type, changed, true);
      window.addEventListener("pagehide", reset);
    }
    scan();
  }
  Object.defineProperty(window, key, {value: set, configurable: true});
  set(percent);
})
