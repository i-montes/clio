// Runs in the frames of a tab Clio works in, and only there (background.js puts it in when it acts):
// lists what is on the page with refs, says where a ref is, what a click on it would do and what is
// written beside it, fills fields, reads text and draws the mark the person sees.
(() => {
  if (window.__clioContent) return;
  window.__clioContent = true;

  const IS_TOP = window === window.top;
  const OVERLAY_ID = 'clio-browser-overlay';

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
      if (el.type === 'password') return el.value ? '••••' : '';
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
      if (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'NOSCRIPT' || tag === 'TEMPLATE' || tag === 'HEAD' || el.id === OVERLAY_ID) return;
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

      if (el.shadowRoot) walk(el.shadowRoot, nextDepth);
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

  // ---------------------------------------------------------------- frame offsets
  // Each frame asks its parent for the position of its <iframe>; works across origins.
  const offsetWaiters = new Map();
  window.addEventListener('message', (e) => {
    const d = e.data;
    if (!d || typeof d !== 'object' || !d.__clio) return;
    if (d.__clio === 'offset?') {
      const frameEl = [...document.querySelectorAll('iframe,frame')].find((f) => f.contentWindow === e.source);
      if (!frameEl) return;
      const r = frameEl.getBoundingClientRect();
      const cs = getComputedStyle(frameEl);
      const x = r.left + frameEl.clientLeft + parseFloat(cs.paddingLeft || 0);
      const y = r.top + frameEl.clientTop + parseFloat(cs.paddingTop || 0);
      topOffset().then((o) => e.source.postMessage({ __clio: 'offset!', nonce: d.nonce, x: x + o.x, y: y + o.y }, '*'));
    } else if (d.__clio === 'offset!' && e.source === window.parent) {
      const w = offsetWaiters.get(d.nonce);
      if (w) { offsetWaiters.delete(d.nonce); w({ x: d.x, y: d.y }); }
    }
  });
  function topOffset() {
    if (IS_TOP) return Promise.resolve({ x: 0, y: 0 });
    return new Promise((resolve, reject) => {
      const nonce = Math.random().toString(36).slice(2);
      offsetWaiters.set(nonce, resolve);
      window.parent.postMessage({ __clio: 'offset?', nonce }, '*');
      setTimeout(() => { if (offsetWaiters.delete(nonce)) reject(new Error('Could not locate this frame on the page.')); }, 1500);
    });
  }

  function describe(el) {
    const role = roleOf(el) || el.tagName.toLowerCase();
    const name = nameOf(el, role);
    return name ? `${role} "${name}"` : role;
  }

  // Up and down through open shadow roots, which `closest` and `contains` stop at.
  const up = (n) => n.parentElement || n.getRootNode().host || null;
  const nearest = (n, sel) => { for (; n; n = up(n)) if (n.matches(sel)) return n; return null; };
  const within = (n, el) => { for (; n; n = up(n)) if (n === el) return true; return false; };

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
    return { x, y, r, hit: landingAt(x, y) };
  }
  function landingAt(x, y) {
    let hit = document.elementsFromPoint(x, y).find((h) => h.id !== OVERLAY_ID) || null;
    for (let h; (h = hit?.shadowRoot?.elementFromPoint(x, y)) && h !== hit; ) hit = h;
    return hit;
  }

  // The point to click for `ref`, on the page. Something else drawn over it gets no click by mistake.
  async function resolve({ ref }) {
    const el = elOf(ref);
    const { x, y, r, hit } = landing(el);
    if (hit && !within(hit, el) && !within(el, hit) && ![...(el.labels || [])].some((l) => within(hit, l))) {
      throw new Error(`${describe(el)} is covered by ${describe(nearest(hit, ACTS) || hit)}: nothing was clicked. Deal with what covers it first.`);
    }
    if (hit?.tagName === 'IFRAME') throw new Error('That is a frame: use the refs of what is inside it.');
    const o = await topOffset();
    return { x: x + o.x, y: y + o.y, desc: describe(el), rect: { x: r.left + o.x, y: r.top + o.y, width: r.width, height: r.height } };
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

  // What only the person writes: a password, a card, a code sent to their phone.
  const THEIRS = /(^|\s)(cc-|one-time-code|current-password|new-password)/;
  const theirs = (el) => el.tagName === 'INPUT' && (el.type === 'password' || THEIRS.test(attr(el, 'autocomplete').toLowerCase()));

  // Puts `value` in a field. Text is only made ready here (`type`: the field is focused, with what the
  // new text replaces selected): background.js types it as the keyboard does.
  function field({ ref, value, add }) {
    const el = elOf(ref);
    const tag = el.tagName;
    const type = tag === 'INPUT' ? el.type : '';
    if (theirs(el)) throw new Error(`${describe(el)} is for the person to fill: passwords, cards and codes are never yours to write. Ask them to do it in that tab.`);
    if (type === 'file') throw new Error('Files cannot be attached from here: ask the person to do it in that tab.');
    if (el.disabled || el.readOnly) throw new Error(`${describe(el)} cannot be changed now.`);
    if (type === 'checkbox' || type === 'radio') {
      const want = value === true || value === 'true';
      if (el.checked !== want) el.click();
      return { done: `${describe(el)} ${want ? 'checked' : 'unchecked'}` };
    }
    const text = value == null ? '' : String(value);
    if (tag === 'SELECT') {
      const wanted = text.trim().toLowerCase();
      const o = [...el.options].find((x) => [x.value, x.label, x.text].some((s) => s.trim().toLowerCase() === wanted));
      if (!o) throw new Error(`No option of ${describe(el)} is "${text}". Options: ${[...el.options].map((x) => x.label.trim()).slice(0, 30).join(' | ')}`);
      if (el.multiple) o.selected = true;
      else el.value = o.value;
      el.dispatchEvent(new Event('input', { bubbles: true }));
      el.dispatchEvent(new Event('change', { bubbles: true }));
      return { done: `${describe(el)} = ${o.label.trim()}` };
    }
    if (tag !== 'INPUT' && tag !== 'TEXTAREA' && !el.isContentEditable) throw new Error(`${describe(el)} is not a field: to change it, click it.`);
    el.scrollIntoView({ block: 'nearest', behavior: 'instant' });
    el.focus();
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
  function around(el) {
    const own = el.form || nearest(el, 'form,dialog,[role=dialog],[role=alertdialog]');
    if (own) return own;
    let p = up(el);
    for (let i = 0; p && p !== document.body && i < 8; i++, p = up(p)) if (p.querySelector(EDITABLE)) return p;
    return null;
  }

  // For the rule that keeps for the person what is done in their name, and for what they are shown
  // when it asks them: what the element is, and what is written where it acts. For a click it is what
  // the click lands on, which may be inside what `ref` names (a whole form) or around it.
  function look({ ref, click }) {
    const named = elOf(ref);
    const hit = click ? landing(named).hit : null;
    const el = (hit && nearest(hit, ACTS)) || named;
    const role = roleOf(el) || el.tagName.toLowerCase();
    const box = around(el);
    const fields = [];
    for (const f of box ? box.querySelectorAll(EDITABLE) : []) {
      if (fields.length === 20) break;
      if (!visible(f) || f.parentElement?.closest('[contenteditable=true],[contenteditable=""]')) continue;
      const value = theirs(f) ? (f.value ? '••••' : '') : ['checkbox', 'radio'].includes(f.type) ? (f.checked ? '✓' : '') : f.tagName === 'SELECT' ? f.selectedOptions[0]?.label : written(f);
      if (value && value.trim()) fields.push([nameOf(f, roleOf(f)) || roleOf(f) || '', String(value).trim().slice(0, 2000)]);
    }
    const button = el.tagName === 'BUTTON' ? el.type === 'submit' && !!el.form : el.tagName === 'INPUT' && ['submit', 'image'].includes(el.type);
    const first = el.form && [...el.form.elements].find((x) => x.type === 'submit');
    const search = el.type === 'search' || ['searchbox', 'combobox'].includes(role) || !!nearest(el, '[role=search]') || /\b(search|buscar|busca|q|query)\b/i.test(`${attr(el, 'name')} ${attr(el, 'aria-label')} ${attr(el, 'placeholder')}`);
    return {
      role,
      name: nameOf(el, role) || clean(attr(el, 'title')),
      // What it says right there, when its name for screen readers is another.
      text: hit && !hit.isContentEditable ? clean(hit.innerText) : '',
      host: location.host,
      submits: button,
      editable: el.isContentEditable || el.tagName === 'TEXTAREA',
      field: ['INPUT', 'TEXTAREA'].includes(el.tagName) && !button || el.isContentEditable,
      search,
      enter: first ? nameOf(first, 'button') : null,
      card: !!box?.querySelector('[autocomplete*="cc-"]'),
      around: box ? clean(box.innerText, 600) : '',
      fields,
    };
  }

  function focus({ ref }) {
    const el = elOf(ref);
    el.focus();
    return describe(el);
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
      if (['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'SVG'].includes(tag) || el.id === OVERLAY_ID || !visible(el, true)) return;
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
      const hasBlockChild = [...el.children].some((c) => BLOCK.has(c.tagName) || /^H[1-6]$|^UL$|^OL$|^TABLE$|^PRE$/.test(c.tagName)) || el.shadowRoot;
      if (!hasBlockChild) {
        const t = clean(inline(el), 100000);
        if (t) push(t);
        return;
      }
      if (el.shadowRoot) for (const c of el.shadowRoot.childNodes) block(c, listDepth);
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
    host.id = OVERLAY_ID;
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
    resolve,
    look,
    field,
    typed,
    focus,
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
