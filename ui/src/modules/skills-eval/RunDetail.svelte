<script lang="ts">
  import { getDateTimeFormat } from '../../lib/intlCache';
  const RD_TIME_FMT = getDateTimeFormat(undefined, { hour: 'numeric', minute: '2-digit', second: '2-digit' });
  const fmtPollTime = (ms: number): string => { if (!Number.isFinite(ms)) return ''; const d = new Date(ms); return Number.isNaN(d.getTime()) ? '' : RD_TIME_FMT.format(d); };
  import { announce } from '../../lib/announce.svelte';
  import { plural } from '../../lib/plural';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  // One evaluation run: header summary + per-iteration report. Each iteration
  // shows the implementation (+ diff), every validation's issues & suggested
  // fixes, the score, before/after regression vs the previous round, and the
  // improver's skill diff. Header actions: cancel, delete, promote the winning
  // skill. Polls while running.
  import { untrack } from 'svelte';
  import { skillsEvalApi } from '../../lib/api/skillsEval';
  import { events, skillEvalBus } from '../../lib/events.svelte';
  import type { EvalIteration, ImplDiffResp, PromoteGate, PromoteSkillReq, SkillEval } from '../../lib/api/types';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import LazyTerminal from '../../lib/components/LazyTerminal.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { toastError } from '../../lib/toastError';
  import StatusBadge from '../../lib/components/StatusBadge.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import { severityLabel } from '../../lib/labels';
  import { sentenceCase } from '../../lib/status';
  import Modal from '../../lib/components/Modal.svelte';
  import DiffView from '../../lib/components/DiffView.svelte';
  import PromoteDiffPreview from './PromoteDiffPreview.svelte';
  import Scorecard from './Scorecard.svelte';
  import { copyTextOrThrow, copyWithToast } from '../../lib/clipboard';
  import { latestOnly } from '../../lib/latest';
  import { pollWhileVisible } from '../../lib/poll';
  import { appLive } from '../../lib/live';
  import {
    computeRegression,
    evalStatus,
    findingCount,
    runSignature,
    scoreTone,
    skillContent,
    triggerSkillDownload,
    unifiedDiffLineClass,
    valKey,
  } from './runDetailHelpers';

  const DIFF_LINE_PAGE = 400;

  interface Props {
    evalId: string;
    /** Bubble the freshest run up so the parent list reflects live status. */
    onupdate?: (e: SkillEval) => void;
    /** Called after the run is deleted so the parent can drop it from the list. */
    ondeleted?: (evalId: string) => void;
  }
  let { evalId, onupdate, ondeleted }: Props = $props();

  let run = $state.raw<SkillEval | null>(null);
  let loading = $state(true);
  // First-load failure: shown inline with Retry (a toast over a blank pane
  // left nothing to act on).
  let loadError: string | null = $state(null);
  /** Compact structural signature of the last run applied (avoids full JSON.stringify). */
  let lastSig = '';
  // A read started before a rating write must not replace its newer result.
  let scoreRevision = 0;
  let lastAppliedSeq = 0;
  let nextSnapshotSeq = 0;
  let pollStaleError: string | null = $state(null);
  let lastPollOkAt: number | null = $state(null);
  let pollInFlight: Promise<boolean> | null = null;
  let pollQueued = false;

  // Expansion / busy state (keyed by stable ids).
  let openTerminals = $state<Set<string>>(new Set());
  let openFindings = $state<Set<string>>(new Set());
  let openDiffs = $state<Set<string>>(new Set());
  let openImplDiffs = $state<Set<string>>(new Set());
  let implDiffs = $state.raw<Record<string, ImplDiffResp>>({});
  let implDiffLoading = $state<Set<string>>(new Set());
  let implDiffErrors = $state<Record<string, string>>({});
  let implDiffLineLimits = $state<Record<string, number>>({});
  let retrying = $state<Set<string>>(new Set());
  let cancelling = $state(false);
  let deleting = $state(false);

  // Promote is a root-only server route (`promote_skill`).
  const canPromote = $derived(auth.isRoot);

  // Promote modal.
  let promoteOpen = $state(false);
  let promoteIterId = $state('');
  let promoteSource = $state<'tested' | 'improved'>('tested');
  let promoteName = $state('');
  let promoting = $state(false);

  // One generation for load + poll: opening run B while A's request is in
  // flight used to render A, push A into the parent list via `onupdate`, and
  // — since the in-flight poll re-armed its timer after the cleanup ran — keep
  // polling after unmount, for hours on a long eval.
  const seq = latestOnly();
  let disposed = false;
  $effect(() => {
    const id = evalId;
    void load(id);
    return () => {
      seq.cancel();
    };
  });
  $effect(() => () => {
    disposed = true;
  });

  const pollKey = $derived.by(() => (run && isActive(run) ? run.id : null));
  const pollIntervalMs = $derived(events.state === 'connected' ? 10_000 : 2500);
  $effect(() => {
    const id = pollKey;
    const ms = pollIntervalMs;
    if (!id) return;
    const p = pollWhileVisible(() => poll(id), { ms, immediate: false });
    return () => p.stop();
  });

  // Live refresh: a `skill_eval_updated` WS event for this run routes through
  // the same coalescing poller as the timer so snapshots never race out of order.
  // A finished run too: it can be rated or have a validation retried elsewhere.
  let lastEvalTick = 0;
  $effect(() => {
    const t = skillEvalBus.tick;
    if (t === lastEvalTick) return;
    lastEvalTick = t;
    untrack(() => {
      if (skillEvalBus.runId === evalId && skillEvalBus.status !== 'deleted') void poll(evalId);
    });
  });

  $effect(() => appLive.onResync(() => void poll(evalId))); // events were lost

  function applySnapshot(r: SkillEval, snapshotSeq: number): void {
    if (snapshotSeq < lastAppliedSeq) return;
    lastAppliedSeq = snapshotSeq;
    const sig = runSignature(r);
    if (sig !== lastSig || !run) {
      lastSig = sig;
      run = r;
      onupdate?.(r);
    }
  }

  async function load(id: string): Promise<void> {
    loading = true;
    loadError = null;
    pollStaleError = null;
    implDiffErrors = {};
    const t = seq.begin();
    const snapSeq = ++nextSnapshotSeq;
    try {
      const r = await skillsEvalApi.get(id);
      if (!t.current || disposed) return;
      applySnapshot(r, snapSeq);
      lastPollOkAt = Date.now();
    } catch (e) {
      if (!t.current || disposed) return;
      const msg = loadErrorText(e);
      if (run) toasts.error('Couldn’t refresh the evaluation', msg);
      else loadError = msg;
    } finally {
      if (t.current) loading = false;
    }
  }

  function isActive(r: SkillEval): boolean {
    // Abandoned iterations retain their last phase. A validation retry
    // changes the parent run back to running in the same transaction.
    return r.status === 'running';
  }

  function canRetry(it: EvalIteration): boolean {
    return !!it.worktree_path && (run?.status === 'done' || run?.status === 'error') && !retrying.size;
  }

  async function poll(id = evalId): Promise<boolean> {
    if (pollInFlight) {
      pollQueued = true;
      return pollInFlight;
    }
    const task = (async (): Promise<boolean> => {
      const gen = seq.gen;
      const revision = scoreRevision;
      const snapSeq = ++nextSnapshotSeq;
      const stale = () => seq.gen !== gen || disposed || id !== evalId || revision !== scoreRevision;
      try {
        const r = await skillsEvalApi.get(id);
        if (stale()) return true;
        pollStaleError = null;
        lastPollOkAt = Date.now();
        applySnapshot(r, snapSeq);
        return true;
      } catch (e) {
        if (!stale()) pollStaleError = loadErrorText(e);
        return false;
      } finally {
        pollInFlight = null;
        if (pollQueued && !disposed && id === evalId) {
          pollQueued = false;
          void poll(id);
        } else {
          pollQueued = false;
        }
      }
    })();
    pollInFlight = task;
    return task;
  }

  function toggle(set: Set<string>, key: string): Set<string> {
    const next = new Set(set);
    if (next.has(key)) next.delete(key);
    else next.add(key);
    return next;
  }

  function regression(idx: number) {
    return computeRegression(run, idx);
  }

  // --- header actions -------------------------------------------------------
  async function cancelRun(): Promise<void> {
    if (!run || cancelling || disposed) return;
    const targetId = run.id;
    // Stopping loses the in-flight iteration's work; say so first.
    if (!(await confirmer.ask(`Stop the evaluation of ${run.source_skill}? The iteration in progress is abandoned; finished iterations and their scores are kept.`, { title: 'Stop evaluation', confirmLabel: 'Stop run', danger: true }))) return;
    if (disposed || cancelling || run?.id !== targetId) return;
    cancelling = true;
    try {
      const r = await skillsEvalApi.cancel(targetId);
      if (disposed || run?.id !== targetId) return;
      applySnapshot(r, ++nextSnapshotSeq);
      toasts.info(r.status === 'cancelled' ? 'Evaluation stopped' : 'Evaluation already finished');
    } catch (e) { if (!disposed) toastError('Couldn’t stop the evaluation', e); } finally { cancelling = false; }
  }

  async function deleteRun(): Promise<void> {
    if (!run || deleting || disposed) return;
    const targetId = run.id;
    if (!(await confirmer.ask(`Delete the evaluation of ${run.source_skill}? Its report, scores and iteration worktrees are removed. Skills you promoted to the library are kept.`, { title: 'Delete evaluation', confirmLabel: 'Delete', danger: true }))) return;
    if (disposed || deleting || run?.id !== targetId) return;
    deleting = true;
    try {
      await skillsEvalApi.remove(targetId);
      if (disposed) return;
      toasts.info('Evaluation deleted');
      ondeleted?.(targetId);
    } catch (e) { if (!disposed) toastError('Couldn’t delete the evaluation', e); } finally { deleting = false; }
  }

  // --- per-validation retry -------------------------------------------------
  async function retry(it: EvalIteration, index: number): Promise<void> {
    if (!run || !canRetry(it)) return;
    const key = `${it.id}:${index}`;
    retrying = new Set(retrying).add(key);
    try {
      const r = await skillsEvalApi.retryValidation(run.id, it.id, index);
      if (disposed) return;
      applySnapshot(r, ++nextSnapshotSeq);
      toasts.info('Re-running validation…');
    } catch (e) {
      toastError('Couldn’t re-run the validation', e);
    } finally {
      const nextRetrying = new Set(retrying);
      nextRetrying.delete(key);
      retrying = nextRetrying;
    }
  }

  // --- implementation diff --------------------------------------------------
  async function loadImplDiff(itId: string): Promise<void> {
    if (!run || implDiffLoading.has(itId)) return;
    const runId = run.id;
    const { [itId]: _prevErr, ...restErr } = implDiffErrors;
    implDiffErrors = restErr;
    implDiffLoading = new Set(implDiffLoading).add(itId);
    try {
      const resp = await skillsEvalApi.implDiff(runId, itId);
      if (disposed || run?.id !== runId) return;
      implDiffs = { ...implDiffs, [itId]: resp };
      implDiffLineLimits = { ...implDiffLineLimits, [itId]: DIFF_LINE_PAGE };
    } catch (e) {
      if (disposed || run?.id !== runId) return;
      implDiffErrors = { ...implDiffErrors, [itId]: loadErrorText(e) };
    } finally {
      if (!disposed && run?.id === runId) {
        const nextLoading = new Set(implDiffLoading);
        nextLoading.delete(itId);
        implDiffLoading = nextLoading;
      }
    }
  }
  function toggleImplDiff(it: EvalIteration): void {
    const wasOpen = openImplDiffs.has(it.id);
    openImplDiffs = toggle(openImplDiffs, it.id);
    if (!wasOpen && !implDiffs[it.id] && !implDiffLoading.has(it.id)) {
      void loadImplDiff(it.id);
    }
  }
  async function copyImplDiff(itId: string): Promise<void> {
    const d = implDiffs[itId]?.diff;
    if (!d) return;
    await copyWithToast(d, 'code diff');
  }

  // --- export / promote -----------------------------------------------------
  async function copySkill(it: EvalIteration, source: 'tested' | 'improved'): Promise<void> {
    try {
      await copyTextOrThrow(skillContent(it, source));
      toasts.success('Skill copied to clipboard');
    } catch {
      toasts.error("Couldn’t copy the skill", 'The clipboard is unavailable. Use Download instead.');
    }
  }
  const downloadSkill = triggerSkillDownload;
  // Promote gate + force-override (root); gateSeq stops stale gate results crossing iterations.
  let promoteForce = $state(false);
  let promoteGate = $state<PromoteGate | null>(null);
  let gateLoading = $state(false);
  let gateError = $state(false);
  let gateSeq = 0;
  const promoteNameError = $derived(
    promoteName.trim() && !/^[A-Za-z0-9_-]+$/.test(promoteName.trim()) ? "Use letters, digits, '-' or '_' only." : '',
  );

  async function openPromote(it: EvalIteration, source: 'tested' | 'improved'): Promise<void> {
    const seq = ++gateSeq;
    promoteIterId = it.id; promoteSource = source; promoteName = run?.source_skill ?? it.skill_name;
    promoteForce = false; promoteGate = null; gateError = false; promoteOpen = true;
    if (!run) return;
    gateLoading = true;
    try {
      const gate = await skillsEvalApi.promoteGate(run.id, it.id);
      if (seq !== gateSeq || disposed || !promoteOpen) return;
      promoteGate = gate;
    } catch {
      if (seq !== gateSeq || disposed || !promoteOpen) return;
      promoteGate = null; gateError = true;
    } finally {
      if (seq === gateSeq && !disposed) gateLoading = false;
    }
  }
  function promoteWinner(): void {
    if (!run || run.best_iteration == null) return;
    const it = run.iterations.find((i) => i.iter === run!.best_iteration);
    if (it) void openPromote(it, 'tested');
  }
  async function doPromote(): Promise<void> {
    if (!run || promoting) return;
    const name = promoteName.trim();
    if (!name || promoteNameError) return;
    promoting = true;
    try {
      const body: PromoteSkillReq = {
        iteration_id: promoteIterId,
        source: promoteSource,
        name,
        force: promoteForce,
      };
      await skillsEvalApi.promote(run.id, body);
      toasts.success('Skill saved to library', name);
      promoteOpen = false;
      // Reflect promoted state.
      void load(run.id);
    } catch (e) {
      toastError('Couldn’t promote the skill', e);
    } finally {
      promoting = false;
    }
  }

  const promoteIter = $derived.by(() => {
    if (!run) return null;
    return run.iterations.find((it) => it.id === promoteIterId) ?? null;
  });

  // --- eval-lab: human rating + regression capture ------------------------
  let rating = $state<Set<string>>(new Set());
  let savingReg = $state<Set<string>>(new Set());

  async function rate(it: EvalIteration, n: number, note = ''): Promise<void> {
    if (!run || rating.has(it.id)) return;
    const id = run.id;
    const current = () => !disposed && id === evalId;
    scoreRevision++;
    rating = new Set(rating).add(it.id);
    try {
      await skillsEvalApi.rate(id, it.id, { rating: n, note });
      if (!current()) return;
      scoreRevision++;
      // Ratings on different iterations can finish out of order. A fresh read
      // after each completed write keeps the report newer than response snapshots.
      await load(id);
    } catch (e) {
      if (!current()) return;
      scoreRevision++;
      toastError('Couldn’t finish updating your rating', e);
      // The rating may be saved while score publication is pending. Refresh
      // that durable state instead of leaving a stale successful score visible.
      await load(id);
    } finally {
      const next = new Set(rating);
      next.delete(it.id);
      rating = next;
    }
  }

  async function saveRegression(it: EvalIteration): Promise<void> {
    if (!run || savingReg.has(it.id)) return;
    savingReg = new Set(savingReg).add(it.id);
    try {
      const g = await skillsEvalApi.regression(run.id, it.id, {});
      toasts.success('Saved as regression case', g.name);
    } catch (e) {
      toastError('Couldn’t save the regression case', e);
    } finally {
      const next = new Set(savingReg);
      next.delete(it.id);
      savingReg = next;
    }
  }
  function moreRunActions(e: MouseEvent): void {
    ctxMenu.show(e, [
      {
        label: 'Delete evaluation…',
        icon: 'trash',
        danger: true,
        disabled: deleting,
        action: () => void deleteRun(),
      },
    ]);
  }
  const runError = $derived(run?.error ?? '');
  $effect(() => { if (runError) announce(runError, { assertive: true }); });
