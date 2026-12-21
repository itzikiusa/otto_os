// @ts-nocheck — not a real app module: raw source text `eval`'d into a
// third-party page's own JS context (see the header below), so it's exempt
// from the app's `checkJs` (this file's `window`/`document` are the TARGET
// page's globals, not this app's — `lib.dom` typings don't apply usefully
// here, and dynamic property bags like `markBoxes[selector]` are load-bearing).
//
// Otto browser-overlay: injected into a live (native webview) tab via
// `browser_eval` to power the element picker. Plain JS, self-contained IIFE —
// shipped as raw source text (see `overlaySrc` in BrowserView.svelte, a
// `?raw` import of this file) and `eval`'d straight into the target page's
// own JS context, which has no way to `import` an ES module from Otto's own
// bundle. Duplicates `buildSelector()` (lib/stores/browser.svelte.ts, re-exported by `./selector.ts`) by hand for the
// same reason — a live-tab webview is denied Rune IPC (see Task 9's report),
// so it can't call back into the app to reuse shared logic either. Keep the
// two in sync if the selector algorithm changes.
//
// Protocol: BrowserView polls `window.__ottoOverlay.tick(highlightJson)` via
// `browser_eval` on an interval while a live tab is active. `tick` applies
// the given highlight list (the existing marks for this URL) to the page,
// then drains and returns the queue of marks made (by clicking, in pick
// mode) since the last poll. There is no push channel — `postMessage` from
// inside a denied-IPC child webview never reaches the host either — so
// pull/poll over `browser_eval` is the only way marks travel back to the app.
(function () {
  if (window.__ottoOverlay) return; // idempotent — this file is re-injected on every nav

  var DATA_ATTRS = ['data-testid', 'data-test', 'data-id', 'data-qa'];
  // Same cap as ui/src/lib/stores/browser.svelte.ts's MAX_SELECTOR_LEN. A
  // hostile page's own id/data-* attribute VALUES are the real trust
  // boundary here (unlike reader mode's always-structural selector), and the
  // server (routes/browser.rs's SELECTOR_MAX_CHARS + build_context_block's
  // fencing) is the actual enforcement point — this cap is defense-in-depth,
  // skipping an over-length candidate in favor of the next priority tier
  // rather than truncating it (a truncated attribute-selector string risks
  // being syntactically broken).
  var MAX_SELECTOR_LEN = 300;
  var picking = false;
  var queue = [];
  var hoverBox = null;
  var markBoxes = {}; // selector -> box element
  var pendingMarks = {}; // selector -> grace deadline ms while createAnnotation round-trips
  var PENDING_GRACE_MS = 2500;
  var lastMatches = {}; // selector -> { count, previews }
  var attachedFrames = []; // Weak-like array of child documents already bound
  var frameShields = []; // { iframeEl, shieldEl } parent-owned shields over inaccessible frames (OT-23.18)

  // Escapes a value for a `[attr="…"]` selector STRING — not identifier
  // position, so CSS.escape() (used below for #id) isn't reused here; it
  // over-escapes a quoted-string value. Backslash-escaping `"`/`\` is correct
  // and sufficient for a double-quoted CSS string.
  function escapeAttrValue(v) {
    return String(v).replace(/(["\\])/g, '\\$1');
  }

  // #id-shorthand for `id`, preferring the platform's own CSS.escape()
  // (identifier-position escaping — handles a leading digit, a colon, etc.,
  // always producing a valid bare selector) with a manual fallback for an
  // older/embedded WebKit that lacks it.
  function idSelector(id) {
    if (typeof CSS !== 'undefined' && typeof CSS.escape === 'function') {
      return '#' + CSS.escape(id);
    }
    return /^[A-Za-z_][A-Za-z0-9_-]*$/.test(id) ? '#' + id : '[id="' + escapeAttrValue(id) + '"]';
  }

  // Same priority as ui/src/lib/stores/browser.svelte.ts's buildSelector:
  // #id > data-* test attribute (on el only) > nth-of-type tag-path from
  // document.body (exclusive) down to el. A candidate over MAX_SELECTOR_LEN
  // is skipped in favor of the next tier; the nth-of-type fallback (never
  // attacker text, only tag names/counts) is hard-truncated as a last resort.
  function buildSelector(el, ownerDoc) {
    var doc = ownerDoc || document;
    var body = doc.body;
    var id = el.getAttribute('id');
    if (id) {
      var idSel = idSelector(id);
      if (idSel.length <= MAX_SELECTOR_LEN) return idSel;
    }
    for (var i = 0; i < DATA_ATTRS.length; i++) {
      var v = el.getAttribute(DATA_ATTRS[i]);
      if (v) {
        var dataSel = '[' + DATA_ATTRS[i] + '="' + escapeAttrValue(v) + '"]';
        if (dataSel.length <= MAX_SELECTOR_LEN) return dataSel;
      }
    }
    var steps = [];
    var cur = el;
    while (cur && cur !== body && cur.parentElement) {
      var tag = cur.tagName.toLowerCase();
      var parent = cur.parentElement;
      var currentTag = cur.tagName;
      var siblings = [];
      for (var j = 0; j < parent.children.length; j++) {
        if (parent.children[j].tagName === currentTag) siblings.push(parent.children[j]);
      }
      var idx = siblings.indexOf(cur) + 1;
      steps.unshift(siblings.length > 1 ? tag + ':nth-of-type(' + idx + ')' : tag);
      cur = parent === body ? null : parent;
    }
    if (!steps.length) steps.push(el.tagName.toLowerCase());
    var path = steps.join(' > ');
    return path.length > MAX_SELECTOR_LEN ? path.slice(0, MAX_SELECTOR_LEN) : path;
  }

  function frameDescriptor(iframeEl) {
    var name = '';
    var src = '';
    try { name = iframeEl.getAttribute('name') || ''; } catch (err) { name = ''; }
    try { src = iframeEl.getAttribute('src') || ''; } catch (err) { src = ''; }
    var prefix = name
      ? 'iframe[name="' + escapeAttrValue(name) + '"]'
      : src
        ? 'iframe[src="' + escapeAttrValue(src.slice(0, 180)) + '"]'
        : 'iframe';
    return { prefix: prefix, name: name, src: src };
  }

  function queryAllInDoc(doc, sel) {
    if (!doc || !sel) return [];
    try {
      if (typeof doc.querySelectorAll === 'function') {
        return Array.prototype.slice.call(doc.querySelectorAll(sel));
      }
      var single = typeof doc.querySelector === 'function' ? doc.querySelector(sel) : null;
      return single ? [single] : [];
    } catch (err) {
      return [];
    }
  }

  function queryAllForSelector(selector) {
    if (!selector) return [];
    var idx = selector.indexOf('>>>');
    if (idx !== -1) {
      var frameSel = selector.slice(0, idx).trim();
      var innerSel = selector.slice(idx + 3).trim();
      var frames = queryAllInDoc(document, frameSel || 'iframe');
      var out = [];
      for (var f = 0; f < frames.length; f++) {
        try {
          var fDoc = frames[f].contentDocument;
          if (!fDoc) continue;
          var found = queryAllInDoc(fDoc, innerSel);
          var fRect = frames[f].getBoundingClientRect ? frames[f].getBoundingClientRect() : { left: 0, top: 0 };
          for (var k = 0; k < found.length; k++) {
            out.push({ el: found[k], offsetLeft: fRect.left || 0, offsetTop: fRect.top || 0 });
          }
        } catch (err) {
          /* cross-origin frame cannot be queried */
        }
      }
      return out;
    }
    var matched = queryAllInDoc(document, selector);
    var res = [];
    for (var i = 0; i < matched.length; i++) {
      res.push({ el: matched[i], offsetLeft: 0, offsetTop: 0 });
    }
    return res;
  }

  function shiftedRect(item) {
    var r = item.el.getBoundingClientRect();
    return {
      left: (r.left || 0) + (item.offsetLeft || 0),
      top: (r.top || 0) + (item.offsetTop || 0),
      width: r.width || 0,
      height: r.height || 0,
    };
  }

  function ensureStyle() {
    if (document.getElementById('__otto_overlay_style__')) return;
    var style = document.createElement('style');
    style.id = '__otto_overlay_style__';
    style.textContent =
      '.__otto_box__{position:fixed;pointer-events:none;z-index:2147483647;' +
      'box-sizing:border-box;border-radius:2px;}' +
      '.__otto_hover__{border:1px dashed #6a5acd;background:rgba(106,90,205,.08);}' +
      '.__otto_mark__{border:1px solid #e0b400;background:rgba(224,180,0,.14);}' +
      '.__otto_frame_shield__{pointer-events:auto;cursor:crosshair;border:1px dashed rgba(106,90,205,.55);background:rgba(106,90,205,.04);}';
    document.documentElement.appendChild(style);
  }

  function positionBox(box, rect) {
    box.style.left = rect.left + 'px';
    box.style.top = rect.top + 'px';
    box.style.width = rect.width + 'px';
    box.style.height = rect.height + 'px';
  }

  function makeBox(rect, cls) {
    ensureStyle();
    var box = document.createElement('div');
    box.className = '__otto_box__ ' + cls;
    positionBox(box, rect);
    document.documentElement.appendChild(box);
    return box;
  }

  function clearHover() {
    if (hoverBox) {
      hoverBox.remove();
      hoverBox = null;
    }
  }

  function isOverlayEl(el) {
    return !!el && typeof el.className === 'string' && el.className.indexOf('__otto_box__') !== -1;
  }

  function onMouseOver(e) {
    if (!picking) return;
    var target = e.target;
    if (!target || target === document.body || target === document.documentElement || isOverlayEl(target)) {
      clearHover();
      return;
    }
    var rect = target.getBoundingClientRect();
    if (!hoverBox) hoverBox = makeBox(rect, '__otto_hover__');
    else positionBox(hoverBox, rect);
  }

  function handlePickTarget(target, ownerDoc, iframeEl) {
    var selector = buildSelector(target, ownerDoc);
    var inFrame = !!iframeEl;
    if (!inFrame) {
      try { inFrame = Boolean(window.top && window !== window.top); } catch (err) { inFrame = true; }
    }
    var frameName = '';
    var frameUrl = '';
    var inaccessibleFrame = false;
    var finalSelector = selector;

    // Clicking directly on an <iframe> element whose contentDocument is blocked
    // by cross-origin policy reports an explicit inaccessible frame pick (OT-23.18).
    if (!iframeEl && target.tagName && target.tagName.toLowerCase() === 'iframe') {
      var desc = frameDescriptor(target);
      var accessible = false;
      try { accessible = !!(target.contentDocument && target.contentDocument.body); } catch (err) { accessible = false; }
      if (!accessible) {
        inFrame = true;
        inaccessibleFrame = true;
        frameName = desc.name;
        frameUrl = desc.src;
        finalSelector = desc.prefix;
      }
    } else if (iframeEl) {
      var fDesc = frameDescriptor(iframeEl);
      frameName = fDesc.name;
      try {
        frameUrl = (ownerDoc && ownerDoc.location && ownerDoc.location.href)
          ? String(ownerDoc.location.href)
          : fDesc.src;
      } catch (err) {
        frameUrl = fDesc.src;
      }
      finalSelector = fDesc.prefix + ' >>> ' + selector;
    } else if (inFrame) {
      try { frameName = window.name || ''; } catch (err) { frameName = ''; }
      try { frameUrl = window.location && window.location.href ? String(window.location.href) : ''; } catch (err) { frameUrl = ''; }
      finalSelector = frameName
        ? 'iframe[name="' + escapeAttrValue(frameName) + '"] >>> ' + selector
        : 'iframe >>> ' + selector;
    }

    var rawRect = target.getBoundingClientRect();
    var offL = 0;
    var offT = 0;
    if (iframeEl && typeof iframeEl.getBoundingClientRect === 'function') {
      var fr = iframeEl.getBoundingClientRect();
      offL = fr.left || 0;
      offT = fr.top || 0;
    }
    var rect = {
      left: (rawRect.left || 0) + offL,
      top: (rawRect.top || 0) + offT,
      width: rawRect.width || 0,
      height: rawRect.height || 0,
    };
    var clippedSelector = finalSelector.slice(0, MAX_SELECTOR_LEN);
    queue.push({
      selector: clippedSelector,
      outerHtml: (target.outerHTML || '').slice(0, 2000),
      text: (target.textContent || '').trim().slice(0, 500),
      inFrame: inFrame,
      inaccessibleFrame: inaccessibleFrame,
      frameUrl: frameUrl,
      frameName: frameName,
      rect: { x: rect.left, y: rect.top, width: rect.width, height: rect.height },
    });
    // Instant feedback — keep the box alive briefly while createAnnotation
    // round-trips so the next 700ms tick doesn't delete and redraw it.
    pendingMarks[clippedSelector] = Date.now() + PENDING_GRACE_MS;
    if (!markBoxes[clippedSelector]) markBoxes[clippedSelector] = makeBox(rect, '__otto_mark__');
  }

  function onClick(e) {
    if (!picking) return;
    var target = e.target;
    if (!target || target === document.body || target === document.documentElement || isOverlayEl(target)) return;
    e.preventDefault();
    e.stopPropagation();
    handlePickTarget(target, document, null);
  }

  function clearFrameShields() {
    for (var i = 0; i < frameShields.length; i++) {
      if (frameShields[i].shieldEl && typeof frameShields[i].shieldEl.remove === 'function') {
        frameShields[i].shieldEl.remove();
      }
    }
    frameShields = [];
  }

  function isFrameAccessible(iframeEl) {
    try {
      return !!(iframeEl.contentDocument && iframeEl.contentDocument.body);
    } catch (err) {
      return false;
    }
  }

  // OT-23.18: While picking is active, install parent-owned picking shields
  // (`pointer-events: auto`) over inaccessible cross-origin iframes so real
  // pointer clicks land in the parent document and record an explicit
  // inaccessible-frame reference instead of being swallowed by the child frame.
  function syncInaccessibleFrameShields() {
    clearFrameShields();
    if (!picking || typeof document.querySelectorAll !== 'function') return;
    var iframes = document.querySelectorAll('iframe');
    for (var i = 0; i < iframes.length; i++) {
      var iframeEl = iframes[i];
      if (isFrameAccessible(iframeEl)) continue;
      var rect = typeof iframeEl.getBoundingClientRect === 'function'
        ? iframeEl.getBoundingClientRect()
        : { left: 0, top: 0, width: 0, height: 0 };
      if ((rect.width || 0) <= 0 || (rect.height || 0) <= 0) continue;
      var shield = makeBox(rect, '__otto_frame_shield__');
      if (typeof shield.setAttribute === 'function') {
        shield.setAttribute('data-otto-frame-shield', '1');
        var desc = frameDescriptor(iframeEl);
        shield.setAttribute('title', 'Inaccessible cross-origin frame (' + (desc.src || desc.name || 'iframe') + ') — click to mark frame reference');
      }
      (function (targetFrame, shieldEl) {
        if (typeof shieldEl.addEventListener !== 'function') return;
        shieldEl.addEventListener('mouseover', function (ev) {
          if (!picking) return;
          if (typeof ev.stopPropagation === 'function') ev.stopPropagation();
          var r = typeof targetFrame.getBoundingClientRect === 'function'
            ? targetFrame.getBoundingClientRect()
            : { left: 0, top: 0, width: 0, height: 0 };
          if (!hoverBox) hoverBox = makeBox(r, '__otto_hover__');
          else positionBox(hoverBox, r);
        }, true);
        shieldEl.addEventListener('click', function (ev) {
          if (!picking) return;
          if (typeof ev.preventDefault === 'function') ev.preventDefault();
          if (typeof ev.stopPropagation === 'function') ev.stopPropagation();
          handlePickTarget(targetFrame, document, null);
        }, true);
      })(iframeEl, shield);
      frameShields.push({ iframeEl: iframeEl, shieldEl: shield });
    }
  }

  function bindChildFrames() {
    if (typeof document.querySelectorAll !== 'function') return;
    var iframes = document.querySelectorAll('iframe');
    for (var i = 0; i < iframes.length; i++) {
      var iframeEl = iframes[i];
      try {
        var fDoc = iframeEl.contentDocument;
        if (!fDoc || typeof fDoc.addEventListener !== 'function') continue;
        if (attachedFrames.indexOf(fDoc) !== -1) continue;
        attachedFrames.push(fDoc);
        (function (frameNode, childDoc) {
          childDoc.addEventListener('mouseover', function (ev) {
            if (!picking) return;
            var t = ev.target;
            if (!t || t === childDoc.body || t === childDoc.documentElement) { clearHover(); return; }
            var r = t.getBoundingClientRect();
            var fr = frameNode.getBoundingClientRect ? frameNode.getBoundingClientRect() : { left: 0, top: 0 };
            var rect = { left: r.left + (fr.left || 0), top: r.top + (fr.top || 0), width: r.width, height: r.height };
            if (!hoverBox) hoverBox = makeBox(rect, '__otto_hover__');
            else positionBox(hoverBox, rect);
          }, true);
          childDoc.addEventListener('click', function (ev) {
            if (!picking) return;
            var t = ev.target;
            if (!t || t === childDoc.body || t === childDoc.documentElement) return;
            ev.preventDefault();
            ev.stopPropagation();
            handlePickTarget(t, childDoc, frameNode);
          }, true);
        })(iframeEl, fDoc);
      } catch (err) {
        /* cross-origin frame — covered by parent-owned picking shield while picking */
      }
    }
    if (picking) syncInaccessibleFrameShields();
  }

  document.addEventListener('mouseover', onMouseOver, true);
  document.addEventListener('click', onClick, true);
  bindChildFrames();

  // Batched read-then-write geometry (Codex #128): read every target rect
  // before mutating any overlay box style, and evaluate ALL matches per
  // selector (querySelectorAll across document + accessible frames) so Live
  // mode detects and reports multi-match selectors (OT-23.26).
  function applyHighlights(marks) {
    bindChildFrames();
    var seen = {};
    var now = Date.now();
    var reads = [];
    var toRemove = [];
    var nextMatches = {};
    for (var i = 0; i < marks.length; i++) {
      var selector = marks[i].selector;
      seen[selector] = true;
      delete pendingMarks[selector];
      var found = queryAllForSelector(selector);
      var previews = [];
      for (var k = 0; k < found.length && previews.length < 6; k++) {
        previews.push((found[k].el.textContent || '').replace(/\s+/g, ' ').trim().slice(0, 140));
      }
      nextMatches[selector] = {
        count: found.length,
        previews: previews,
        firstTag: found.length > 0 && found[0].el.tagName ? found[0].el.tagName.toLowerCase() : null,
        firstText: found.length > 0 ? (found[0].el.textContent || '').trim() : null,
      };
      if (found.length === 0) {
        if (markBoxes[selector]) toRemove.push(selector);
        continue;
      }
      reads.push({ sel: selector, rect: shiftedRect(found[0]) });
    }
    lastMatches = nextMatches;
    for (var sel in markBoxes) {
      if (seen[sel]) continue;
      if (pendingMarks[sel] && pendingMarks[sel] > now) {
        var pel = queryAllForSelector(sel);
        if (pel.length > 0) {
          reads.push({ sel: sel, rect: shiftedRect(pel[0]) });
          continue;
        }
      }
      delete pendingMarks[sel];
      toRemove.push(sel);
    }
    // Single write pass after all getBoundingClientRect() reads completed.
    for (var r = 0; r < toRemove.length; r++) {
      var remSel = toRemove[r];
      if (markBoxes[remSel]) {
        markBoxes[remSel].remove();
        delete markBoxes[remSel];
      }
    }
    for (var w = 0; w < reads.length; w++) {
      var item = reads[w];
      if (markBoxes[item.sel]) {
        markBoxes[item.sel].style.display = '';
        positionBox(markBoxes[item.sel], item.rect);
      } else {
        markBoxes[item.sel] = makeBox(item.rect, '__otto_mark__');
      }
    }
  }

  var repositionRaf = 0;
  function repositionAll() {
    repositionRaf = 0;
    var updates = [];
    var hides = [];
    for (var sel in markBoxes) {
      var found = queryAllForSelector(sel);
      if (found.length > 0) {
        updates.push({ box: markBoxes[sel], rect: shiftedRect(found[0]) });
      } else {
        hides.push(markBoxes[sel]);
      }
    }
    for (var i = 0; i < hides.length; i++) {
      hides[i].style.display = 'none';
    }
    for (var j = 0; j < updates.length; j++) {
      updates[j].box.style.display = '';
      positionBox(updates[j].box, updates[j].rect);
    }
    if (picking) {
      for (var s = 0; s < frameShields.length; s++) {
        var f = frameShields[s].iframeEl;
        if (f && typeof f.getBoundingClientRect === 'function') {
          positionBox(frameShields[s].shieldEl, f.getBoundingClientRect());
        }
      }
    }
  }
  function scheduleReposition() {
    if (repositionRaf) return;
    if (typeof requestAnimationFrame === 'function') {
      repositionRaf = requestAnimationFrame(repositionAll);
    } else {
      repositionAll();
    }
  }
  window.addEventListener('scroll', scheduleReposition, true);
  window.addEventListener('resize', scheduleReposition, true);

  window.__ottoOverlay = {
    setPicking: function (v) {
      picking = !!v;
      if (picking) {
        bindChildFrames();
        syncInaccessibleFrameShields();
      } else {
        clearHover();
        clearFrameShields();
      }
    },
    // Autofill key-icon detection: does the CURRENT page have a password
    // field right now?
    hasLoginForm: function () {
      return !!document.querySelector('input[type="password"]');
    },
    // Read all matches for a selector in the live document (OT-23.06 / OT-23.26).
    inspectSelector: function (selector) {
      var found = queryAllForSelector(selector);
      var previews = [];
      for (var i = 0; i < found.length && previews.length < 6; i++) {
        previews.push((found[i].el.textContent || '').replace(/\s+/g, ' ').trim().slice(0, 140));
      }
      return {
        url: window.location && window.location.href ? String(window.location.href) : '',
        count: found.length,
        previews: previews,
        firstTag: found.length > 0 && found[0].el.tagName ? found[0].el.tagName.toLowerCase() : null,
        firstText: found.length > 0 ? (found[0].el.textContent || '').trim() : null,
      };
    },
    // Applies `highlightJson` (a JSON string of [{selector,color}, …] — the
    // existing marks for this URL) to the page, then drains and returns the
    // queue of marks captured since the previous tick.
    tick: function (highlightJson) {
      var marks = [];
      try {
        var parsed = JSON.parse(highlightJson || '[]');
        marks = Array.isArray(parsed) ? parsed : [];
      } catch (err) {
        marks = [];
      }
      applyHighlights(marks);
      var drained = queue;
      queue = [];
      return drained;
    },
    // Extended tick returning both drained picks and live selector match stats
    // (OT-23.18 / OT-23.26).
    tickWithStats: function (highlightJson) {
      var picks = window.__ottoOverlay.tick(highlightJson);
      return {
        url: window.location && window.location.href ? String(window.location.href) : '',
        picks: picks,
        matches: lastMatches,
      };
    },
  };
})();
