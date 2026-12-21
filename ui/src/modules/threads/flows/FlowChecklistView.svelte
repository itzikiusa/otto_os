<script lang="ts">
  // Flow Monitor › Checklist: the run's goal and every check, grouped by what
  // it needs — Needs you · Failing · Pending · Passed · Skipped or not
  // relevant — each high → low priority. One main action per row (Fix it on a
  // stuck check, Passed on a human one); the rest in its ⋯ menu. A row opens
  // to its detail, evidence per round, triage and linked tasks. With two or
  // more task groups the sections are the groups ("Whole change" last), a group
  // whose checks all passed starts collapsed; a person's collapse sticks. One filter; the ladder mix in the head.
  import type { FlowCheckKind, FlowCheckPriority, FlowRunSnapshot, ThreadFlowCheck, UpdateFlowCheckReq } from '../../../lib/api/types';
  import { authedBlobUrl, authedText } from '../../../lib/api/client';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import Lightbox from '../../../lib/components/Lightbox.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import Skeleton from '../../../lib/components/Skeleton.svelte';
  import HtmlFrame from '../../../lib/components/preview/HtmlFrame.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { plural } from '../../../lib/plural';
  import { toastError } from '../../../lib/toastError';
  import FlowBadge from './FlowBadge.svelte';
  import FlowThreadLink from './FlowThreadLink.svelte';
  import { METHOD, apiEvidence, checkCounts, checkFilter, checkGroups, checkMix, checkSource, checksByTaskGroup, evidencePath, taskGroupStatus, evidenceRound, evidenceView, needsYou, priorityMeta, type CheckFilter } from './flowModel';
  import { threadFlows } from './threadFlowsStore.svelte';
  import FlowCheckStage from './FlowCheckStage.svelte';
  import FlowEvidenceFile from './FlowEvidenceFile.svelte';
  import { checkLifecycle, lifecycleCtx, lifecycleMix } from './checkLifecycle';

  let { snap }: { snap: FlowRunSnapshot } = $props();

  const KINDS: Record<FlowCheckKind, string> = { command: 'Command', api: 'API', ui: 'UI', metric: 'Metric', inspect: 'Code reading', human: 'You judge' };
  const checks = $derived(snap.checks ?? []);
  const counts = $derived(checkCounts(checks));
  /** The one filter: a status section or high priority. */
  let filter = $state<CheckFilter>('');
  const shown = $derived(checkFilter(checks, filter));
  const groups = $derived(checkGroups(shown));
  /** By task group (service or feature slice) once the tasks have two or more. */
  const byTask = $derived(checksByTaskGroup(shown, snap.tasks));
  const FILTERS: [CheckFilter, string][] = [['needsYou', 'Needs you'], ['failing', 'Failing'], ['pending', 'Pending'], ['passed', 'Passed'], ['high', 'High priority']];
  const filterCount = (f: CheckFilter): number => checkFilter(checks, f).length;
  const open = $derived(snap.run.status !== 'completed' && snap.run.status !== 'cancelled');
  /** Task statuses and the Verify / Review steps: each row's lifecycle stage reads them. */
  const lc = $derived(lifecycleCtx(snap));
  const taskTitle = $derived(new Map(snap.tasks.map((t) => [t.id, t.title])));
  const SECTIONS = [
    ['needsYou', 'Needs you'],
    ['failing', 'Failing'],
    ['pending', 'Pending'],
    ['passed', 'Passed'],
  ] as const;

  let expanded = $state<Set<string>>(new Set());
  /** The person's open/closed choice per task group, by name. Each live snapshot
   *  rebuilds the groups, so the open attribute must read this, not the counts. */
  let groupOpen = $state<Record<string, boolean>>({});
  /** A group the person has not touched is open until all its checks passed. */
  function isGroupOpen(g: { name: string; checks: readonly unknown[]; passed: number }): boolean {
    return groupOpen[g.name] ?? g.passed < g.checks.length;
  }
  function setGroupOpen(name: string, open: boolean): void {
    groupOpen[name] = open;
  }
  let busy = $state<string | null>(null);
  /** The human check whose "Fails" note is being written, and the note. */
  let noting = $state<{ id: string; text: string } | null>(null);
  let lightbox = $state<{ src: string; alt: string } | null>(null);
  /** An HTML evidence snapshot opened large. */
  let page = $state<{ path: string; name: string; text: string } | null>(null);

  function toggle(id: string): void {
    const next = new Set(expanded);
    if (!next.delete(id)) next.add(id);
    expanded = next;
  }

  async function save(c: ThreadFlowCheck | null, req: UpdateFlowCheckReq): Promise<boolean> {
    busy = c?.id ?? 'new';
    try {
      await threadFlows.saveCheck(snap.run.id, c?.id ?? null, req);
      return true;
    } catch (e) {
      toastError(c ? 'Couldn’t update the check' : 'Couldn’t add the check', e);
      return false;
    } finally {
      busy = null;
    }
  }

  /** A Moonshot target: its decision is continue, keep what was won, or drop it. */
  const moonshot = (c: ThreadFlowCheck): boolean => snap.run.config.explore_on_miss && c.kind === 'metric';

  /** The row's ⋯: what its main button doesn't do. */
  function more(e: MouseEvent, c: ThreadFlowCheck): void {
    const items: MenuItem[] = [];
    if (c.status === 'needs_decision' && moonshot(c)) {
      items.push({ label: 'Keep what was won', icon: 'check', title: 'Stop here with the wins measured so far', action: () => void save(c, { decision: 'skip' }) });
      items.push({ label: 'Drop the target', icon: 'x', title: 'The target no longer applies', action: () => void save(c, { decision: 'not_relevant' }) });
    } else if (c.status === 'needs_decision') {
      items.push({ label: 'Skip', icon: 'stepOver', title: 'Accept it as unmet; the summary lists it as an open risk', action: () => void save(c, { decision: 'skip' }) });
      items.push({ label: 'Not relevant', icon: 'x', title: 'Out of scope for this change', action: () => void save(c, { decision: 'not_relevant' }) });
    } else if (needsYou(c)) {
      items.push({ label: 'Fails…', icon: 'x', title: 'Say what is wrong; agents fix it', action: () => (noting = { id: c.id, text: '' }) });
      items.push({ label: 'Skip', icon: 'stepOver', action: () => void save(c, { decision: 'skip' }) });
      items.push({ label: 'Not relevant', icon: 'x', action: () => void save(c, { decision: 'not_relevant' }) });
    } else if (c.status !== 'not_relevant' && c.status !== 'skipped') {
      items.push({ label: 'Mark not relevant', icon: 'x', action: () => void save(c, { status: 'not_relevant' }) });
    }
    if (c.status !== 'pending' && c.status !== 'needs_decision') items.push({ label: 'Reopen', icon: 'undo', title: 'Check it again', action: () => void save(c, { status: 'pending' }) });
    items.push({ separator: true }, { label: 'Edit…', icon: 'edit', action: () => edit(c) });
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { align: 'end' });
  }

  /** The row's right-hand line, after its stage: the latest measurement or evidence. */
  function line(c: ThreadFlowCheck): string {
    const ev = c.evidence.at(-1);
    if (c.kind === 'metric' && ev?.value != null) return `${ev.value}${c.metric?.unit ?? ''}${c.attempts > 1 ? ` after ${plural(c.attempts, 'round')}` : ''}`;
    // A task's own check while it is still open: early evidence, not a pass.
    if (ev?.summary && ev.round === 0 && c.status === 'pending') return `Task check: ${ev.summary}`;
    return ev?.summary ?? '';
  }

  /** An evidence image's `src`, fetched with the session's auth; revoked when the thumbnail goes. */
  function blobSrc(img: HTMLImageElement, path: string): { destroy(): void } {
    let url: string | null = null;
    let gone = false;
    authedBlobUrl(path).then((u) => {
      if (gone) URL.revokeObjectURL(u);
      else img.src = url = u;
    }).catch(() => (img.alt = `${img.alt} (couldn’t load)`));
    return { destroy: () => { gone = true; if (url) URL.revokeObjectURL(url); } };
  }
  let file = $state<{ path: string; name: string } | null>(null);

  // ── Add / Edit (one small form) ──
  interface Draft { title: string; detail: string; kind: FlowCheckKind; priority: FlowCheckPriority; command: string; how: string; expect: string; metricName: string; target: string; unit: string; direction: 'lower' | 'higher' }
  let form = $state<{ check: ThreadFlowCheck | null; d: Draft } | null>(null);
  const blank = (): Draft => ({ title: '', detail: '', kind: 'command', priority: 'medium', command: '', how: '', expect: '', metricName: '', target: '', unit: '', direction: 'lower' });
  function edit(c: ThreadFlowCheck): void {
    form = { check: c, d: { title: c.title, detail: c.detail, kind: c.kind, priority: c.priority, command: c.command ?? '', how: c.how, expect: c.expect, metricName: c.metric?.name ?? '', target: c.metric ? String(c.metric.target) : '', unit: c.metric?.unit ?? '', direction: c.metric?.direction ?? 'lower' } };
  }
  const usesCommand = (k: FlowCheckKind): boolean => k === 'command' || k === 'api' || k === 'metric';
  const formProblem = $derived.by(() => {
    if (!form) return null;
    const d = form.d;
    if (!d.title.trim()) return 'Say what must be true.';
    if (d.kind === 'metric' && (!d.metricName.trim() || !Number.isFinite(Number(d.target)) || !d.target.trim())) return 'A metric needs a name and a numeric target.';
    return null;
  });
  /** The request: every field for a new check; only what changed for an edit (an unchanged field never resets it to pending). */
  function request(c: ThreadFlowCheck | null, d: Draft): UpdateFlowCheckReq {
    const metric = d.kind === 'metric'
      ? { name: d.metricName.trim(), target: Number(d.target), unit: d.unit.trim(), direction: d.direction, baseline: c?.metric?.baseline ?? null, best: c?.metric?.best ?? null }
      : null;
    const full: UpdateFlowCheckReq = { title: d.title.trim(), detail: d.detail.trim(), kind: d.kind, priority: d.priority, command: usesCommand(d.kind) ? d.command.trim() || null : null, how: d.how.trim(), expect: d.expect.trim(), metric };
    if (!c) return full;
    const before: Record<string, unknown> = { title: c.title, detail: c.detail, kind: c.kind, priority: c.priority, command: c.command, how: c.how, expect: c.expect, metric: c.metric };
    return Object.fromEntries(Object.entries(full).filter(([k, v]) => JSON.stringify(v) !== JSON.stringify(before[k] ?? null)));
  }
  async function submit(): Promise<void> {
    if (!form || formProblem) return;
    const req = request(form.check, form.d);
    if (!Object.keys(req).length || (await save(form.check, req))) form = null;
  }
  const uid = $props.id();
