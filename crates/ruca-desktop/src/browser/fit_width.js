// Orca's Fit to Width: scales the document down until it no longer overflows the view, for as
// long as it shows `site`. It measures when called and when the view or the document says that
// something loaded or was resized, never on a change of the page's own, so that no page can keep
// it running. Null undoes it. Runs in a content world of its own and answers nothing.
const fitWidth = (site) => {
  const KEY = '__rucaFitWidth';
  if (site !== null) {
    if (location.hostname !== site) return;
    if (window[KEY]?.refit()) return;
  }
  window[KEY]?.stop();
  delete window[KEY];
  const root = document.documentElement;
  if (site === null || !root?.style) return;
  const own = root.style.getPropertyValue('zoom');
  const priority = root.style.getPropertyPriority('zoom');
  const current = () => Number.parseFloat(getComputedStyle(root).zoom) || 1;
  // Sets the scale, or measures for it at the page's own, and keeps the place in the page.
  const scale = (fitted) => {
    const applied = current();
    const { scrollX, scrollY } = window;
    if (own) root.style.setProperty('zoom', own, priority);
    else root.style.removeProperty('zoom');
    const base = current();
    let zoom = base;
    if (fitted) {
      const { clientWidth, scrollWidth } = document.scrollingElement || root;
      // A hidden view has no width; it is measured again once it gets one.
      const ratio = clientWidth > 0 && scrollWidth > 0 ? clientWidth / scrollWidth : 1;
      if (ratio < 0.99) {
        zoom = base * ratio;
        root.style.setProperty('zoom', String(zoom), 'important');
      }
    }
    if (zoom !== applied && (scrollX || scrollY)) {
      window.scrollTo({
        left: (scrollX * zoom) / applied,
        top: (scrollY * zoom) / applied,
        behavior: 'instant',
      });
    }
  };
  let stopped = false;
  let frame = 0;
  const schedule = () => {
    if (!stopped && !frame) {
      frame = requestAnimationFrame(() => {
        frame = 0;
        if (root.isConnected) scale(true);
      });
    }
  };
  // A page can send events of its own as often as it likes.
  const changed = (event) => event.isTrusted && schedule();
  const events = [
    [window, 'resize'],
    [window, 'load'],
    [document, 'DOMContentLoaded'],
    [document, 'visibilitychange'],
  ];
  for (const [target, name] of events) target.addEventListener(name, changed);
  document.fonts?.ready?.then(schedule, () => {});
  window[KEY] = {
    refit: () => {
      if (!root.isConnected) return false;
      scale(true);
      return true;
    },
    stop: () => {
      stopped = true;
      cancelAnimationFrame(frame);
      for (const [target, name] of events) target.removeEventListener(name, changed);
      scale(false);
    },
  };
  scale(true);
};
