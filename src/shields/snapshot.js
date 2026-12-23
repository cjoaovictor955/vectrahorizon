(() => {
  // Include common late slots before their first insertion. The Rust
  // engine still evaluates per-site exceptions and generic-hide policy.
  const classes = new Set(['adsbygoogle', 'ad-slot', 'ad-banner', 'ad-unit', 'advertisement-slot',
    'bloco-publicidade', 'sponsored', 'ad-container', 'ad-placeholder', 'ad-wrapper', 'publicidade', 'advertising']);
  const ids = new Set();
  const seen = new Set();
  const walker = document.createTreeWalker(document, NodeFilter.SHOW_ELEMENT);
  // Repeated cards can differ by just one or two classes. Learn a bounded
  // literal layout from two already scanned rows. Never compile page data
  // as a regular expression or carry it to a later document.
  let cards = 0, previous, layout;
  function learnCards(names) {
    if (previous.length !== names.length) return;
    let first = -1, second = -1;
    for (let j = 0; j < names.length; j++) {
      if (names[j] === previous[j]) continue;
      if (first < 0) first = j;
      else if (second < 0) second = j;
      else return;
    }
    if (first < 0) return;
    const head = first ? names.slice(0, first).join(' ') + ' ' : '';
    const end = second < 0 ? first : second;
    const tail = end + 1 < names.length ? ' ' + names.slice(end + 1).join(' ') : '';
    const gap = second < 0 ? '' : second === first + 1 ? ' ' :
      ' ' + names.slice(first + 1, second).join(' ') + ' ';
    return {head, gap, tail};
  }
  function card(raw, {head, gap, tail}) {
    if (!raw.startsWith(head) || !raw.endsWith(tail)) return false;
    const end = raw.length - tail.length;
    const cut = gap ? raw.indexOf(gap, head.length) : end;
    if (cut <= head.length || (gap && cut + gap.length >= end)) return false;
    const a = raw.slice(head.length, cut);
    const b = gap && raw.slice(cut + gap.length, end);
    if (/[\t\n\f\r ]/.test(a) || (b && /[\t\n\f\r ]/.test(b))) return false;
    classes.add(a);
    if (b) classes.add(b);
    return true;
  }
  let scan, sample, pattern, prefix, suffix, skipped = 0;
  let leading, trailing;
  // Learn a recurring run once. Both samples have already contributed their
  // tokens. Require literal separators or the actual edge of an attribute.
  function learn(names) {
    let start = 0, length = 0;
    for (let i = 0; i < names.length; i++) {
      length = names[i] === sample[i] ? length + 1 : 0;
      if (length > skipped) {
        skipped = length;
        start = i + 1 - length;
      }
    }
    prefix = start === 0;
    suffix = start + skipped === names.length;
    pattern = (prefix ? '' : ' ') + names.slice(start, start + skipped).join(' ') + (suffix ? '' : ' ');
  }
  function compile() {
    try {
      const module = new WebAssembly.Module(new Uint8Array([/*CLASS_BYTES*/]), {builtins: ['js-string']});
      const imports = {tokens: {add: (s, a, b) => classes.add(s.slice(a, b))}};
      return new WebAssembly.Instance(module, imports).exports.scan;
    } catch {
      // CSP, an older runtime or disabled Wasm must not disable filtering.
      return null;
    }
  }
  // Only pay for the module on pages with many distinct, dense class
  // attributes. Small lists and repeated cards need no Wasm instance.
  let dense = 0;
  for (let k = 0; k < 3500 && classes.size + ids.size < 2400; k++) {
    const el = walker.nextNode();
    if (!el) break;
    const id = el.id;
    if (id && id.length < 96 && !/[\r\n]/.test(id)) ids.add(id);
    // HTML exposes a string directly. SVG can expose an SVGAnimatedString.
    const value = el.className;
    const raw = typeof value === 'string' ? value : el.getAttribute('class');
    if (!raw || seen.has(raw)) continue;
    if (raw.length <= 192 && seen.size < 512) seen.add(raw);
    if (raw.length < 96 && !/[\t\n\f\r ]/.test(raw)) {
      classes.add(raw);
      continue;
    }
    // Very long attributes often exceed the token budget. Use the DOM's
    // bounded list directly instead of materialising an unbounded array.
    if (raw.length < 96) {
      const at = !scan ? -1 : prefix ? (raw.startsWith(pattern) ? 0 : -1)
        : suffix ? (raw.endsWith(pattern) ? raw.length - pattern.length : -1) : raw.indexOf(pattern);
      if (at >= 0) {
        try {
          const next = at + pattern.length;
          if (!at || next === raw.length) {
            // A single varying end does not benefit from a second cache.
            if (scan(raw, at ? 0 : next, at || raw.length, 24 - skipped)) continue;
          } else {
            // The two ends often vary independently. Replay a known fragment
            // only if it was fully scanned under an equal or tighter limit.
            const key = raw.slice(0, at);
            let left = leading?.get(key);
            if (left === undefined) {
              left = scan(raw, 0, at, 24 - skipped);
              if (left && (leading ??= new Map()).size < 128) leading.set(key, left);
            }
            if (left) {
              const tail = raw.slice(next);
              if (trailing?.get(tail) <= left) continue;
              if (scan(raw, next, raw.length, left - 1)) {
                if ((trailing ??= new Map()).size < 128) trailing.set(tail, left);
                continue;
              }
            }
          }
        } catch {
          scan = null;
        }
      } else {
        if (layout && card(raw, layout)) continue;
        const names = raw.match(/[^\t\n\f\r ]+/g);
        if (!names) continue;
        if (names.length <= 24) {
          for (const name of names) if (name.length < 96) classes.add(name);
          if (names.length >= 10) {
            if (++dense === 127) sample = names;
            if (dense === 128) {
              learn(names);
              if (skipped >= 4 && !(prefix && suffix)) scan = compile();
              sample = null;
            }
          } else if (names.length >= 5 && cards < 64) {
            if (++cards === 63) previous = names;
            if (cards === 64) {
              layout = learnCards(names);
              previous = null;
            }
          }
          continue;
        }
      }
    }
    const list = el.classList;
    const end = Math.min(list.length, 24);
    for (let j = 0; j < end; j++) {
      const name = list[j];
      if (name.length < 96) classes.add(name);
    }
  }
  return [[...classes].join('\n'), [...ids].join('\n')];
})()
