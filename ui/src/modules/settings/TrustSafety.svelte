<script lang="ts">
  import { untrack } from 'svelte';
  import { getDateTimeFormat } from '../../lib/intlCache';
  import { ListWindow } from '../../lib/listWindow.svelte';
  import { latestOnly } from '../../lib/latest';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import { sectionLabel } from './sections';
  import PageBody from '../../lib/components/PageBody.svelte';
  // Trust & Safety Center (root only): a derived security-posture summary plus
  // the filterable, paged security audit log. Reads `GET /security-posture` and
  // `GET /audit-log`; writes nothing. user_id -> username is resolved from the
  // users list so entries read sensibly.
  import { api } from '../../lib/api/client';
  import type { AuditEntry, AuditLogResp, SecurityPostureResp, User } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { copyAsJson } from '../../lib/components/exporters';
  import { COPY_FAILED_BODY } from '../../lib/clipboard';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import { router } from '../../lib/router.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { auth } from '../../lib/stores/auth.svelte';
  import SecretsStore from './SecretsStore.svelte';
  import SecurityPostureCard from './SecurityPostureCard.svelte';
  import SettingsGroup from './SettingsGroup.svelte';
  import { daemonStatus } from './daemonStatus.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { usePagePoll } from '../../lib/pagePoll.svelte';

  const PAGE_SIZE = 100;
  const auditWin = new ListWindow('tbody tr:not(.tw-spacer)', { min: 200, rowH: 34, overscan: 15 });

  // The actions we audit today; drives the filter dropdown. Free-form on the
  // wire, so an unknown action still renders — this is just the curated list.
  const KNOWN_ACTIONS: { value: string; label: string }[] = [
    { value: '', label: 'All actions' },
    { value: 'login.success', label: 'Login success' },
    { value: 'login.failure', label: 'Login failure' },
    { value: 'login.lockout', label: 'Login lockout' },
    { value: 'token.mint', label: 'API token minted' },
    { value: 'token.revoke', label: 'API token revoked' },
    { value: 'settings.change', label: 'Settings changed' },
    { value: 'network_listener.toggle', label: 'Network listener toggled' },
    { value: 'db.write_confirmed', label: 'DB write confirmed' },
  ];
  const KNOWN_ACTION_LABELS = new Map(KNOWN_ACTIONS.map((k) => [k.value, k.label]));
  const AUDIT_TIME_FMT = getDateTimeFormat(undefined, {
    year: 'numeric',
    month: 'numeric',
    day: 'numeric',
    hour: 'numeric',
    minute: '2-digit',
    second: '2-digit',
  });

  let posture: SecurityPostureResp | null = $state(null);
  let postureLoading = $state(true);
  let postureError = $state('');

  let entries: AuditEntry[] = $state.raw([]);
  const auditRange = $derived(auditWin.range(entries.length));
  let total = $state(0);
  let logLoading = $state(true);
  let logError = $state('');
  let secretsError = $state('');
  const unresolved = $derived([
    auth.isRoot && secretsError && 'secret storage',
    postureError && 'security posture',
    logError && 'audit log',
  ].filter(Boolean));

  // Filters.
  let action = $state('');
  let fromDate = $state(''); // yyyy-mm-dd
  let toDate = $state(''); // yyyy-mm-dd
  let offset = $state(0);

  // user_id -> username, populated from /users (best-effort; root sees all).
  let usernames: Record<string, string> = $state.raw({});

  $effect(() => {
    untrack(() => { void loadPosture(); void loadUsers(); });
  });

  // Re-fetch the log whenever a filter or the page changes.
  $effect(() => {
    // touch the reactive deps so the effect re-runs on change
    void action;
    void fromDate;
    void toDate;
    void offset;
    untrack(() => void loadLog());
  });

  let postureReqId = 0;
  // `background` (here and in loadLog): no loading state, and a failed read
  // keeps what is shown.
  async function loadPosture(background = false): Promise<boolean> {
    const quiet = background && !postureLoading;
    const reqId = ++postureReqId;
    if (!quiet) postureLoading = true;
    try {
      const next = await api.get<SecurityPostureResp>('/security-posture');
      if (reqId !== postureReqId) return true;
      posture = next;
      daemonStatus.posture = posture; // the status bar's listener indicator
      postureError = '';
      return true;
    } catch (e) {
      // Inline, with Retry — a toast vanished and left an empty strip.
      if (reqId === postureReqId && !quiet) postureError = loadErrorText(e);
      return false;
    } finally {
      if (reqId === postureReqId) postureLoading = false;
    }
  }

  let usersReqId = 0;
  async function loadUsers(): Promise<void> {
    const reqId = ++usersReqId;
    try {
      const users = await api.get<User[]>('/users');
      if (reqId !== usersReqId) return;
      const map: Record<string, string> = {};
      for (const u of users) map[u.id] = u.username;
      usernames = map;
    } catch {
      // Non-fatal: entries still render with the raw id.
    }
  }

  function startOfDayIso(d: string): string | undefined {
    if (!d) return undefined;
    const dt = new Date(`${d}T00:00:00`);
    return Number.isNaN(dt.getTime()) ? undefined : dt.toISOString();
  }
  function endOfDayIso(d: string): string | undefined {
    if (!d) return undefined;
    const dt = new Date(`${d}T23:59:59.999`);
    return Number.isNaN(dt.getTime()) ? undefined : dt.toISOString();
  }

  // Filters change faster than the log answers: only the latest filter's
  // response may land (an older one showed entries that didn't match it).
  const logSeq = latestOnly();
  async function loadLog(background = false): Promise<boolean> {
    const quiet = background && !logLoading;
    const t = logSeq.begin();
    if (!quiet) { logLoading = true; logError = ''; }
    try {
      const params = new URLSearchParams();
      params.set('limit', String(PAGE_SIZE));
      params.set('offset', String(offset));
      if (action) params.set('action', action);
      const from = startOfDayIso(fromDate);
      const to = endOfDayIso(toDate);
      if (from) params.set('from', from);
      if (to) params.set('to', to);
      const resp = await api.get<AuditLogResp>(`/audit-log?${params.toString()}`, t.signal);
      if (!t.current) return true;
      entries = resp.entries;
      total = resp.total;
      logError = '';
      return true;
    } catch (e) {
      if (t.current && !quiet) logError = loadErrorText(e);
      return false;
    } finally {
      if (t.current) logLoading = false;
    }
  }

  // Entries are written all over the daemon and name people, so there is no
  // event for them: two small local reads while this page is on screen.
  usePagePoll(async () => {
    if (logLoading || postureLoading) return true;
    const [log, summary] = await Promise.all([loadLog(true), loadPosture(true)]);
    return log && summary;
  }, 15_000);
  useResourceSync({ kinds: ['user'], refetch: loadUsers });

  function resetFilters(): void {
    action = '';
    fromDate = '';
    toDate = '';
    offset = 0;
  }

  // Quick-preset helpers: set from/to to the last N days from now.
  function toYmd(d: Date): string {
    // yyyy-mm-dd in local time — matches the date input value format.
    const y = d.getFullYear();
    const m = String(d.getMonth() + 1).padStart(2, '0');
    const day = String(d.getDate()).padStart(2, '0');
    return `${y}-${m}-${day}`;
  }

  // Presets are whole calendar days (the date inputs have day granularity):
  // "Last 7 days" is today plus the six days before it — a "Last 24h" label
  // over a two-calendar-day range claimed a precision the filter doesn't have.
  const PRESETS: { days: number; label: string }[] = [
    { days: 1, label: 'Today' },
    { days: 7, label: 'Last 7 days' },
    { days: 30, label: 'Last 30 days' },
  ];
  function presetRange(days: number): { from: string; to: string } {
    const now = new Date();
    const from = new Date(now);
    from.setDate(from.getDate() - (days - 1));
    return { from: toYmd(from), to: toYmd(now) };
  }
  function applyPreset(days: number): void {
    const r = presetRange(days);
    fromDate = r.from;
    toDate = r.to;
    offset = 0;
  }
  // The preset the current range matches (so the segment shows as selected).
  const activePreset = $derived(
    PRESETS.find((p) => {
      const r = presetRange(p.days);
      return r.from === fromDate && r.to === toDate;
    })?.days ?? null,
  );

  // Per-entry copy: tracks which entry is being copied (for brief feedback).
  let copyingId: string | null = $state(null);
  let copyTimer: ReturnType<typeof setTimeout> | null = null;
  $effect(() => () => { if (copyTimer) { clearTimeout(copyTimer); copyTimer = null; } });

  async function copyEntry(e: AuditEntry): Promise<void> {
    try {
      await copyAsJson(e);
      copyingId = e.id;
      if (copyTimer) clearTimeout(copyTimer);
      // Brief check mark so the user sees it landed.
      copyTimer = setTimeout(() => {
        copyTimer = null;
        if (copyingId === e.id) copyingId = null;
      }, 1200);
    } catch {
      toasts.error('Couldn’t copy the entry', COPY_FAILED_BODY);
    }
  }

  const filtered = $derived(!!action || !!fromDate || !!toDate);

  function actorLabel(e: AuditEntry): string {
    if (!e.user_id) return 'Anonymous';
    return usernames[e.user_id] ? `@${usernames[e.user_id]}` : e.user_id;
  }

  function actionLabel(a: string): string {
    return KNOWN_ACTION_LABELS.get(a) ?? a;
  }

  function fmtTime(ts: string): string {
    const d = new Date(ts);
    return Number.isNaN(d.getTime()) ? ts : AUDIT_TIME_FMT.format(d);
  }

  function detailText(e: AuditEntry): string {
    if (e.detail == null) return '';
    try {
      return typeof e.detail === 'string' ? e.detail : JSON.stringify(e.detail);
    } catch {
      return '';
    }
  }

  const pageStart = $derived(total === 0 ? 0 : offset + 1);
  const pageEnd = $derived(Math.min(offset + entries.length, total));
  const canPrev = $derived(offset > 0);
  const canNext = $derived(offset + PAGE_SIZE < total);
