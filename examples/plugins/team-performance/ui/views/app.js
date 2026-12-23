// Team Performance — app controller: Otto handshake + theme, toolbar scope
// (account / projects / period), scan with paced-progress status, tabs,
// data-freshness strip and the person drill-down breadcrumb.
'use strict';
(function () {
  const TP = window.TP;
  const { esc, api, post, icon, store, popover, closePopover, confirmer, toast } = TP;
  const $ = (id) => document.getElementById(id);

  const TABS = [
    ['overview', 'Overview'],
    ['flow', 'Flow'],
    ['quality', 'Quality & rework'],
    ['investment', 'Investment'],
    ['people', 'People'],
    ['estimates', 'Estimates'],
    ['reports', 'Reports'],
    ['settings', 'Settings'],
  ];

  const app = (TP.app = {
    accounts: [],
    account: null,
    projects: [],
    selected: [],
    period: '12',
    periodDate: '',
    tab: 'overview',
    person: null,
    overview: null,
    overviewErr: null,
    people: {},
    scan: null,
    scanIncludedOnly: false,
    providers: ['claude', 'codex'],
    config: null,
  });

  // ---- theme ---------------------------------------------------------------
  // Otto sends the resolved scheme + its live token values; data-theme selects
  // the matching fallback set in app.css, the inline vars make it exact.
  // Every host variable is copied (TP.themeVars), and a named Otto theme
  // (pro-dark / warm) selects its fallback set via data-otto-theme.
  function applyTheme(theme, scheme, name) {
    const root = document.documentElement;
    if (scheme === 'light' || scheme === 'dark') root.dataset.theme = scheme;
    if (typeof name === 'string' && /^[a-z-]+$/.test(name)) root.dataset.ottoTheme = name;
    for (const [k, v] of TP.themeVars(theme)) root.style.setProperty(k, v);
  }

  // ---- scope helpers -------------------------------------------------------
  app.sinceMs = function () {
    const now = new Date();
    if (app.period === '') return 0;
    if (app.period === 'ytd') return Date.UTC(now.getUTCFullYear(), 0, 1);
    if (app.period === 'custom') return app.periodDate ? Date.parse(app.periodDate) || 0 : 0;
    const m = parseInt(app.period, 10);
    return Number.isFinite(m) ? Date.UTC(now.getUTCFullYear(), now.getUTCMonth() - m, now.getUTCDate()) : 0;
  };
  app.scopeQ = function () {
    const s = app.sinceMs();
    return `account=${encodeURIComponent(app.account)}&projects=${encodeURIComponent(app.selected.join(','))}${s ? `&since=${s}` : ''}`;
  };
  app.periodLabel = () => $('period').selectedOptions[0]?.textContent + (app.period === 'custom' && app.periodDate ? ' ' + app.periodDate : '');
  const acctKey = (k) => `${app.account}:${k}`;

  // ---- boot ----------------------------------------------------------------
  let booted = false;
  window.addEventListener('message', async (ev) => {
    if (ev.source !== window.parent) return; // only the hosting shell may talk to us
    const m = ev.data;
    if (!m || typeof m !== 'object') return;
    if (m.type === 'otto:theme') return applyTheme(m.theme, m.scheme, m.themeName);
    if (m.type !== 'otto:init') return;
    TP.state.apiBase = m.apiBase;
    TP.state.token = m.token || '';
    if (Array.isArray(m.providers) && m.providers.length) app.providers = m.providers;
    applyTheme(m.theme, m.scheme, m.themeName);
    if (booted) return refresh();
    booted = true;
    await boot();
  });

  // Forward modifier chords so Otto's global shortcuts work inside the frame.
  window.addEventListener(
    'keydown',
    (e) => {
      if (!(e.metaKey || e.ctrlKey || e.altKey)) return;
      window.parent.postMessage({ type: 'otto:keydown', key: e.key, code: e.code, keyCode: e.keyCode, metaKey: e.metaKey, ctrlKey: e.ctrlKey, altKey: e.altKey, shiftKey: e.shiftKey }, '*');
    },
    true,
  );

  async function boot() {
    renderTabs();
    $('view').innerHTML = TP.skeleton(6);
    // The desktop parent cannot inspect a cross-origin frame. Acknowledge
    // the mounted controls before waiting for Jira. No data travels back.
    if (window.parent !== window) window.parent.postMessage({ type: 'otto:ready' }, '*');
    try {
      const c = await api('/config');
      app.config = c;
      if (c.hours_per_day) TP.state.hpd = c.hours_per_day;
      if (c._version) $('tp-version').textContent = 'v' + c._version;
    } catch {
      /* defaults */
    }
    try {
      app.accounts = await api('/accounts');
    } catch (e) {
      return fatal(`Couldn’t reach the plugin: ${e.message}`, boot);
    }
    if (!app.accounts.length) {
      $('view').innerHTML = TP.emptyState({
        title: 'Connect Jira first',
        body: 'Team Performance reads delivery data from a Jira account configured in Otto.',
        steps: [
          { label: 'Add a Jira account in Otto → Settings → Integrations', done: false },
          { label: 'Pick projects here and run the first scan', done: false },
        ],
      });
      return;
    }
    $('account').innerHTML = app.accounts.map((a) => `<option value="${esc(a.id)}">${esc(a.label)}</option>`).join('');
    const savedAcct = store.get('account');
    app.account = app.accounts.some((a) => a.id === savedAcct) ? savedAcct : app.accounts[0].id;
    $('account').value = app.account;
    const h = TP.route.parse(location.hash);
    const want = h.tab || store.get('tab');
    app.tab = TABS.some(([k]) => k === want) ? want : 'overview';
    await loadAccount(h);
  }

  // ---- deep links ------------------------------------------------------------
  // Tab, person and period live in location.hash (shareable, survive reload);
  // localStorage (try/catch inside TP.store) remains the fallback.
  let lastHash = '';
  function writeHash() {
    const next = TP.route.build({ tab: app.tab, person: app.person, period: app.period, since: app.periodDate });
    lastHash = next;
    try {
      if (location.hash === next) return;
      if (history && history.replaceState) history.replaceState(null, '', next);
      else location.hash = next;
    } catch {
      /* sandboxed frame without history access: storage still holds the state */
    }
  }
  window.addEventListener('hashchange', async () => {
    if (!booted || location.hash === lastHash) return;
    const h = TP.route.parse(location.hash);
    let reload = false;
    if (h.period != null && h.period !== app.period) {
      app.period = h.period;
      store.set(acctKey('period'), app.period);
      reload = true;
    }
    if (h.since && h.since !== app.periodDate) {
      app.periodDate = h.since;
      store.set(acctKey('periodDate'), app.periodDate);
      reload = true;
    }
    $('period').value = app.period;
    $('period-date').hidden = app.period !== 'custom';
    $('period-date').value = app.periodDate;
    if (h.tab && TABS.some(([k]) => k === h.tab)) app.tab = h.tab;
    app.person = h.person || null;
    if (reload) await refresh();
    else render();
  });

  function fatal(msg, retry) {
    $('view').innerHTML = `<div class="inline-error" role="alert">${icon('warn')}<span>${esc(msg)}</span><button type="button" class="compact" id="fatal-retry">Retry</button></div>`;
    $('fatal-retry').onclick = retry;
  }

  let accountGeneration = 0, peopleGeneration = 0, overviewGeneration = 0, scanGeneration = 0;
  async function loadAccount(h = {}) {
    TP.views.settings.capture();
    const generation = ++accountGeneration;
    const account = app.account;
    const current = () => generation === accountGeneration && account === app.account;
    ++peopleGeneration; ++overviewGeneration; ++scanGeneration;
    clearTimeout(pollT);
    pollAbort?.abort();
    clearTimeout(app._projT);
    lastStatus = seenScan = seenEdits = null;
    app.scan = null;
    app.overview = null;
    app.people = {};
    app.projects = [];
    app.selected = [];
    $('scan-status').innerHTML = '';
    $('scan').disabled = true;
    $('view').innerHTML = TP.skeleton(6);
    renderProjectLabel();
    const acct = app.accounts.find((a) => a.id === app.account);
    TP.state.jiraBase = (acct && (acct.base_url || acct.url)) || '';
    const p = store.get(acctKey('period'));
    if (p !== null) app.period = p;
    app.periodDate = store.get(acctKey('periodDate'), '');
    if (h.period != null) app.period = h.period;
    if (h.since) app.periodDate = h.since;
    if (h.person) app.person = h.person;
    $('period').value = app.period;
    $('period-date').hidden = app.period !== 'custom';
    $('period-date').value = app.periodDate;
    app.scanIncludedOnly = store.get(acctKey('scanIncluded')) === '1';
    try {
      const projects = await api(`/projects?account=${encodeURIComponent(account)}`);
      if (!current()) return;
      app.projects = projects;
    } catch (e) {
      if (!current()) return;
      return fatal(`Couldn’t load Jira projects: ${e.message}`, loadAccount);
    }
    let saved = [];
    try {
      saved = JSON.parse(store.get(acctKey('projects'), '[]')) || [];
    } catch {
      saved = [];
    }
    saved = saved.filter((k) => app.projects.some((p) => p.key === k));
    app.selected = saved.length ? saved : app.projects.filter((p) => p.scanned).map((p) => p.key);
    if (!app.selected.length && app.projects.length) app.selected = [app.projects[0].key];
    renderProjectLabel();
    await refreshPeople();
    if (!current()) return;
    await refresh();
    if (current()) pollScan(true);
  }

  async function refreshPeople() {
    const generation = ++peopleGeneration, account = app.account;
    const current = () => generation === peopleGeneration && account === app.account;
    try {
      const response = await api(`/people?account=${encodeURIComponent(account)}`);
      if (current()) app.people = response.people || {};
    } catch {
      if (current()) app.people = {};
    }
  }
  app.refreshPeople = refreshPeople;

  // ---- data ----------------------------------------------------------------
  async function refresh() {
    const generation = ++overviewGeneration, scope = app.scopeQ();
    const current = () => generation === overviewGeneration && scope === app.scopeQ();
    app.overviewErr = null;
    try {
      const overview = await api(`/overview?${scope}`);
      if (!current()) return;
      app.overview = overview;
    } catch (e) {
      if (!current()) return;
      app.overview = null;
      if (e.status !== 404) app.overviewErr = e;
    }
    renderFreshness();
    render();
  }
  app.refresh = refresh;
  app.writeHash = writeHash;

  /** A scan nobody started here (auto-scan, another window) finished, or someone
   *  changed settings, goals or a ticket there (`edited`): take the new figures
   *  with no loading state. A failed read keeps what is shown and the next look
   *  tries again. False = nothing was read. */
  async function followScan(edited) {
    const generation = overviewGeneration, scope = app.scopeQ(), account = app.account;
    let config, overview, people;
    try {
      [config, overview, people] = await Promise.all([
        api('/config'),
        api(`/overview?${scope}`).catch((e) => { if (e.status === 404) return null; throw e; }),
        api(`/people?account=${encodeURIComponent(account)}`),
      ]);
    } catch {
      return false;
    }
    // A refresh asked for here meanwhile has the newer answer.
    if (generation !== overviewGeneration || scope !== app.scopeQ()) return true;
    const figures = (o, p) => JSON.stringify([o && { ...o, scanned_at: 0, freshness: 0 }, p]);
    // Some settings are only used here (working hours per day): no figure moves with them.
    const changed = edited || JSON.stringify(app.config) !== JSON.stringify(config) || figures(app.overview, app.people) !== figures(overview, people.people || {});
    app.config = config;
    if (config.hours_per_day) TP.state.hpd = config.hours_per_day;
    app.overview = overview;
    app.overviewErr = null;
    app.people = people.people || {};
    renderFreshness();
    if (changed) renderDue = true;
    renderQuietly();
    return true;
  }
  let renderDue = false;
  /** Redraw for new figures once it takes nothing away: not over a form, an
   *  open menu or dialog, or selected text. The next look tries again. */
  function renderQuietly() {
    if (!renderDue) return;
    const view = $('view'), focused = document.activeElement;
    if (!app.person && ['reports', 'settings'].includes(app.tab)) return;
    if (document.querySelector('.modal-backdrop, .popover')) return;
    if (view.contains(focused) && focused.matches('input, select, textarea')) return;
    if (!window.getSelection().isCollapsed) return;
    const id = view.contains(focused) ? focused.id : '';
    const page = document.scrollingElement;
    const at = [page.scrollTop, view.scrollTop];
    render();
    [page.scrollTop, view.scrollTop] = at;
    if (id && $(id)) $(id).focus({ preventScroll: true });
  }

  // ---- toolbar -------------------------------------------------------------
  function renderProjectLabel() {
    const n = app.selected.length;
    $('proj-label').textContent = n === 1 ? app.selected[0] : n ? `${n} projects` : 'Projects';
  }
  $('account').onchange = async (e) => {
    app.account = e.target.value;
    store.set('account', app.account);
    app.person = null;
    await loadAccount();
  };
  $('period').onchange = async (e) => {
    app.period = e.target.value;
    store.set(acctKey('period'), app.period);
    $('period-date').hidden = app.period !== 'custom';
    if (app.period !== 'custom' || app.periodDate) await refresh();
    else $('period-date').focus();
  };
  $('period-date').onchange = async (e) => {
    app.periodDate = e.target.value;
    store.set(acctKey('periodDate'), app.periodDate);
    await refresh();
  };

  // Projects: clamped multi-select popover (checkboxes + filter), Esc closes.
  $('proj-btn').onclick = () => {
    const list = app.projects
      .map(
        (p) => `<label><input type="checkbox" value="${esc(p.key)}" ${app.selected.includes(p.key) ? 'checked' : ''}>
          <span><b class="mono">${esc(p.key)}</b> ${esc(p.name)}${p.scanned ? '' : ' <span class="dim">· not scanned</span>'}</span></label>`,
      )
      .join('');
    popover(
      $('proj-btn'),
      `<label class="field"><span>Filter projects</span><input type="search" id="proj-filter" placeholder="Key or name"></label>
       <div id="proj-items" class="menu" role="group" aria-label="Projects">${list || '<p class="dim">No projects visible to this account.</p>'}</div>
       <p class="dim small">Metrics aggregate across every selected project.</p>`,
      {
        label: 'Projects in scope',
        onOpen(el) {
          el.querySelector('#proj-filter').oninput = (e) => {
            const q = e.target.value.toLowerCase();
            el.querySelectorAll('#proj-items label').forEach((l) => (l.hidden = !l.textContent.toLowerCase().includes(q)));
          };
          el.querySelectorAll('#proj-items input').forEach((cb) => {
            cb.onchange = () => {
              const set = new Set(app.selected);
              if (cb.checked) set.add(cb.value);
              else set.delete(cb.value);
              if (!set.size) {
                cb.checked = true;
                toast('Keep at least one project selected.');
                return;
              }
              app.selected = [...set];
              store.set(acctKey('projects'), JSON.stringify(app.selected));
              renderProjectLabel();
              app.person = null;
              clearTimeout(app._projT);
              app._projT = setTimeout(refresh, 350);
            };
          });
        },
      },
    );
  };

  $('more-btn').onclick = () => {
    popover(
      $('more-btn'),
      `<div class="menu" role="menu" aria-label="More actions">
        <button type="button" role="menuitem" data-m="rescan">${icon('refresh')}Full rescan…</button>
        <button type="button" role="menuitemcheckbox" aria-checked="${app.scanIncludedOnly}" data-m="included">${icon(app.scanIncludedOnly ? 'check' : 'dot')}Scan included people only</button>
        <hr>
        <button type="button" role="menuitem" data-m="reports">${icon('report')}Reports</button>
        <button type="button" role="menuitem" data-m="settings">${icon('gear')}Settings</button>
      </div>`,
      {
        role: 'presentation',
        className: 'menu',
        onOpen(el) {
          rovingMenu(el.querySelector('[role=menu]'));
          el.querySelectorAll('[data-m]').forEach((b) => {
            b.onclick = async () => {
              const m = b.dataset.m;
              closePopover();
              if (m === 'rescan') {
                const ok = await confirmer.ask({
                  title: 'Run a full rescan?',
                  message: `This rebuilds the stored history of ${app.selected.join(', ')} from scratch. It is paced to respect Jira and Bitbucket rate limits, so large projects can take a long time. Existing estimates and your corrections are kept.`,
                  confirmLabel: 'Full rescan',
                });
                if (ok) startScan(true);
              } else if (m === 'included') {
                app.scanIncludedOnly = !app.scanIncludedOnly;
                store.set(acctKey('scanIncluded'), app.scanIncludedOnly ? '1' : '0');
                toast(app.scanIncludedOnly ? 'Scans fetch included people only.' : 'Scans fetch everyone.');
              } else goTab(m);
            };
          });
        },
      },
    );
  };

  /**
   * Menu keyboard model (WAI-ARIA menu): one tab stop, Arrow Up/Down move
   * (wrapping), Home/End jump, Tab closes the menu and lets focus move on.
   */
  function rovingMenu(menu) {
    if (!menu) return;
    const items = () => [...menu.querySelectorAll('[role^=menuitem]')].filter((b) => !b.disabled && !b.hidden);
    const focusAt = (i) => {
      const list = items();
      if (!list.length) return;
      const n = (i + list.length) % list.length;
      list.forEach((b, j) => (b.tabIndex = j === n ? 0 : -1));
      list[n].focus();
    };
    items().forEach((b, j) => (b.tabIndex = j === 0 ? 0 : -1));
    menu.addEventListener('keydown', (e) => {
      const list = items();
      const i = list.indexOf(document.activeElement);
      if (e.key === 'ArrowDown') focusAt(i + 1);
      else if (e.key === 'ArrowUp') focusAt(i < 0 ? list.length - 1 : i - 1);
      else if (e.key === 'Home') focusAt(0);
      else if (e.key === 'End') focusAt(list.length - 1);
      else if (e.key === 'Tab') return closePopover(false);
      else return;
      e.preventDefault();
    });
    focusAt(0);
  }
  app.rovingMenu = rovingMenu;

  // ---- scan ----------------------------------------------------------------
  async function startScan(full) {
    const account = app.account, generation = accountGeneration;
    const current = () => account === app.account && generation === accountGeneration;
    const body = { account: app.account, projects: app.selected, full };
    if (app.scanIncludedOnly) body.assignees = Object.entries(app.people).filter(([, p]) => p.included !== false).map(([id]) => id);
    try {
      await post('/scan', body);
      if (current()) {
        app.scan = { state: 'running', step: 'starting' };
        paintScan(app.scan);
        pollScan(false);
      }
    } catch (e) {
      if (!current()) return;
      toast(e.status === 409 ? 'A scan is already running.' : `Scan failed to start: ${e.message}`, 'danger');
    }
  }
  $('scan').onclick = () => startScan(false);
  app.startScan = startScan;

  const STEP_GROUPS = [
    ['jira', 'Jira', /^(starting|fields|search|changelogs|analyze|persist|estimate)/i],
    ['git', 'git', /git/i],
    ['prs', 'Pull requests', /\b(pr|prs|pull|bitbucket|review)/i],
  ];
  function stepGroup(s) {
    if (s.phase && STEP_GROUPS.some(([k]) => k === s.phase)) return s.phase;
    for (const [k, , re] of STEP_GROUPS.slice().reverse()) if (re.test(s.step || '')) return k;
    return 'jira';
  }
  let pollT = null;
  let pollAbort = null;
  let lastStatus = null;
  function paintScan(s) {
    const box = $('scan-status');
    if (!s || !['running', 'stopping'].includes(s.state)) {
      box.innerHTML = s && s.state === 'error' ? `${icon('warn')}<span>Scan failed: ${esc(s.error || 'unknown error')}</span>` : s?.state === 'stopped' ? '<span>Scan stopped. Completed results were kept. Start Scan to continue.</span>' : '';
      return;
    }
    const cur = stepGroup(s);
    const idx = STEP_GROUPS.findIndex(([k]) => k === cur);
    const steps = STEP_GROUPS.map(([k, label], i) => `<li data-state="${i < idx ? 'done' : i === idx ? 'active' : 'todo'}">${i < idx ? icon('check') : ''}${esc(label)}${i === idx ? '<span class="sr-only"> (in progress)</span>' : ''}</li>`).join('');
    const proj = s.project_n > 1 ? ` · project ${s.project_i + 1}/${s.project_n} ${esc(s.project || '')}` : s.project ? ` · ${esc(s.project)}` : '';
    const count = s.total != null ? ` ${s.fetched ?? 0}/${s.total}` : s.fetched ? ` ${s.fetched}` : '';
    const now = Date.now();
    const eta = s.next_call_at && s.next_call_at > now ? `next call in ${TP.fmtSecs(s.next_call_at - now)}` : s.pace_ms ? `paced ${Math.round(s.pace_ms / 100) / 10}s/call` : '';
    const backoff = s.backoff_ms ? `rate-limited — backing off ${TP.fmtSecs(s.backoff_ms)}` : s.retries ? `${s.retries} retries` : '';
    box.innerHTML = `<ol class="steps" aria-label="Scan steps">${steps}</ol>
      <span>${esc(s.step || 'working')}${count}${proj}</span>
      ${eta ? `<span class="dim">${esc(eta)}</span>` : ''}
      ${backoff ? TP.badge('warning', backoff) : ''}
      ${s.estimate_remaining ? `<span class="dim">${s.estimate_remaining} estimates queued</span>` : ''}
      <button type="button" class="compact" id="scan-stop" ${s.state === 'stopping' ? 'disabled' : ''}>${s.state === 'stopping' ? 'Stopping…' : 'Stop scan'}</button>`;
    $('scan-stop').onclick = stopScan;
  }
  async function stopScan() {
    const account = app.account, generation = accountGeneration;
    const current = () => account === app.account && generation === accountGeneration;
    const button = $('scan-stop');
    if (button) button.disabled = true;
    try {
      await post('/scan/stop', { account });
      if (current()) pollScan(false);
    } catch (e) {
      if (!current()) return;
      toast(`Couldn’t stop scan: ${e.message}. Retry Stop scan.`, 'danger');
      if (button) button.disabled = false;
    }
  }
  /** Which scan the figures on screen are from. */
  let seenScan = null;
  const scanSig = (s) => [s.state, s.started_at, s.finished_at, s.last_scan, s.saved].join('|');
  /** Which goals and ticket overrides they are from; null = take the next answer. */
  let seenEdits = null, ownEdits = 0;
  /** PUT a goal or an override. The page that saves it reads it again itself. */
  app.saveEdit = async (path, body) => {
    const mine = ++ownEdits, account = app.account;
    seenEdits = null;
    try {
      const saved = await TP.put(path, body);
      // The mark with this edit in it: one made elsewhere after it shows at the next look.
      // Of two saves at once neither mark is sure to hold both: take the next answer.
      seenEdits = mine === ownEdits && account === app.account ? saved.edits ?? null : null;
      return saved;
    } finally { ownEdits++; }
  };
  const scanning = (s) => ['running', 'stopping'].includes(s.state);
  /** Between scans, look now and then for one started elsewhere. */
  app.watchMs = 15000;
  function watchScan() {
    clearTimeout(pollT);
    const generation = scanGeneration, account = app.account;
    const current = () => generation === scanGeneration && account === app.account;
    const look = async () => {
      if (!current()) return;
      const form = TP.views.settings, formSaves = form.saves, edits = ownEdits;
      const s = document.hidden ? null : await api(`/scan/status?account=${encodeURIComponent(account)}`).catch(() => null);
      if (!current()) return;
      if (s && scanning(s)) return pollScan(true);
      if (s) form.follow(s.saved, formSaves);
      const edited = Boolean(s) && edits === ownEdits && seenEdits !== null && s.edits !== seenEdits;
      if (s && (edited || scanSig(s) !== seenScan) && (await followScan(edited))) {
        if (!current()) return;
        if (edits === ownEdits) seenEdits = s.edits;
        seenScan = scanSig(s);
        app.scan = s;
        lastStatus = s.state;
        paintScan(s);
      } else {
        if (s && edits === ownEdits) seenEdits ??= s.edits;
        renderQuietly();
      }
      if (current()) pollT = setTimeout(look, app.watchMs);
    };
    pollT = setTimeout(look, app.watchMs);
  }
  app.watchScan = watchScan;
  /** `passive`: nobody started this scan here, so its end is quiet too. */
  function pollScan(passive) {
    clearTimeout(pollT);
    pollAbort?.abort();
    const generation = ++scanGeneration, account = app.account;
    const current = () => generation === scanGeneration && account === app.account;
    let lastUpdate = null;
    if (!passive) $('scan').disabled = true;
    const tick = async () => {
      if (!current()) return;
      const form = TP.views.settings, formSaves = form.saves;
      let s;
      const controller = new AbortController();
      pollAbort = controller;
      const deadline = setTimeout(() => controller.abort(), 5000);
      try {
        s = await api(`/scan/status?account=${encodeURIComponent(account)}`, { signal: controller.signal });
      } catch {
        if (!current()) return;
        paintScan(app.scan);
        $('scan-status').insertAdjacentHTML('beforeend', `<span role="status">Scan status unavailable — reconnecting. ${lastUpdate ? `Last update ${esc(TP.fmtAgo(lastUpdate))}.` : 'No status received yet.'}</span><button type="button" class="compact" id="scan-retry">Retry status</button>`);
        $('scan-retry').onclick = () => pollScan(passive);
        pollT = setTimeout(tick, 1000);
        return;
      } finally { clearTimeout(deadline); }
      if (!current()) return;
      lastUpdate = Date.now();
      form.follow(s.saved, formSaves);
      app.scan = s;
      const running = ['running', 'stopping'].includes(s.state);
      $('scan').disabled = running;
      $('scan').textContent = running ? (s.state === 'stopping' ? 'Stopping…' : 'Scanning…') : 'Scan';
      paintScan(s);
      const wasRunning = ['running', 'stopping'].includes(lastStatus);
      lastStatus = s.state;
      if (running) pollT = setTimeout(tick, 1000);
      else {
        renderFreshness();
        seenScan = scanSig(s);
        if (['done', 'stopped'].includes(s.state) && (wasRunning || !passive)) {
          if (passive) {
            if (!(await followScan())) seenScan = null; // read again at the next look
          } else {
            if (s.state === 'done') toast('Scan complete — metrics refreshed.', 'success');
            await refreshPeople();
            if (current()) await refresh();
          }
        }
        if (current()) watchScan();
      }
    };
    tick();
  }

  // ---- freshness -----------------------------------------------------------
  function renderFreshness() {
    const o = app.overview;
    const f = (o && o.freshness) || {};
    const item = (label, ms) => {
      const stale = ms && Date.now() - ms > 3 * 86400000;
      return `<span class="${stale ? 'stale' : ''}" title="${ms ? new Date(ms).toLocaleString() : 'not available yet'}">${esc(label)}: ${ms ? TP.fmtAgo(ms) : 'not available yet'}${stale ? ' (stale)' : ''}</span>`;
    };
    $('freshness').innerHTML = [
      item('Jira', f.jira_at || (o && o.scanned_at) || (app.scan && app.scan.last_scan)),
      item('git', f.git_at),
      item('Pull requests', f.prs_at),
      `<span>Period: ${esc(app.periodLabel())}</span>`,
      o ? `<span>${o.completed ?? 0} completed · ${o.open ?? 0} open tickets</span>` : '',
    ].join('');
  }

  // ---- tabs + routing ------------------------------------------------------
  function renderTabs() {
    $('tabs').innerHTML = TABS.map(
      ([k, label]) => `<button type="button" role="tab" id="tab-${k}" aria-controls="view" aria-selected="${app.tab === k && !app.person}" tabindex="${app.tab === k ? 0 : -1}" data-tab="${k}">${esc(label)}</button>`,
    ).join('');
    $('view').setAttribute('aria-labelledby', 'tab-' + app.tab);
    $('tabs').querySelectorAll('[role=tab]').forEach((b) => (b.onclick = () => goTab(b.dataset.tab)));
    const sel = $('tab-' + app.tab);
    if (sel && sel.scrollIntoView) sel.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    updateTabFades();
  }
  // Edge-fade masks show there is more tab strip to scroll to (narrow widths).
  function updateTabFades() {
    const t = $('tabs');
    const max = t.scrollWidth - t.clientWidth;
    const pos = Math.abs(t.scrollLeft); // negative in RTL
    t.classList.toggle('fade-start', max > 1 && pos > 1);
    t.classList.toggle('fade-end', max > 1 && pos < max - 1);
  }
  $('tabs').addEventListener('scroll', updateTabFades, { passive: true });
  window.addEventListener('resize', updateTabFades);
  $('tabs').addEventListener('keydown', (e) => {
    if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(e.key)) return;
    const i = TABS.findIndex(([k]) => k === app.tab);
    const rtl = getComputedStyle(document.documentElement).direction === 'rtl';
    const fwd = (e.key === 'ArrowRight') !== rtl;
    const n = e.key === 'Home' ? 0 : e.key === 'End' ? TABS.length - 1 : (i + (fwd ? 1 : -1) + TABS.length) % TABS.length;
    goTab(TABS[n][0]);
    $('tab-' + TABS[n][0]).focus();
    e.preventDefault();
  });
  function goTab(k) {
    app.tab = k;
    app.person = null;
    store.set('tab', k);
    render();
  }
  app.goTab = goTab;

  app.openPerson = function (id) {
    app.personReturn = document.activeElement;
    app.person = id;
    render();
    $('crumb-back') && $('crumb-back').focus();
  };
  function closePerson() {
    app.person = null;
    render();
    if (app.personReturn && document.contains(app.personReturn)) app.personReturn.focus();
  }
  document.addEventListener('keydown', (e) => {
    if (e.key !== 'Escape' || !app.person) return;
    if (document.querySelector('.modal-backdrop, .popover')) return;
    closePerson();
  });

  function renderCrumbs() {
    if (!app.person) return ($('crumbs').innerHTML = '');
    const a = app.overview && (app.overview.assignees || []).find((x) => x.assignee_id === app.person);
    const name = (a && a.assignee_name) || (app.people[app.person] && app.people[app.person].name) || app.person;
    $('crumbs').innerHTML = `<nav class="breadcrumb" aria-label="Breadcrumb">
      <button type="button" class="compact" id="crumb-back" aria-label="Back to People" title="Back (Esc)">${icon('back')}Back</button>
      <ol><li><button type="button" class="link" id="crumb-people">People</button></li><li aria-current="page">${esc(name)}</li></ol></nav>`;
    $('crumb-back').onclick = closePerson;
    $('crumb-people').onclick = closePerson;
  }

  function firstRunSteps() {
    const anyScanned = app.projects.some((p) => p.scanned);
    return [
      { label: 'Jira account connected', done: !!app.account },
      { label: 'Projects selected', done: app.selected.length > 0 },
      { label: 'First scan finished', done: anyScanned },
      { label: 'People reviewed (roles, aliases, time off) in Settings', done: Object.keys(app.people).length > 0 },
    ];
  }

  function render() {
    renderDue = false;
    writeHash();
    renderTabs();
    renderCrumbs();
    TP.views.settings.capture();
    const host = $('view');
    host.innerHTML = '';
    const ctx = { app, o: app.overview, host };
    if (app.person) return TP.views.person.render(host, ctx, app.person);
    const needsData = !['reports', 'settings'].includes(app.tab);
    if (needsData && app.overviewErr) {
      host.innerHTML = `<div class="inline-error" role="alert">${icon('warn')}<span>Couldn’t load metrics: ${esc(app.overviewErr.message)}</span><button type="button" class="compact" id="ov-retry">Retry</button></div>`;
      $('ov-retry').onclick = refresh;
      return;
    }
    if (needsData && !app.overview) {
      host.innerHTML = TP.emptyState({
        title: 'No data for this scope yet',
        body: 'Run a scan to build the delivery history: Jira tickets, git commits and pull requests. Later scans are incremental and paced.',
        steps: firstRunSteps(),
        actionLabel: app.scan && app.scan.state === 'running' ? '' : 'Scan now',
        actionId: 'empty-scan',
      });
      const b = $('empty-scan');
      if (b) b.onclick = () => startScan(false);
      return;
    }
    const v = TP.views[app.tab];
    if (v) v.render(host, ctx);
  }
  app.render = render;
})();
