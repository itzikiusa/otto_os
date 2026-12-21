// Installed only in the top frame of a bundled document. The per-view key
// stays in this closure. Replies include a document id so a reload never
// delivers an old response to a new promise with the same sequence number.
((label, key) => {
  if (window !== top || location.protocol !== 'tauri:' || location.host !== 'localhost' ||
      location.username || location.password || !['/', '/index.html', ''].includes(location.pathname)) return;
  const documentId = Array.from(crypto.getRandomValues(new Uint32Array(4))).join('-');
  const pending = new Map();
  const listeners = new Map();
  const callbacks = new Map();
  let next = 0;
  function send(command, args) {
    return new Promise((resolve, reject) => {
      const id = ++next;
      pending.set(id, { resolve, reject });
      try {
        window.ipc.postMessage(JSON.stringify({ id, key, documentId, command, args }));
      } catch (error) {
        pending.delete(id);
        reject(error);
      }
    });
  }
  async function invoke(command, args = {}) {
    if (command === 'plugin:event|listen') {
      const { event, handler, target } = args;
      if (target && (target.kind !== 'Webview' || target.label !== label)) {
        throw new Error('Native events belong to the current view.');
      }
      if (!callbacks.has(handler)) throw new Error('Unknown native event listener.');
      listeners.set(handler, event);
      if (event === 'otto://close-requested') {
        try { await send('window_guard', { enabled: true }); }
        catch (e) { listeners.delete(handler); throw e; }
      }
      return handler;
    }
    if (command === 'plugin:event|unlisten') {
      const event = listeners.get(args.eventId);
      listeners.delete(args.eventId);
      if (event === 'otto://close-requested' && ![...listeners.values()].includes(event)) {
        await send('window_guard', { enabled: false });
      }
      return;
    }
    const result = await send(command, args);
    if (command === 'clipboard_image' || command === 'clipboard_icon') {
      return Uint8Array.from(atob(result), c => c.charCodeAt(0)).buffer;
    }
    return result;
  }
  function reply(doc, id, ok, value) {
    if (doc !== documentId) return;
    const request = pending.get(id);
    if (!request) return;
    pending.delete(id);
    if (ok) request.resolve(value);
    else request.reject(new Error(String(value)));
  }
  function receive(event, payload) {
    for (const [id, name] of [...listeners]) {
      if (name === event) queueMicrotask(() => callbacks.get(id)?.({ id, event, payload }));
    }
  }
  Object.defineProperty(window, '__OTTO_DESKTOP__', { value: Object.freeze({
    metadata: Object.freeze({ currentWebview: Object.freeze({ label }) }),
    invoke, reply, receive,
    transformCallback(fn) { callbacks.set(++next, fn); return next; },
    unregisterCallback(id) { callbacks.delete(id); },
  }) });
  // Explicit drag actions cover compound title bars. Simple drag regions
  // still need their native behavior on the empty strip itself.
  document.addEventListener('mousedown', event => {
    if (event.button !== 0 || !event.target?.matches?.('[data-otto-drag-region]') ||
        window.__OTTO_NATIVE_PANE__ || event.defaultPrevented || event.ottoHandled) return;
    void invoke(event.detail === 2 ? 'window_toggle_maximize' : 'window_drag');
  });
})
