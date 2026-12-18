<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { api, ApiError } from '../../../lib/api/client';
  import { auth } from '../../../lib/stores/auth.svelte';
  import type { SecurityReviewStatus } from '../../../lib/api/types';
  import type {
    ReviewLimits, ReviewPolicyChange, ReviewPolicyState, ReviewPolicyVersion,
  } from '../../../lib/api/types/review-policy';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { downloadJson } from '../../../lib/components/exporters';
  import { confirmer, type ConfirmationDetail } from '../../../lib/confirm.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { fmtLocalDateTime } from '../../../lib/dateFmt';
  import { ide } from '../ideStore.svelte';
  import { blankLimits, decidePolicy, limits } from './previewPolicy';
  import { projectSecurityPath } from './projectSecurityData';

  type Result = ReturnType<typeof decidePolicy>;
  type Action = ReviewPolicyChange['action'];
  let { projectId, data, proposal, selection, choose, onsaving }: {
    projectId: string;
    data: SecurityReviewStatus[];
    proposal: Result;
    selection: string;
    choose: (value: string) => void;
    onsaving: (value: boolean) => void;
  } = $props();

  const endpoint = $derived(projectSecurityPath(projectId) + '/review-policy');
  const project = $derived(ide.namedProjects.find(p => p.id === projectId)?.name || projectId);
  const stop = new AbortController();
  let collection = $state.raw<ReviewPolicyState>();
  let loading = $state(false);
  let loadError = $state('');
  let busy = $state(false);
  let problem = $state('');
  let notice = $state('');
  let historyOpen = $state(false);
  let visibleEvents = $state(10);
  let versionPicker = $state<HTMLSelectElement>();
  const noteId = $props.id();
  let note = $state('');
  let draftFor = '';
  let confirming = '';
  let confirmedDetail: ConfirmationDetail | undefined;
  const blocked = $derived(loading || busy || !!problem);
  const effective = $derived(collection?.versions.find(v => v.id === (collection?.pin_id ?? collection?.default_id)));
  const selected = $derived(collection?.versions.find(v => String(v.id) === selection));
  const noteAction = $derived.by((): 'propose' | 'promote' | 'restore' | null => {
    if (!selection && collection?.can_edit) return 'propose';
    if (!collection?.can_promote || !selected || selected.id === collection.default_id) return null;
    if (selected.approved) return 'restore';
    return selected.mine ? null : 'promote';
  });
  const context = $derived(JSON.stringify([auth.me?.id, projectId, selection, noteAction]));
  const noteLabel = $derived(noteAction === 'propose' ? 'Proposal reason' : 'Review note');
  // Match the server's Unicode whitespace and scalar count. An HTML maxlength
  // would count UTF-16 code units and reject valid notes containing emoji.
  const trimmed = $derived(note.replace(/\r\n/g, '\n').replace(/^\p{White_Space}+|\p{White_Space}+$/gu, ''));
  const length = $derived([...trimmed].length);
  const noteError = $derived(length > 500 ? 'Use 500 characters or fewer.'
    : /[\p{Cc}\p{Cs}]/u.test(trimmed.replace(/[\n\t]/g, ''))
      ? 'Remove control characters. Line breaks and tabs are allowed.' : '');
  const defaultVersion = $derived(collection?.versions.find(v => v.id === collection?.default_id));
  const applied = $derived(compare(effective));
  const candidate = $derived(selected ? compare(selected) : proposal);
  const events = $derived.by(() => {
    const dec = (collection?.history ?? []).map((ev) => ({ ev, ts: Date.parse(ev.created_at) || 0 }));
    dec.sort((a, b) => b.ts - a.ts);
    return dec.map((d) => d.ev);
  });
  const labels = {
    propose: 'Propose limits', promote: 'Promote to default', restore: 'Restore default',
    pin: 'Pin to project', unpin: 'Follow default',
  };
  const actions = {
    propose: 'Proposed', promote: 'Made default', restore: 'Restored default',
    pin: 'Pinned to this project', unpin: 'Removed project pin',
  };

  // A refresh temporarily removes the collection. Keep a draft through a
  // conflict only if the same user can still perform the same action.
  $effect.pre(() => {
    if (!collection) return;
    if (draftFor !== context) note = '';
    draftFor = context;
  });

  function releaseConfirmation() {
    if (confirming && confirmer.open && confirmer.message === confirming && confirmer.detail === confirmedDetail) confirmer.dismiss();
    confirming = '';
    confirmedDetail = undefined;
  }

  function compare(version?: ReviewPolicyVersion) {
    const input = blankLimits();
    for (const { key } of limits) input[key] = String(version?.limits[key] ?? '');
    return decidePolicy(input, data[0], data[1]);
  }

  function describe(policy: ReviewLimits) {
    return limits.filter(({ key }) => policy[key] !== undefined)
      .map(({ key, label }) => label + ' ≤ ' + policy[key]).join(' · ');
  }

  function option(v: ReviewPolicyVersion) {
    const status = v.approved ? 'Approved' : 'Proposed';
    return `Version ${v.id} · ${status}${v.mine ? ' · Yours' : ''}`;
  }

  // The disclosure is mounted per project and account. Abandon pending reads
  // and confirmations on close, including when the report changes behind it.
  onMount(() => {
    void refresh();
    return () => {
      stop.abort();
      releaseConfirmation();
    };
  });

  async function refresh() {
    if (busy || loading) return;
    const refocusing = !!collection;
    loading = true;
    problem = notice = loadError = '';
    collection = undefined;
    try {
      const fresh = await api.get<ReviewPolicyState>(endpoint, stop.signal, { noDedupe: true });
      if (stop.signal.aborted) return;
      collection = fresh;
      if (selection && !fresh.versions.some(v => String(v.id) === selection)) choose('');
    } catch (e) {
      if (!stop.signal.aborted) loadError = loadErrorText(e);
    } finally {
      loading = false;
      if (refocusing) await restoreFocus();
    }
  }

  async function restoreFocus() {
    await tick();
    if (!stop.signal.aborted && document.activeElement === document.body) versionPicker?.focus();
  }

  async function submit(action: Action) {
    const base = collection;
    if (!base || blocked || stop.signal.aborted) return;
    const scope = context;
    const withNote = action !== 'pin' && action !== 'unpin';
    if (withNote && (noteAction !== action || draftFor !== scope || noteError)) return;
    const text = withNote ? trimmed : '';
    const counts = data;
    const revision = base.revision;
    const target = selected;
    const draft = proposal.policy;
    let change: ReviewPolicyChange;
    let message: string;
    if (action === 'propose') {
      if (!base.can_edit || !draft || target) return;
      change = { revision, action, limits: draft, ...(text && { rationale: text }) };
      message = `Share these limits with other projects on this Otto server for approval? The default stays unchanged. ${describe(draft)}.`;
    } else if (action === 'unpin') {
      if (!base.can_edit || base.pin_id === null) return;
      change = { revision, action };
      const next = defaultVersion
        ? `Version ${defaultVersion.id} will apply. ${describe(defaultVersion.limits)}.`
        : 'There is no default yet.';
      message = `Remove the pin on version ${base.pin_id} for “${project}” and follow future default changes? ${next}`;
    } else {
      if (!target || !candidate.policy) return;
      if (action === 'pin') {
        if (!base.can_edit || !target.approved || target.id === base.pin_id) return;
        change = { revision, action, version_id: target.id };
        message = `Use version ${target.id} for “${project}” only? Future default changes will skip this project.`;
      } else {
        if (!base.can_promote || target.id === base.default_id) return;
        if (action === 'promote' ? target.approved || target.mine : !target.approved) return;
        change = { revision, action, version_id: target.id, ...(text && { review_note: text }) };
        message = `Make version ${target.id} the default for all projects following it on this Otto server? Pinned projects keep their versions.`;
      }
      message += ' ' + describe(target.limits) + '.';
    }
    busy = true;
    notice = '';
    try {
      confirming = message;
      confirmedDetail = text ? {
        label: noteLabel, text,
        audience: action === 'propose'
          ? 'Only you and administrators can read this reason. Saved in history and backups.'
          : 'Only administrators can read this note. Saved in history and backups.',
      } : undefined;
      const ok = await confirmer.ask(message, {
        title: labels[action] + '?', confirmLabel: labels[action], detail: confirmedDetail,
      });
      releaseConfirmation();
      if (!ok || stop.signal.aborted || context !== scope || data !== counts || collection !== base || selected !== target
        || (withNote && (trimmed !== text || noteError)) || (action === 'propose' && draft !== proposal.policy)) return;
      onsaving(true);
      notice = 'Saving shared limits…';
      const next = await api.post<ReviewPolicyState>(endpoint, change);
      if (stop.signal.aborted || context !== scope) return;
      if (withNote) note = '';
      collection = next;
      if (action === 'propose') {
        const added = next.versions.find(v => v.mine && !base.versions.some(old => old.id === v.id));
        if (added) choose(String(added.id));
      }
      notice = ({
        propose: 'Proposal saved for approval.', promote: 'Default updated.', restore: 'Default restored.',
        pin: 'Project pin saved.', unpin: 'Project now follows the default.',
      })[action];
    } catch (e) {
      if (stop.signal.aborted || context !== scope) return;
      notice = '';
      problem = e instanceof ApiError && e.status === 409
        ? 'Shared limits changed. Refresh shared limits and compare again. Your proposed limits are still here.'
        : 'Couldn’t confirm the change. Refresh shared limits before trying again.';
    } finally {
      busy = false;
      if (!stop.signal.aborted) onsaving(false);
      await restoreFocus();
    }
  }
