<script lang="ts">
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { plural } from '../../lib/plural';
  import { loadErrorText } from '../../lib/loadError';
  // Team design rules (`#/design/learned[/pending|rules|memory|signals|
  // settings][/<edit id>]`; `proposed` / `active` are aliases). Learning v1 is
  // suggest-only: a deterministic extractor turns repeated design signals
  // (≥ 3 across ≥ 2 designs) into PENDING edits of the workspace skill
  // `design-team-style`; a person approves, rejects or rolls back each through
  // otto-improve's edit flow (every decision asks first). Two tabs:
  //   Proposed (`pending`) proposals + the patterns still forming
  //   Active   (`rules`)   the approved rules (roll back) + decision history
  // and three pages from the ⋯ menu: Memory (`otto-memory` collection
  // `design`), Signals (the raw log the rules come from) and Settings (the
  // workspace setting `design_learning`, off / suggest only, + export).
  // The evidence pane shows the signals behind the selected rule.
  import { untrack } from 'svelte';
  import { toastError } from '../../lib/toastError';
  import { onTabKey } from '../../lib/tabKeys';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { router } from '../../lib/router.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { designBus } from '../../lib/events.svelte';
  import LearnedSync from './LearnedSync.svelte';
  import { api, ApiError } from '../../lib/api/client';
  import { downloadText } from '../../lib/components/exporters';
  import { qs } from '../../lib/api/design';
  import type { DesignLearnedEdit, DesignLearnedResp, DesignLearnedRule, DesignSignal, Memory } from '../../lib/api/types';
  import { signalSummary, signalTone, type LearnedTab } from './model';
  import { library } from './library.svelte';
  import { extractRules, getLearned, listDesignMemories, setLearningMode } from './assist/api';
  import {
    assistSignalSummary, candidateKindLabel, candidateProgress, editHeadline, editStatusLabel,
    exportRulesMarkdown, signalKindLabel,
  } from './assist/model';
  import { approveRule, rejectRule, rollbackRule } from './assist/ruleActions';
  import {
    LEARNED_PAGES as PAGES, LEARNED_TABS as TABS, SIGNAL_KINDS as KINDS,
    filterMemories, learnedFullTime, resolveLearnedSelection, signalActorLabel, signalWhenLabel, type SignalKindFilter,
  } from './learnedHelpers';
  import { ListWindow } from '../../lib/listWindow.svelte';
  import EvidencePane from './assist/EvidencePane.svelte';
  import DetailPane from '../../lib/components/side/DetailPane.svelte';

  interface Props {
    tab: LearnedTab;
  }
  let { tab }: Props = $props();

  const sub = $derived(PAGES[tab] ?? null);

  const wsId = $derived(ws.currentId);
  const canEdit = $derived(auth.can('design', 'edit'));

  // ── Learned rules (sequence-guarded) ──────────────────────────────────────
  let learned = $state.raw<DesignLearnedResp | null>(null);
  let phase = $state<'loading' | 'ready' | 'error'>('loading');
  let error = $state<string | null>(null);
  let seq = 0;
  async function load(): Promise<void> {
    const w = wsId;
    if (!w) return;
    const my = ++seq;
    if (!learned) phase = 'loading';
    try {
      const l = await getLearned(w);
      if (my !== seq) return;
      learned = l;
      phase = 'ready';
      error = null;
    } catch (e) {
      if (my !== seq) return;
      error = loadErrorText(e);
      phase = learned ? 'ready' : 'error';
    }
  }

  // ── Signals (server-filtered log + ID-targeted evidence lookup) ─────────
  const SIGNAL_PAGE = 100;
  let kind = $state<SignalKindFilter>('');
  let signals = $state.raw<DesignSignal[]>([]);
  let evidenceSignals = $state.raw<Record<string, DesignSignal>>({});
  let hasMoreSignals = $state(false);
  let signalsLoaded = $state(false);
  let sigLoading = $state(false);
  let sigError = $state<string | null>(null);
  let sigSeq = 0;
  async function loadSignals(append = false): Promise<void> {
    const w = wsId;
    if (!w) return;
    const my = ++sigSeq;
    sigLoading = true;
    try {
      const s = await api.get<DesignSignal[]>(`/design/signals${qs({ workspace_id: w, kind: kind || undefined, limit: SIGNAL_PAGE, offset: append ? signals.length : 0 })}`);
      if (my !== sigSeq || wsId !== w) return;
      if (append) {
        const seenIds = new Set(signals.map((p) => p.id));
        signals = [...signals, ...s.filter((x) => !seenIds.has(x.id))];
      } else signals = s;
      hasMoreSignals = s.length >= SIGNAL_PAGE;
      signalsLoaded = true;
      sigError = null;
    } catch (e) { if (my === sigSeq) sigError = loadErrorText(e); } finally { if (my === sigSeq) sigLoading = false; }
  }
  async function loadEvidenceByIds(ids: string[]): Promise<void> {
    const w = wsId;
    if (!w || !ids.length) return;
    try {
      const rows = await api.get<DesignSignal[]>(`/design/signals${qs({ workspace_id: w, ids: ids.slice(0, 200).join(','), limit: 200 })}`);
      if (wsId === w && rows.length) evidenceSignals = { ...evidenceSignals, ...Object.fromEntries(rows.map((r) => [r.id, r])) };
    } catch { /* evidence list handles missing ids */ }
  }
  const byId = $derived({ ...evidenceSignals, ...Object.fromEntries(signals.map((s) => [s.id, s])) } as Record<string, DesignSignal>);
  const shownSignals = $derived(signals);

  // ── Memory ────────────────────────────────────────────────────────────────
  let memories = $state.raw<Memory[] | null>(null);
  let memError = $state<string | null>(null);
  let memQ = $state('');
  let memSeq = 0;
  async function loadMemory(): Promise<void> {
    const w = wsId;
    if (!w) return;
    // Newest call for the CURRENT workspace wins: the old workspace's
    // memories must never land in the new one's list (S18-24).
    const my = ++memSeq;
    const current = () => my === memSeq && wsId === w;
    try {
      const rows = await listDesignMemories(w);
      if (!current()) return;
      memories = rows;
      memError = null;
    } catch (e) {
      if (!current()) return;
      memError =
        e instanceof ApiError && e.status === 403
          ? 'Design memory lives in Otto memory, which needs Product view access.'
          : loadErrorText(e);
    }
  }
  const shownMemories = $derived(filterMemories(memories, memQ));
  const sigLw = new ListWindow('tbody tr:not(.tw-spacer)', { min: 50, overscan: 12, rowH: 36 });
  const memLw = new ListWindow('tbody tr:not(.tw-spacer)', { min: 50, overscan: 12, rowH: 48 });
  const sigWin = $derived(sigLw.range(shownSignals.length));
  const memWin = $derived(memLw.range(shownMemories.length));

  $effect(() => {
    void wsId;
    untrack(() => {
      void load();
      signals = [];
      evidenceSignals = {};
      hasMoreSignals = false;
      signalsLoaded = false;
      sigError = null;
      memories = null;
      if (!library.loaded) void library.load();
    });
  });
  $effect(() => {
    if (tab === 'memory' && memories === null) untrack(() => void loadMemory());
  });
  // Lazy-load paged signals when viewing the Signals tab, and fetch missing evidence IDs directly.
  $effect(() => {
    void kind;
    if (tab === 'signals' && wsId) untrack(() => void loadSignals());
  });
  $effect(() => {
    const sel = selection;
    if (!sel || !wsId) return;
    const missing = sel.evidence.filter((id) => !byId[id]);
    if (missing.length) untrack(() => void loadEvidenceByIds(missing));
  });
  // Quiet: what is shown stays until the new rows are here.
  async function reread(): Promise<void> {
    if (tab === 'signals') void loadSignals();
    else signalsLoaded = false;
    await Promise.all([load(), tab === 'memory' ? loadMemory() : Promise.resolve()]);
    if (tab !== 'memory') memories = null;
  }
  let seen = designBus.seq;
  $effect(() => {
    const now = designBus.seq;
    untrack(() => {
      const evs = designBus.since(seen);
      seen = now;
      const mine = evs.filter((e) => e.type === 'design_learning_update' && e.workspace_id === wsId);
      if (mine.length) void reread();
    });
  });

  // ── Selection (evidence) — `#/design/learned/<tab>/<edit id | rule key>` ──
  const selectedKey = $derived(router.parts[3] || null);
  function select(key: string | null): void {
    router.go(key ? `design/learned/${tab}/${encodeURIComponent(key)}` : `design/learned/${tab}`);
  }
  const selection = $derived(resolveLearnedSelection(learned, tab, selectedKey));

  // ── Actions ───────────────────────────────────────────────────────────────
  let busy = $state<string | null>(null);
  async function approve(e: DesignLearnedEdit): Promise<void> {
    busy = e.edit_id;
    if (await approveRule(e, learned?.skill)) await load();
    busy = null;
  }
  async function reject(e: DesignLearnedEdit): Promise<void> {
    busy = e.edit_id;
    if (await rejectRule(e)) await load();
    busy = null;
  }
  async function rollback(r: DesignLearnedRule): Promise<void> {
    busy = r.key;
    if (await rollbackRule(r)) await load();
    busy = null;
  }
  function ruleMenu(ev: MouseEvent, r: DesignLearnedRule): void {
    ctxMenu.show(ev, [
      { label: 'View evidence', icon: 'eye', action: () => select(r.key) },
      { separator: true },
      { label: 'Roll back…', icon: 'refresh', danger: true, disabled: !canEdit || !r.edit_id, action: () => void rollback(r) },
    ]);
  }

  let extracting = $state(false);
  async function lookNow(): Promise<void> {
    const w = wsId;
    if (!w || extracting) return;
    extracting = true;
    try {
      const r = await extractRules(w);
      if (r.mode === 'off') toasts.info('Learning is off', 'Turn it on in Settings to get rule proposals.');
      else if (r.proposed.length) toasts.success(`${plural(r.proposed.length, 'new rule')} to review`, 'Nothing applies until you accept it.');
      else toasts.info('No new rules', `${r.candidates.filter((c) => !c.ready).length} pattern(s) are still forming.`);
      await load();
    } catch (e) {
      toastError('Couldn’t look for rules', e);
    } finally {
      extracting = false;
    }
  }

  let savingMode = $state(false);
  async function setMode(mode: 'suggest' | 'off'): Promise<void> {
    const w = wsId;
    if (!w || savingMode || learned?.mode === mode) return;
    savingMode = true;
    try {
      const updated = await setLearningMode(w, mode);
      ws.workspaces = ws.workspaces.map((x) => (x.id === updated.id ? { ...x, ...updated } : x));
      if (learned) learned = { ...learned, mode };
      toasts.success(mode === 'off' ? 'Learning is off' : 'Learning is on — suggest only');
    } catch (e) {
      toasts.error(
        'Couldn’t change learning mode',
        e instanceof ApiError && e.status === 403 ? 'Only workspace admins can change this.' : loadErrorText(e),
      );
    } finally {
      savingMode = false;
    }
  }
  function moreMenu(e: MouseEvent): void {
    const off = learned?.mode === 'off', locked = !learned || savingMode;
    ctxMenu.show(e, [
      ...(Object.entries(PAGES) as [LearnedTab, string][]).map(([id, label]) => ({ label, icon: id === 'signals' ? 'chart' : id === 'memory' ? 'book' : 'gear', action: () => go(id) })),
      { separator: true },
      { label: 'Learning: suggest only', checked: !off, disabled: locked, action: () => void setMode('suggest') },
      { label: 'Learning: off', checked: off, disabled: locked, action: () => void setMode('off') },
      { separator: true }, { label: 'Export rules (.md)', icon: 'download', disabled: !learned, action: exportRules },
    ]);
  }

  function exportRules(): void {
    if (!learned) return;
    const name = ws.current?.name ?? 'workspace';
    downloadText(exportRulesMarkdown(learned, name), `design-team-rules-${name.replace(/[^\w.-]+/g, '-')}.md`, 'text/markdown');
  }

  // ── Tabs ──────────────────────────────────────────────────────────────────
  function go(t: LearnedTab): void {
    router.go(`design/learned/${t}`);
  }
  const count = (t: LearnedTab): number | null => {
    if (t === 'pending') return learned?.pending.length ?? null;
    if (t === 'rules') return learned?.active.length ?? null;
    return null;
  };

  const titleOf = (id: string) => library.hitOf(id)?.artifact.title ?? 'A design';
  const byLabel = (s: DesignSignal) => signalActorLabel(s, auth.me?.id);
  const whenLabel = signalWhenLabel;
  const sumOf = (s: DesignSignal) => assistSignalSummary(s.kind, s.payload) ?? signalSummary(s);
  const forming = $derived((learned?.candidates ?? []).filter((c) => !c.ready));
  const withEvidence = $derived((tab === 'pending' || tab === 'rules') && !!selection);
