// This small controller is the only script allowed in a default preview.
// It lives in the isolated preview document, never in the Otto window.
(() => {
  const host = document.currentScript;
  if (!host?.nonce) return;
  const nonce = host.nonce;
  host.remove();
  const { port1, port2 } = new MessageChannel();
  const post = port1.postMessage.bind(port1);
  let placing = false;
  /** @type {HTMLSpanElement | undefined} */
  let marker;
  /** @type {HTMLStyleElement | undefined} */
  let cursor;
  /** @param {boolean} value */
  function positionMode(value) {
    placing = value;
    cursor?.remove();
    if (!value) return;
    cursor = document.createElement('style');
    cursor.textContent = '*{cursor:crosshair!important}';
    document.head.append(cursor);
  }
  /** @param {number} v */
  const clamp = v => Math.min(1, Math.max(0, v));
  /** @typedef {{x: number, y: number, label: string}} Pin */
  /** @type {Pin | null} */
  let activePin = null;
  /** @param {Element} node */
  const describe = node => String(node.getAttribute('aria-label') || node.getAttribute('alt') || node.textContent || '').trim().replace(/\s+/g, ' ').slice(0, 160);
  // A mobile layout can move the same control to a different row. Use the
  // nearest matching visible label when coordinates alone would miss it.
  // Only inspect bounded, simple elements. Never evaluate a supplied selector.
  /** @param {Pin} pin */
  function pinPosition(pin) {
    const x = pin.x * document.documentElement.scrollWidth;
    const y = pin.y * document.documentElement.scrollHeight;
    let point = { x, y };
    if (!pin.label) return point;
    const nodes = document.body.getElementsByTagName('*');
    let nearest = Infinity;
    for (let i = 0; i < Math.min(12000, nodes.length); i++) {
      const el = nodes[i];
      if (el.childElementCount && !el.matches('button,a,label,[aria-label],[alt]')) continue;
      if (el.matches('script,style') || describe(el) !== pin.label) continue;
      const box = el.getBoundingClientRect();
      if (!box.width || !box.height || getComputedStyle(el).visibility === 'hidden') continue;
      const left = box.left + scrollX;
      const top = box.top + scrollY;
      if (x >= left && x <= left + box.width && y >= top && y <= top + box.height) return { x, y };
      const center = { x: left + box.width / 2, y: top + box.height / 2 };
      const distance = Math.hypot(center.x - x, center.y - y);
      if (distance < nearest) { nearest = distance; point = center; }
    }
    return point;
  }
  /** @param {Pin | null} pin @param {boolean} jump */
  function showPin(pin, jump) {
    activePin = pin;
    marker?.remove();
    if (!pin) return;
    const { x, y } = pinPosition(pin);
    if (jump) scrollTo({ left: Math.max(0, x - innerWidth / 2), top: Math.max(0, y - innerHeight / 2), behavior: 'instant' });
    marker = document.createElement('span');
    marker.setAttribute('data-review-pin', '');
    marker.setAttribute('aria-hidden', 'true');
    marker.style.cssText = 'all:initial;position:absolute;z-index:2147483647;pointer-events:none;display:block;border-radius:50%;width:15px;height:15px;border:3px solid Canvas;background:Highlight;box-shadow:0 0 0 1px CanvasText;transform:translate(-50%,-50%)';
    marker.style.left = Math.max(11, Math.min(x, document.documentElement.scrollWidth - 11)) + 'px';
    marker.style.top = Math.max(11, Math.min(y, document.documentElement.scrollHeight - 11)) + 'px';
    document.documentElement.append(marker);
  }
  let layout = 0;
  function relayout() {
    if (!activePin || layout) return;
    layout = requestAnimationFrame(() => {
      layout = 0;
      showPin(activePin, false);
    });
  }
  addEventListener('resize', relayout);
  addEventListener('load', relayout);
  /** @param {string} fragment */
  function anchor(fragment) {
    const next = fragment ? '#' + encodeURIComponent(fragment) : '';
    if (location.hash !== next && (next || !location.hash.match(/^#[0-9-]+$/))) {
      location.replace(next || '#');
    }
    if (fragment) document.getElementById(fragment)?.scrollIntoView();
  }
  addEventListener('click', e => {
    if (!(e.target instanceof Element)) return;
    if (placing) {
      e.preventDefault();
      e.stopImmediatePropagation();
      positionMode(false);
      const label = describe(e.target);
      const pin = { x: clamp(e.pageX / document.documentElement.scrollWidth), y: clamp(e.pageY / document.documentElement.scrollHeight), label };
      showPin(pin, false);
      post({ type: 'pin', pin });
      return;
    }
    const link = e.target.closest?.('a,area');
    if (!link) return;
    const href = link.getAttribute('data-otto-link') || link.getAttribute('href') || link.getAttribute('xlink:href');
    if (!href) return;
    e.preventDefault();
    if (href.length <= 4096) post({ type: 'link', href });
  }, true);
  addEventListener('submit', e => e.preventDefault(), true);
  addEventListener('keydown', e => {
    if (e.key === 'Escape') { e.preventDefault(); post({ type: 'escape' }); }
  }, true);
  port1.onmessage = ({ data }) => {
    if (data.type === 'mode') positionMode(data.placing);
    if (data.type === 'anchor') anchor(data.fragment);
    if (data.type === 'locate') showPin(data.pin, true);
  };
  parent.postMessage({ mockupReady: nonce }, '*', [port2]);
  addEventListener('DOMContentLoaded', () => post({ type: 'ready' }), { once: true });
})();
