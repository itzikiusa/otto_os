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

  // OT-38.04 / OT-38.05 / OT-38.07: Report the first real user interaction
  // once per process so cold-launch timing is measured accurately and the
  // deferred indexing gate settles & releases cleanly.
  if (typeof window.addEventListener === 'function') {
    let interactiveMarked = false;
    function markInteractiveOnce() {
      if (interactiveMarked) return;
      interactiveMarked = true;
      window.removeEventListener('pointerdown', markInteractiveOnce, true);
      window.removeEventListener('keydown', markInteractiveOnce, true);
      void invoke('startup_mark_interactive', { elapsedMs: null }).catch(() => {});
    }
    window.addEventListener('pointerdown', markInteractiveOnce, { capture: true, passive: true });
    window.addEventListener('keydown', markInteractiveOnce, { capture: true, passive: true });

    // OT-38.06: Persist the last active pane route from the live app window so
    // the next launch restores the active pane ahead of background dashboards.
    if (label !== 'otto-tray' && label !== 'otto-bar' && label !== 'otto-clipboard') {
      let lastRecordedRoute = '';
      const recordRoute = () => {
        const route = (location.hash && location.hash.length > 1)
          ? location.hash.slice(1)
          : (location.pathname || '/');
        if (route === lastRecordedRoute || route.startsWith('/tray') || route.startsWith('/bar')) return;
        lastRecordedRoute = route;
        void invoke('startup_record_active_pane', {
          windowLabel: label,
          paneId: label,
          route,
        }).catch(() => {});
      };
      window.addEventListener('hashchange', recordRoute);
      window.addEventListener('popstate', recordRoute);
      // OT-38.06: Restore the recorded last active pane route ahead of background
      // dashboards and notify the native host once the active pane is ready.
      const restorePaneHandler = ++next;
      callbacks.set(restorePaneHandler, ({ payload }) => {
        const targetRoute = typeof payload === 'string' ? payload : payload?.route;
        if (targetRoute && typeof targetRoute === 'string') {
          const hashTarget = targetRoute.startsWith('#') ? targetRoute : `#${targetRoute.startsWith('/') ? targetRoute : '/' + targetRoute}`;
          if (location.hash !== hashTarget) {
            location.hash = hashTarget;
          }
        }
        requestAnimationFrame(() => {
          void invoke('startup_record_active_pane', {
            windowLabel: label,
            paneId: label,
            route: targetRoute || location.hash || '/',
          }).catch(() => {});
        });
      });
      listeners.set(restorePaneHandler, 'otto://restore-active-pane');
      // Also mark pane ready after first paint so single-window cold boots
      // without a saved route never stall deferred dashboard loads.
      requestAnimationFrame(() => {
        void invoke('startup_record_active_pane', {
          windowLabel: label,
          paneId: label,
          route: location.hash || location.pathname || '/',
        }).catch(() => {});
      });

      // OT-38.01 / OT-38.03: Track real unsaved edits at their source inside
      // app windows so live drafts appear in readiness & headroom BEFORE restart.
      let dirtyDraftRegistered = false;
      const dirtyDraftId = `unsaved-draft:${label}`;
      const syncDirtyState = () => {
        const hasDirty = Array.from(document.querySelectorAll('textarea, input[type="text"], [contenteditable="true"]'))
          .some((el) => {
            if (el.hasAttribute('data-otto-ignore-dirty')) return false;
            if (el instanceof HTMLTextAreaElement || el instanceof HTMLInputElement) {
              return el.value !== el.defaultValue && el.value.trim().length > 0;
            }
            return Boolean(el.getAttribute('data-dirty') === 'true');
          });
        if (hasDirty && !dirtyDraftRegistered) {
          dirtyDraftRegistered = true;
          void workBridge.register({
            id: dirtyDraftId,
            kind: 'unsaved_draft',
            label: `Unsaved edits in ${label}`,
            disposition: 'uncheckpointed_write',
            checkpointed: false,
            detail: location.hash || '/',
          }).catch(() => {});
        } else if (!hasDirty && dirtyDraftRegistered) {
          dirtyDraftRegistered = false;
          void workBridge.clear(dirtyDraftId).catch(() => {});
        }
      };
      document.addEventListener('input', syncDirtyState, { passive: true, capture: true });
      document.addEventListener('change', syncDirtyState, { passive: true, capture: true });
      document.addEventListener('submit', () => setTimeout(syncDirtyState, 50), { passive: true, capture: true });
    }
  }

  // OT-38.01 / OT-38.19: Live active work reporting & pre-update checkpoint
  // flush coordination across every desktop window.
  const activeWorkItems = new Map();
  const flushCallbacks = new Map();
  const workBridge = Object.freeze({
    register(item, flushFn) {
      if (item && item.id) {
        activeWorkItems.set(item.id, item);
        if (typeof flushFn === 'function') flushCallbacks.set(item.id, flushFn);
        if (typeof window.dispatchEvent === 'function' && typeof CustomEvent === 'function') {
          window.dispatchEvent(new CustomEvent('otto:work-changed', { detail: { items: [...activeWorkItems.values()] } }));
        }
      }
      return invoke('update_report_work', { item });
    },
    checkpoint(id) {
      const existing = activeWorkItems.get(id);
      if (existing) activeWorkItems.set(id, { ...existing, checkpointed: true });
      return invoke('update_mark_checkpointed', { id });
    },
    clear(id) {
      activeWorkItems.delete(id);
      flushCallbacks.delete(id);
      if (typeof window.dispatchEvent === 'function' && typeof CustomEvent === 'function') {
        window.dispatchEvent(new CustomEvent('otto:work-changed', { detail: { items: [...activeWorkItems.values()] } }));
      }
      return invoke('update_clear_work', { id });
    },
    list() {
      return [...activeWorkItems.values()];
    },
  });
  Object.defineProperty(window, '__OTTO_WORK__', { value: workBridge });

  const checkpointHandler = ++next;
  callbacks.set(checkpointHandler, ({ payload }) => {
    const reqId = payload?.request_id || '';
    const promises = [];
    const checkpointedIds = [];
    const markCheckpointed = (id) => {
      if (!id) return;
      const s = String(id);
      if (!checkpointedIds.includes(s)) checkpointedIds.push(s);
    };
    try {
      for (const [id, flushFn] of flushCallbacks.entries()) {
        promises.push(Promise.resolve().then(() => flushFn()).then(() => markCheckpointed(id)));
      }
      if (typeof window.dispatchEvent === 'function' && typeof CustomEvent === 'function') {
        window.dispatchEvent(new CustomEvent('otto:checkpoint-request', {
          detail: {
            requestId: reqId,
            from: payload?.from,
            to: payload?.to,
            waitUntil(p) { if (p && typeof p.then === 'function') promises.push(p); },
            markCheckpointed,
          },
        }));
      }
    } catch (err) {
      void invoke('update_checkpoint_ack', {
        requestId: reqId,
        ok: false,
        error: String(err),
        checkpointedIds,
      }).catch(() => {});
      return;
    }
    Promise.all(promises)
      .then(() => {
        // OT-38.01: Accept ONLY explicitly completed checkpoints. Never blindly
        // acknowledge registered active work items when no flush listener ran.
        const uncheckpointed = [];
        for (const [id, item] of activeWorkItems.entries()) {
          if (item?.disposition === 'uncheckpointed_write' && !item.checkpointed && !checkpointedIds.includes(id)) {
            uncheckpointed.push(item.label || id);
          }
        }
        const ok = uncheckpointed.length === 0;
        return invoke('update_checkpoint_ack', {
          requestId: reqId,
          ok,
          error: ok ? null : `Uncheckpointed work did not flush: ${uncheckpointed.join(', ')}`,
          checkpointedIds,
        });
      })
      .catch(err => {
        return invoke('update_checkpoint_ack', {
          requestId: reqId,
          ok: false,
          error: err instanceof Error ? err.message : String(err),
          checkpointedIds,
        });
      })
      .catch(() => {});
  });
  listeners.set(checkpointHandler, 'otto://update-checkpoint-request');
})