</script>

<div role="alert" dir="auto" class="problem">{problem}</div>
<div role="status" dir="auto" aria-atomic="true">{notice}</div>
<div class="shared">
  <LoadState what="shared limits" variant="compact" {loading} error={loadError} empty={!collection} onretry={refresh}>
    {#if collection}
      <div class="line">
        <strong>Default · {collection.default_id === null ? 'None' : 'Version ' + collection.default_id}</strong>
        <button type="button" class="btn small" disabled={busy} onclick={refresh}>Refresh shared limits</button>
      </div>
      <p dir="auto"><bdi>{project}</bdi> · {collection.pin_id === null ? 'Follows default' : 'Pinned to version ' + collection.pin_id}</p>
      <p dir="auto">Shared across projects on this Otto server. Existing jobs and review decisions stay unchanged.</p>
      <label>Shared version
        <select bind:this={versionPicker} value={selection} disabled={busy} onchange={e => choose(e.currentTarget.value)}>
          <option value="">Proposed limits</option>
          {#each collection.versions as v (v.id)}
            <option value={String(v.id)}>{option(v)}</option>
          {/each}
        </select>
      </label>
      <div class="previews">
        {@render preview('Effective', effective, applied)}
        {@render preview('Selected', selected, candidate)}
      </div>
      {#if noteAction}
        <label>{noteLabel}
          <textarea class="input" rows="2" autocomplete="off" dir="auto" bind:value={note} disabled={busy}
            aria-invalid={noteError ? 'true' : undefined} aria-describedby={noteId}></textarea>
        </label>
        <div id={noteId}>
          <p dir="auto">{noteAction === 'propose'
            ? 'Optional. Only you and administrators can read this reason.'
            : 'Optional. Only administrators can read this note. Applies only to ' + labels[noteAction] + '.'}
            Saved in history and backups. Avoid sensitive information.</p>
          <p dir="auto" class="problem" aria-live="polite" aria-atomic="true">{noteError}</p>
          {#if !noteError && length >= 450}
            <p dir="auto">{length} of 500 characters</p>
          {/if}
        </div>
      {/if}
      <div class="line">
        {#if noteAction}
          <button type="button" class="btn small" disabled={blocked || !candidate.policy || !!noteError}
            onclick={() => noteAction && submit(noteAction)}>{labels[noteAction]}</button>
        {/if}
        {#if selected?.approved && collection.can_edit && collection.pin_id !== selected.id}
          <button type="button" class="btn small" disabled={blocked || !candidate.policy} onclick={() => submit('pin')}>Pin to project</button>
        {/if}
        {#if collection.can_edit && collection.pin_id !== null}
          <button type="button" class="btn small" disabled={blocked} onclick={() => submit('unpin')}>Follow default</button>
        {/if}
      </div>
      {#if !collection.can_edit && !collection.can_promote}
        <p dir="auto">You can preview and export shared limits.</p>
      {:else if selected && !selected.approved}
        <p dir="auto">{selected.mine ? 'Another administrator must approve your proposal.' : 'Approval makes this version the default.'}</p>
      {:else if !selected && !proposal.policy && !proposal.reason}
        <p dir="auto">Enter a limit under Proposed above to preview a new version.</p>
      {/if}
      <details bind:open={historyOpen}>
        <summary>Change history</summary>
        {#if historyOpen}
          <ol role="list">
            {#each events.slice(0, visibleEvents) as event}
              <li dir="auto">
                <strong dir="auto">{actions[event.action]} · Version {event.version_id}</strong>
                <p dir="auto"><time dir="auto" datetime={event.created_at}>{fmtLocalDateTime(event.created_at)}</time>
                  {#if event.actor_id} · Actor ID <bdi>{event.actor_id}</bdi>{/if}
                </p>
                {#if event.action === 'propose' && event.rationale && (collection.can_promote || collection.versions.some(v => v.mine && v.id === event.version_id))}
                  <span>Proposal reason</span>
                  <p class="saved-note" dir="auto">{event.rationale}</p>
                {:else if collection.can_promote && (event.action === 'promote' || event.action === 'restore') && event.review_note}
                  <span>Review note</span>
                  <p class="saved-note" dir="auto">{event.review_note}</p>
                {/if}
              </li>
            {:else}
              <li>No changes yet.</li>
            {/each}
          </ol>
          {#if events.length > visibleEvents}
            <button type="button" class="btn small" onclick={() => visibleEvents += 10}>Show more changes</button>
          {/if}
        {/if}
      </details>
    {/if}
  </LoadState>
</div>

{#snippet preview(title: 'Effective' | 'Selected', version: ReviewPolicyVersion | undefined, result: Result)}
  <div class="comparison" data-testid={title === 'Effective' ? 'effective-limits' : 'candidate-limits'}>
    <strong>{title === 'Selected' && !version ? 'Proposed' : title}{version ? ' · Version ' + version.id : ''}</strong>
    <strong>{result.status}</strong>
    {#if result.reason}
      {#if version}<p>{describe(version.limits)}</p>{/if}
      <p>{result.reason}</p>
    {/if}
    {#each result.checks as check}
      <p class:failed={!check.passed}>{check.label} · {check.actual} {check.passed ? '≤' : '>'} {check.limit}</p>
    {/each}
    {#if version && result.policy}
      <button type="button" class="btn small" disabled={!!problem}
        onclick={() => downloadJson(result.policy, 'review-policy.json')}>Export {title.toLowerCase()} policy</button>
    {/if}
  </div>
{/snippet}

<style>
  .shared, .comparison, label { display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--sp-2); }
  .shared { margin-block-start: var(--sp-2); overflow-wrap: anywhere; }
  .line { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-2); }
  .line > strong { flex: 1; }
  .line:empty { display: none; }
  .previews { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 230px), 1fr)); gap: var(--sp-2); }
  .comparison { align-content: start; padding: var(--sp-2); border-radius: var(--radius-s); background: var(--surface-2); }
  select, textarea { inline-size: 100%; min-inline-size: 0; }
  textarea { box-sizing: border-box; min-block-size: 3.5em; resize: vertical; }
  .saved-note { white-space: pre-wrap; user-select: text; }
  button { justify-self: start; }
  p, ol { margin: 0; }
  p { color: var(--text-dim); line-height: 1.5; }
  .problem, .failed { color: var(--danger); }
  summary { cursor: pointer; }
  ol { padding-inline-start: 0; list-style: none; }
  li { margin-block: var(--sp-2); }
  @media (pointer: coarse) {
    .shared button, summary, select { min-block-size: 44px; }
    .shared button::after { inset: 0; }
  }
</style>
