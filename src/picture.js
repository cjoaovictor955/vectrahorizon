// Expose transport controls only while a real video is in native PiP.
// No timers, page-to-host messages or storage.
(() => {
  if (!/^https?:$/.test(location.protocol) || !document.pictureInPictureEnabled ||
      !navigator.mediaSession?.setActionHandler) return;

  const session = navigator.mediaSession;
  const set = session.setActionHandler;
  const actions = new Set(['previoustrack', 'nexttrack', 'seekbackward', 'seekforward', 'seekto', 'skipad']);
  const site = new Map();
  const active = new Map();
  // Media Session has no getter. Track just the actions we temporarily replace
  // so even changes made by the site during PiP are restored on exit.
  if (!Reflect.defineProperty(session, 'setActionHandler', {
    configurable: true, writable: true,
    value: function(action, handler) {
      const result = set.apply(this, arguments);
      if (this === session && actions.has(action)) {
        site.set(action, handler);
        if (active.has(action)) set.call(this, action, active.get(action));
      }
      return result;
    }
  })) return;

  function assign(action, handler) {
    if (!actions.has(action) || active.get(action) === handler) return;
    try {
      set.call(session, action, handler ?? site.get(action) ?? null);
      if (handler) active.set(action, handler);
      else active.delete(action);
    } catch (error) {
      // Some runtimes omit individual actions, notably skipad.
      if (!(error instanceof TypeError)) throw error;
      actions.delete(action);
    }
  }

  const youtube = location.protocol === 'https:' &&
      /(^|\.)youtube(?:-nocookie)?\.com$/i.test(location.hostname);
  function skipButton(player) {
    for (const button of player.querySelectorAll(
        'button.ytp-skip-ad-button,button.ytp-ad-skip-button,button.ytp-ad-skip-button-modern')) {
      if (!button.form && !button.matches(':disabled') &&
          !button.closest('[inert],[hidden],[aria-hidden="true"],[aria-disabled="true"]') &&
          button.offsetWidth && button.offsetHeight &&
          button.checkVisibility({checkOpacity: true, checkVisibilityCSS: true})) return button;
    }
  }

  let finish;
  document.addEventListener('enterpictureinpicture', event => {
    const video = event.target;
    if (!event.isTrusted || !(video instanceof HTMLVideoElement) ||
        document.pictureInPictureElement !== video) return;
    finish?.();
    const stop = new AbortController();
    const options = {signal: stop.signal};
    const current = () => document.pictureInPictureElement === video && !stop.signal.aborted;
    const ad = () => youtube && video.closest('.html5-video-player.ad-showing');
    function skip() {
      const player = current() && ad();
      if (player) skipButton(player)?.click();
    }
    function seek(time, delta) {
      // Relative jumps stay in the current range. Absolute positions can
      // select another available range, but never a gap between ranges.
      const ranges = video.seekable;
      for (let i = 0; i < ranges.length; i++) {
        const start = ranges.start(i), end = ranges.end(i);
        if (time >= start && time <= end) {
          video.currentTime = Math.max(start, Math.min(end, time + delta));
          break;
        }
      }
    }
    function jump(direction, offset = 10) {
      if (!current() || ad() || !Number.isFinite(video.duration) ||
          !Number.isFinite(offset) || offset <= 0) return;
      seek(video.currentTime, direction * offset);
    }
    const forward = details => jump(1, details?.seekOffset);
    const backward = details => jump(-1, details?.seekOffset);
    function transport(details) {
      if (!current() || ad()) return;
      const original = site.get(details.action);
      if (original) return original.call(session, details);
      if (details.action === 'seekto') {
        if (Number.isFinite(video.duration) && Number.isFinite(details.seekTime)) {
          seek(details.seekTime, 0);
        }
      } else {
        jump(details.action === 'nexttrack' ? 1 : -1);
      }
    }
    function update() {
      if (!current()) return;
      const player = ad();
      const canSkip = player && skipButton(player);
      const canSeek = !player && Number.isFinite(video.duration) && video.seekable.length;
      // Some WebView2 layouts accept skipad but only draw the track buttons.
      assign('skipad', canSkip ? skip : undefined);
      assign('nexttrack', canSkip ? skip : canSeek ? transport : undefined);
      assign('previoustrack', canSeek ? transport : undefined);
      assign('seekto', canSeek ? transport : undefined);
      assign('seekforward', canSeek ? forward : undefined);
      assign('seekbackward', canSeek ? backward : undefined);
    }
    finish = () => {
      stop.abort();
      for (const action of active.keys()) assign(action, undefined);
      finish = undefined;
    };
    video.addEventListener('leavepictureinpicture', finish, options);
    window.addEventListener('pagehide', finish, options);
    for (const type of ['timeupdate', 'durationchange', 'progress', 'playing']) {
      video.addEventListener(type, update, options);
    }
    update();
  }, true);
})();