</script>

{#if (loading || loadError) && !run}
  <LoadState what="this evaluation" {loading} error={loadError} empty={true} onretry={() => load(evalId)} />
{:else if run}
  <div class="rd">
    <header class="rd-head">
      <!-- One row: what this run is, its state, and its actions (the primary
           — promote — last before the ⋯ menu that holds destructive delete). -->
      <div class="rd-title-row">
        <Icon name="zap" size={16} />
        <h2 class="rd-title" title={run.source_skill}>{run.source_skill}</h2>
        <StatusBadge status={evalStatus(run.status)} />
        <span class="grow"></span>
        {#if isActive(run)}
          <!-- Red + "…" + confirm: stopping abandons an agent's in-flight
               iteration (patterns.md › Stop). -->
          <button class="btn small danger" disabled={cancelling} onclick={cancelRun}>
            <Icon name="stop" size={12} /> {cancelling ? 'Stopping…' : 'Stop run…'}
          </button>
        {/if}
        {#if run.best_iteration != null && canPromote}
          <button class="btn small primary" onclick={promoteWinner} title="Save the best-scoring iteration’s skill to the library">
            <Icon name="check" size={12} /> Promote winning skill…
          </button>
        {/if}
        <button class="icon-btn" disabled={deleting} onclick={moreRunActions} aria-label="More actions" title="More actions" aria-haspopup="menu">
          <Icon name="more" size={14} />
        </button>
      </div>

      <p class="rd-task">{run.task}</p>
      <div class="rd-meta">
        {#if run.best_score != null}
          <Badge tone={scoreTone(run.best_score)} title="Best composite score">
            Best {run.best_score.toFixed(0)}{run.best_iteration ? ` · iteration ${run.best_iteration}` : ''}
          </Badge>
        {/if}
        {#if run.impl_cli}<span class="chip" title="Implementation agent">{run.impl_cli}</span>{/if}
        <span class="chip">{plural(run.target_iterations, 'iteration')}</span>
        {#each run.iterations as it (it.id)}
          {#if it.scoring?.proof_status === 'pending'}
            <Badge label={`Iteration ${it.iter}: score pending`} />
          {:else}
            <Badge tone={scoreTone(it.score)} label={`Iteration ${it.iter}: ${it.score.toFixed(0)}`} />
          {/if}
        {/each}
      </div>
      {#if run.summary && !run.iterations.some(it => it.scoring?.proof_status === 'pending')}<p class="rd-summary">{run.summary}</p>{/if}
      {#if run.error}<p class="rd-error"><Icon name="warning" size={12} /> {run.error}</p>{/if}
      {#if pollStaleError}
        <LoadState
          what={lastPollOkAt ? `live updates (last updated ${fmtPollTime(lastPollOkAt)})` : 'live updates'}
          variant="compact"
          error={pollStaleError}
          empty
          onretry={() => void poll(run?.id ?? evalId)}
        />
      {/if}
    </header>

    {#each run.iterations as it, idx (it.id)}
      {@const reg = regression(idx)}
      <section class="iter card">
        <div class="iter-head">
          <span class="iter-num">Iteration {it.iter}</span>
          {#if it.base_iter}<Badge label={`Improved from iteration ${it.base_iter}`} />{/if}
          <span class="mono"><Badge label={it.skill_name} /></span>
          {#if reg}
            <span class="reg" class:bad={reg.introduced > reg.fixed}>
              fixed {reg.fixed} · introduced {reg.introduced}
            </span>
          {/if}
          <span class="grow"></span>
          {#if it.scoring?.proof_status === 'pending'}
            <Badge label="Score update pending" />
          {:else if it.status === 'done'}
            <Badge tone={scoreTone(it.score)} label={it.score.toFixed(0)} title="Iteration score" />
          {/if}
          <StatusBadge status={evalStatus(it.status)} />
        </div>

        <!-- Implementation -->
        <div class="impl">
          <div class="impl-top">
            <span class="lbl">Implementation</span>
            <span class="chip mono">{it.impl_provider}</span>
            <span class="grow"></span>
            {#if it.worktree_path}
              <button class="btn small ghost" aria-expanded={openImplDiffs.has(it.id)} onclick={() => toggleImplDiff(it)}>
                {openImplDiffs.has(it.id) ? 'Hide code diff' : 'View code diff'}
              </button>
            {/if}
            {#if it.impl_session_id}
              <button class="btn small ghost" aria-expanded={openTerminals.has(it.impl_session_id ?? '')} onclick={() => (openTerminals = toggle(openTerminals, it.impl_session_id ?? ''))}>
                {openTerminals.has(it.impl_session_id ?? '') ? 'Hide session' : 'Open session'}
              </button>
            {/if}
          </div>
          {#if it.impl_summary}<p class="impl-summary">{it.impl_summary}</p>{/if}
          {#if it.worktree_path}<p class="worktree mono">{it.worktree_path}</p>{/if}
          {#if it.impl_session_id && openTerminals.has(it.impl_session_id)}
            <div class="term">{#key it.impl_session_id}<LazyTerminal sessionId={it.impl_session_id} preferDom resumeOnOpen={false} />{/key}</div>
          {/if}
          {#if openImplDiffs.has(it.id)}
            {#if implDiffLoading.has(it.id)}
              <Skeleton rows={4} height={14} label="the diff" />
            {:else if implDiffErrors[it.id]}
              <LoadState what="the code diff" variant="compact" error={implDiffErrors[it.id]} empty onretry={() => void loadImplDiff(it.id)} />
            {:else if implDiffs[it.id]}
              {#if implDiffs[it.id].diff.trim()}
                {@const allLines = implDiffs[it.id].diff.split('\n')}
                {@const limit = implDiffLineLimits[it.id] ?? DIFF_LINE_PAGE}
                {@const shownLines = allLines.slice(0, limit)}
                <div class="diff-actions">
                  <span class="dim">{shownLines.length < allLines.length ? `Showing ${shownLines.length} of ${allLines.length} lines` : plural(allLines.length, 'line')}</span>
                  {#if shownLines.length < allLines.length}
                    <button class="btn small ghost" onclick={() => (implDiffLineLimits = { ...implDiffLineLimits, [it.id]: limit + DIFF_LINE_PAGE })}>Show next {Math.min(DIFF_LINE_PAGE, allLines.length - shownLines.length)}</button>
                  {/if}
                  <button class="btn small ghost" onclick={() => void copyImplDiff(it.id)}>Copy diff</button>
                </div>
                <pre class="diff">{#each shownLines as line, li (li)}<span class="dl {unifiedDiffLineClass(line)}">{line || ' '}</span>{'\n'}{/each}</pre>
              {:else}
                <p class="muted">No code changes captured.</p>
              {/if}
            {/if}
          {/if}
        </div>

        <!-- Validations -->
        <!-- Score-only runs have no validation agents: no empty heading. -->
        {#if it.agents.length > 0}
        <div class="vals">
          <div class="vals-head">Validations · {plural(findingCount(it), 'issue')} found</div>
          {#each it.agents as a, ai (valKey(it.id, a, ai))}
            {@const key = valKey(it.id, a, ai)}
            {@const rk = `${it.id}:${ai}`}
            <div class="val card">
              <div class="val-top">
                <span class="val-name">{a.name}</span>
                <span class="chip mono">{a.provider}{a.model ? ' · ' + a.model : ''}</span>
                {#if a.status === 'done'}
                  <span class="pf {a.passed ? 'pass' : 'fail'}">{a.passed ? 'Passed' : 'Failed'}</span>
                  <Badge tone={scoreTone(a.score)} label={a.score.toFixed(0)} title="Validation score" />
                {/if}
                <span class="grow"></span>
                {#if a.session_id}
                  <button class="btn small ghost" aria-expanded={openTerminals.has(a.session_id ?? '')} onclick={() => (openTerminals = toggle(openTerminals, a.session_id ?? ''))}>
                    {openTerminals.has(a.session_id ?? '') ? 'Hide session' : 'Open session'}
                  </button>
                {/if}
                <button class="btn small ghost" disabled={!canRetry(it)} onclick={() => retry(it, ai)} title="Re-run this validation">
                  {retrying.has(rk) ? 'Re-running…' : 'Re-run'}
                </button>
                {#if a.findings.length > 0}
                  <button class="btn small ghost" aria-expanded={openFindings.has(key)} onclick={() => (openFindings = toggle(openFindings, key))}>
                    {openFindings.has(key) ? 'Hide issues' : `${plural(a.findings.length, 'issue')}`}
                  </button>
                {/if}
                <StatusBadge status={evalStatus(a.status)} />
              </div>
              {#if a.note && a.status !== 'done'}<p class="val-note">{a.note}</p>{/if}
              {#if a.status === 'waiting'}
                <p class="val-waiting"><Icon name="warning" size={12} /> Looks blocked on input — <strong>Open session</strong> to respond.</p>
              {/if}
              {#if a.session_id && openTerminals.has(a.session_id)}
                <div class="term">{#key a.session_id}<LazyTerminal sessionId={a.session_id} preferDom resumeOnOpen={false} />{/key}</div>
              {/if}
              {#if openFindings.has(key)}
                <ul class="findings">
                  {#each a.findings as f, fi (key + ':' + fi)}
                    <li class="finding">
                      <div class="finding-head">
                        <Badge tone={f.severity === 'fail' ? 'bad' : f.severity === 'warn' ? 'warn' : 'info'} label={severityLabel(f.severity)} />
                        {#if f.location}<span class="mono loc">{f.location}</span>{/if}
                      </div>
                      <p class="issue"><span class="note-lbl">Issue</span> {f.issue}</p>
                      {#if f.suggestion}<p class="fix"><span class="note-lbl fix-tag">Fix</span> {f.suggestion}</p>{/if}
                    </li>
                  {/each}
                </ul>
              {/if}
            </div>
          {/each}
        </div>
        {/if}

        <!-- Multi-signal scorecard (tests / lint / diff / review / human → proof) -->
        {#if it.scoring}
          <Scorecard score={it.scoring} evalId={run.id} iterId={it.id} />
        {/if}

        {#if it.scoring?.proof_status === 'pending' && (it.status === 'done' || it.status === 'error') && it.human_rating != null}
          <div class="score-pending">
            <LoadState what="the updated score" loading={rating.has(it.id)} empty={true} variant="compact"
              error="Your rating is saved. Retry to finish updating the score before promoting this skill."
              onretry={() => rate(it, it.human_rating!, it.human_note)} />
          </div>
        {/if}

        <!-- Human rating + regression capture -->
        <div class="rate-row" data-testid="rate-row">
          <span class="lbl" id="rate-lbl-{it.id}">Your rating</span>
          <span class="stars" role="group" aria-labelledby="rate-lbl-{it.id}">
            {#each [1, 2, 3, 4, 5] as n (n)}
              <button
                class="star"
                class:on={(it.human_rating ?? 0) >= n}
                disabled={rating.has(it.id)}
                onclick={() => rate(it, n)}
                title={`Rate ${n} of 5`}
                data-testid="rate-star"
                aria-label={`Rate ${n} of 5`}
                aria-pressed={(it.human_rating ?? 0) === n}
              ><Icon name="star" size={14} /></button>
            {/each}
          </span>
          {#if it.human_rating}<span class="rated dim">{it.human_rating}/5</span>{/if}
          <span class="grow"></span>
          <button
            class="btn small ghost"
            disabled={savingReg.has(it.id)}
            onclick={() => saveRegression(it)}
            data-testid="save-regression"
            title="Save this iteration as a per-repo regression golden task"
          >
            <Icon name="target" size={12} /> {savingReg.has(it.id) ? 'Saving…' : 'Save as regression case'}
          </button>
        </div>

        <!-- Export / promote this iteration’s tested skill -->
        <div class="skill-actions">
          <span class="lbl">Skill <span class="mono lbl-name" title={it.skill_name}>{it.skill_name}</span></span>
          <span class="grow"></span>
          <button class="btn small ghost" onclick={() => copySkill(it, 'tested')}>Copy</button>
          <button class="btn small ghost" onclick={() => downloadSkill(it, 'tested')}>Download</button>
          {#if canPromote}
            <button class="btn small ghost" onclick={() => openPromote(it, 'tested')}>Promote…</button>
          {:else}
            <span class="promote-note dim">Saving to the library is an admin action</span>
          {/if}
        </div>

        <!-- Improvement -->
        {#if it.improvement_summary}
          <div class="improve">
            <div class="improve-top">
              <span class="lbl"><Icon name="edit" size={12} /> Skill improvement</span>
              <span class="grow"></span>
              {#if it.skill_after}
                <button class="btn small ghost" onclick={() => copySkill(it, 'improved')}>Copy improved</button>
                {#if canPromote}
                  <button class="btn small ghost" onclick={() => openPromote(it, 'improved')}>Promote improved…</button>
                {/if}
              {/if}
              {#if it.skill_diff || it.skill_after != null}
                <button class="btn small ghost" aria-expanded={openDiffs.has(it.id)} onclick={() => (openDiffs = toggle(openDiffs, it.id))}>
                  {openDiffs.has(it.id) ? 'Hide skill diff' : 'View skill diff'}
                </button>
              {/if}
            </div>
            <p class="improve-summary">{it.improvement_summary}</p>
            {#if openDiffs.has(it.id)}
              {#if it.skill_after != null}
                <DiffView before={it.skill_before} after={it.skill_after} mode="word" contextLines={3} />
              {:else if it.skill_diff}
                <pre class="diff">{#each it.skill_diff.split('\n') as line, li (li)}<span class="dl {unifiedDiffLineClass(line)}">{line || ' '}</span>{'\n'}{/each}</pre>
              {/if}
            {/if}
          </div>
        {/if}
      </section>
    {/each}

    {#if run.iterations.length === 0}
      <div class="rd-loading"><span class="spinner" style="--spinner-size: 10px" aria-hidden="true"></span> Preparing first iteration…</div>
    {/if}
  </div>
{/if}

{#if promoteOpen && canPromote}
  <Modal title="Promote skill to library" width={640} onclose={() => (promoteOpen = false)}>
    {#snippet children()}
      <p class="modal-lede">
        Saves this {promoteSource === 'improved' ? 'improved' : 'tested'} skill into the Otto library
        under the name below (overwrites an existing skill of that name).
      </p>
      <label class="field-label" for="promote-name">Library skill name</label>
      <input dir="auto" id="promote-name" class="input" bind:value={promoteName} placeholder="my-skill" aria-invalid={!!promoteNameError} aria-describedby="promote-name-err" />
      {#if promoteNameError}<p class="field-err" id="promote-name-err">{promoteNameError}</p>{/if}
      {#if promoteIter?.skill_after}
        <div class="src-toggle">
          <label class="chip-toggle" class:on={promoteSource === 'tested'}>
            <input type="radio" name="promote-src" checked={promoteSource === 'tested'} onchange={() => (promoteSource = 'tested')} />
            Tested version
          </label>
          <label class="chip-toggle" class:on={promoteSource === 'improved'}>
            <input type="radio" name="promote-src" checked={promoteSource === 'improved'} onchange={() => (promoteSource = 'improved')} />
            Improved version
          </label>
        </div>
      {/if}

      {#if promoteIter}
        <PromoteDiffPreview name={promoteName} candidate={skillContent(promoteIter, promoteSource)} invalidName={!!promoteNameError} />
      {/if}

      <!-- Promote gate: score + proof must pass, else show why. -->
      <div class="gate" data-testid="promote-gate">
        {#if gateLoading}
          <p class="muted"><span class="spinner" style="--spinner-size: 10px" aria-hidden="true"></span> Checking the promote gate…</p>
        {:else if gateError}
          <p class="muted">Couldn’t check the promote gate here — Otto checks it again when you promote.</p>
        {:else if promoteGate}
          {#if promoteGate.allowed}
            <p class="gate-ok" data-testid="gate-ok">
              <Icon name="check" size={12} /> Gate passed — score {promoteGate.score.toFixed(0)} ≥ {promoteGate.threshold.toFixed(0)}, proof {promoteGate.proof_status || 'n/a'}.
            </p>
          {:else}
            <p class="gate-bad" data-testid="gate-blocked"><Icon name="warning" size={12} /> Promote gate not met:</p>
            <ul class="gate-reasons">
              {#each promoteGate.reasons as r, ri (ri)}<li>{r}</li>{/each}
            </ul>
            {#if canPromote}
              <label class="force-row">
                <input type="checkbox" bind:checked={promoteForce} data-testid="promote-force" />
                Force promote anyway (root override — audited, waives proof)
              </label>
            {/if}
          {/if}
        {/if}
      </div>
    {/snippet}
    {#snippet footer()}
      <button class="btn" onclick={() => (promoteOpen = false)}>Cancel</button>
      <button
        class="btn primary"
        disabled={promoting || !promoteName.trim() || !!promoteNameError || (promoteGate != null && !promoteGate.allowed && !promoteForce)}
        onclick={doPromote}
        data-testid="promote-confirm"
      >
        {promoting ? 'Saving…' : promoteGate && !promoteGate.allowed && promoteForce ? 'Force promote' : 'Promote'}
      </button>
    {/snippet}
  </Modal>
{/if}

<style>
  .rd {
    padding: 16px 18px 60px;
    display: flex;
    flex-direction: column;
    gap: 12px;
    overflow-y: auto;
    height: 100%;
  }
  .rate-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px;
    margin-top: 8px;
  }
  .rate-row .lbl {
    margin-inline-end: 6px;
  }
  .stars {
    display: inline-flex;
    gap: 2px;
  }
  .star {
    display: inline-grid;
    place-items: center;
    width: 24px;
    height: 24px;
    background: none;
    border: none;
    border-radius: var(--radius-s);
    cursor: pointer;
    color: var(--text-dim);
    padding: 0;
  }
  .promote-note {
    font-size: var(--fs-xs);
  }
  @media (max-width: 640px), (pointer: coarse) {
    .star {
      min-width: var(--hit-min);
      min-height: var(--hit-min);
    }
  }
  .star:hover:not(:disabled) {
    background: var(--hover);
  }
  .star.on {
    color: var(--warning);
  }
  .star.on :global(svg path) {
    fill: currentColor;
  }
  .rated {
    font-size: var(--fs-xs);
    margin-inline-start: 4px;
    font-variant-numeric: tabular-nums;
  }
  .field-err {
    margin: 4px 0 0;
    font-size: var(--fs-xs);
    color: var(--danger);
  }
  .star:disabled {
    cursor: default;
  }
  .gate {
    margin-top: 12px;
    border-top: 1px solid var(--border);
    padding-top: 10px;
  }
  .gate-ok {
    color: var(--success);
    font-size: var(--fs-s);
    margin: 0;
  }
  .gate-bad {
    color: var(--danger);
    font-size: var(--fs-s);
    margin: 0 0 4px;
    font-weight: 600;
  }
  .gate-reasons {
    margin: 0 0 8px;
    padding-inline-start: 18px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .force-row {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .rd-loading,
  .muted {
    padding: 8px 0;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .rd-loading {
    padding: 28px;
    text-align: center;
  }
  .rd-head {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .rd-title-row {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    min-width: 0;
  }
  .rd-title-row > :global(svg) {
    color: var(--text-dim);
    flex: none;
  }
  .rd-title {
    margin: 0;
    font-size: var(--fs-l);
    font-weight: 600;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    overflow-wrap: anywhere;
  }
  .rd-task {
    margin: 0;
    font-size: var(--fs-s);
    line-height: 1.5;
  }
  .rd-meta {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin-top: 2px;
  }
  .rd-summary {
    margin: 4px 0 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.5;
  }
  .rd-error {
    margin: 4px 0 0;
    font-size: var(--fs-s);
    color: var(--danger);
  }

  .iter {
    padding: 12px 14px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .iter-head {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .iter-head :global(.chip) { max-width: 100%; overflow-wrap: anywhere; white-space: normal; }
  .iter-num {
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .reg {
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--success);
  }
  .reg.bad {
    color: var(--warning);
  }

  .impl,
  .improve {
    border-inline-start: 2px solid var(--border);
    padding-inline-start: 10px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .impl-top,
  .improve-top,
  .vals-head,
  .skill-actions {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .impl-top,
  .improve-top,
  .skill-actions {
    flex-wrap: wrap;
    min-width: 0;
  }
  .skill-actions .lbl {
    flex-basis: 100%;
    overflow-wrap: anywhere;
  }
  .skill-actions {
    border-top: 1px solid var(--border);
    padding-top: 8px;
  }
  /* Sub-section labels inside an iteration card: sentence case (skill names
     and providers must read as typed, never upper-cased). */
  .lbl,
  .vals-head {
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text-dim);
  }
  .lbl-name {
    font-weight: 500;
    color: var(--text);
  }
  .impl-summary,
  .improve-summary {
    margin: 0;
    font-size: var(--fs-s);
    line-height: 1.5;
  }
  .worktree {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    word-break: break-all;
  }

  .vals {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .val {
    padding: 8px 10px;
    background: color-mix(in srgb, var(--text-dim) 5%, transparent);
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .val-top {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  .val-name {
    font-size: var(--fs-s);
    font-weight: 600;
  }
  .val-note {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .val-waiting {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--warning);
  }

  .findings {
    list-style: none;
    margin: 4px 0 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .finding {
    border-top: 1px solid var(--border);
    padding-top: 6px;
  }
  .finding-head {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-bottom: 2px;
  }
  .issue,
  .fix {
    margin: 2px 0;
    font-size: var(--fs-xs);
    line-height: 1.45;
  }
  .note-lbl {
    display: inline-block;
    font-size: var(--fs-xs);
    font-weight: 600;
    letter-spacing: .06em;
    text-transform: uppercase;
    padding-inline: 4px;
    border-radius: var(--radius-s);
    margin-inline-end: 4px;
    background: var(--danger-soft);
    color: var(--danger);
    vertical-align: middle;
  }
  .fix-tag {
    background: var(--success-soft);
    color: var(--success);
  }
  .loc {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }

  .term {
    height: 320px;
    margin: 6px 0 2px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    overflow: hidden;
    background: var(--term-bg);
  }

  .diff-actions {
    display: flex; align-items: center; gap: 8px; flex-wrap: wrap; margin-block-start: 6px; font-size: var(--fs-xs);
  }
  .diff {
    margin: 6px 0 0; max-height: 360px; overflow: auto;
    font-family: var(--font-mono); font-size: var(--fs-xs); line-height: 1.45;
    background: var(--surface-2); border: 1px solid var(--border); border-radius: var(--radius-s);
    padding: 8px 10px; white-space: pre-wrap; word-break: break-word;
  }
  .dl { display: inline; }
  .dl.add { color: var(--success); }
  .dl.del { color: var(--danger); }
  .dl.hdr { color: var(--text); font-weight: 600; }
  .dl.hunk { color: var(--accent-text); }
  .dl.ctx { color: var(--text-dim); }

  .pf {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    padding: 2px 6px;
    border-radius: var(--radius-s);
  }
  .pf.pass { background: var(--success-soft); color: var(--success); }
  .pf.fail { background: var(--danger-soft); color: var(--danger); }
  .modal-lede { margin: 0 0 10px; font-size: var(--fs-s); color: var(--text-dim); line-height: 1.5; }
  /* Same field-label style as every other Otto form (app.css .field > label). */
  .field-label { font-size: var(--fs-s); font-weight: 500; color: var(--text-dim); display: block; margin-block-end: 4px; }
  .src-toggle { display: flex; gap: 8px; margin-block-start: 10px; }
  .chip-toggle { display: inline-flex; align-items: center; gap: 6px; padding: 4px 10px; border: 1px solid var(--border); border-radius: 999px; font-size: var(--fs-xs); cursor: pointer; }
  .chip-toggle.on { background: var(--accent-soft); border-color: var(--accent-line); color: var(--accent-text); }
  .grow { flex: 1; }
  .mono { font-family: var(--font-mono); }
</style>
