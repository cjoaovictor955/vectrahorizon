// Only Google Search and its callout frame. Never click a button, change a
// checkbox, touch storage or submit a preference on behalf of the user.
(() => {
  if (location.protocol !== 'https:' ||
      !/^(?:(?:www|ogs)\.)?google\.(?:com|cat|(?:com\.|co\.)?[a-z]{2})\.?$/i.test(location.hostname) ||
      /^\/(?:chrome|accounts|recaptcha)(?:\/|$)/i.test(location.pathname)) return;

  const promo = '[aria-describedby~="promo_desc_id"],[aria-labelledby~="promo_title_id"]';
  const panel = promo + ',dialog,[role="dialog"],[role="alertdialog"]';
  const controls = 'button,[role="button"],a[href]';
  const declined = /(?:não usar o chrome|não quero o chrome|don['’]t use chrome|no thanks|continuar sem o chrome)/i;
  const download = /(?:(?:baixar|baixe|instalar|instale|usar|use|obter)(?: o)? (?:google )?chrome|(?:download|get|choose|switch to|use) (?:google )?chrome)\b/i;
  const headline = /(?:chrome,? o navegador (?:desenvolvido|criado) pelo google|browser built by google|chrome is (?:a |the )?browser from google)/i;
  const text = el => (el.textContent.trim() || el.getAttribute('aria-label') || '').replace(/\s+/g,' ');

  function offerText(box) {
    if (!box || box === document.body || box === document.documentElement ||
        (box.hidden && box.style.display === 'none') ||
        box.closest('article,#search,[role="search"]') || box.matches('main,[role="main"]') ||
        box.querySelector('input:not([type="checkbox"]):not([type="hidden"]),textarea,[role="search"],[contenteditable="true"],main,article')) return;
    const copy = text(box);
    if (copy.length > 2600 || !/chrome/i.test(copy)) return;
    const actions = box.querySelectorAll(controls);
    if (actions.length > 12) return;
    let yes = false, no = false;
    for (const action of actions) {
      const label = text(action);
      if (declined.test(label)) no = true;
      else if (download.test(label)) yes = true;
    }
    // A product name or an ordinary search result is insufficient evidence.
    if (!(yes && (no || headline.test(copy))) &&
        !(headline.test(copy) && declined.test(copy)) &&
        !(box.matches(promo) && (headline.test(copy) || yes))) return;
    return copy;
  }

  function hide(box) {
    if (box.matches('dialog[open]')) {
      // A hidden modal can otherwise keep the rest of the page inert.
      box.remove();
    } else {
      box.hidden = true;
      box.style.setProperty('display', 'none', 'important');
    }
  }

  function inspect(el, seen) {
    const box = el.closest(panel);
    if (box) {
      if (!seen.has(box) && offerText(box)) hide(box);
      seen.add(box);
      return;
    }
    // Either action may arrive last. A row of buttons alone can match the
    // offer, so prefer the nearest card with its heading or reporting option.
    const button = el.closest(controls);
    if (!button || seen.has(button) || button.closest('[hidden],article,#search,[role="search"]')) return;
    seen.add(button);
    const label = text(button);
    if (!declined.test(label) && !download.test(label)) return;
    let candidate;
    let ancestor = button.parentElement;
    for (let i = 0; i < 6 && ancestor && ancestor !== document.body; i++, ancestor = ancestor.parentElement) {
      if (ancestor.matches('main,[role="main"]') || ancestor.querySelector(panel)) break;
      const copy = offerText(ancestor);
      if (!copy) {
        if (candidate) break;
        continue;
      }
      if (headline.test(copy) || ancestor.querySelector('h1,h2,h3,[role="heading"],input[type="checkbox"]')) {
        candidate = ancestor;
        break;
      }
      candidate ??= ancestor;
    }
    if (candidate) hide(candidate);
  }

  // Only inspect inserted fragments. Batch dialog checks and skip script
  // payloads, general text changes and normal search results.
  const selector = panel + ',' + controls;
  const observer = new MutationObserver(changes => {
    const seen = new Set();
    function changedText(node) {
      const parent = node.parentElement;
      if (parent && !parent.matches('script,style,noscript') &&
          /chrome|no thanks/i.test(node.data)) inspect(parent, seen);
    }
    for (const change of changes) {
      if (change.type === 'characterData') changedText(change.target);
      for (const node of change.addedNodes) {
        if (node.nodeType === Node.TEXT_NODE) {
          changedText(node);
        } else if (node.nodeType === Node.ELEMENT_NODE && node.isConnected) {
          if (node.matches('script,style,noscript,link,meta') || node.closest('#search,article')) continue;
          if (node.matches(selector) || !node.childElementCount) inspect(node, seen);
          if (node.childElementCount) {
            for (const child of node.querySelectorAll(selector)) inspect(child, seen);
          }
        }
      }
    }
  });
  observer.observe(document, {subtree:true, childList:true, characterData:true});
  if (document.documentElement) {
    const seen = new Set();
    for (const el of document.querySelectorAll(selector)) inspect(el, seen);
  }
})();
