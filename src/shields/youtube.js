// Local player policy. No code from filter subscriptions, no IPC or storage.
(() => {
  if (window !== top || location.protocol !== 'https:' || location.port ||
      !/^(?:(?:www|m|music)\.)?youtube\.com$|^www\.youtube-nocookie\.com$/.test(location.hostname)) return;

  const pause = Symbol.for('vh-pause-player');
  if (window[pause]) {
    delete window[pause];
    return;
  }
  const keys = ['adPlacements', 'adSlots', 'playerAds'];
  const player = value => {
    if (!value || typeof value !== 'object' ||
        !(value.videoDetails || value.streamingData || value.playabilityStatus)) return false;
    let changed = false;
    for (const key of keys) {
      if (Object.hasOwn(value, key) && Reflect.deleteProperty(value, key)) changed = true;
    }
    return changed;
  };
  function clean(data, fromStream = false) {
    let changed = false;
    const check = value => {
      // A decoder reading response.body directly loses the request URL.
      // Require both player identifiers in that case.
      if (fromStream && !(value?.videoDetails?.videoId && value.streamingData)) return;
      if (player(value)) changed = true;
    };
    // Only known player envelopes. Never traverse comments, captions or playlist items.
    const inspect = item => {
      check(item);
      check(item?.playerResponse);
      check(item?.endpoint?.watchEndpoint?.unserializedPrefetchData?.playerResponse);
      const sequence = item?.reelWatchSequenceResponse ?? item;
      const entries = sequence?.entries;
      if (!fromStream && Array.isArray(entries)) {
        const keep = entries.filter(entry => entry?.command?.reelWatchEndpoint?.adClientParams?.isAd !== true);
        if (keep.length !== entries.length) {
          sequence.entries = keep;
          changed = true;
        }
      }
    };
    if (Array.isArray(data)) {
      for (let i = 0; i < Math.min(32, data.length); i++) inspect(data[i]);
    } else inspect(data);
    return changed;
  }
  const endpoint = /^https:\/\/(?:(?:(?:www|m|music)\.)?youtube\.com|www\.youtube-nocookie\.com)\/(?:youtubei\/v1\/(?:player|next|navigation\/resolve_url|get_watch|reel\/reel_watch_sequence)|get_watch|watch|playlist)(?:[?#]|$)/;
  const parse = JSON.parse;
  function filter(value) {
    if (typeof value !== 'string') {
      clean(value);
      return value;
    }
    if (value.length > 8 * 1024 * 1024 || !/"(?:adPlacements|adSlots|playerAds|adClientParams)"\s*:/.test(value))
      return value;
    const prefix = value.match(/^\)\]\}'\s*/)?.[0] ?? '';
    try {
      const data = parse(value.slice(prefix.length));
      if (clean(data)) return prefix + JSON.stringify(data);
    } catch {
      // Non-JSON and streamed/partial responses must remain byte-for-byte intact.
    }
    return value;
  }

  // Document-created scripts run before the inline player bootstrap. The
  // native pause script can undo these descriptors before site code runs.
  const undo = [];
  function replace(obj, key, descriptor) {
    const old = Object.getOwnPropertyDescriptor(obj, key);
    if (old && !old.configurable) return;
    Object.defineProperty(obj, key, descriptor);
    undo.push(() => old ? Object.defineProperty(obj, key, old) : Reflect.deleteProperty(obj, key));
  }
  let initial;
  replace(window, 'ytInitialPlayerResponse', {
    configurable: true, enumerable: true,
    get() { player(initial); return initial; },
    set(value) { player(value); initial = value; }
  });
  replace(JSON, 'parse', {
    value: function(text, reviver) {
      const data = parse(text, reviver);
      // Leave custom deserializers alone. Inspect parsed objects, not the
      // entire input string, so unrelated traffic needs no additional scan.
      if (!reviver && data && typeof data === 'object') clean(data, true);
      return data;
    }
  });
  for (const key of ['json', 'text']) {
    const read = Response.prototype[key];
    replace(Response.prototype, key, {
      value: function(...args) {
        const result = read.apply(this, args);
        return endpoint.test(this.url) ? result.then(filter) : result;
      }
    });
  }
  // Players often read the same text through both XHR properties in one
  // callback. Share only one short, changed string until the stack unwinds.
  // Always invoke the native getter first (responseType, errors and reuse).
  let recent;
  const defer = queueMicrotask;
  function forgetResponse() { recent = undefined; }
  for (const key of ['response', 'responseText']) {
    const read = Object.getOwnPropertyDescriptor(XMLHttpRequest.prototype, key)?.get;
    if (!read) continue;
    replace(XMLHttpRequest.prototype, key, {
      get() {
        const value = read.call(this);
        if (this.readyState !== 4 || !endpoint.test(this.responseURL)) return value;
        if (recent && recent.request === this && recent.input === value) return recent.output;
        const output = filter(value);
        if (typeof value === 'string' && value.length <= 512 * 1024 && output !== value) {
          if (!recent) defer(forgetResponse);
          recent = {request: this, input: value, output};
        }
        return output;
      }
    });
  }

  // A playable ad can still arrive separately. Use only an actual, visible
  // skip control on an ad player. Never seek, mute, speed up or start the video.
  const skipped = new WeakMap();
  const waiting = new WeakMap();
  function trySkip(box, video) {
    for (const button of box.querySelectorAll(
        'button.ytp-skip-ad-button,button.ytp-ad-skip-button,button.ytp-ad-skip-button-modern')) {
      if (button.form || button.matches(':disabled') ||
          button.closest('[inert],[hidden],[aria-hidden="true"],[aria-disabled="true"]') ||
          !button.offsetWidth || !button.offsetHeight ||
          !button.checkVisibility({checkOpacity:true, checkVisibilityCSS:true})) continue;
      if (skipped.get(video) !== button) {
        skipped.set(video, button);
        button.click();
      }
      return true;
    }
    skipped.delete(video);
    return false;
  }
  function stopWaiting(video) {
    const observer = waiting.get(video);
    if (observer) {
      observer.disconnect();
      waiting.delete(video);
    }
  }
  function skip(event) {
    const video = event.target;
    if (!(video instanceof HTMLVideoElement)) return;
    const box = video.closest('.html5-video-player.ad-showing');
    if (!box || event.type === 'loadstart' || event.type === 'emptied') {
      stopWaiting(video);
      skipped.delete(video);
      return;
    }
    if (trySkip(box, video) || event.type === 'playing') {
      stopWaiting(video);
      return;
    }
    if (waiting.has(video) || (event.type !== 'waiting' && event.type !== 'stalled')) return;
    // A buffering ad can enable its button without another timeupdate.
    // Watch only this player until the control appears or playback changes.
    const observer = new MutationObserver(() => {
      if (!video.isConnected || video.closest('.html5-video-player.ad-showing') !== box || trySkip(box, video))
        stopWaiting(video);
    });
    waiting.set(video, observer);
    observer.observe(box, {
      childList: true, subtree: true,
      attributeFilter: ['disabled', 'aria-disabled', 'hidden', 'aria-hidden', 'inert', 'class', 'style']
    });
  }
  const events = ['playing','timeupdate','loadedmetadata','loadstart','emptied','waiting','stalled'];
  for (const type of events) document.addEventListener(type, skip, true);
  function restorePlayer() {
    if (document.readyState !== 'loading' || !window[pause]) return;
    delete window[pause];
    for (const type of events) document.removeEventListener(type, skip, true);
    for (const restore of undo) restore();
  }
  window.addEventListener('vh-pause-player', restorePlayer, {once:true});
  document.addEventListener('DOMContentLoaded', () => {
    window.removeEventListener('vh-pause-player', restorePlayer);
    undo.length = 0;
  }, {once:true});
})();
