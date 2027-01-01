// Runs in the frames of a tab Clio works in, and only there (background.js puts it in when it acts):
// lists what is on the page with refs, says where a ref is, what a click on it would do and what is
// written beside it, fills fields, reads text and draws the mark the person sees.
(() => {
  if (window.__clioContent) return;
  window.__clioContent = true;

  const IS_TOP = window === window.top;

  // ---------------------------------------------------------------- refs
  const elToRef = new WeakMap();
  const refToEl = new Map();
  let nextRef = 1;
  function refOf(el) {
    let r = elToRef.get(el);
    if (!r) {
      r = 'e' + nextRef++;
      elToRef.set(el, r);
    }
    refToEl.set(r, new WeakRef(el));
    return r;
  }
  function elOf(ref) {
    const el = refToEl.get(ref)?.deref();
    if (!el || !el.isConnected) throw new Error(`Ref ${ref} is gone (the page changed). Take a new snapshot.`);
    return el;
  }

  // ---------------------------------------------------------------- roles & names
  const INPUT_ROLES = {
    button: 'button', submit: 'button', reset: 'button', image: 'button',
    checkbox: 'checkbox', radio: 'radio', range: 'slider', number: 'spinbutton',
    search: 'searchbox', file: 'button', color: 'button',
  };
  const TAG_ROLES = {
    BUTTON: 'button', SELECT: 'combobox', TEXTAREA: 'textbox', H1: 'heading', H2: 'heading', H3: 'heading',
    H4: 'heading', H5: 'heading', H6: 'heading', NAV: 'navigation', MAIN: 'main', HEADER: 'banner',
    FOOTER: 'contentinfo', ASIDE: 'complementary', FORM: 'form', DIALOG: 'dialog', IMG: 'img',
    UL: 'list', OL: 'list', LI: 'listitem', TABLE: 'table', TR: 'row', TH: 'columnheader', TD: 'cell',
    SUMMARY: 'button', DETAILS: 'group', FIELDSET: 'group', OPTION: 'option', LABEL: 'label',
    VIDEO: 'video', AUDIO: 'audio', CANVAS: 'canvas', IFRAME: 'iframe', P: 'paragraph', PROGRESS: 'progressbar',
  };
  const INTERACTIVE_ROLES = new Set([
    'button', 'link', 'textbox', 'searchbox', 'checkbox', 'radio', 'combobox', 'listbox', 'option', 'slider',
    'spinbutton', 'switch', 'tab', 'menuitem', 'menuitemcheckbox', 'menuitemradio', 'treeitem', 'gridcell',
  ]);
  const STRUCT_ROLES = new Set(['navigation', 'main', 'banner', 'contentinfo', 'complementary', 'form', 'dialog', 'alertdialog', 'region', 'search', 'tablist', 'menu', 'menubar', 'toolbar', 'tree', 'grid', 'listbox']);

  function roleOf(el) {
    const explicit = el.getAttribute('role');
    if (explicit) return explicit.split(' ')[0];
    const tag = el.tagName;
    if (tag === 'A') return el.hasAttribute('href') ? 'link' : null;
    if (tag === 'INPUT') {
      const t = (el.getAttribute('type') || 'text').toLowerCase();
      if (t === 'hidden') return null;
      return INPUT_ROLES[t] || 'textbox';
    }
    if (tag === 'SELECT' && (el.multiple || el.size > 1)) return 'listbox';
    if (tag === 'SECTION' && (el.hasAttribute('aria-label') || el.hasAttribute('aria-labelledby'))) return 'region';
    if (el.isContentEditable && (el.parentElement === null || !el.parentElement.isContentEditable)) return 'textbox';
    return TAG_ROLES[tag] || null;
  }

  /** Also a root the page closed: what is in it is on the screen like the rest. */
  const rootOf = (el) => { try { return chrome.dom.openOrClosedShadowRoot(el); } catch { return el.shadowRoot; } };

  // Attributes, not properties: a form control named "title" or "name" clobbers form.title.
  const attr = (el, n) => el.getAttribute(n) || '';
  const clean = (s, max = 100) => {
    s = typeof s === 'string' ? s : typeof s === 'number' ? String(s) : '';
    s = s.replace(/\s+/g, ' ').trim();
    return s.length > max ? s.slice(0, max - 1) + '…' : s;
  };

  // A label's words, without those of the field it holds (every option of a list).
  function labelOf(l) {
    if (!l.querySelector('select,textarea,[contenteditable]')) return l.innerText;
    const c = l.cloneNode(true);
    for (const x of c.querySelectorAll('select,textarea,[contenteditable]')) x.remove();
    return c.textContent;
  }

  function nameOf(el, role) {
    const aria = el.getAttribute('aria-label');
    if (aria) return clean(aria);
    const by = el.getAttribute('aria-labelledby');
    if (by) {
      const t = by.split(/\s+/).map((id) => el.getRootNode().getElementById?.(id)?.textContent || '').join(' ');
      if (t.trim()) return clean(t);
    }
    const tag = el.tagName;
    if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') {
      if (el.labels && el.labels.length) return clean([...el.labels].map(labelOf).join(' '));
      if (tag === 'INPUT' && ['submit', 'button', 'reset'].includes(el.type)) return clean(el.value);
      if (attr(el, 'placeholder')) return clean(attr(el, 'placeholder'));
      if (attr(el, 'title')) return clean(attr(el, 'title'));
      if (tag === 'INPUT' && el.type === 'image') return clean(attr(el, 'alt'));
      return clean(attr(el, 'name'));
    }
    if (tag === 'IMG') return clean(attr(el, 'alt') || attr(el, 'title'));
    if (['button', 'link', 'tab', 'menuitem', 'option', 'heading', 'checkbox', 'radio', 'switch', 'treeitem', 'cell', 'columnheader', 'listitem', 'label', 'gridcell', 'menuitemcheckbox', 'menuitemradio'].includes(role)) {
      let t = el.innerText;
      if (!t || !t.trim()) {
        const img = el.querySelector('img[alt],svg[aria-label],[title]');
        t = img?.getAttribute('alt') || img?.getAttribute('aria-label') || img?.getAttribute('title') || attr(el, 'title');
      }
      return clean(t, role === 'heading' ? 150 : 100);
    }
    return clean(attr(el, 'title'));
  }

  function isInteractive(el, role) {
    if (role && INTERACTIVE_ROLES.has(role)) return true;
    const tag = el.tagName;
    if (tag === 'SUMMARY' || tag === 'VIDEO' || tag === 'AUDIO') return true;
    if (el.isContentEditable) return true;
    if (el.hasAttribute('onclick')) return true;
    const ti = el.getAttribute('tabindex');
    if (ti !== null && +ti >= 0 && tag !== 'DIV' && tag !== 'SECTION') return true;
    if (ti !== null && +ti >= 0 && role) return true;
    return false;
  }

  // `read`: for text. A control may be drawn by another element over a transparent one; words the
  // person cannot see are not read, since that is where a page hides orders for whoever reads it.
  function visible(el, read = false) {
    if (!el.checkVisibility({ opacityProperty: read, visibilityProperty: true })) return false;
    const r = el.getBoundingClientRect();
    if (r.width === 0 && r.height === 0) {
      // display:contents and similar keep their children visible
      return getComputedStyle(el).display === 'contents';
    }
    return true;
  }

  function stateOf(el, role) {
    const out = [];
    const a = (n) => el.getAttribute(n);
    if (el.tagName === 'FORM') return out; // named controls clobber form properties
    if (role === 'heading') out.push(`level=${a('aria-level') || el.tagName[1] || ''}`);
    const checked = el.tagName === 'INPUT' && (el.type === 'checkbox' || el.type === 'radio') ? el.checked : a('aria-checked');
    if (checked === true || checked === 'true') out.push('checked');
    if (checked === 'mixed' || el.indeterminate) out.push('mixed');
    if (el.disabled || a('aria-disabled') === 'true') out.push('disabled');
    if (a('aria-expanded')) out.push(a('aria-expanded') === 'true' ? 'expanded' : 'collapsed');
    if (a('aria-selected') === 'true' || (el.tagName === 'OPTION' && el.selected)) out.push('selected');
    if (a('aria-pressed') === 'true') out.push('pressed');
    if (el.required || a('aria-required') === 'true') out.push('required');
    if (el.readOnly) out.push('readonly');
    if (el.tagName === 'INPUT' && el.type === 'file') out.push(el.multiple ? 'file input, multiple' : 'file input');
    if (a('aria-invalid') === 'true' || (el.validity && el.willValidate && !el.validity.valid && el.value)) out.push('invalid');
    if (document.activeElement === el) out.push('focused');
    return out;
  }

  function valueOf(el, role) {
    const tag = el.tagName;
    if (tag === 'INPUT') {
      if (['checkbox', 'radio', 'submit', 'button', 'reset', 'image'].includes(el.type)) return null;
      if (theirs(el)) return el.value ? '••••' : '';
      if (el.type === 'file') return el.files?.length ? [...el.files].map((f) => f.name).join(', ') : '';
      return clean(el.value, 200);
    }
    if (tag === 'TEXTAREA') return clean(el.value, 200);
    if (tag === 'SELECT') return clean([...el.selectedOptions].map((o) => o.label).join(', '), 200);
    if (el.isContentEditable && role === 'textbox') return clean(el.innerText, 200);
    if (role === 'slider' || role === 'spinbutton' || role === 'progressbar') return el.getAttribute('aria-valuenow') ?? el.value ?? null;
    return null;
  }

  // ---------------------------------------------------------------- snapshot
  function snapshot({ full, query }) {
    const q = query ? query.toLowerCase() : null;
    const root = document.body || document.documentElement;
    const lines = [];
    let count = 0;

    const emitText = (text, depth, el) => {
      if (el && !visible(el, true)) return;
      const t = clean(text, 300);
      if (!t) return;
      if (q && !t.toLowerCase().includes(q)) return;
      lines.push('  '.repeat(depth) + `- text: ${t}`);
    };

    function walk(node, depth) {
      for (let child = node.firstChild; child; child = child.nextSibling) {
        if (child.nodeType === 3) {
          if (full) emitText(child.data, depth, node.nodeType === 1 ? node : node.host);
          continue;
        }
        if (child.nodeType !== 1) continue;
        visit(child, depth);
      }
    }

    function visit(el, depth) {
      const tag = el.tagName;
      if (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'NOSCRIPT' || tag === 'TEMPLATE' || tag === 'HEAD' || el === overlay?.host) return;
      if (el.getAttribute('aria-hidden') === 'true') return;
      if (tag === 'SLOT') { for (const n of el.assignedNodes({ flatten: true })) n.nodeType === 1 ? visit(n, depth) : full && n.nodeType === 3 && emitText(n.data, depth, n.parentElement); return; }
      if (!visible(el)) return;

      const role = roleOf(el);
      const interactive = isInteractive(el, role);
      let line = null;
      let nextDepth = depth;

      if (interactive || role === 'heading' || role === 'img' || role === 'iframe' || STRUCT_ROLES.has(role) || (full && role && !['paragraph', 'label', 'listitem', 'list', 'row', 'cell', 'group'].includes(role))) {
        const name = nameOf(el, role);
        const value = interactive ? valueOf(el, role) : null;
        const hay = `${name} ${value ?? ''}`.toLowerCase();
        const passes = (!q || hay.includes(q));
        const showStruct = STRUCT_ROLES.has(role) && !q;
        if ((role === 'img' && !name && !interactive)) {
          // decorative image: skip
        } else if (passes || showStruct) {
          const parts = [`- ${role || tag.toLowerCase()}`];
          if (name) parts.push(JSON.stringify(name));
          const st = stateOf(el, role);
          if (interactive || role === 'iframe' || (STRUCT_ROLES.has(role) && name)) parts.push(`[ref=${refOf(el)}]`);
          if (st.length) parts.push(`[${st.join(', ')}]`);
          if (value !== null && value !== undefined && value !== '') parts.push(`value=${JSON.stringify(String(value))}`);
          if (role === 'link') {
            const href = el.getAttribute('href');
            if (href && !href.startsWith('javascript:')) parts.push(`-> ${clean(href, 120)}`);
          }
          if (tag === 'SELECT' && interactive) {
            const opts = [...el.options].slice(0, 25).map((o) => o.label.trim()).filter(Boolean);
            if (opts.length) parts.push(`options=${JSON.stringify(opts)}${el.options.length > 25 ? '…' : ''}`);
          }
          line = '  '.repeat(depth) + parts.join(' ');
          lines.push(line);
          count++;
          nextDepth = depth + 1;
        }
        // Leaf controls: their text is already in the name.
        if (interactive && (role === 'button' || role === 'link' || tag === 'SELECT' || tag === 'INPUT' || tag === 'TEXTAREA') && !full) {
          return;
        }
        if (role === 'heading' && !full) return;
      } else if (full && role === 'paragraph') {
        // paragraphs: text is emitted by walking
      }

      if (rootOf(el)) walk(rootOf(el), nextDepth);
      walk(el, nextDepth);
    }

    visit(root, 0);
    // Drop structure lines that ended up with nothing inside them.
    const pruned = [];
    for (let i = 0; i < lines.length; i++) {
      const l = lines[i];
      const isStruct = !l.includes('[ref=') && /^\s*- (navigation|main|banner|contentinfo|complementary|form|dialog|alertdialog|region|search|tablist|menu|menubar|toolbar|tree|grid|listbox)\b/.test(l);
      if (isStruct) {
        const ind = l.search(/\S/);
        const next = lines[i + 1];
        if (!next || next.search(/\S/) <= ind) continue;
      }
      pruned.push(l);
    }
    return {
      url: location.href,
      title: document.title,
      lines: pruned,
      count,
      scroll: { y: Math.round(scrollY), height: Math.round(document.documentElement.scrollHeight), viewport: innerHeight },
    };
  }

  // ---------------------------------------------------------------- frames
  // A frame says which one it is to the page that holds it (`hello`), and the page's own copy of this
  // script, which nothing on the page can speak for, says where it is (`where`).
  const frames = new Map();
  if (IS_TOP) {
    window.addEventListener('message', (e) => {
      const nonce = e.isTrusted && e.data?.__clio;
      if (typeof nonce !== 'string' || frames.has(nonce)) return;
      const el = deepAll(document, 'iframe,frame').find((f) => f.contentWindow === e.source);
      if (el) frames.set(nonce, el);
    });
  }
  // The page sees that message too and may have another frame say it: what proves which frame it is
  // is the mouse, whose move only the frame under it gets (`reached`).
  let mouse = null;
  window.addEventListener('mousemove', (e) => { if (e.isTrusted) mouse = { x: e.clientX, y: e.clientY }; }, true);
  async function reached({ x, y }) {
    const here = () => mouse && Math.abs(mouse.x - x) < 3 && Math.abs(mouse.y - y) < 3;
    for (let i = 0; i < 8 && !here(); i++) await new Promise((r) => setTimeout(r, 50));
    return here();
  }
  // And what the button went down on, before it goes up (`pressed`): the page may move things, or
  // bring another site's frame up, between the last look and the hand.
  let aimed = null;
  let landed = null;
  for (const down of ['pointerdown', 'mousedown']) {
    window.addEventListener(down, (e) => {
      if (!e.isTrusted || !aimed || landed) return;
      const at = e.composedPath()[0];
      landed = { ok: at instanceof Element && (within(at, aimed) || (!!rootOf(at) && within(aimed, at))) };
    }, true);
  }
  /** `gone`: it is another page already, which went as the button came down. */
  async function pressed() {
    if (!aimed) return 'gone';
    for (let i = 0; i < 6 && !landed; i++) await new Promise((r) => setTimeout(r, 50));
    return !!landed?.ok;
  }
  function hello({ nonce }) {
    mouse = null;
    // A frame inside a frame: the one between could move it under the click.
    if (window.parent !== window.top) throw new Error('That is in a frame inside another: only the person can click there.');
    window.parent.postMessage({ __clio: nonce }, '*');
  }
  // The point of the page where (x, y) of the frame is, if nothing covers it.
  async function where({ nonce, x, y }) {
    for (let i = 0; i < 30 && !frames.has(nonce); i++) await new Promise((r) => setTimeout(r, 50));
    const el = frames.get(nonce);
    if (!el) throw new Error('That frame is not on the page any more.');
    for (let n = el; n; n = up(n)) {
      const cs = getComputedStyle(n);
      const m = cs.transform === 'none' ? null : new DOMMatrix(cs.transform);
      if (cs.rotate !== 'none' || (m && (!m.is2D || m.b || m.c || m.a <= 0 || m.d <= 0))) throw new Error('That frame is turned on the page: only the person can click there.');
    }
    const at = () => {
      const r = el.getBoundingClientRect();
      const cs = getComputedStyle(el);
      return {
        x: r.left + (el.clientLeft + parseFloat(cs.paddingLeft) + x) * (r.width / el.offsetWidth || 1),
        y: r.top + (el.clientTop + parseFloat(cs.paddingTop) + y) * (r.height / el.offsetHeight || 1),
      };
    };
    const out = (p) => p.x < 0 || p.y < 0 || p.x >= innerWidth || p.y >= innerHeight;
    // In a part of the page that scrolls by itself, each of them first.
    for (let n = up(el); n && n !== document.body && n !== document.documentElement; n = up(n)) {
      const cs = getComputedStyle(n);
      const r = n.getBoundingClientRect();
      const q = at();
      if (/auto|scroll/.test(cs.overflowY) && (q.y < r.top || q.y >= r.top + n.clientHeight)) n.scrollTop += q.y - r.top - n.clientHeight / 2;
      if (/auto|scroll/.test(cs.overflowX) && (q.x < r.left || q.x >= r.left + n.clientWidth)) n.scrollLeft += q.x - r.left - n.clientWidth / 2;
    }
    let p = at();
    if (out(p)) {
      scrollBy({ left: p.x - innerWidth / 2, top: p.y - innerHeight / 2, behavior: 'instant' });
      p = at();
    }
    if (out(p)) throw new Error('That part of the frame is out of sight.');
    const hit = landingAt(p.x, p.y);
    if (hit !== el) throw new Error(`the frame is covered by ${hit ? describe(nearest(hit, ACTS) || hit) : 'something'}: nothing was clicked. Deal with what covers it first.`);
    return p;
  }

  function describe(el) {
    const role = roleOf(el) || el.tagName.toLowerCase();
    const name = nameOf(el, role);
    return name ? `${role} "${name}"` : role;
  }

  // Up and down through shadow roots, which `closest` and `contains` stop at.
  const up = (n) => n.parentElement || n.getRootNode().host || null;
  const nearest = (n, sel) => { for (; n; n = up(n)) if (n.matches(sel)) return n; return null; };
  const within = (n, el) => { for (; n; n = up(n)) if (n === el) return true; return false; };
  /** What matches in `root`, also inside shadow roots and the page's own frames (an editor's). */
  function deepAll(root, sel) {
    const out = [...root.querySelectorAll(sel)];
    for (const n of root.querySelectorAll('*')) {
      if (rootOf(n)) out.push(...deepAll(rootOf(n), sel));
      else if (n.tagName === 'IFRAME' && bodyOf(n)) out.push(...deepAll(n.contentDocument, sel));
    }
    return out;
  }
  const bodyOf = (frame) => { try { return frame.contentDocument?.body || null; } catch { return null; } };

  // Where a click on `el` lands, and on what: the first of its boxes, brought into view.
  function landing(el) {
    const r0 = el.getBoundingClientRect();
    if (r0.top < 0 || r0.left < 0 || r0.bottom > innerHeight || r0.right > innerWidth) {
      el.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
    }
    const r = el.getClientRects()[0] || el.getBoundingClientRect();
    if (r.width === 0 && r.height === 0) throw new Error(`${describe(el)} has no size on screen.`);
    const x = Math.min(Math.max(r.left + r.width / 2, 0), innerWidth - 1);
    const y = Math.min(Math.max(r.top + r.height / 2, 0), innerHeight - 1);
    return { x, y, hit: landingAt(x, y) };
  }
  function landingAt(x, y) {
    let hit = document.elementsFromPoint(x, y).find((h) => h !== overlay?.host) || null;
    for (let h; (h = hit && rootOf(hit)?.elementFromPoint(x, y)) && h !== hit; ) hit = h;
    return hit;
  }

  // The point to click for `ref`, on the page. Something else drawn over it gets no click by mistake.
  function resolve({ ref }) {
    const el = elOf(ref);
    const { x, y, hit } = landing(el);
    if (hit && !within(hit, el) && !within(el, hit) && ![...(el.labels || [])].some((l) => within(hit, l))) {
      throw new Error(`${describe(el)} is covered by ${describe(nearest(hit, ACTS) || hit)}: nothing was clicked. Deal with what covers it first.`);
    }
    if (hit?.tagName === 'IFRAME') throw new Error('That is a frame: use the refs of what is inside it.');
    return { x, y, desc: describe(el) };
  }

  // ---------------------------------------------------------------- filling
  function setNative(el, value) {
    const proto = el.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : el.tagName === 'SELECT' ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
    const setter = Object.getOwnPropertyDescriptor(proto, 'value').set;
    setter.call(el, value);
    el.dispatchEvent(new Event('input', { bubbles: true, composed: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
  }

  function selectAllIn(el) {
    if (el.select && el.tagName !== 'SELECT') { el.select(); return; }
    const range = document.createRange();
    range.selectNodeContents(el);
    const sel = getSelection();
    sel.removeAllRanges();
    sel.addRange(range);
  }

  // What only the person writes and nobody reads: a password (also while a button shows it), a card,
  // a code sent to their phone.
  const THEIRS = /(^|\s)(cc-|one-time-code|current-password|new-password)/;
  const NAMED = /passw|contrase|^pwd|cvv|cvc|card-?_?num|^otp/i;
  const secret = new WeakSet();
  function theirs(el) {
    if (el.tagName !== 'INPUT') return false;
    if (el.type === 'password') secret.add(el);
    return secret.has(el) || THEIRS.test(attr(el, 'autocomplete').toLowerCase()) || (roleOf(el) === 'textbox' && [attr(el, 'name'), attr(el, 'id')].some((n) => NAMED.test(n)));
  }

  /** Whether the keyboard writes in `el` now: a page may refuse the focus, or pass it on. */
  function held(el) {
    const at = el.getRootNode().activeElement;
    // It goes on to what has it inside: a frame's button, or one in a shadow root.
    if (!document.hasFocus() || !at || /^I?FRAME$|^OBJECT$|^EMBED$/.test(at.tagName) || rootOf(at)?.activeElement) return false;
    return at === el || (el.isContentEditable && (within(el, at) || within(at, el)));
  }
  async function hold(el) {
    // Another site's frame in a tab behind takes a moment to know it may have it (background.js).
    for (let i = 0; i < 20; i++) {
      el.focus();
      if (held(el)) return;
      if (/^I?FRAME$/.test(el.tagName)) break;
      await new Promise((r) => setTimeout(r, 50));
    }
    throw new Error(`${describe(el)} does not take the keyboard: nothing was done.`);
  }

  /** The option of a list that `value` names, by what it says or by its own value. */
  function optionOf(el, value) {
    const wanted = String(value ?? '').trim().toLowerCase();
    return [...el.options].find((x) => [x.value, x.label, x.text].some((s) => s.trim().toLowerCase() === wanted));
  }

  // Puts `value` in a field. Text is only made ready here (`type`: the field is focused, with what the
  // new text replaces selected): background.js types it as the keyboard does.
  async function field({ ref, value, add }) {
    const el = elOf(ref);
    const tag = el.tagName;
    const type = tag === 'INPUT' ? el.type : '';
    if (theirs(el)) throw new Error(`${describe(el)} is for the person to fill: passwords, cards and codes are never yours to write. Ask them to do it in that tab.`);
    // What is written in a button is its name: the one that says what it does.
    if (['submit', 'button', 'reset', 'image'].includes(type) || (type !== 'file' && type !== 'color' && /^(button|link|menuitem|tab|switch)$/.test(roleOf(el)))) {
      throw new Error(`${describe(el)} is not a field: to use it, click it.`);
    }
    if (type === 'file') throw new Error('Files cannot be attached from here: ask the person to do it in that tab.');
    if (el.disabled || el.readOnly) throw new Error(`${describe(el)} cannot be changed now.`);
    if (type === 'checkbox' || type === 'radio') {
      const want = value === true || value === 'true';
      if (el.checked !== want) el.click();
      return { done: `${describe(el)} ${want ? 'checked' : 'unchecked'}` };
    }
    const text = value == null ? '' : String(value);
    if (tag === 'SELECT') {
      const o = optionOf(el, text);
      if (!o) throw new Error(`No option of ${describe(el)} is "${text}". Options: ${[...el.options].map((x) => x.label.trim()).slice(0, 30).join(' | ')}`);
      if (el.multiple) o.selected = true;
      else el.value = o.value;
      el.dispatchEvent(new Event('input', { bubbles: true }));
      el.dispatchEvent(new Event('change', { bubbles: true }));
      return { done: `${describe(el)} = ${o.label.trim()}` };
    }
    if (tag !== 'INPUT' && tag !== 'TEXTAREA' && !el.isContentEditable) throw new Error(`${describe(el)} is not a field: to change it, click it.`);
    el.scrollIntoView({ block: 'nearest', behavior: 'instant' });
    await hold(el);
    if (['date', 'time', 'datetime-local', 'month', 'week', 'color', 'range'].includes(type)) {
      setNative(el, text);
      return { done: `${describe(el)} = ${el.value}` };
    }
    if (!add) {
      selectAllIn(el);
      if (!text) document.execCommand('delete', false);
    } else if (el.isContentEditable) {
      selectAllIn(el);
      getSelection().collapseToEnd();
    } else {
      try { el.setSelectionRange(el.value.length, el.value.length); } catch { /* not a type with a caret */ }
    }
    return { type: describe(el) };
  }

  const written = (el) => (el.isContentEditable ? el.innerText : el.value) || '';

  // Whether the text got there; an editor that took no typing is written by hand.
  function typed({ ref, value }) {
    const el = elOf(ref);
    const flat = (s) => s.replace(/\s+/g, '');
    if (!flat(written(el)).includes(flat(value)) && !el.isContentEditable) setNative(el, value);
    return flat(written(el)).includes(flat(value));
  }

  // ---------------------------------------------------------------- what a click would do
  const ACTS = 'button,a[href],input,select,textarea,summary,label,[role=button],[role=link],[role=menuitem],[role=option],[role=tab],[role=checkbox],[role=radio],[role=switch],[onclick],[tabindex],[contenteditable=""],[contenteditable=true]';
  const EDITABLE = 'input:not([type=hidden]):not([type=submit]):not([type=button]):not([type=reset]):not([type=image]),textarea,select,[contenteditable=""],[contenteditable=true],[role=textbox]';

  // The form or box `el` acts for: its form, its dialog, or the nearest part of the page with a field.
  function around(el, fields) {
    const own = el.form || nearest(el, 'form,dialog,[role=dialog],[role=alertdialog]');
    if (own) return own;
    const holds = new Set();
    for (const f of fields) for (let p = f; p && !holds.has(p); p = up(p)) holds.add(p);
    let p = up(el);
    for (let i = 0; p && p !== document.body && i < 12; i++, p = up(p)) if (holds.has(p)) return p;
    return null;
  }

  // What `p` says, an element to a line, with no field's text in it (that goes apart) and, for
  // `bare`, no button's: the first `max` characters. `column`: only what is over or under it.
  const FIELD = 'select,textarea,[contenteditable=""],[contenteditable=true],script,style,noscript,template';
  function said(p, max, bare, column) {
    const lines = [];
    let size = 0;
    const beside = (n) => {
      const r = column && n.getBoundingClientRect();
      return !!r && r.width > 0 && (r.right <= column.left + 1 || r.left >= column.right - 1);
    };
    const walk = (n) => {
      // Its own text in one piece («hace <b>1</b> min»), in the place where it starts.
      let own = '';
      let at = -1;
      for (const c of [...(rootOf(n)?.childNodes || []), ...n.childNodes]) {
        if (size > max) break;
        if (c.nodeType === 3) {
          if (at < 0 && /\S/.test(c.data)) at = lines.push('') - 1;
          own += c.data;
        } else if (c.nodeType === 1 && c !== bare && c !== overlay?.host && !c.matches(FIELD) && !(bare && c.matches('button,[role=button]')) && visible(c, true) && !beside(c)) walk(c);
      }
      if (at >= 0) { lines[at] = own.replace(/\s+/g, ' ').trim(); size += lines[at].length; }
    };
    walk(p);
    return lines;
  }

  /**
   * Which one of many `el` is of, and who it goes to: what is said around it, from the nearest that
   * says something more than its buttons up to its row. Where that is a long part of the page (a chat)
   * it is how it starts, and what is over it in its column (whose chat). `wide`: up to where it is short.
   */
  const ROW = 'tr,li,article,[role=row],[role=listitem],[role=article],[role=treeitem]';
  const LONG = 700;
  function spot(el) {
    const parts = [];
    let had = 0;
    let wide = el;
    let column = null;
    for (let p = up(el); p && p !== document.body && parts.length < 5; p = up(p)) {
      const size = column ? LONG : said(p, LONG, el).join('').length;
      if (size >= LONG) {
        column ||= wide.getBoundingClientRect();
        const lines = said(p, 300, null, column).slice(0, 5);
        if (lines.join() !== parts.at(-1)?.join()) parts.push(lines);
        continue;
      }
      wide = p;
      if (size < had + 2) continue;
      had = size;
      parts.push(said(p, 3000));
      if (p.matches(ROW)) break;
    }
    return { parts, wide };
  }
  /** The heading `el` is under. */
  function heading(el, all) {
    let last = '';
    for (const h of all) {
      const to = h.compareDocumentPosition(el);
      if (!(to & 1) && to & 4 && visible(h)) last = h.innerText;
    }
    return clean(last);
  }
  // Only what a page changes by itself beside a button: how many minutes ago (days tell one thing from
  // another), a draft that is kept, who writes.
  const UNIT = '(s|segs?|segundos?|secs?|seconds?|m|mins?|minutos?|minutes?)';
  const AGO = new RegExp(`\\bhace \\S+ ${UNIT}\\b|\\b\\S+ ${UNIT} ago\\b`, 'gi');
  const STATUS = /^((borrador |cambios |todos los cambios |draft |changes |all changes )?(guardad[oa]s?|guardando|saved|saving)|escribiendo|typing|en l[ií]nea|online|ahora mismo|just now|([uú]lt\. vez|last seen) .{1,30})(\s+(a las |at )?\d{1,2}:\d{2}(\s?[ap]\.?\s?m\.?)?)?\s*(…|\.{1,3})?$/i;
  const steady = (lines) => lines.map((l) => l.replace(AGO, '').replace(/\s+/g, ' ').trim()).filter((l) => l && !STATUS.test(l));

  // What a control says on the screen, whatever its name for screen readers.
  const shown = (el) => (el.tagName === 'INPUT' ? (['submit', 'button', 'reset'].includes(el.type) ? el.value : '') : el.innerText) || '';
  const SAYS = /^(button|link|menuitem|menuitemcheckbox|menuitemradio|tab|switch|checkbox|radio|option)$/;
  const TYPED = ['button', 'submit', 'reset', 'image', 'checkbox', 'radio', 'file', 'color', 'range'];
  const SEARCH = /^\s*(search|buscar|busca|q|query)\b/i;

  // For the rule that keeps for the person what is done in their name, and for what they are shown
  // when it asks them: what the element is, and what is written where it acts. For a click it is what
  // the click lands on, which may be inside what `ref` names (a whole form) or around it.
  async function look({ ref, click, value: wanted }) {
    const named = elOf(ref);
    const from = scrollY;
    const hit = click ? landing(named).hit : null;
    // An address that follows what is in sight takes a moment to.
    if (scrollY !== from) for (let i = 0, at = ''; i < 3 && at !== location.href; i++) { at = location.href; await new Promise((r) => setTimeout(r, 200)); }
    const el = (hit && nearest(hit, ACTS)) || named;
    const role = roleOf(el) || el.tagName.toLowerCase();
    if (click) { aimed = el; landed = null; }
    // The page is gone through once: it may have thousands of elements.
    const all = deepAll(document, `${EDITABLE},iframe,h1,h2,h3,[role=heading]`);
    const frames = all.filter((n) => n.tagName === 'IFRAME');
    // Where something can be written: the fields, and the whole page of an editor's frame.
    const editables = [
      ...all.filter((n) => n.matches(EDITABLE)),
      ...frames.map(bodyOf).filter((b) => b && (b.isContentEditable || b.ownerDocument.designMode === 'on')),
    ];
    const inside = (n, p) => within(n, p) || (n.ownerDocument !== document && within(n.ownerDocument.defaultView.frameElement, p));
    const box = around(el, editables.map((f) => (f.ownerDocument === document ? f : f.ownerDocument.defaultView.frameElement)));
    const { parts, wide } = spot(el);
    const under = heading(el, all.filter((n) => n.matches('h1,h2,h3,[role=heading]') && n.ownerDocument === document));
    const boxed = box ? said(box, 3000) : [];
    // A mail that is being written has a number in the address that changes each time it is kept.
    const path = location.pathname + location.search + location.hash.replace(/[?&]compose=[^&]*/, '');
    const fields = [];
    const chosen = [];
    for (const f of editables.filter((f) => inside(f, wide) || (box && inside(f, box)))) {
      if (!visible(f) || f.parentElement?.closest('[contenteditable=true],[contenteditable=""]')) continue;
      const value = theirs(f) ? (f.value ? '••••' : '') : ['checkbox', 'radio'].includes(f.type) ? (f.checked ? '✓' : '') : f.tagName === 'SELECT' ? [...f.selectedOptions].map((o) => o.label.trim()).join(', ') : f.tagName === 'BODY' ? f.innerText : written(f);
      if (value && f.tagName === 'SELECT') chosen.push(value);
      if (value && value.trim()) fields.push([nameOf(f, roleOf(f)) || roleOf(f) || '', String(value).trim()]);
    }
    const button = el.tagName === 'BUTTON' ? el.type === 'submit' && !!el.form : el.tagName === 'INPUT' && ['submit', 'image'].includes(el.type);
    const first = el.form && [...el.form.elements].find((x) => x.type === 'submit');
    const editable = el.isContentEditable || el.tagName === 'TEXTAREA';
    const text = editable || ['INPUT', 'SELECT'].includes(el.tagName);
    const href = el.tagName === 'A' && el.getAttribute('href');
    return {
      role,
      name: nameOf(el, role) || clean(attr(el, 'title')),
      // What it says right there, when its name for screen readers is another.
      text: clean(hit && !within(hit, el) ? hit.innerText : SAYS.test(role) ? shown(el) : text ? '' : (hit || el).innerText),
      // The option of a list that would be chosen, by what it says.
      ...(el.tagName === 'SELECT' && wanted !== undefined ? { to: clean(optionOf(el, wanted)?.label) } : {}),
      host: location.host,
      submits: button,
      editable,
      field: editable || (el.tagName === 'INPUT' && !TYPED.includes(el.type)),
      // Enter sends its form too.
      tick: el.tagName === 'INPUT' && ['checkbox', 'radio', 'range', 'color'].includes(el.type),
      // A box of a chat may speak of searching: only what is one is taken for one.
      search: el.type === 'search' || role === 'searchbox' || !!nearest(el, '[role=search]') || (!editable && ['name', 'aria-label', 'placeholder'].some((n) => SEARCH.test(attr(el, n)))),
      enter: first ? `${nameOf(first, 'button')} ${clean(shown(first))}`.trim() : null,
      card: !!box?.querySelector('[autocomplete*="cc-"]'),
      // Something of another site is in the box: what is written there cannot be seen.
      blind: !!box && frames.some((f) => !bodyOf(f) && inside(f, box)),
      // A link that only goes to another address.
      goes: !!href && !/^\s*(#|javascript:)/i.test(href) && !el.hasAttribute('onclick') && roleOf(el) === 'link' && ![...el.attributes].some((a) => /method|confirm|click|action|^(data-)?hx-/i.test(a.name)),
      around: clean(boxed.join(' '), 600),
      chosen: chosen.join(', '),
      near: [under, ...parts.map((p) => clean(p.join(' '), 200))].filter(Boolean).join(' · '),
      path: clean(path, 200),
      // All that, to be the same when the person says yes (background.js keeps only its sum). A box
      // that is the whole page of an application moves by itself: only how it starts.
      words: [path, under, ...parts.map(steady), steady(boxed.join('').length < 3000 || box.matches('form,dialog,[role=dialog],[role=alertdialog]') ? boxed : boxed.slice(0, 5))],
      fields,
    };
  }

  async function focus({ ref }) {
    const el = elOf(ref);
    await hold(el);
    return describe(el);
  }

  // Keys that move choose another option where the focus is on one: that is a change, not a move.
  function chooses() {
    let el = document.activeElement;
    for (let h; (h = el && rootOf(el)?.activeElement); ) el = h;
    if (!document.hasFocus() || !el || el.tagName === 'IFRAME') return null;
    const it = el.tagName === 'SELECT' || ['radio', 'range', 'number'].includes(el.type) || /^(radio|slider|spinbutton|listbox|switch)$/.test(roleOf(el));
    return it ? describe(el) : null;
  }

  // ---------------------------------------------------------------- text
  function toMarkdown(root, max) {
    const out = [];
    let size = 0;
    const push = (s) => { out.push(s); size += s.length; };
    function inline(el, skipLists) {
      let s = '';
      for (let n = el.firstChild; n; n = n.nextSibling) {
        if (n.nodeType === 3) s += n.data;
        else if (n.nodeType === 1) {
          if (!visible(n, true) || ['SCRIPT', 'STYLE', 'NOSCRIPT'].includes(n.tagName)) continue;
          if (skipLists && (n.tagName === 'UL' || n.tagName === 'OL')) continue;
          if (n.tagName === 'A' && n.getAttribute('href') && !n.getAttribute('href').startsWith('javascript:')) {
            const t = clean(n.innerText, 200);
            s += t ? `[${t}](${n.href})` : '';
          } else if (n.tagName === 'BR') s += '\n';
          else if (n.tagName === 'IMG') s += n.alt ? `![${clean(n.alt)}]` : '';
          else if (['STRONG', 'B'].includes(n.tagName)) s += `**${inline(n).trim()}** `;
          else if (n.tagName === 'CODE') s += '`' + n.textContent + '`';
          else s += inline(n);
        }
      }
      return s;
    }
    const BLOCK = new Set(['P', 'DIV', 'SECTION', 'ARTICLE', 'MAIN', 'HEADER', 'FOOTER', 'NAV', 'ASIDE', 'FORM', 'FIELDSET', 'BLOCKQUOTE', 'FIGURE', 'FIGCAPTION', 'DL', 'DT', 'DD', 'DETAILS', 'SUMMARY', 'BODY', 'HTML', 'CENTER', 'ADDRESS', 'DIALOG']);
    function block(el, listDepth) {
      if (size > max) return;
      if (el.nodeType === 3) { const t = clean(el.data, 100000); if (t) push(t); return; }
      if (el.nodeType !== 1) return;
      const tag = el.tagName;
      if (['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'SVG'].includes(tag) || el === overlay?.host || !visible(el, true)) return;
      if (/^H[1-6]$/.test(tag)) { push(`\n${'#'.repeat(+tag[1])} ${clean(el.innerText, 300)}\n`); return; }
      if (tag === 'UL' || tag === 'OL') {
        let i = 1;
        for (const li of el.children) {
          if (li.tagName !== 'LI' || !visible(li, true)) continue;
          const nested = li.querySelector('ul,ol');
          const own = clean(inline(li, true), 2000);
          push(`${'  '.repeat(listDepth)}${tag === 'OL' ? `${i++}.` : '-'} ${own}`);
          if (nested) block(nested, listDepth + 1);
        }
        return;
      }
      if (tag === 'TABLE') {
        const rows = [...el.rows].slice(0, 200).map((r) => [...r.cells].map((c) => clean(c.innerText, 120).replace(/\|/g, '\\|')));
        if (rows.length) {
          push('\n| ' + rows[0].join(' | ') + ' |');
          push('|' + rows[0].map(() => ' --- |').join(''));
          for (const r of rows.slice(1)) push('| ' + r.join(' | ') + ' |');
          push('');
        }
        return;
      }
      if (tag === 'PRE') { push('\n```\n' + el.innerText + '\n```\n'); return; }
      if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || tag === 'BUTTON') {
        const role = roleOf(el); const name = nameOf(el, role);
        if (name) push(`[${role}: ${name}]`);
        return;
      }
      if (tag === 'IFRAME') return;
      const hasBlockChild = [...el.children].some((c) => BLOCK.has(c.tagName) || /^H[1-6]$|^UL$|^OL$|^TABLE$|^PRE$/.test(c.tagName)) || rootOf(el);
      if (!hasBlockChild) {
        const t = clean(inline(el), 100000);
        if (t) push(t);
        return;
      }
      if (rootOf(el)) for (const c of rootOf(el).childNodes) block(c, listDepth);
      for (const c of el.childNodes) block(c, listDepth);
    }
    block(root, 0);
    let text = out.join('\n').replace(/\n{3,}/g, '\n\n').trim();
    if (text.length > max) text = text.slice(0, max) + `\n\n[cut at ${max} characters]`;
    return text;
  }

  function getText() {
    return { url: location.href, title: document.title, text: toMarkdown(document.body, 40000) };
  }

  // What is in the middle of the screen moves, or what holds it: many pages scroll a part of theirs.
  function scroll({ to }) {
    const moves = (n) => n.scrollHeight > n.clientHeight + 4 && /auto|scroll|overlay/.test(getComputedStyle(n).overflowY);
    let el = landingAt(innerWidth / 2, innerHeight / 2);
    while (el && !moves(el)) el = up(el);
    el ||= document.scrollingElement;
    const by = el === document.scrollingElement ? innerHeight : el.clientHeight;
    const top = { up: el.scrollTop - by * 0.85, top: 0, bottom: el.scrollHeight }[to] ?? el.scrollTop + by * 0.85;
    const was = el.scrollTop;
    el.scrollTo({ top, behavior: 'instant' });
    return el.scrollTop !== was;
  }

  const has = ({ text }) => !!document.body?.innerText.includes(text);

  // ---------------------------------------------------------------- overlay (top frame only)
  let overlay = null;
  let hideTimer = null;
  function ensureOverlay() {
    if (overlay && overlay.host.isConnected) return overlay;
    const host = document.createElement('div');
    host.style.cssText = 'all:initial;position:fixed;inset:0;pointer-events:none;z-index:2147483647;';
    const shadow = host.attachShadow({ mode: 'closed' });
    shadow.innerHTML = `
      <style>
        .frame{position:fixed;inset:0;box-shadow:inset 0 0 0 2px rgba(245,158,11,.9),inset 0 0 24px rgba(245,158,11,.35);opacity:0;transition:opacity .25s}
        .on .frame{opacity:1}
        .cursor{position:fixed;left:0;top:0;width:22px;height:22px;transform:translate(-100px,-100px);transition:transform .18s cubic-bezier(.2,.7,.3,1);filter:drop-shadow(0 1px 2px rgba(0,0,0,.4));opacity:0}
        .on .cursor{opacity:1}
        .ripple{position:fixed;width:28px;height:28px;margin:-14px 0 0 -14px;border-radius:50%;border:2px solid rgba(245,158,11,.95);animation:r .45s ease-out forwards}
        @keyframes r{from{transform:scale(.3);opacity:1}to{transform:scale(1.6);opacity:0}}
        .badge{position:fixed;right:12px;bottom:12px;display:flex;gap:8px;align-items:center;font:500 12px/1 system-ui,sans-serif;color:#1c1917;background:#fafaf9;border:1px solid #f59e0b;border-radius:999px;padding:6px 6px 6px 12px;opacity:0;transition:opacity .25s;pointer-events:none}
        .on .badge{opacity:1;pointer-events:auto}
        .badge.left{right:auto;left:12px}
        .badge button{all:unset;cursor:pointer;background:#1c1917;color:#fafaf9;border-radius:999px;padding:4px 10px;font:600 11px/1 system-ui,sans-serif}
      </style>
      <div class="wrap">
        <div class="frame"></div>
        <svg class="cursor" viewBox="0 0 24 24"><path d="M4 2l16 9-7 2-3 7z" fill="#1c1917" stroke="#fafaf9" stroke-width="1.5" stroke-linejoin="round"/></svg>
        <div class="badge"><span></span> <button></button></div>
      </div>`;
    const wrap = shadow.querySelector('.wrap');
    shadow.querySelector('span').textContent = chrome.i18n.getMessage('using');
    shadow.querySelector('button').textContent = chrome.i18n.getMessage('stop');
    shadow.querySelector('button').addEventListener('click', () => {
      chrome.runtime.sendMessage({ do: 'pause', on: true });
      wrap.classList.remove('on');
    });
    (document.body || document.documentElement).appendChild(host);
    overlay = { host, shadow, wrap, cursor: shadow.querySelector('.cursor') };
    return overlay;
  }
  function activity({ x, y, click }) {
    if (!IS_TOP) return;
    const o = ensureOverlay();
    o.wrap.classList.add('on');
    if (typeof x === 'number') {
      o.cursor.style.transform = `translate(${x - 4}px,${y - 2}px)`;
      // Keep the Stop badge away from where Clio is about to click.
      const badge = o.shadow.querySelector('.badge');
      const b = badge.getBoundingClientRect();
      if (x > b.left - 40 && x < b.right + 40 && y > b.top - 40 && y < b.bottom + 40) badge.classList.toggle('left');
    }
    if (click && typeof x === 'number') {
      const r = document.createElement('div');
      r.className = 'ripple';
      r.style.left = x + 'px'; r.style.top = y + 'px';
      o.wrap.appendChild(r);
      setTimeout(() => r.remove(), 500);
    }
    clearTimeout(hideTimer);
    hideTimer = setTimeout(() => o.wrap.classList.remove('on'), 4000);
  }

  // ---------------------------------------------------------------- dispatcher
  const handlers = {
    snapshot,
    hello,
    where,
    reached,
    pressed,
    resolve,
    look,
    field,
    typed,
    focus,
    chooses,
    /** What only the person reads is not in the picture either. */
    veil: ({ on }) => {
      for (const f of deepAll(document, 'input')) if (theirs(f)) f.style.setProperty('-webkit-text-security', on ? 'disc' : '', 'important');
      return true;
    },
    getText,
    has,
    activity: (a) => { activity(a); return true; },
    overlay: ({ visible: v }) => { if (overlay?.host) overlay.host.style.display = v ? '' : 'none'; return true; },
    scroll,
  };

  chrome.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
    if (!msg || msg.__clio !== true) return false;
    const fn = handlers[msg.op];
    if (!fn) { sendResponse({ error: `unknown op ${msg.op}` }); return false; }
    Promise.resolve()
      .then(() => fn(msg.args || {}))
      .then((result) => sendResponse({ result }), (e) => sendResponse({ error: String(e.message || e) }));
    return true;
  });
})();
