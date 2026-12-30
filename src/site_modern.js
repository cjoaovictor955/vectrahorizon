((enabled, variant = false) => {
  if (window !== window.top || typeof enabled !== 'boolean' || !/^https?:$/.test(location.protocol) ||
      !['text/html', 'application/xhtml+xml'].includes(document.contentType)) return;

  // A constructed sheet works before <head> exists and needs no DOM observer.
  // Mark the sheet itself so the site's sheets can change between toggles.
  const key = Symbol.for('vectra.horizon.siteModern');
  const sheets = document.adoptedStyleSheets;
  if (!Array.isArray(sheets)) return;
  const current = sheets.find(sheet => sheet[key]);
  const mode = variant === 'reading' ? 'reading' : variant ? 'auto' : 'manual';
  if (current && enabled && current[key] === mode) return;
  if (current) document.adoptedStyleSheets = sheets.filter(sheet => sheet !== current);
  if (!enabled) {
    return;
  }

  function install(css) {
    const sheet = new CSSStyleSheet();
    sheet.replaceSync(css);
    sheet[key] = mode;
    document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
  }

  // Opt-in prose spacing, independent of the site's palette and layout theme.
  if (mode === 'reading') {
    if (document.designMode === 'on') return;
    install(`
      @media screen {
        :is(body > p, main p, article p, [role="main"] p):not(
          [contenteditable], [role], :is([contenteditable], form, nav, header, footer,
          aside, dialog, button, table, pre, [role="button"], [role="dialog"]) *,
          :has(input, select, textarea, button, [contenteditable])) {
          font-size: max(1.125rem, 1.1em) !important;
          line-height: 1.8 !important;
          word-spacing: .08em !important;
          overflow-wrap: anywhere !important;
        }
      }`);
    return;
  }

  // The legacy theme paints both html and body. If the body lets the root
  // show through, check that surface too. Keep unfamiliar palettes intact.
  function lightSurface(style, checkRoot) {
    if (style.backgroundImage !== 'none' || /^(only )?dark$/.test(style.colorScheme)) return false;
    const color = style.backgroundColor;
    if (!/^(?:rgba?|oklab|oklch)\(/.test(color) || color.includes('none')) return false;
    const values = color.match(/[-+]?[\d.]+(?:e[-+]?\d+)?/gi)?.map(Number);
    if (!values || values.length < 3) return false;
    const [x, y, z, alpha = 1] = values;
    // A neutral RGB near the existing cutoff has OKLab lightness near 0.58.
    const light = color.startsWith('rgb') ? x + y + z >= 370 : x >= 0.58;
    if (alpha !== 0 && !light) return false;
    return !checkRoot || alpha === 1 || lightSurface(getComputedStyle(document.documentElement), false);
  }

  // Classify structure, never domain names or page text. On application shells
  // bail out before layout reads. Inspect only a bounded prefix of siblings.
  function classify(root) {
    if (!root?.firstElementChild || root.isContentEditable ||
        root.matches('[role], [contenteditable], [background]') ||
        document.designMode === 'on' || document.styleSheets.length > 8) return '';
    const tags = Object.create(null);
    let directory = false;
    for (let el = root.firstElementChild, limit = 96; el && limit--; el = el.nextElementSibling) {
      const name = el.localName;
      if (el.matches('[contenteditable], [role="application"], [role="dialog"], [role="grid"], canvas,iframe,video,dialog')) return '';
      tags[name] = (tags[name] || 0) + 1;
      if (!directory && name === 'table' && !el.hasAttribute('role') && el.rows?.[7]) {
        const header = el.rows[0];
        directory = !!header.cells[1] && !!header.querySelector('th a[href]') &&
          !!el.rows[3].querySelector('td a[href]') && !!el.rows[6].querySelector('td a[href]');
      }
    }
    const obsolete = tags.center || tags.font || root.hasAttribute('bgcolor');
    const headings = tags.h1 || tags.h2 || tags.h3;
    const prose = tags.p >= 8 && (headings || obsolete || tags.br || tags.table);
    const outline = tags.ul && (headings || obsolete);
    const handout = headings && (tags.br >= 6 || tags.hr || tags.h3 >= 4);
    const classic = obsolete && (tags.p >= 3 || tags.br >= 4 || tags.h3 >= 2 ||
      (tags.table && tags.font) || (tags.center && tags.div && tags.p));
    if (!(directory || prose || outline || handout || classic)) return '';
    // Reject interactive descendants in one pass, even beyond the sibling sample.
    // A directory can still have its own search form.
    if (!directory && document.forms.length) return '';
    const controls = directory
      ? 'input:not([type=hidden],[type=search],[type=submit],[type=button])'
      : 'input, button, [role=button], :scope > :is(header,nav,aside,main,footer,form), :scope > div > :is(nav,aside,main)';
    if (root.querySelector(controls + ', select, textarea, [contenteditable]:not([contenteditable=false]), ' +
        '[role=application], [role=dialog], [role=grid], dialog, canvas, iframe, video')) return '';
    const style = getComputedStyle(root);
    const darkOverride = sheets.includes(window[Symbol.for('VectraHorizon.siteDark')]?.sheet);
    if (style.display !== 'block' || style.position === 'fixed' ||
        style.backgroundImage !== 'none' || style.overflowY === 'hidden') return '';
    if (!darkOverride && !lightSurface(style, true)) return '';
    if (directory) return 'directory';
    if (tags.h3 >= 4 && tags.div >= 3 && root.querySelector(':scope > h3 + div[align]')) return 'collection';
    if (outline && root.querySelector(':scope > ul > li > ul')) return 'outline';
    if (tags.p >= 24 || (tags.font && root.querySelector(':scope > font > p:nth-of-type(6)'))) return 'document';
    return 'lesson';
  }

  const kind = classify(document.body);
  if (mode === 'auto' && !kind) return;

  // Only give standalone documents the editorial treatment. Keep dashboards,
  // app shells, framed tools and positioned layouts on the conservative path.
  const body = document.body;
  const article = !kind && body?.childElementCount <= 12 &&
    body.querySelector(":scope > :is(main,article):not([class],[style],[role])");
  const simple = article &&
    !document.documentElement.matches('[class],[style]') &&
    !body.matches("[contenteditable], [role], [style], [class]") &&
    !body.querySelector(":scope > :not(header,nav,main,article,footer,script,style,template,noscript)") &&
    article.querySelector(":scope > h1") &&
    !article.querySelector(":scope > :is(iframe,aside,[contenteditable],[role=application])") &&
    getComputedStyle(article).display === 'block' && getComputedStyle(article).position === 'static' &&
    (sheets.includes(window[Symbol.for('VectraHorizon.siteDark')]?.sheet) ||
     !/^(only )?dark$/.test(getComputedStyle(body).colorScheme));
  const editorial = simple ? `
    @media screen and (forced-colors: none) {
      body {
        --vh-canvas: light-dark(#f6f8f6, #141c23);
        --vh-on-accent: light-dark(white, #102823);
        --vh-accent: light-dark(#126558, #7cdec3);
        --vh-paper: light-dark(#fff, #202933);
        --vh-line: light-dark(#d7e1df, #384551);
        --vh-muted: light-dark(#46615e, #bdcdcf);
        --vh-tint: light-dark(#eaf4f0, #253b40);
        margin: 0;
        font: 1rem/1.55 system-ui, sans-serif;
        background-color: var(--vh-canvas);
        color: light-dark(#142e2d, #edf6f3);
        accent-color: var(--vh-accent);
      }
      body > header {
        background-color: var(--vh-paper);
        border-bottom: 1px solid var(--vh-line);
      }
      body > header > nav, body > nav, body > :is(main,article), body > footer {
        --vh-inset: clamp(1rem, 5vw, 3.5rem);
        max-width: 61rem;
        margin-inline: auto;
        padding: 1.15rem var(--vh-inset);
      }
      body > header > nav { align-items: center; }
      body > header > nav > strong {
        font: bold 1.38rem/1.1 Georgia, serif;
        letter-spacing: -.03em;
      }
      body > :is(main,article) { padding-block: clamp(1.5rem, 4vw, 3.25rem); }
      body > :is(main,article) > h1 {
        font: 600 clamp(1.95rem, 4.4vw, 3.25rem)/1.08 Georgia, serif;
        letter-spacing: -.043em;
        margin: 0 0 .7rem;
        overflow-wrap: anywhere;
      }
      body > :is(main,article) > h2 {
        font-size: 1.35rem;
        margin: 2rem 0 .8rem;
      }
      body > :is(main,article) > h1 + p { color: var(--vh-muted); margin: 0 0 1.7rem; }
      body a:any-link { color: var(--vh-accent); font-weight: 550; }
      body a:hover { text-decoration-thickness: .14em; }
      body :is(main,article,nav) :focus-visible {
        outline: 2px solid var(--vh-accent);
        outline-offset: 3px;
      }
      body > :is(main,article) > table:not([role],[width],[style],[class],[cellpadding]):has(> thead) {
        width: 100%;
        border-spacing: 0;
        border-collapse: separate;
        border: 1px solid var(--vh-line);
        border-radius: .95rem;
        background-color: var(--vh-paper);
        box-shadow: 0 3px 8px #0d352906;
        & > :is(thead,tbody,tfoot) > tr > :is(th,td):not([width],[height]) {
          padding: clamp(.56rem, 1.5vw, 1.05rem) clamp(.38rem, 2vw, 1.4rem);
          box-shadow: none;
          border: 0;
          text-align: start;
          overflow-wrap: anywhere;
          font-variant-numeric: tabular-nums;
        }
        & > thead > tr > th {
          background-color: var(--vh-tint);
          color: var(--vh-muted);
          font: bold .78rem/1.4 system-ui,sans-serif;
          letter-spacing: .05em;
          text-transform: uppercase;
        }
        & > thead > tr:first-child > th:first-child { border-start-start-radius: .9rem; }
        & > thead > tr:first-child > th:last-child { border-start-end-radius: .9rem; }
        & > tbody > tr + tr > :is(td,th):not([width],[height]) { border-top: 1px solid var(--vh-line); }
        & > tbody > tr > td:first-child { font-weight: 600; }
        & > tbody > tr:last-child > td:first-child { border-end-start-radius: .9rem; }
        & > tbody > tr:last-child > td:last-child { border-end-end-radius: .9rem; }
        @media (hover: hover) {
          & > tbody > tr:hover > td { background-color: var(--vh-tint); }
        }
      }
      body > :is(main,article) > form:not([class],[style]) {
        margin: 1.6rem 0;
        & > fieldset:not([class],[style]) {
          border: 1px solid var(--vh-line);
          border-radius: .95rem;
          margin: 0 0 1rem;
          min-inline-size: 0;
          padding: .85rem clamp(.85rem, 2vw, 1.4rem) .55rem;
          background-color: var(--vh-paper);
        }
        & > fieldset > legend { font-size: 1.06rem; padding: 0 .45rem; font-weight: 650; }
        & > fieldset > label {
          font-size: .92rem;
          font-weight: 550;
          max-width: 100%;
          vertical-align: bottom;
          margin: 0 1rem .75rem 0;
        }
        & > fieldset > label > :is(input:not([type]),input[type=text],input[type=email],
                                   input[type=search],input[type=url],select,textarea):not([size],[hidden]) {
          @layer { display: block; }
          box-sizing: border-box;
          width: 100%;
          max-width: 100%;
          min-height: 2.6rem;
          margin-top: .3rem;
          border: 1px solid color-mix(in srgb, var(--vh-muted) 57%, transparent);
          padding: .5rem .75rem;
          color: inherit;
          background-color: var(--vh-paper);
          font: 400 1rem/1.4 system-ui,sans-serif;
          border-radius: .55rem;
        }
        & > fieldset > label:has(> input:is([type=radio],[type=checkbox])) { line-height: 2.6rem; }
        & > :is(button:not([type=reset]), input[type=submit]):not([class],[style],[disabled]) {
          background-color: var(--vh-accent);
          color: light-dark(white, #102823);
          font: 600 .96rem/1.25 system-ui,sans-serif;
          border: 1px solid transparent;
          border-radius: .6rem;
          padding: .75rem 1.4rem;
          cursor: pointer;
        }
        & > :is(button,input[type=submit]):enabled:hover {
          box-shadow: 0 0 0 3px color-mix(in srgb, var(--vh-accent) 24%, transparent);
        }
      }
      @media (max-width: 32rem) {
        body > :is(main,article) > form > fieldset > label:not([hidden],[class],[style]) {
          @layer { display: block; }
          margin-inline: 0;
        }
      }
    }` : '';
  // Reversible rules only. No replacement nodes, click handlers, external
  // resources, observers or periodically scheduled work in the page.
  const legacy = kind ? `
    @media screen and (forced-colors: none) {
      body {
        --vh-line: light-dark(#d9e3ee, #39465b);
        --vh-paper: light-dark(#fff, #1c2635);
        --vh-accent: light-dark(#1551a3, #99cdff);
        --vh-muted: light-dark(#435772, #bacfe6);
        --vh-tint: light-dark(#ecf3fd, #25384d);
        --vh-ink: light-dark(#14284b, #edf4ff);
      }
      ${kind === 'directory' ? `
      body > table:not([role]):has(th a[href]) {
        width: min(94%, 66rem);
        max-width: 94%;
        margin: 1.4rem auto;
        border: 1px solid var(--vh-line);
        border-collapse: separate;
        border-spacing: 0;
        border-radius: 14px;
        font: 400 .94rem/1.5 system-ui, sans-serif;
        box-shadow: 0 5px 22px #14354f0c;
        & > :is(thead,tbody) > tr > :is(th,td) {
          background-color: var(--vh-paper);
          color: var(--vh-muted);
          border: 0;
          border-bottom: 1px solid var(--vh-line);
          padding: .72rem clamp(.3rem,1vw,.95rem);
          overflow-wrap: anywhere;
          font-variant-numeric: tabular-nums;
        }
        @media(max-width: 36rem) {
          & > :is(thead,tbody) > tr > :is(th,td) { padding: .6rem .18rem; font-size: .8rem; }
          & th { overflow-wrap: normal; }
        }
        & > :is(thead,tbody) > tr > th {
          background-color: var(--vh-tint);
          color: var(--vh-ink);
          font-size: .85rem;
          font-weight: 650;
        }
        /* Percentage widths on an icon-only column can leave no content box. */
        & tr > :first-child:has(> img:only-child) {
          padding-inline: .32rem;
          width: 1.25rem;
          text-align: center;
        }
        & tr > :first-child > img:only-child {
          max-inline-size: 1.25rem;
          block-size: auto;
          vertical-align: middle;
        }
        & tr:first-child > th:first-child { border-start-start-radius: 13px; }
        & tr:first-child > th:last-child { border-start-end-radius: 13px; }
        & tr:nth-child(even) > td { background-color: color-mix(in srgb,var(--vh-tint) 36%,var(--vh-paper)); }
        & tr:is(:hover,:focus-within) > td { background-color: var(--vh-tint); }
        & th a:any-link { color: var(--vh-ink); }
        & td a:any-link { color: var(--vh-accent); font-weight: 600; }
        & td a:visited { color: light-dark(#704197,#deb6ff); }
        & td a:hover { text-decoration: underline; }
      }` : `
      html { background-color: light-dark(#eef3f9, #111821); }
      html body {
        --vh-pad: clamp(1.1rem, 5vw, 4.5rem);
        box-sizing: border-box;
        width: min(96%, 62rem);
        max-width: 100%;
        margin: clamp(.5rem, 3vw, 2.75rem) auto;
        padding: clamp(1.5rem, 3.7vw, 3rem) var(--vh-pad) 4rem;
        border-radius: 18px;
        border: 1px solid var(--vh-line);
        box-shadow: 0 9px 30px #09244b0b;
        color: var(--vh-ink);
        background-color: var(--vh-paper);
        font: 400 clamp(1rem, 1.4vw, 1.125rem)/1.68 system-ui,sans-serif;
        overflow-wrap: anywhere;
        text-align: start;
      }
      body :is(p,li,dd,blockquote) { line-height: 1.68; }
      body > p, body > font > p {
        max-inline-size: none;
        margin-block: .85em;
      }
      body :is(h1,h2,h3,h4) {
        line-height: 1.25;
        color: var(--vh-ink);
        font-family: system-ui,sans-serif;
        text-wrap: balance;
        scroll-margin-block: 1.5rem;
      }
      body :is(h1,h2) { font-size: clamp(1.45rem,3vw,2rem); letter-spacing: -.025em; }
      body h3 { font-size: 1.27rem; }
      body h4 { font-size: 1.09rem; }
      body :is(h1,h2) + h1 { font-size: 1rem; color: var(--vh-muted); font-weight: 500; }
      body :is(font[face],font[size="2"]) { font-family: inherit; }
      body font[size="2"] { font-size: .97em; }
      body a:any-link:not(table[bgcolor] a) {
        color: var(--vh-accent);
        font-weight: 550;
        text-decoration: underline;
        text-underline-offset: .19em;
        text-decoration-color: color-mix(in srgb,currentColor 50%,transparent);
      }
      body a:visited:not(table[bgcolor] a) { color: light-dark(#67428c,#deb6ff); }
      body a:any-link:hover { text-decoration-thickness: .13em; }
      body a:focus-visible { outline: 2px solid var(--vh-accent); outline-offset: 3px; border-radius: 3px; }
      body a[href] font[color] { color: inherit; }
      body img:not([usemap]) { max-inline-size: 100%; block-size: auto; }
      body > :is(center,div[align]) img:not(table img,[usemap]) {
        border-radius: 12px;
        margin-block: .6rem 1.2rem;
      }
      body mark { background-color: light-dark(#ffedb9,#5c4620); color: inherit; border-radius: 3px; }
      body > hr, body > center > hr { border: 0; border-top: 1px solid var(--vh-line); margin: 1.45rem 0; }
      body > :is(h1,h2):first-child, body > :is(div[align],center):nth-child(-n+3) > h1:first-child,
      body > h1:first-of-type:not(:first-child) {
        font: 650 clamp(1.65rem,3.2vw,2.5rem)/1.16 system-ui,sans-serif;
        letter-spacing: -.037em;
        margin: .5rem 0 1.35rem;
      }
      body > :is(h1,h2):first-child, body > center:nth-child(-n+2) > h1:first-child,
      body > div[align]:nth-child(-n+2) > h1:first-child {
        padding: clamp(1.25rem,3vw,2.35rem) clamp(1.2rem,3.4vw,2.75rem);
        border-radius: 14px;
        text-align: start;
        color: #f4f9ff;
        background-color: #163559;
        background-image: radial-gradient(circle at 90% -70%, #3f9cab66, transparent 48%),
          repeating-radial-gradient(circle at 98% 170%,transparent 0 21px,#bbf0ff16 22px 23px),
          linear-gradient(114deg,#112642,#184765);
      }
      body > center:nth-child(-n+2) > h1 font { color: inherit; }
      body > center > h1 a[href], body > :is(h1,h2):first-child a[href] { color: #d5f3ff; }
      body > hr:first-child, body > center:nth-child(-n+2) + hr { border: 0; margin: 0; }
      body > table:first-child[bgcolor]:has(a[href]) {
        font-size: .94rem;
        padding: .55rem;
        border-radius: 10px;
        background-color: #133451;
        margin-bottom: 1.1rem;
      }
      body > table:first-child[bgcolor] a:any-link { color: #effaff; text-decoration: underline; }
      body > table:first-child[bgcolor] td { padding: .18em; }
      body > table { max-width: 100%; }
      body > pre { max-width: 100%; overflow: auto; }
      body > ul, body > ol { padding-inline-start: 1.35em; }
      body li::marker { color: var(--vh-accent); }
      body > hr + br, body > div > h1 + br { font-size: 0; line-height: 0; }
      body > br + br { line-height: .52; font-size: .58em; }
      body > a[href]:not(:first-child,[class],[style]):not(:has(img)) {
        background-color: var(--vh-tint);
        padding: .05rem .4rem;
        border-radius: .35rem;
        box-decoration-break: clone;
      }
      body > a[href]:not(:first-child,[class],[style]):not(:has(img)):hover { background-color: var(--vh-line); }

      ${kind === 'outline' ? `
      html body[style] { color: var(--vh-ink) !important; background-color: var(--vh-paper) !important; }
      body > center:first-child {
        text-align: start;
        font-size: clamp(1.42rem,3vw,2.15rem);
        line-height: 1.25;
        letter-spacing: -.03em;
        font-weight: 670;
        color: var(--vh-ink);
        margin: 0 0 1.2rem;
        padding-inline-start: 1.2rem;
        border-inline-start: 5px solid var(--vh-accent);
      }
      body > center:first-child > hr { margin: 0; border: 0; }
      body > center:first-child > br { display: none; }
      body > center:first-child > div { margin-top: .85rem; font: 400 1rem/1.65 system-ui, sans-serif; letter-spacing: normal; }
      body > ul:has(> li > ul) { padding: 0; }
      body > ul > li:has(> ul) {
        list-style: none;
        font-weight: 650;
        background-color: var(--vh-tint);
        border-radius: .85rem;
        margin-block: .8rem;
        padding: .8rem 1.2rem;
      }
      body > ul > li > ul { font-weight: 400; margin-top: .3rem; padding-inline-start: 1.1rem; }
      ` : ''}
      ${kind === 'collection' ? `
      body > center:nth-child(-n+2) > h1:first-child {
        font: 500 clamp(1.35rem,2.65vw,1.98rem)/1.24 Georgia,serif;
        letter-spacing: -.01em;
        background-image: radial-gradient(circle at 96% 0%, #c0b06952,transparent 45%),
          repeating-radial-gradient(circle at 82% 120%,transparent 0 17px,#fff1 18px 19px),
          linear-gradient(100deg,#0c3435,#145953);
      }
      body > h3 {
        font: 500 clamp(1.18rem,2vw,1.45rem)/1.48 Georgia,serif;
        padding-inline-start: 1.25rem;
        border-inline-start: 3px solid light-dark(#3a827e,#80daca);
        margin: 1.55rem 0 .5rem;
      }
      body > h3 + div[align] {
        text-align: start; padding-inline-start: 1.48rem; color: var(--vh-muted); font-size: .96rem;
      }
      body > h3 + div[align] + h3 { margin-block-start: 2.25rem; }
      ` : ''}
      ${kind === 'document' ? `
      body > :is(p,font), body > font > p {
        font-size: 1.06rem;
        font-family: system-ui,sans-serif;
        line-height: 1.7;
      }
      body > :is(p,font) :is(font[face],small) { font-size: inherit; }
      body > h4:not(:empty), body > font > p[align=center], body > p[align=center] {
        text-align: center; margin: 1.75rem 0 .9rem;
        font-weight: 650;
        color: var(--vh-ink);
      }
      body > h4:not(:empty) { font-size: 1.2rem; color: var(--vh-accent); }
      body > h1:first-of-type { text-align: center; margin-top: 2rem; }
      body > a:first-child { overflow-wrap: normal; }
      body > p:not([align]) { text-align: start; }
      body > div:first-child > center > table { width: 100%; }
      body > div:first-child > center > table font { color: var(--vh-ink); }
      body > div:first-child + p[align=center] { font-size: 1.14rem; }
      body > table:nth-child(-n+4):not([bgcolor]):has(td p a):not(:has(th)) {
        background-color: var(--vh-tint);
        border-radius: 14px;
        padding: clamp(.75rem,2vw,1.3rem);
        margin-block: 1rem 1.75rem;
        font: 400 .96rem/1.45 system-ui,sans-serif;
        & td { padding-inline: .55rem; }
        & td p { margin-block: .3rem !important; line-height: 1.53; }
        & td font[size="2"] { font-size: .98em; }
      }
      ` : ''}
      @media(max-width: 42rem) {
        html body { width: 100%; margin: 0; border-radius: 0; border: none; }
        body > table:first-child[bgcolor] { font-size: .88rem; }
        /* Only one-row navigation strips, never data tables. */
        body > table:first-child[bgcolor]:not([role],:has(th)) > tbody > tr:only-child:has(> td > a[href]) {
          display: flex;
          flex-wrap: wrap;
          justify-content: center;
          gap: .2rem .9rem;
        }
        body p[align=justify] { text-align: start; }
        body > table:nth-child(-n+4):not([role],[bgcolor],:has(th)):has(td p a)
          > tbody > tr:only-child > td { display: block; box-sizing: border-box; width: 100%; }
        body > table:nth-child(-n+4) td p { text-align: start; }

        body > :is(ul,ol) :is(ul,ol) { padding-inline-start: 1.2rem; }
      }
      `}
    }` : '';
  install(`
    @media screen {
      @layer {
        :where(html) {
          font-family: system-ui, sans-serif;
        }
        :where(h1, h2, h3) {
          line-height: 1.2;
          letter-spacing: -.018em;
          text-wrap: balance;
        }
        :where(p, dd, blockquote) {
          line-height: 1.6;
        }
        :where(body > p, body > blockquote) {
          max-inline-size: 76ch;
          overflow-wrap: anywhere;
        }
        :where(body > blockquote) {
          border-inline-start: .2em solid color-mix(in srgb, currentColor 30%, transparent);
          padding-inline-start: 1em;
        }
        :where(a[href]) {
          text-underline-offset: .18em;
          text-decoration-thickness: .08em;
        }
        :where(a[href]:hover, a[href]:focus-visible) {
          text-decoration-thickness: .14em;
        }
        :where(:is(a[href], button, input, textarea, select):focus-visible) {
          outline-offset: 3px;
        }
        :where(button, select, textarea, input:not([type]),
               input:is([type=text], [type=search], [type=email], [type=url], [type=tel],
                        [type=password], [type=submit], [type=reset], [type=button])) {
          font-family: inherit;
          border-radius: .4em;
        }
        :where(form > button, form > input:is([type=submit], [type=reset], [type=button])) {
          padding: .38em .85em;
          font-weight: 600;
        }
        :where(fieldset) { border-radius: .65em; }
        :where(legend, caption) { font-weight: 600; }

        /* Old pages often use tables for layout. Require evidence of data. */
        :where(table:not([role=presentation], [role=none]):has(> thead, > tbody > tr > th)
               > :is(thead, tbody, tfoot) > tr > :is(th, td)) {
          font-variant-numeric: tabular-nums;
          box-shadow: inset 0 -1px color-mix(in srgb, currentColor 15%, transparent);
        }
        :where(table:not([role], [cellpadding], [width]):has(> thead, > tbody > tr > th)
               > :is(thead, tbody, tfoot) > tr > :is(th, td):not([width], [height])) {
          padding: .38em .65em;
        }
      }
    }
    ${editorial}
    ${legacy}
  `);
})
