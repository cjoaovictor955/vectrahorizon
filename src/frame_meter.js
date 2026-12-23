// Opt-in cadence of the top-level document, not GPU presentation statistics.
(() => {
  const end = 'vectrahorizon-stop-meter';
  window.dispatchEvent(new Event(end));
  const badge = document.createElement('div');
  badge.style.cssText = 'position:fixed;z-index:2147483647;right:14px;top:14px;pointer-events:none;padding:6px 10px;border-radius:9px;background:#0b1122df;color:#acffe6;font:600 12px/1.4 system-ui;font-variant-numeric:tabular-nums';
  badge.textContent = 'FPS …';
  badge.setAttribute('aria-hidden', 'true');
  document.documentElement.appendChild(badge);
  let frame, start, count;
  function tick(now) {
    if (!badge.isConnected) return stop();
    const elapsed = now - start;
    count++;
    if (elapsed >= 1000) {
      badge.textContent = Math.round(count * 1000 / elapsed) + ' FPS  ·  ' + (elapsed / count).toFixed(1) + ' ms';
      start = now;
      count = 0;
    }
    frame = requestAnimationFrame(tick);
  }
  function visibility() {
    cancelAnimationFrame(frame);
    if (document.hidden) return;
    count = 0;
    start = performance.now();
    frame = requestAnimationFrame(tick);
  }
  function stop() {
    cancelAnimationFrame(frame);
    badge.remove();
    document.removeEventListener('visibilitychange', visibility);
    window.removeEventListener('pagehide', stop);
    window.removeEventListener(end, stop);
  }
  document.addEventListener('visibilitychange', visibility);
  window.addEventListener('pagehide', stop);
  window.addEventListener(end, stop);
  visibility();
})();
