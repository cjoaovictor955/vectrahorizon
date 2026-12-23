// Defense in depth in each document. Native profile and request restrictions
// remain authoritative even if the page gets a different JS execution context.
(() => {
    const fix = (obj, key, value) => Reflect.defineProperty(obj, key, {
        value, configurable: false, writable: false
    });
    for (const key of ['RTCPeerConnection', 'webkitRTCPeerConnection',
                       'showSaveFilePicker', 'showOpenFilePicker', 'showDirectoryPicker',
                       'PaymentRequest', 'WebTransport']) {
        if (key in window) fix(window, key, undefined);
    }
    fix(window, 'print', () => {});
    fix(Navigator.prototype, 'globalPrivacyControl', true);
    fix(Navigator.prototype, 'sendBeacon', () => false);
    fix(Navigator.prototype, 'clipboard', undefined);
    for (const type of ['copy', 'cut', 'dragstart']) {
        window.addEventListener(type, (e) => {
            e.preventDefault();
            e.stopImmediatePropagation();
        }, true);
    }
})();