</script>

<LearnedSync {reread} />
<PageHeader title={sub ?? 'Team design rules'}
  crumbs={viewport.isPhone ? [] : [{ label: 'Design Hall', onclick: () => router.go('design') }, ...(sub ? [{ label: 'Team design rules', onclick: () => go('pending') }] : [])]}>
  {#snippet leading()}
    {#if viewport.isPhone}<button class="icon-btn" onclick={() => (sub ? go('pending') : router.go('design'))} aria-label={sub ? 'Back to team design rules' : 'Back to Design Hall'} title={sub ? 'Back to team design rules' : 'Back to Design Hall'}><Icon name="chevronLeft" size={16} /></button>{/if}
  {/snippet}
  {#snippet tabs()}
    {#if !sub}<div class="segmented" role="tablist" aria-label="Team design rules">
      {#each TABS as t (t.id)}
        {@const n = count(t.id)}
        <button role="tab" aria-selected={tab === t.id} class:active={tab === t.id} tabindex={tab === t.id ? 0 : -1}
          onclick={() => go(t.id)} onkeydown={onTabKey} data-testid={`design-learned-tab-${t.id}`}>
          {t.label}{#if n != null}<span class="n" class:hot={t.id === 'pending' && n > 0}>{n}</span>{/if}
        </button>
      {/each}
    </div>{/if}
  {/snippet}
  {#snippet actions()}
    {#if !sub}<button class="btn small" onclick={() => void lookNow()} disabled={!wsId || !canEdit || extracting || learned?.mode === 'off'}
      data-testid="design-learned-extract"
      title={learned?.mode === 'off'
        ? 'Learning is off — switch it to Suggest only to look for rules'
        : !canEdit
          ? 'You need edit access to this workspace to look for rules'
          : 'Look at recent signals and propose any rule that is ready'}>
      <Icon name="bulb" size={12} /> {extracting ? 'Looking…' : 'Look for rules now'}
    </button>{/if}
    <button class="icon-btn" onclick={moreMenu} aria-haspopup="menu" aria-label="More — signals, memory, settings" title="Signals, design memory, learning settings"
      data-testid="design-learned-more" data-keep><Icon name="more" size={14} /></button>
  {/snippet}
</PageHeader>

<PageBody>
  {#if !wsId}
    <EmptyState variant="page" icon="bulb" title="Pick a workspace" body="Team rules are learned per workspace." />
  {:else if tab === 'signals'}
    <div class="filters" role="group" aria-label="Filter by kind">
      <button class="pill-toggle" class:on={kind === ''} aria-pressed={kind === ''} onclick={() => (kind = '')}>All</button>
      {#each KINDS as k (k)}
        <button class="pill-toggle" class:on={kind === k} aria-pressed={kind === k} onclick={() => (kind = k)}>{signalKindLabel(k)}</button>
      {/each}
    </div>
    {#if sigLoading && !signals.length}
      <Skeleton rows={6} height={32} />
    {:else if sigError}
      <LoadState what="signals" error={sigError} empty onretry={() => void loadSignals()} />
    {:else if shownSignals.length === 0}
      <EmptyState variant="page" icon="bulb" title={kind ? `No “${signalKindLabel(kind)}” signals yet` : 'No signals yet'}
        body="Applying or rejecting variants, fixes you accept, edits after an agent draft, approvals and shipping are captured here as signals." />
    {:else}
      <div class="table-wrap" {@attach sigLw.attach}>
        <table data-testid="design-signals">
          <thead>
            <tr><th>When</th><th>Kind</th><th>Signal</th><th>Design</th><th>By</th></tr>
          </thead>
          <tbody>
            {#if sigWin.top}<tr class="tw-spacer" aria-hidden="true"><td colspan="5" style:height="{sigWin.top}px"></td></tr>{/if}
            {#each shownSignals.slice(sigWin.start, sigWin.end) as s (s.id)}
              <tr>
                <td class="when" title={learnedFullTime(s.created_at)}>{whenLabel(s.created_at)} <span class="dim">· {rel(s.created_at)}</span></td>
                <td><span class="kind tone-{signalTone(s.kind)}">{signalKindLabel(s.kind)}</span></td>
                <td class="sum">{sumOf(s)}</td>
                <td class="art"><a href={`#/design/a/${encodeURIComponent(s.artifact_id)}`}>{titleOf(s.artifact_id)}</a></td>
                <td class="by">{byLabel(s)}</td>
              </tr>
            {/each}
            {#if sigWin.bottom}<tr class="tw-spacer" aria-hidden="true"><td colspan="5" style:height="{sigWin.bottom}px"></td></tr>{/if}
          </tbody>
        </table>
      </div>
      <p class="foot dim">Signals store version references and short summaries — never design content. They stay on this Mac.</p>
      {#if hasMoreSignals}
        <button class="btn small ghost" disabled={sigLoading} onclick={() => void loadSignals(true)}>{sigLoading ? 'Loading signals…' : 'Load older signals'}</button>
      {/if}
    {/if}
  {:else if tab === 'memory'}
    <p class="lead dim">Stored in Otto memory (collection: <code>design</code>) · local only. Otto recalls matching memories in every design turn.</p>
    {#if memError}
      <LoadState what="design memory" error={memError} empty onretry={() => void loadMemory()} />
    {:else if memories === null}
      <Skeleton rows={4} height={32} />
    {:else if memories.length === 0}
      <EmptyState variant="page" icon="book" title="No design memories yet"
        body="Atomic preferences (“avoid”, “prefer”, “pattern”) land here when agents or people save them to the design collection." />
    {:else}
      <label class="search"><Icon name="search" size={13} />
        <input dir="auto" class="input" type="search" placeholder="Filter memories…" aria-label="Filter design memories" bind:value={memQ} /></label>
      <div class="table-wrap" {@attach memLw.attach}>
        <table>
          <thead><tr><th>Kind</th><th>Memory</th><th>Source</th><th>Created</th></tr></thead>
          <tbody>
            {#if memWin.top}<tr class="tw-spacer" aria-hidden="true"><td colspan="4" style:height="{memWin.top}px"></td></tr>{/if}
            {#each shownMemories.slice(memWin.start, memWin.end) as m (m.id)}
              <tr>
                <td><span class="kind">{m.kind}</span></td>
                <td class="sum"><strong>{m.title}</strong>{#if m.body && m.body !== m.title}<div class="dim">{m.body}</div>{/if}</td>
                <td class="dim">{m.source_kind}</td>
                <td class="dim" title={learnedFullTime(m.created_at)}>{rel(m.created_at)}</td>
              </tr>
            {/each}
            {#if memWin.bottom}<tr class="tw-spacer" aria-hidden="true"><td colspan="4" style:height="{memWin.bottom}px"></td></tr>{/if}
          </tbody>
        </table>
      </div>
    {/if}
  {:else if tab === 'settings'}
    {#if phase === 'loading'}
      <Skeleton rows={3} height={56} />
    {:else if phase === 'error' || !learned}
      <LoadState what="learning settings" error={error || 'No data came back.'} empty onretry={() => void load()} />
    {:else}
      <div class="settings card" data-testid="design-learned-settings">
        <div class="set">
          <div><strong>Learning mode</strong><p class="dim">How Otto turns your team’s signals into rules.</p></div>
          <div class="segmented" role="group" aria-label="Learning mode">
            <button aria-pressed={learned.mode === 'off'} class:active={learned.mode === 'off'} disabled={savingMode} onclick={() => void setMode('off')}>Off</button>
            <button aria-pressed={learned.mode !== 'off'} class:active={learned.mode !== 'off'} disabled={savingMode} onclick={() => void setMode('suggest')}>Suggest only</button>
          </div>
        </div>
        <div class="set">
          <div><strong>How rules are found</strong>
            <p class="dim">A deterministic pass over the last 90 days of signals — no model reads them. A pattern becomes a proposal at 3 signals across 2 designs. It runs after every variant you apply, and when you click “Look for rules now”.</p></div>
        </div>
        <div class="set">
          <div><strong>Where rules live</strong>
            <p class="dim">Skill <code>{learned.skill}</code> · <span class="path" title={learned.skill_path}>{learned.skill_path}</span> · {plural(learned.active.length, 'rule')}</p></div>
          <button class="btn small" onclick={exportRules}><Icon name="download" size={12} /> Export rules (.md)</button>
        </div>
        <div class="set">
          <div><strong>Auto-apply</strong><p class="dim">Not available: every rule needs a person’s approval, and each one can be rolled back under Active.</p></div>
        </div>
      </div>
    {/if}
  {:else if phase === 'loading'}
    <Skeleton rows={4} height={72} />
  {:else if phase === 'error' || !learned}
    <LoadState what="team design rules" error={error || 'No data came back.'} empty onretry={() => void load()} />
  {:else}
    <div class="split" class:with-evidence={withEvidence}>
      <div class="list">
        {#if error}
          <LoadState what="team design rules" variant="compact" {error} onretry={() => void load()} />
        {/if}
        {#if learned.mode === 'off'}
          <p class="callout"><Icon name="info" size={13} /> Learning is off for this workspace, so Otto doesn’t propose rules.
            <button class="linkbtn" onclick={() => go('settings')}>Turn it on</button></p>
        {/if}
        {#if tab === 'pending'}
          <p class="lead dim">Otto proposes rules from what your team applies, rejects and edits. Nothing applies until you accept it.</p>
          {#if learned.pending.length === 0}
            <EmptyState icon="bulb" title="No rules waiting for you"
              body="Otto proposes a rule when the same choice repeats 3 times across 2 designs. Accepted rules apply to every design turn." />
          {/if}
          {#each learned.pending as e (e.edit_id)}
            <article class="rule-card card" class:sel={selectedKey === e.edit_id} data-testid="design-pending-rule">
              <div class="top">
                <span class="chip accent">New</span>
                <span class="dim">Proposed {rel(e.created_at)} · target: skill {learned.skill}</span>
              </div>
              {#each e.rules as r (r.key)}<p class="rule-text">{r.rule}</p>{/each}
              {#if !e.rules.length}<p class="rule-text">{editHeadline(e)}</p>{/if}
              {#if e.rationale}<p class="ev-line"><Icon name="clock" size={12} /> {e.rationale}</p>{/if}
              <div class="acts">
                <!-- Proposal vocabulary: Reject (neutral) then Accept (primary). -->
                <button class="btn small" disabled={!canEdit || busy === e.edit_id} onclick={() => void reject(e)} data-testid="design-rule-reject">Reject</button>
                <button class="btn small primary" disabled={!canEdit || busy === e.edit_id} onclick={() => void approve(e)} data-testid="design-rule-approve">
                  <Icon name="check" size={12} /> Accept
                </button>
                <span class="grow"></span>
                <button class="btn small ghost" onclick={() => select(selectedKey === e.edit_id ? null : e.edit_id)} aria-pressed={selectedKey === e.edit_id}>
                  Evidence ({e.evidence.length})
                </button>
              </div>
            </article>
          {/each}
          {#if forming.length}
            <h2 class="sub">Patterns Otto is watching</h2>
            <ul class="forming">
              {#each forming as c (c.key)}
                {@const p = candidateProgress(c)}
                <li>
                  <button class="row-btn" class:sel={selectedKey === c.key} onclick={() => select(c.key)}>
                    <span class="rule-sm">{c.rule}</span>
                    <span class="dim small">{candidateKindLabel(c.kind)} · {p.text}</span>
                    <span class="bar" aria-hidden="true"><span style:inline-size={`${p.pct}%`}></span></span>
                  </button>
                </li>
              {/each}
            </ul>
          {/if}
        {:else}
          {#if learned.active.length === 0}
            <EmptyState icon="book" title="No team rules yet"
              body="Rules you accept under Proposed show here, with the evidence behind them. Otto follows them in every design turn and says so."
              actionLabel={count('pending') ? 'Review proposed rules' : undefined}
              onaction={() => go('pending')} />
          {:else}
            <div class="rules card">
              {#each learned.active as r (r.key)}
                <div class="rule-row" class:sel={selectedKey === r.key} data-testid="design-active-rule">
                  <button class="row-btn" onclick={() => select(r.key)}>
                    <span class="rule-sm">{r.rule}</span>
                    <span class="meta">
                      <span class="chip"><Icon name="file" size={12} /> skill: {learned.skill}</span>
                      {#if r.applied_at}<span class="dim small">accepted {rel(r.applied_at)}</span>{/if}
                      <span class="dim small">{plural(r.evidence.length, 'signal')}</span>
                    </span>
                  </button>
                  <button class="icon-btn" onclick={(ev) => ruleMenu(ev, r)} aria-label="Rule actions" title="Rule actions" aria-haspopup="menu"
                    disabled={busy === r.key}>
                    <Icon name="more" size={14} />
                  </button>
                </div>
              {/each}
            </div>
          {/if}
          {#if learned.history.length}
            <h2 class="sub">Decisions</h2>
            <div class="table-wrap">
              <table>
                <thead><tr><th>Rule</th><th>Decision</th><th>When</th></tr></thead>
                <tbody>
                  {#each learned.history as h (h.edit_id)}
                    {@const st = editStatusLabel(h.status)}
                    <tr>
                      <td class="sum"><button class="linkbtn plain" onclick={() => select(h.edit_id)}>{editHeadline(h)}</button></td>
                      <td><span class="kind tone-{st.tone}">{st.label}</span></td>
                      <td class="dim">{rel(h.applied_at ?? h.created_at)}</td>
                    </tr>
                  {/each}
                </tbody>
              </table>
            </div>
          {/if}
        {/if}
      </div>
      <!-- The rule's evidence is the page's Detail pane (the selection is in
           the route): beside the list while it keeps 480 px, else a sheet. -->
      <DetailPane module="design" pane="evidence" title="Evidence" open={withEvidence && !!selection} onclose={() => select(null)}>
        {#if selection}
          <EvidencePane title={selection.title} rationale={selection.rationale} evidence={selection.evidence} signals={byId} />
        {/if}
      </DetailPane>
    </div>
  {/if}
</PageBody>

<style>
  .n {
    color: var(--text-dim);
    margin-inline-start: 4px;
    font-variant-numeric: tabular-nums;
  }
  .n.hot {
    color: var(--warning);
    font-weight: 600;
  }
  .lead {
    margin: 0 0 12px;
    font-size: var(--fs-s);
  }
  .dim {
    color: var(--text-dim);
  }
  .small {
    font-size: var(--fs-xs);
  }
  .grow {
    flex: 1;
  }
  /* The rules list and, at the end of the row, the Evidence Detail pane. */
  .split {
    display: flex;
    align-items: stretch;
    min-height: 100%;
    container-type: inline-size;
  }
  .list {
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: 10px;
    min-width: 0;
  }
  .split.with-evidence .list {
    padding-inline-end: 20px;
  }
  .callout {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
    margin: 0;
    padding: 8px 12px;
    border-radius: var(--radius-s);
    background: var(--info-soft);
    font-size: var(--fs-s);
  }
  .callout.warn {
    background: var(--danger-soft);
    color: var(--danger);
  }
  .rule-card {
    padding: 14px 16px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .rule-card.sel,
  .rule-row.sel,
  .row-btn.sel {
    border-color: var(--accent);
    box-shadow: 0 0 0 1px var(--accent);
  }
  .top {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-xs);
  }
  .rule-text {
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
    line-height: 1.4;
  }
  .ev-line {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
    font-style: italic;
  }
  .ev-line :global(svg) {
    vertical-align: -2px;
  }
  .acts {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
    margin-block-start: 4px;
  }
  .sub {
    margin: 12px 0 0;
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text-dim);
  }
  .forming {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .row-btn {
    width: 100%;
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 4px;
    text-align: start;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    color: var(--text);
    font: inherit;
    cursor: pointer;
  }
  .row-btn:hover {
    background: var(--hover);
  }
  .rule-sm {
    font-size: var(--fs-s);
    font-weight: 500;
  }
  .bar {
    display: block;
    inline-size: 100%;
    block-size: 4px;
    border-radius: 999px;
    background: var(--surface-2);
    overflow: hidden;
  }
  .bar > span {
    display: block;
    block-size: 100%;
    background: var(--accent);
  }
  .rules {
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  .rule-row {
    display: flex;
    align-items: center;
    gap: 6px;
    padding-inline-end: 10px;
    border-block-end: 1px solid var(--border);
  }
  .rule-row:last-child {
    border-block-end: 0;
  }
  .rule-row .row-btn {
    border: 0;
    border-radius: 0;
    background: transparent;
  }
  .rule-row .row-btn:hover {
    background: var(--hover);
  }
  .rule-row.sel {
    box-shadow: inset 2px 0 0 var(--accent);
  }
  .meta {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
  }
  .filters {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin-block-end: 14px;
  }
  .search {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-block-end: 10px;
    max-width: 360px;
    color: var(--text-dim);
  }
  .search input {
    flex: 1;
  }
  .table-wrap {
    overflow-x: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  table {
    width: 100%;
    border-collapse: collapse;
    font-size: var(--fs-s);
  }
  th {
    position: sticky;
    inset-block-start: 0;
    text-align: start;
    font-size: var(--fs-xs);
    font-weight: 600;
    letter-spacing: 0.06em;
    text-transform: uppercase;
    color: var(--text-dim);
    padding: 8px 12px;
    background: var(--surface);
    border-block-end: 1px solid var(--border);
  }
  td { padding: 6px 12px; border-block-end: 1px solid var(--border); white-space: nowrap; }
  .tw-spacer td { padding: 0; border: 0; }
  tbody tr:last-child td {
    border-block-end: 0;
  }
  tbody tr:hover {
    background: var(--hover);
  }
  .linkbtn.plain {
    color: var(--text);
    text-align: start;
  }
  td.sum {
    white-space: normal;
    min-width: 240px;
  }
  td.art a {
    color: var(--text);
    text-decoration: none;
  }
  td.art a:hover {
    color: var(--accent-text);
  }
  .kind {
    font-size: var(--fs-xs);
    font-weight: 500;
    padding: 1px 6px;
    border-radius: 999px;
    background: var(--surface-2);
    color: var(--text-dim);
  }
  .tone-ok {
    color: var(--success);
    background: var(--success-soft);
  }
  .tone-bad {
    color: var(--danger);
    background: var(--danger-soft);
  }
  .tone-warn {
    color: var(--warning);
    background: var(--warning-soft);
  }
  .tone-info {
    color: var(--info);
    background: var(--info-soft);
  }
  .foot {
    margin: 12px 0 0;
    font-size: var(--fs-xs);
  }
  .settings {
    max-width: 880px;
    display: flex;
    flex-direction: column;
  }
  .set {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    padding: 14px 16px;
    border-block-end: 1px solid var(--border);
  }
  .set:last-child {
    border-block-end: 0;
  }
  .set p {
    margin: 2px 0 0;
    font-size: var(--fs-s);
  }
  .set > div:first-child {
    min-width: 0;
  }
  .path {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    overflow-wrap: anywhere;
  }
  code {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
  }
  .linkbtn {
    border: 0;
    background: none;
    padding: 0;
    color: var(--accent-text);
    font: inherit;
    cursor: pointer;
  }
  .linkbtn:hover {
    text-decoration: underline;
  }
  @media (max-width: 640px) {
    .set {
      flex-direction: column;
      align-items: flex-start;
    }
  }
</style>
