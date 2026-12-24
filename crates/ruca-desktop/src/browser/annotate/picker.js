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
const after = read(Element, 'nextElementSibling');
const first = read(Element, 'firstElementChild');
const within = read(DocumentFragment, 'firstElementChild');
const visible = read(HTMLElement, 'innerText');
const rootOf = read(Document, 'documentElement');
// Half a surrogate pair, from the cut or from the page, would make the whole answer unreadable.
const cut = (text, max) => text.slice(0, max).replace(/[\ud800-\udfff]/gu, '');
const attribute = (el, name) => cut(Element.prototype.getAttribute.call(el, name) ?? '', 300);
const bounds = (el) => {
  const r = Element.prototype.getBoundingClientRect.call(el);
  // WebKit takes the root's CSS zoom, which Fit to Width sets, out of the place in the document
  // but not out of how far that is scrolled.
  const zoom = Number.parseFloat(getComputedStyle(rootOf.call(document)).zoom) || 1;
  const { scrollX, scrollY } = globalThis;
  return [
    (r.x + scrollX) * zoom - scrollX,
    (r.y + scrollY) * zoom - scrollY,
    r.width * zoom,
    r.height * zoom
  ];
};
if (!Object.hasOwn(globalThis, 'rucaPicker')) {
  Object.defineProperty(globalThis, 'rucaPicker', {
    value: { elements: new Map(), latest: null, turn: 0, last: null, steps: null }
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

// The element at a point, or the one the arrow keys went to until the pointer really moves.
const aim = (x, y) => {
  const steps = state.steps;
  if (steps && connected.call(steps.el) && Math.hypot(x - steps.x, y - steps.y) < 6) return steps.el;
  state.steps = null;
  return at(x, y);
};

const above = (el) => {
  const up = parent.call(el);
  const root = up ? null : Node.prototype.getRootNode.call(el);
  return root instanceof ShadowRoot ? host.call(root) : up;
};

const unseen = ['html', 'body', 'head', 'script', 'style', 'noscript', 'template', 'link', 'meta'];
const pickable = (el) => el && connected.call(el) && !unseen.includes(tag.call(el));

// The first element from `el` on that has a box, or else the first that could have one.
const along = (el, next) => {
  let spare = null;
  for (let n = 0; el && n < 10000; n++, el = next.call(el)) {
    if (!pickable(el)) continue;
    const [, , width, height] = bounds(el);
    if (width > 0 || height > 0) return el;
    spare ??= el;
  }
  return spare;
};

const beside = (el, way, path) => {
  if (way === 'up') {
    const up = above(el);
    if (!pickable(up)) return null;
    if (path.push(el) > 64) path.shift();
    return up;
  }
  if (way === 'down') {
    // Back to where the way up came from.
    while (path.length) {
      const child = path.pop();
      if (pickable(child) && above(child) === el) return child;
    }
    const root = shadow.call(el);
    return (root && along(within.call(root), after)) ?? along(first.call(el), after);
  }
  const next = way === 'left' ? before : after;
  const found = along(next.call(el), next);
  if (found) path.length = 0;
  return found;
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
    const el = aim(x, y);
    return el ? JSON.stringify({ rect: bounds(el) }) : null;
  },
  step(way, x, y) {
    const el = aim(x, y);
    if (!el) return null;
    state.steps ??= { el, x, y, path: [] };
    state.steps.el = beside(el, way, state.steps.path) ?? el;
    return JSON.stringify({ rect: bounds(state.steps.el) });
  },
  pick(id, x, y) {
    const el = aim(x, y);
    if (!el) return null;
    const known = [...state.elements].filter(([, other]) => other === el).map(([id]) => id);
    state.elements.set(id, el);
    state.latest = id;
    const text = (el instanceof HTMLElement ? visible : content).call(el) ?? '';
    return JSON.stringify({
      rect: bounds(el),
      known,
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
