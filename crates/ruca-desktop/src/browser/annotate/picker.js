// Runs in Ruca's own content world: the page shares the document but none of these objects.
// Names in a page's markup still shadow properties of `window`, `document` and forms in every
// world, so everything is reached through the prototypes.
const read = (type, name) => Object.getOwnPropertyDescriptor(type.prototype, name).get;
const parent = read(Node, 'parentElement');
const connected = read(Node, 'isConnected');
const content = read(Node, 'textContent');
const tag = read(Element, 'localName');
const shadow = read(Element, 'shadowRoot');
const host = read(ShadowRoot, 'host');
const before = read(Element, 'previousElementSibling');
const visible = read(HTMLElement, 'innerText');
// Half a surrogate pair, from the cut or from the page, would make the whole answer unreadable.
const cut = (text, max) => text.slice(0, max).replace(/[\ud800-\udfff]/gu, '');
const attribute = (el, name) => cut(Element.prototype.getAttribute.call(el, name) ?? '', 300);
const bounds = (el) => {
  const r = Element.prototype.getBoundingClientRect.call(el);
  return [r.x, r.y, r.width, r.height];
};
if (!Object.hasOwn(globalThis, 'rucaPicker')) {
  Object.defineProperty(globalThis, 'rucaPicker', {
    value: { elements: new Map(), latest: null, turn: 0, last: null }
  });
}
const state = globalThis.rucaPicker;

const at = (x, y) => {
  let el = Document.prototype.elementFromPoint.call(document, x, y);
  for (let depth = 0; el && depth < 20; depth++) {
    const root = shadow.call(el);
    const inner = root && ShadowRoot.prototype.elementFromPoint.call(root, x, y);
    if (!inner || inner === el) break;
    el = inner;
  }
  return el;
};

const selector = (el) => {
  let path = '';
  let joint = '';
  for (let depth = 0; el && depth < 12; depth++) {
    const id = attribute(el, 'id');
    if (id) return cut('#' + CSS.escape(id) + joint + path, 700);
    const name = tag.call(el);
    let nth = 1;
    for (let s = before.call(el); s && nth < 1000; s = before.call(s)) {
      if (tag.call(s) === name) nth++;
    }
    path = CSS.escape(name) + (nth > 1 ? `:nth-of-type(${nth})` : '') + joint + path;
    joint = ' > ';
    const up = parent.call(el);
    const root = up ? null : Node.prototype.getRootNode.call(el);
    if (root instanceof ShadowRoot) joint = ' >>> ';
    el = root instanceof ShadowRoot ? host.call(root) : up;
  }
  return cut(path, 700);
};

const changed = () =>
  new Promise((resolve) => {
    const stop = new AbortController();
    const done = () => {
      stop.abort();
      clearTimeout(timer);
      resolve();
    };
    const options = { capture: true, passive: true, signal: stop.signal };
    EventTarget.prototype.addEventListener.call(globalThis, 'scroll', done, options);
    EventTarget.prototype.addEventListener.call(globalThis, 'resize', done, options);
    // What moves without either event, such as content that loads late.
    const timer = setTimeout(done, 500);
  });

const picker = {
  hover(x, y) {
    const el = at(x, y);
    return el ? JSON.stringify({ rect: bounds(el) }) : null;
  },
  pick(id, x, y) {
    const el = at(x, y);
    if (!el) return null;
    state.elements.set(id, el);
    state.latest = id;
    const text = (el instanceof HTMLElement ? visible : content).call(el) ?? '';
    return JSON.stringify({
      rect: bounds(el),
      url: cut(location.href, 8193),
      tag: cut(tag.call(el), 100),
      role: attribute(el, 'role'),
      name: ['aria-label', 'alt', 'title', 'placeholder'].map((n) => attribute(el, n)).find(Boolean) ?? '',
      selector: selector(el),
      text: cut(text, 20000)
    });
  },
  // Answers once an element of `ids` has moved or gone, and at once for a new set.
  async track(ids, fresh) {
    const turn = ++state.turn;
    if (fresh) {
      state.last = null;
      for (const id of state.elements.keys()) {
        if (!ids.includes(id) && id !== state.latest) state.elements.delete(id);
      }
    }
    while (state.turn === turn) {
      const rects = JSON.stringify(
        ids.map((id) => {
          const el = state.elements.get(id);
          return el && connected.call(el) ? bounds(el) : null;
        })
      );
      if (rects !== state.last) {
        state.last = rects;
        return rects;
      }
      await changed();
    }
    return null;
  }
};