</script>

<div class="settings-section trust-section">
  <PageHeader title={sectionLabel('trust-safety')} subtitle="Security posture and audit log">
    {#snippet actions()}
      <button
        class="icon-btn"
        data-icon="refresh"
        data-label="Refresh"
        data-overflow="1"
        aria-label="Refresh"
        title="Refresh"
        disabled={logLoading || postureLoading}
        onclick={() => {
          void loadPosture();
          void loadLog();
        }}
      >
        <Icon name="refresh" size={12} />
      </button>
    {/snippet}
  </PageHeader>
  <PageBody padded={false}>

  <div role="status">
    {#if unresolved.length}
      <p class="checks"><strong>Checks unavailable</strong> · {unresolved.join(' · ')}. Retry each affected section below.</p>
    {/if}
  </div>
  <!-- Secret storage: plaintext warning + "Secure secrets…" (root only) -->
  {#if auth.isRoot}<SecretsStore bind:loadError={secretsError} />{/if}

  <!-- Security posture summary -->
  <section class="posture" aria-label="Security posture">
    {#if postureLoading && !posture}
      <Skeleton rows={1} height={64} />
    {:else if postureError && !posture}
      <LoadState what="the security posture" error={postureError} empty variant="compact" onretry={() => void loadPosture()} />
    {:else if posture}
      <SettingsGroup title="Exposure and access">
        <div class="posture-row">
          <div>
            <div class="posture-label">Network listener</div>
            <div class="posture-hint">
              {posture.network_listener ? 'Reachable from your network' : 'Only this Mac can connect'} ·
              <button class="link-btn" onclick={() => router.go('settings/daemon')}>Daemon settings</button>
            </div>
          </div>
          <Badge
            tone={posture.network_listener ? 'warn' : 'ok'}
            label={posture.network_listener
              ? (posture.network_listener_port ? `On · port ${posture.network_listener_port}` : 'On')
              : 'Off'}
          />
          {#if posture.network_listener_restart_required}
            <p class="posture-hint restart-hint">Saved settings differ. Restart the daemon to apply them, then check the daemon logs if the mismatch persists.</p>
          {/if}
        </div>
        <div class="posture-row">
          <div>
            <div class="posture-label">Binding</div>
            <div class="posture-hint">{posture.loopback_only ? 'Loopback only' : 'All network interfaces'}</div>
          </div>
          <span class="mono" dir="ltr">{posture.loopback_only ? '127.0.0.1' : '0.0.0.0'}</span>
        </div>
        <div class="posture-row">
          <div>
            <div class="posture-label">Active API tokens</div>
            <div class="posture-hint">
              Personal access tokens that can call the API ·
              <button class="link-btn" onclick={() => router.go('settings/tokens')}>Manage</button>
            </div>
          </div>
          <span class="num">{posture.active_api_tokens}</span>
        </div>
      </SettingsGroup>
      <SecurityPostureCard
        {posture}
        loading={postureLoading}
        error={postureError}
        onrefresh={() => void loadPosture()}
      />
    {/if}
  </section>

  <!-- Audit log -->
  <h2 class="section-title">Audit log</h2>
  <div class="toolbar" role="group" aria-label="Filter the audit log">
    <label class="tfield">
      <span>Action</span>
      <select class="input" bind:value={action} onchange={() => (offset = 0)}>
        {#each KNOWN_ACTIONS as a (a.value)}
          <option value={a.value}>{a.label}</option>
        {/each}
      </select>
    </label>
    <label class="tfield">
      <span>From</span>
      <input class="input" type="date" bind:value={fromDate} onchange={() => (offset = 0)} />
    </label>
    <label class="tfield">
      <span>To</span>
      <input class="input" type="date" bind:value={toDate} onchange={() => (offset = 0)} />
    </label>
    <!-- Quick time-range presets -->
    <div class="segmented presets" role="group" aria-label="Quick range">
      {#each PRESETS as p (p.days)}
        <button class:active={activePreset === p.days} aria-pressed={activePreset === p.days} onclick={() => applyPreset(p.days)}>
          {p.label}
        </button>
      {/each}
    </div>
    {#if filtered}
      <button class="btn small ghost" onclick={resetFilters}>Clear filters</button>
    {/if}
  </div>

  <!-- One always-mounted count region, so paging and filtering are spoken
       (a region inserted with the bar would miss the first count). -->
  <span class="sr-only" role="status">{total > 0 ? `${pageStart}–${pageEnd} of ${total} entr${total === 1 ? 'y' : 'ies'}` : ''}</span>
  <!-- The count bar only while there is something to count; an empty log says
     so once, in the body below. -->
  {#if total > 0}
  <div class="log-meta">
    <span>
      {pageStart}–{pageEnd} of {total} entr{total === 1 ? 'y' : 'ies'}
    </span>
    {#if total > PAGE_SIZE}
      <div class="pager">
        <button class="btn small ghost" disabled={!canPrev} onclick={() => (offset = Math.max(0, offset - PAGE_SIZE))}>
          <Icon name="chevronLeft" size={12} /> Previous
        </button>
        <button class="btn small ghost" disabled={!canNext} onclick={() => (offset = offset + PAGE_SIZE)}>
          Next <Icon name="chevronRight" size={12} />
        </button>
      </div>
    {/if}
  </div>
  {/if}

  <div class="log-body">
    {#if logLoading && entries.length === 0}
      <Skeleton rows={8} height={34} />
    {:else if logError}
      <LoadState what="the audit log" error={logError} empty onretry={() => void loadLog()} />
    {:else if entries.length === 0}
      {#if filtered}
        <EmptyState
          icon="filter"
          title="No entries match these filters"
          body="Widen the date range or pick another action."
          actionLabel="Clear filters"
          actionKind="secondary"
          onaction={resetFilters}
        />
      {:else}
        <EmptyState
          icon="shield"
          title="No audit entries yet"
          body="Sign-ins, API token changes and security settings changes are recorded here, and can’t be edited or deleted."
        />
      {/if}
    {:else}
      <table class="audit-table" {@attach auditWin.attach}>
        <thead>
          <tr>
            <th class="col-time" scope="col">Time</th>
            <th class="col-action" scope="col">Action</th>
            <th class="col-actor" scope="col">Actor</th>
            <th class="col-target" scope="col">Target</th>
            <th class="col-ip" scope="col">IP</th>
            <th class="col-detail" scope="col">Detail</th>
            <th class="col-copy" scope="col"><span class="sr-only">Copy</span></th>
          </tr>
        </thead>
        <tbody>
          {#if auditRange.top}<tr class="tw-spacer" aria-hidden="true"><td colspan="7" style:block-size="{auditRange.top}px"></td></tr>{/if}
          {#each entries.slice(auditRange.start, auditRange.end) as e (e.id)}
            {@const detail = detailText(e)}
            <tr>
              <td class="col-time mono">{fmtTime(e.ts)}</td>
              <td class="col-action">
                <Badge tone={e.action === 'login.failure' || e.action === 'login.lockout' ? 'bad' : 'neutral'} label={actionLabel(e.action)} />
              </td>
              <td class="col-actor mono" title={e.user_id ?? undefined}>{actorLabel(e)}</td>
              <td class="col-target mono" title={e.target ?? ''}>{e.target ?? '—'}</td>
              <td class="col-ip mono">{e.ip ?? '—'}</td>
              <td class="col-detail mono" title={detail}>{detail || '—'}</td>
              <td class="col-copy">
                <button
                  class="icon-btn copy-btn"
                  title={copyingId === e.id ? 'Copied' : 'Copy entry as JSON'}
                  aria-label={copyingId === e.id ? 'Copied' : 'Copy entry as JSON'}
                  onclick={() => void copyEntry(e)}
                >
                  <Icon name={copyingId === e.id ? 'check' : 'copy'} size={14} />
                </button>
              </td>
            </tr>
          {/each}
          {#if auditRange.bottom}<tr class="tw-spacer" aria-hidden="true"><td colspan="7" style:block-size="{auditRange.bottom}px"></td></tr>{/if}
        </tbody>
      </table>
    {/if}
  </div>
  </PageBody>
</div>

<style>
  .checks { margin: 12px 16px; color: var(--warning); }
  .tw-spacer td { padding: 0; border: 0; }
  /* Section chrome: shared PageHeader bar + scrolling PageBody. */
  .settings-section {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip: rect(0 0 0 0);
    white-space: nowrap;
  }
  .posture {
    padding-block: 16px 14px;
    padding-inline: 16px;
  }
  .posture-row {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    align-items: center;
    gap: 4px 12px;
  }
  .posture-label {
    font-size: var(--fs-m);
  }
  .posture-hint {
    margin-block-start: 2px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .restart-hint {
    grid-column: 1 / -1;
    margin: 0;
  }
  .toolbar {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-end;
    gap: 8px 12px;
    padding: 12px 20px;
    border-top: 1px solid var(--border);
    border-bottom: 1px solid var(--border);
  }
  .tfield {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .tfield span {
    font-size: var(--fs-xs);
    font-weight: 500;
    color: var(--text-dim);
  }
  .presets {
    align-self: flex-end;
    margin-bottom: 1px;
  }
  .log-meta {
    min-height: 32px;
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 12px;
    padding: 0 20px;
    color: var(--text-dim);
    font-size: var(--fs-s);
    border-bottom: 1px solid var(--border);
  }
  .pager {
    display: flex;
    gap: 4px;
  }
  .log-body {
    overflow-x: auto;
    padding: 4px 20px 32px;
  }
  .link-btn {
    padding: 0;
    border: none;
    background: none;
    color: var(--accent-text);
    font: inherit;
    cursor: pointer;
  }
  .link-btn:hover {
    text-decoration: underline;
  }
  .audit-table {
    width: 100%;
    border-collapse: collapse;
    font-size: var(--fs-s);
  }
  .audit-table th {
    text-align: start;
    font-size: var(--fs-xs);
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
    font-weight: 600;
    padding: 8px;
    border-bottom: 1px solid var(--border);
    background: var(--bg);
  }
  .audit-table td {
    padding: 6px 8px;
    border-bottom: 1px solid var(--border);
    vertical-align: middle;
  }
  .audit-table tbody tr:hover {
    background: var(--hover);
  }
  .col-target,
  .col-detail {
    max-width: 280px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .col-time {
    white-space: nowrap;
  }
  .mono {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
  }
  /* Per-row copy-JSON button: quiet until the row is hovered or focused. */
  .col-copy {
    width: 32px;
    padding: 0 4px !important;
  }
  .copy-btn {
    opacity: 0;
  }
  tr:hover .copy-btn,
  .copy-btn:focus-visible {
    opacity: 1;
  }
  @media (hover: none) {
    .copy-btn {
      opacity: 1;
    }
  }
</style>
