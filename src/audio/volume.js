// Evaluated only on explicit opt-in, in the top-level document of this origin.
((origin, percent) => {
  if (window !== window.top || location.origin !== origin ||
      !Number.isInteger(percent) || percent < 0 || percent > 500) return;

  const key = Symbol.for("VectraHorizon.volume");
  if (window[key]) return window[key](percent);
  if (percent === 100) return;

  const routed = new WeakSet();
  let reduced, owned;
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

  function releaseUnused() {
    if (!context || attached || (resuming && factor > 1)) return;
    context.close();
    context = gain = resuming = undefined;
  }

  function resume() {
    if (resuming) return;
    const pending = context;
    resuming = context.resume().then(() => {
      if (pending !== context) return;
      resuming = null;
      if (factor > 1 && context.state === "running") scan();
      else releaseUnused();
    }, () => {
      if (pending !== context) return;
      resuming = null;
      releaseUnused();
    });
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
      resume();
      return;
    }
    let source;
    try {
      source = context.createMediaElementSource(media);
    } catch (error) {
      // An element already routed by the player cannot have a second source.
      if (error.name !== "InvalidStateError") throw error;
      (owned ??= new WeakSet()).add(media);
      return;
    }
    source.connect(gain);
    routed.add(media);
    attached = true;
  }

  function adjust(media) {
    if (!(media instanceof HTMLMediaElement)) return;
    if (routed.has(media)) {
      if (factor !== 1 && context.state === "suspended" && !media.paused) resume();
      return;
    }
    // Preserve the player's own level, including changes since our last edit.
    const previous = reduced?.get(media);
    if (factor < 1 || previous) {
      const volume = media.volume;
      const base = previous?.applied === volume ? previous.base : volume;
      const applied = base * Math.min(factor, 1);
      if (volume !== applied) media.volume = applied;
      if (factor < 1) reduced.set(media, {base, applied});
      else reduced.delete(media);
    }
    if (factor > 1 && !owned?.has(media) && boostable(media)) {
      try {
        connect(media);
      } catch (error) {
        console.warn("Web Audio", error.name);
      }
    }
  }

  function scan() {
    for (const media of document.querySelectorAll("audio,video")) adjust(media);
    releaseUnused();
  }
  function changed(event) {
    adjust(event.target);
    releaseUnused();
  }
  function reset() { set(100); }
  function set(value) {
    if (!Number.isInteger(value) || value < 0 || value > 500) return;
    factor = value / 100;
    if (factor < 1) reduced ??= new WeakMap();
    // A previously routed element needs the live graph even at unity gain.
    if (gain) gain.gain.value = factor;
    if (factor === 1) {
      for (const type of events) document.removeEventListener(type, changed, true);
      window.removeEventListener("pagehide", reset);
      if (!attached) {
        releaseUnused();
        delete window[key];
      }
      // Boost alone only touched the shared gain. A prior reduction may
      // still need undoing, even on a player reinserted since the boost.
      if (!reduced) return;
    } else {
      for (const type of events) document.addEventListener(type, changed, true);
      window.addEventListener("pagehide", reset);
    }
    scan();
  }
  Object.defineProperty(window, key, {value: set, configurable: true});
  set(percent);
})