</script>

<div class="fcl" data-testid="flow-checklist">
  <header class="fcl-head">
    {#if snap.run.goal}<p class="fcl-goal" dir="auto"><span class="fcl-label">Goal</span>{snap.run.goal}</p>{/if}
    <div class="fcl-bar">
      <span class="fcl-counts num" data-testid="flow-checklist-counts">
        {#if counts.total}{[`${counts.passed} of ${counts.total} passed`, counts.failing && `${counts.failing} failing`].filter(Boolean).join(' · ')}{/if}
        {#if counts.needsYou}· <strong class="fcl-you">{plural(counts.needsYou, 'needs', 'need')} you</strong>{/if}
      </span>
      {#if counts.total > 1}
        <select class="input fcl-filter" aria-label="Show checks" bind:value={filter} data-testid="flow-check-filter">
          <option value="">All ({counts.total})</option>
          {#each FILTERS as [f, label] (f)}{#if filterCount(f) || filter === f}<option value={f}>{label} ({filterCount(f)})</option>{/if}{/each}
        </select>
      {/if}
      {#if open && counts.total}
        <button type="button" class="btn small" data-testid="flow-check-add" onclick={() => (form = { check: null, d: blank() })}><Icon name="plus" size={12} /> Add check</button>
      {/if}
    </div>
    {#if counts.total}<p class="fcl-mix num" data-testid="flow-checklist-mix">{checkMix(checks)}</p>{/if}
  </header>

  {#if counts.total === 0}
    <EmptyState
      icon="listCheck"
      title="No checklist yet"
      body="The plan has not produced a checklist yet. Each check is verified with evidence before the flow moves on."
      actionLabel={open ? 'Add check' : undefined}
      actionIcon="plus"
      actionKind="secondary"
      onaction={open ? () => (form = { check: null, d: blank() }) : undefined}
    />
  {:else if shown.length === 0}
    <p class="fcl-dim">No checks match. <button type="button" class="btn small ghost" onclick={() => (filter = '')}>Show all</button></p>
  {:else if byTask.length}
    {#each byTask as g (g.name)}
      <details class="fcl-group fcl-task-group" open={isGroupOpen(g)} ontoggle={(e) => setGroupOpen(g.name, e.currentTarget.open)} data-status={taskGroupStatus(g)} data-testid="flow-check-group">
        <summary class="fcl-h"><span dir="auto">{g.name}</span> <span class="num" data-testid="flow-check-group-mix">{lifecycleMix(g.checks, lc)}</span></summary>
        <ul class="fcl-list">{#each g.checks as c (c.id)}{@render row(c)}{/each}</ul>
      </details>
    {/each}
  {:else}
    {#each SECTIONS as [key, label] (key)}
      {#if groups[key].length}
        <section class="fcl-group" aria-labelledby="{uid}-{key}">
          <h4 class="fcl-h" id="{uid}-{key}">{label} <span class="num">{groups[key].length}</span></h4>
          <ul class="fcl-list">{#each groups[key] as c (c.id)}{@render row(c)}{/each}</ul>
        </section>
      {/if}
    {/each}
    {#if groups.closed.length}
      <details class="fcl-group fcl-closed">
        <summary class="fcl-h">Skipped or not relevant <span class="num">{groups.closed.length}</span></summary>
        <ul class="fcl-list">{#each groups.closed as c (c.id)}{@render row(c)}{/each}</ul>
      </details>
    {/if}
  {/if}
</div>

{#snippet row(c: ThreadFlowCheck)}
  {@const isOpen = expanded.has(c.id)}
  {@const stuck = c.status === 'needs_decision'}
  {@const human = needsYou(c) && !stuck}
  {@const life = checkLifecycle(c, lc)}
  <li class="fcl-row" data-testid="flow-check-{c.id}" data-status={c.status} data-stage={life.stage}>
    <div class="fcl-top">
      <button type="button" class="fcl-toggle" aria-expanded={isOpen} aria-controls="{uid}-c-{c.id}" onclick={() => toggle(c.id)}>
        <Icon name={isOpen ? 'chevronDown' : 'chevronRight'} size={12} />
        <FlowBadge meta={priorityMeta(c.priority)} />
        <span class="fcl-title" dir="auto">{c.title}</span>
        <span class="fcl-kind"><span class="fcl-kind-name">{KINDS[c.kind] ?? c.kind}</span><span class="fcl-rung" title="Verification ladder rung">{METHOD[c.method]?.label ?? c.method}</span></span>
        <span class="fcl-line ellipsis" title={[life.label, line(c)].filter(Boolean).join(' — ')} data-testid="flow-check-line-{c.id}"><FlowCheckStage {life} testid="flow-check-stage-{c.id}" />{#if line(c)} {line(c)}{/if}</span>
      </button>
      {#if open && stuck}
        <button type="button" class="btn small primary" disabled={busy !== null} data-testid="flow-check-fix-{c.id}" title={moonshot(c) ? 'The planner gets another set of explore rounds' : 'Agents get another set of rounds'} onclick={() => void save(c, { decision: 'fix' })}>{moonshot(c) ? 'Continue' : 'Fix it'}</button>
      {:else if open && human}
        <button type="button" class="btn small primary" disabled={busy !== null} data-testid="flow-check-pass-{c.id}" onclick={() => void save(c, { decision: 'passed' })}>Passed</button>
      {/if}
      {#if open}
        <button type="button" class="icon-btn" disabled={busy !== null} aria-haspopup="menu" aria-label="More for {c.title}" title="More" data-testid="flow-check-more-{c.id}" onclick={(e) => more(e, c)}><Icon name="more" size={13} /></button>
      {/if}
    </div>
    {#if stuck && c.triage}
      <p class="fcl-triage" dir="auto"><span>Why:</span> {c.triage.why}</p>
      <p class="fcl-triage" dir="auto"><span>To fix:</span> {c.triage.to_fix} · effort {c.triage.effort}{c.triage.risk ? ` · risk ${c.triage.risk}` : ''}</p>
    {:else if stuck && c.preexisting}
      <p class="fcl-triage">It already failed before the flow changed anything.</p>
    {:else if human && c.how}
      <p class="fcl-triage" dir="auto"><span>How:</span> {c.how}</p>
    {/if}
    {#if c.status === 'failed' && c.rounds_allowed && c.attempts}<p class="fcl-triage">Round {Math.min(c.attempts, c.rounds_allowed)} of {c.rounds_allowed}</p>{/if}
    {#if noting?.id === c.id}
      <form class="fcl-note" onsubmit={async (e) => { e.preventDefault(); if (noting?.text.trim() && (await save(c, { decision: 'fails', note: noting.text.trim() }))) noting = null; }}>
        <textarea class="input" rows="2" dir="auto" placeholder="What is wrong? Agents get this as the evidence." aria-label="Why {c.title} fails" bind:value={noting.text} data-testid="flow-check-note-{c.id}"></textarea>
        <button type="submit" class="btn small primary" disabled={busy !== null || !noting.text.trim()}>Send to fix</button>
        <button type="button" class="btn small ghost" onclick={() => (noting = null)}>Cancel</button>
      </form>
    {/if}
    {#if isOpen}
      <div class="fcl-body" id="{uid}-c-{c.id}">
        {#if c.detail}<p dir="auto">{c.detail}</p>{/if}
        {#if c.command}<p><span class="fcl-k">Command</span> <code>{c.command}</code></p>{/if}
        {#if c.how && !human}<p dir="auto"><span class="fcl-k">How</span> {c.how}</p>{/if}
        {#if c.expect}<p dir="auto"><span class="fcl-k">Expect</span> {c.expect}</p>{/if}
        {#if c.metric}
          {@const m = c.metric}
          <p class="num"><span class="fcl-k">{m.name}</span> baseline {m.baseline ?? '—'}{m.unit} · best {m.best ?? '—'}{m.unit} · target {m.direction === 'lower' ? '≤' : '≥'} {m.target}{m.unit}</p>
        {/if}
        {#if c.preexisting && !stuck}<p>It already failed before the flow changed anything.</p>{/if}
        {#if c.triage && !stuck}<p dir="auto"><span class="fcl-k">Triage</span> {c.triage.why} To fix: {c.triage.to_fix} (effort {c.triage.effort}{c.triage.risk ? `, risk ${c.triage.risk}` : ''})</p>{/if}
        {#if c.decision}<p dir="auto"><span class="fcl-k">Decision</span> {c.decision.decision.replace(/_/g, ' ')}{c.decision.note ? ` — ${c.decision.note}` : ''}</p>{/if}
        {#if c.requests?.length}
          <p><span class="fcl-k">Requests</span> <span class="mono">{c.requests.map((r) => `${(r.method ?? 'GET').toUpperCase()} ${r.url}`).join(' · ')}</span></p>
        {/if}
        {#if c.task_ids.length}
          <p><span class="fcl-k">Tasks</span> {c.task_ids.map((id) => taskTitle.get(id) ?? id).join(' · ')}</p>
        {/if}
        <p class="fcl-dim">Source: {checkSource(c.source)}</p>
        {#if c.evidence.length === 0}
          <p class="fcl-dim">No evidence yet.</p>
        {:else}
          <ol class="fcl-evidence" aria-label="Evidence">
            {#each [...c.evidence].reverse() as ev, i (i)}
              <li class="fcl-ev" class:pass={ev.passed}>
                <p class="fcl-ev-head"><Icon name={ev.passed ? 'check' : 'x'} size={12} /> {evidenceRound(c, ev.round)} · {ev.summary || (ev.passed ? 'Passed' : 'Failed')}{#if ev.session_id}<FlowThreadLink sessionId={ev.session_id} label="Verifier’s thread" />{/if}</p>
                {#if ev.command}<p><code>{ev.command}</code>{ev.exit_code != null ? ` · exit ${ev.exit_code}` : ''}</p>{/if}
                {#if ev.kind === 'command'}<p class="fcl-dim" data-testid="flow-evidence-runner">{ev.run_by === 'otto' ? `Run by Otto · ${Math.max(1, Math.round(ev.duration_secs ?? 0))}s${ev.lock_wait_secs ? ` · waited ${Math.round(ev.lock_wait_secs)}s for the lock` : ''}${ev.timed_out ? ' · timed out' : ''}` : 'Run by the agent'}</p>{/if}
                {#if ev.blocked}<p class="fcl-dim" data-testid="flow-evidence-blocked">Blocked: needs {ev.blocked}</p>{/if}
                {#if ev.value != null}<p class="num">Measured {ev.value}{c.metric?.unit ?? ''}{c.metric ? ` · target ${c.metric.target}${c.metric.unit}` : ''}</p>{/if}
                {#if ev.output_tail}<pre class="fcl-pre">{ev.output_tail}</pre>{/if}
                {#if ev.api}
                  {@const api = apiEvidence(ev)!}
                  <ol class="fcl-steps" aria-label="API client run" data-testid="flow-api-steps">
                    {#each api.steps as s, n (n)}
                      <li class="fcl-step" class:pass={s.ok}>
                        <p class="mono"><b>{s.method}</b> {s.url} · <span class="num">{s.status} · {s.time}</span></p>
                        {#each s.checks as a, k (k)}<p class="fcl-assert" class:pass={a.passed}><Icon name={a.passed ? 'check' : 'x'} size={12} /> {a.desc}</p>{/each}
                        {#if s.error}<p class="fcl-assert" dir="auto">{s.error}</p>{/if}
                        {#if s.excerpt}<pre class="fcl-pre">{s.excerpt}</pre>{/if}
                      </li>
                    {/each}
                  </ol>
                  <a class="btn small ghost fcl-open" href={api.href} data-testid="flow-api-open"><Icon name="external" size={12} />Open in API client</a>
                {/if}
                {#if ev.files.length}
                  <div class="fcl-files">
                    {#each ev.files as f (f)}
                      {@const path = evidencePath(c, ev.round, f)}
                      {@const view = evidenceView(f)}
                      {@const label = f.slice(f.lastIndexOf('/') + 1)}
                      {#if view === 'image'}
                        <button type="button" class="fcl-thumb" title="Open {label}" onclick={(e) => { const img = e.currentTarget.querySelector('img'); if (img?.src) lightbox = { src: img.src, alt: label }; }}>
                          <img alt={label} use:blobSrc={path} />
                        </button>
                      {:else if view === 'html'}
                        {#await authedText(path)}
                          <div class="fcl-page"><Skeleton rows={1} height={240} label={label} /></div>
                        {:then text}
                          <div class="fcl-page" data-testid="flow-evidence-html">
                            <div class="fcl-page-frame"><HtmlFrame {path} content={text} name={label} controls={false} /></div>
                            <button type="button" class="btn small ghost" onclick={() => (page = { path, name: label, text })}><Icon name="maximize" size={12} />Open large</button>
                          </div>
                        {:catch}
                          <p class="fcl-dim">Couldn’t load {label}.</p>
                        {/await}
                      {:else}
                        <button type="button" class="btn small ghost" onclick={() => file = { path, name: label }}><Icon name="file" size={12} />{label}</button>
                      {/if}
                    {/each}
                  </div>
                {/if}
              </li>
            {/each}
          </ol>
        {/if}
      </div>
    {/if}
  </li>
{/snippet}

{#if lightbox}<Lightbox src={lightbox.src} alt={lightbox.alt} onclose={() => (lightbox = null)} />{/if}
{#if file}<FlowEvidenceFile {...file} onclose={() => file = null} />{/if}
{#if page}
  <Modal title={page.name} width={1100} onclose={() => (page = null)}>
    <div class="fcl-page-large"><HtmlFrame path={page.path} content={page.text} name={page.name} controls={false} /></div>
  </Modal>
{/if}

{#if form}
  {@const f = form}
  <Modal title={f.check ? 'Edit check' : 'Add check'} width={520} dismissable={busy === null} onclose={() => (form = null)}>
    <form class="fcl-form" id="{uid}-form" onsubmit={(e) => { e.preventDefault(); void submit(); }}>
      <label class="fcl-field"><span>What must be true</span><input class="input" dir="auto" maxlength="200" bind:value={f.d.title} data-testid="flow-check-form-title" /></label>
      <div class="fcl-grid">
        <label class="fcl-field"><span>Kind</span>
          <select class="input" bind:value={f.d.kind}>{#each Object.entries(KINDS) as [k, l] (k)}<option value={k}>{l}</option>{/each}</select>
        </label>
        <label class="fcl-field"><span>Priority</span>
          <select class="input" bind:value={f.d.priority}><option value="high">High</option><option value="medium">Medium</option><option value="low">Low</option></select>
        </label>
      </div>
      {#if usesCommand(f.d.kind)}
        <label class="fcl-field"><span>Command (its exit code is the verdict)</span><input class="input mono" dir="ltr" bind:value={f.d.command} /></label>
      {/if}
      {#if f.d.kind === 'metric'}
        <div class="fcl-grid">
          <label class="fcl-field"><span>Metric name</span><input class="input mono" dir="ltr" placeholder="p95_ms" bind:value={f.d.metricName} /></label>
          <label class="fcl-field"><span>Target</span><input class="input" dir="ltr" inputmode="decimal" bind:value={f.d.target} /></label>
          <label class="fcl-field"><span>Unit</span><input class="input" dir="ltr" placeholder="ms" bind:value={f.d.unit} /></label>
          <label class="fcl-field"><span>Better is</span>
            <select class="input" bind:value={f.d.direction}><option value="lower">Lower</option><option value="higher">Higher</option></select>
          </label>
        </div>
      {/if}
      <label class="fcl-field"><span>How to judge it</span><textarea class="input" rows="2" dir="auto" bind:value={f.d.how}></textarea></label>
      <label class="fcl-field"><span>Expected result</span><input class="input" dir="auto" bind:value={f.d.expect} /></label>
      <label class="fcl-field"><span>Detail</span><textarea class="input" rows="2" dir="auto" bind:value={f.d.detail}></textarea></label>
      {#if f.check && f.check.status !== 'pending'}<p class="fcl-dim">Changing what it verifies sets it back to pending.</p>{/if}
    </form>
    {#snippet footer()}
      {#if formProblem}<span class="fcl-dim">{formProblem}</span>{/if}
      <button type="button" class="btn ghost" onclick={() => (form = null)}>Cancel</button>
      <button type="submit" form="{uid}-form" class="btn primary" disabled={busy !== null || !!formProblem} data-testid="flow-check-form-save">{f.check ? 'Save' : 'Add check'}</button>
    {/snippet}
  </Modal>
{/if}

<style>
  .fcl {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .fcl-head {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .fcl-goal {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text);
    overflow-wrap: anywhere;
  }
  .fcl-label,
  .fcl-k {
    margin-inline-end: 6px;
    font-weight: 600;
    color: var(--text-dim);
  }
  .fcl-bar {
    display: flex;
    align-items: center;
    gap: 8px;
    min-block-size: 28px;
  }
  .fcl-counts {
    flex: 1;
    min-inline-size: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fcl-filter {
    inline-size: auto;
    max-inline-size: 170px;
    min-block-size: 28px;
    padding-block: 2px;
    font-size: var(--fs-xs);
  }
  .fcl-mix {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fcl-task-group[data-status='passed'] > summary {
    color: var(--success);
  }
  .fcl-task-group[data-status='failed'] > summary {
    color: var(--danger);
  }
  .fcl-task-group > summary .num {
    margin-inline-start: 6px;
    font-weight: 400;
    text-transform: none;
    letter-spacing: 0;
  }
  .fcl-task-group[open] > summary {
    margin-block-end: 4px;
  }
  .fcl-rung {
    margin-inline-start: 6px;
    padding: 0 6px;
    border-radius: 999px;
    background: var(--surface-2);
    color: var(--text-dim);
    white-space: nowrap;
  }
  .fcl-you {
    color: var(--warning);
  }
  .fcl-group {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .fcl-h {
    margin: 0;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }
  summary.fcl-h {
    cursor: pointer;
  }
  .fcl-closed[open] > summary {
    margin-block-end: 4px;
  }
  .fcl-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .fcl-row {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding-block: 2px 4px;
    padding-inline: 2px 6px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .fcl-row[data-status='needs_decision'] {
    border-color: var(--warning);
  }
  .fcl-row[data-status='failed'] {
    border-color: var(--danger);
  }
  .fcl-top {
    display: flex;
    align-items: center;
    gap: 4px;
    min-inline-size: 0;
  }
  .fcl-toggle {
    flex: 1;
    min-inline-size: 0;
    display: grid;
    grid-template-columns: auto auto minmax(0, 1fr) auto;
    align-items: center;
    gap: 2px 6px;
    padding: 4px;
    border: 0;
    border-radius: var(--radius-s);
    background: none;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-s);
    text-align: start;
    cursor: pointer;
  }
  .fcl-toggle:hover {
    background: var(--hover);
  }
  .fcl-toggle :global(svg) {
    flex: none;
    color: var(--text-dim);
  }
  .fcl-title {
    min-inline-size: 0;
    overflow-wrap: anywhere;
  }
  .fcl-kind {
    flex: none;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fcl-line {
    grid-column: 3 / -1;
    min-inline-size: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fcl-row[data-status='failed'] .fcl-line {
    color: var(--danger);
  }
  .fcl-row[data-status='passed'] .fcl-line {
    color: var(--success);
  }
  .fcl-triage {
    margin: 0;
    padding-inline-start: 24px;
    font-size: var(--fs-xs);
    color: var(--text);
    overflow-wrap: anywhere;
  }
  .fcl-triage span {
    color: var(--text-dim);
  }
  .fcl-note {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-end;
    gap: 6px;
    padding-block: 4px 2px;
    padding-inline: 24px 0;
  }
  .fcl-note textarea {
    flex: 1 1 200px;
    resize: vertical;
  }
  .fcl-body {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding-block: 2px 4px;
    padding-inline: 24px 0;
    font-size: var(--fs-xs);
    color: var(--text);
  }
  .fcl-body p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .fcl-body code,
  .mono {
    font-family: var(--font-mono);
  }
  .fcl-dim {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fcl-evidence {
    list-style: none;
    margin: 4px 0 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .fcl-ev {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding-inline-start: 8px;
    border-inline-start: 2px solid var(--danger);
  }
  .fcl-ev.pass {
    border-inline-start-color: var(--success);
  }
  .fcl-steps {
    list-style: none;
    margin: 2px 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .fcl-step {
    padding: 4px 6px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    min-width: 0;
  }
  .fcl-assert {
    display: flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
    color: var(--danger);
  }
  .fcl-assert.pass {
    color: var(--success);
  }
  .fcl-open {
    align-self: flex-start;
  }
  .fcl-step .num {
    white-space: nowrap;
  }
  .fcl-ev-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 6px;
  }
  .fcl-pre {
    margin: 0;
    max-block-size: 180px;
    overflow: auto;
    padding: 4px 6px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .fcl-files {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .fcl-thumb {
    padding: 0;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    cursor: zoom-in;
  }
  /* src arrives from the authed fetch (blobSrc); nothing shows until then */
  .fcl-thumb img:not([src]) {
    visibility: hidden;
  }
  .fcl-thumb img {
    display: block;
    inline-size: 120px;
    block-size: 80px;
    object-fit: cover;
    border-radius: var(--radius-s);
  }
  .fcl-page {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 4px;
    inline-size: min(100%, 480px);
  }
  .fcl-page-frame {
    inline-size: 100%;
    block-size: 240px;
    overflow: hidden;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
  }
  .fcl-page-large {
    block-size: min(70vh, 800px);
  }
  .fcl-form {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .fcl-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(110px, 1fr));
    gap: 8px;
  }
  .fcl-field {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-inline-size: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  @container flow-monitor (max-width: 420px) {
    .fcl-kind-name {
      display: none;
    }
  }
  /* Wide: the sketch's one line — priority, title, kind, latest result. */
  @container flow-monitor (min-width: 720px) {
    .fcl-toggle {
      grid-template-columns: auto auto minmax(0, 1fr) auto minmax(0, 220px);
    }
    .fcl-line {
      grid-column: auto;
      text-align: end;
    }
  }
  @media (pointer: coarse) {
    .fcl-toggle,
    .fcl-top :global(.icon-btn) {
      min-block-size: var(--hit-min);
    }
  }
  @media (max-width: 1024px) {
    .fcl-form :global(.input),
    .fcl-note textarea {
      font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */
    }
  }
</style>
