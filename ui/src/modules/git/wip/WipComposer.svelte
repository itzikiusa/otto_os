<script lang="ts">
  // The commit card (split out of WipPanel.svelte): the message — typed, or
  // drafted by an agent only when the person presses "Draft with agent" — and ONE primary that
  // commits and pushes when there is somewhere to push ("Commit only" is the
  // secondary). Amend / Sign live in ⋯ and show as chips only when on.
  // Rendering only — the panel owns the message state, the draft lifecycle
  // (commitComposer.ts) and the commit itself.
  import { tick, type Snippet } from 'svelte';
  import { MediaQuery } from 'svelte/reactivity';
  import { gitBusy } from '../../../lib/stores/gitBusy.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import type { CommitConfig, CommitInfo } from '../../../lib/api/types';
  import Modal from '../../../lib/components/Modal.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { askIdentity } from '../../../lib/gitCommit';
  import { api } from '../../../lib/api/client';
  import { toasts } from '../../../lib/toast.svelte';
  import { usePageActive } from '../../../lib/pageActive.svelte';
  const isPageActive = usePageActive();
  import { copyText } from '../../../lib/clipboard';
  import { announce, announceShown } from '../../../lib/announce.svelte';
  import { buildEffectiveSigningIdentity } from '../gitWorktreeGraphWipInsights';

  interface Props {
    reading: boolean;
    reviewFirst: boolean;
    ontogglereview: () => void;
    otherDraft?: { branch?: string; subject: string; body: string; stagedCount?: number };
    subject: string;
    body: string;
    amend: boolean;
    signOn: boolean;
    amendSubject: string;
    amendPublished: string | null;
    drafting: boolean;
    draftElapsed: number;
    draftable: boolean;
    draftedAt: number | null;
    /** The draft so far, while it streams (shown under fields that held text). */
    draftPreview: string;
    /** Why the last draft failed — one line, with Retry. */
    draftError: string | null;
    committing: boolean;
    staging: boolean;
    canCommit: boolean;
    commitHint: string;
    stagedCount: number;
    /** Every change in the tree (the "N of M included" line). */
    totalCount: number;
    /** Where "Commit and push" pushes ("origin/feat/x"); null → no push. */
    pushTo: string | null;
    staleDestination?: boolean;
    signCfg: CommitConfig | null;
    /** The repository (⋯ → commit identity, G-140). */
    repoId: string;
    /** The last commit failure in full (a hook's report), until dismissed or the next commit. */
    commitError?: string | null;
    ondismisserror?: () => void;
    /** The "couldn't read signing settings" note + its Retry (panel-owned). */
    signError?: Snippet;
    onkey: (e: KeyboardEvent) => void;
    ondraft: () => void;
    onstopdraft?: () => void;
    oncommit: (push: boolean) => void;
    /** Before ⋯ opens (the panel reads the signing default then). */
    onoptions?: () => Promise<void> | void;
  }
  let {
    reading, reviewFirst, ontogglereview, otherDraft, subject = $bindable(), body = $bindable(), amend = $bindable(), signOn = $bindable(),
    amendSubject, amendPublished, drafting, draftElapsed, draftable, draftedAt, draftPreview, draftError, committing, staging, canCommit,
    commitHint, stagedCount, totalCount, pushTo, staleDestination = false, signCfg, signError, repoId, commitError = null, ondismisserror, onkey, ondraft, onstopdraft, oncommit, onoptions,
  }: Props = $props();
  const hintId = $props.id();
  // Below this height the full editor plus the two file headers leaves
  // less than a row. Give Files and the editor their own turn in the sheet.
  const tight = new MediaQuery('(orientation: landscape) and (pointer: coarse) and (max-height: 375px)');
  let folded = $state<boolean>();
  let reportOpen = $state(false);
  let composerHeight = $state(0);
  let failure = $state<HTMLDivElement>();
  export function revealFailure(): boolean {
    if (!failure?.getClientRects().length || failure.closest('[inert], [aria-hidden="true"]') ||
        getComputedStyle(failure).visibility !== 'visible') return false;
    failure.scrollIntoView({ block: 'nearest' });
    announce('Couldn’t commit the changes', { assertive: true });
    return true;
  }
  // Keep other notices clear of View report, Copy and Dismiss.
  $effect(() => {
    if (!isPageActive() || !commitError || reportOpen || !composerHeight) return;
    return viewport.isPhone ? toasts.setPhoneLift(composerHeight) : toasts.setPageLift(composerHeight);
  });
  const reportSummary = $derived(commitError?.trim().replace(/^git commit failed[^\n]*\n/i, '').split('\n', 1)[0]?.trim());
  let resume = $state<HTMLButtonElement>();
  let summaryField: HTMLInputElement;
  let lastField: HTMLInputElement | HTMLTextAreaElement | null = null;
  let caret = [0, 0];
  function remember(el: HTMLInputElement | HTMLTextAreaElement): void {
    lastField = el;
    caret = [el.selectionStart ?? 0, el.selectionEnd ?? 0];
  }
  $effect(() => {
    if (reading) folded = true;
  });
  const compact = $derived(tight.current ? folded !== false : viewport.isShort && !!folded && !commitError && !draftError && !drafting);
  async function showFiles(): Promise<void> {
    folded = true;
    await tick();
    resume?.focus({ preventScroll: true });
  }
  async function edit(): Promise<void> {
    folded = false;
    await tick();
    const el = lastField ?? summaryField;
    el.focus();
    if (lastField) el.setSelectionRange(caret[0], caret[1]);
  }
  function copyDraft(): void {
    if (!otherDraft || subject || body) return;
    subject = otherDraft.subject;
    body = otherDraft.body;
    lastField = null;
    void edit();
  }
  /** An identity saved from ⋯ here, newer than the panel's `signCfg`. */
  let identity = $state.raw<CommitConfig | null>(null);
  const who = $derived(identity ?? signCfg);

  // OT-13.24: Fetch effective commit identity from the real Git context
  // (honoring GIT_AUTHOR_* env overrides and amend author preservation, and
  // distinguishing author from committer/signer when they differ).
  interface DaemonCommitIdentity {
    author_name: string;
    author_email: string;
    author_source: string;
    committer_name: string;
    committer_email: string;
    signing_enabled: boolean;
    signing_format: string;
    signing_key?: string | null;
    warnings: string[];
  }
  let liveIdentity = $state.raw<DaemonCommitIdentity | null>(null);
  $effect(() => {
    const id = repoId;
    const isAmend = amend;
    void identity;
    const ctl = new AbortController();
    api
      .get<DaemonCommitIdentity>(
        `/repos/${encodeURIComponent(id)}/commit-identity?amend=${isAmend}`,
        ctl.signal,
      )
      .then((res) => {
        if (!ctl.signal.aborted && id === repoId) liveIdentity = res;
      })
      .catch(() => {
        if (!ctl.signal.aborted && id === repoId) liveIdentity = null;
      });
    return () => ctl.abort();
  });

  /** OT-13.24: Effective author & signing identity surfaced before committing/signing. */
  const effectiveIdentity = $derived(buildEffectiveSigningIdentity(who, signOn, undefined, liveIdentity));
  // G-143: an empty composer starts from the repository's commit.template.
  $effect(() => {
    const id = repoId;
    let alive = true;
    api.get<CommitConfig>(`/repos/${encodeURIComponent(id)}/commit-config`).then((c) => {
      if (!alive || id !== repoId || !c.template || subject || body) return;
      const [first, ...rest] = c.template.split('\n');
      subject = first;
      body = rest.join('\n').trim();
    }).catch(() => {});
    return () => { alive = false; };
  });

  /** git's 50/72 convention: a quiet count from 50, warning past 72. */
  const len = $derived(subject.trim().length);
  const included = $derived(
    stagedCount === totalCount
      ? 'all files included'
      : `${stagedCount} of ${totalCount} included`,
  );
  const verb = $derived(amend ? 'Amend' : 'Commit');
  /** Why "Draft with agent" is off ('' when it can run). */
  const draftOff = $derived(
    staging ? commitHint
      : stagedCount === 0 ? 'Include a file to draft a message'
      : !draftable
        ? 'New files aren’t in the diff yet — stage them to draft a message'
        : committing
          ? 'Committing…'
          : '',
  );

  /** ⋯ → Recent messages (G-142): your last subjects here, read from the log — nothing stored. */
  async function recentItems(): Promise<MenuItem[]> {
    const mine = who?.user_email ? `&author=${encodeURIComponent(who.user_email)}` : '';
    const log = await api.get<CommitInfo[]>(`/repos/${encodeURIComponent(repoId)}/log?limit=30${mine}`).catch(() => [] as CommitInfo[]);
    return [...new Set(log.map((c) => c.subject.trim()).filter(Boolean))].slice(0, 10).map((s) => ({ label: s, action: () => (subject = s) }));
  }

  async function moreMenu(e: MouseEvent): Promise<void> {
    const target = e.currentTarget as HTMLElement;
    await onoptions?.();
    if (!target.isConnected) return;
    const recent = await recentItems(); // after onoptions: `who` names the author
    if (!target.isConnected) return;
    ctxMenu.showAt(target, [
      { label: 'Review files first', checked: reviewFirst, disabled: committing || drafting || staging, action: ontogglereview,
        title: 'Start with unstaged files, one diff at a time. Open the message when ready.' },
      { label: 'Amend the last commit', checked: amend, action: () => (amend = !amend) },
      {
        label: 'Sign this commit',
        checked: signOn,
        title: signCfg?.signing_key ? `Sign with ${signCfg.format ?? 'gpg'} key ${signCfg.signing_key}` : undefined,
        action: () => (signOn = !signOn),
      },
      {
        label: who?.user_email ? `Committing as ${who.user_name ?? ''} <${who.user_email}>…` : 'Set commit identity…',
        action: () => void askIdentity(repoId, who).then((c) => { if (c) identity = c; }).catch(() => {}),
      },
      { label: 'Recent messages', disabled: recent.length === 0, title: recent.length ? undefined : 'No commits of yours here yet', children: recent },
    ], { align: 'end' });
  }
  const held = $derived(gitBusy[repoId]);
  const commitBusy = $derived(!!held?.local || held?.remote === 'push');
</script>

<div class="wp-composer" bind:clientHeight={composerHeight} class:compact class:editor-only={tight.current && !compact && !reading} data-testid="commit-card">
  {#if compact}
    <button type="button" class="wc-resume" bind:this={resume} onclick={edit}>
      <span dir="auto">{commitError ? 'Commit failed' : draftError ? 'Draft failed' : drafting ? 'Drafting…' : subject.trim() || body.trim() || 'Commit message'}</span><strong>Edit</strong>
    </button>
  {:else if tight.current}
    <button type="button" class="wc-files" onclick={showFiles}>
      <Icon name="chevronLeft" size={14} /> Back to files
    </button>
  {/if}
  {#if otherDraft && !subject && !body && !drafting}
    <button type="button" class="wc-copy" onclick={copyDraft} title={otherDraft.subject || otherDraft.body}>
      Copy draft from <bdi>{otherDraft.branch}</bdi>{otherDraft.stagedCount !== undefined ? ` · ${otherDraft.stagedCount} included` : ''}
    </button>
  {/if}
  <div class="wc-text">
    <div class="wc-subject">
      <input dir="auto"
        class="input subject-input"
        bind:this={summaryField} bind:value={subject} onblur={(e) => remember(e.currentTarget)}
        placeholder={amend
          ? amendSubject
            ? `Keep “${amendSubject}” — or type a new message`
            : 'Keep the previous message — or type a new one'
          : drafting
            ? 'Drafting the message from the diff…'
            : 'Commit message'}
        aria-label="Commit summary"
        spellcheck="false"
        onkeydown={onkey}
      />
      {#if len > 50}
        <span class="wc-len" class:over={len > 72} title="Summaries read best under 72 characters">{len}</span>
      {/if}
    </div>
    <textarea dir="auto"
      class="input body-input"
      rows="1"
      bind:value={body} onblur={(e) => remember(e.currentTarget)}
      placeholder="Description (optional)"
      aria-label="Commit description (optional)"
      spellcheck="false"
      onkeydown={onkey}
    ></textarea>
  </div>
  <p class="wc-sub">
    {#if drafting}
      <span class="spinner" style="--spinner-size: 10px" aria-hidden="true"></span>
      <span data-testid="commit-card-drafting">Agent drafting…{draftElapsed > 0 ? ` · ${draftElapsed}s` : ''}</span>
      {#if onstopdraft}<button type="button" class="wc-link" onclick={onstopdraft} title="Stop the agent; keep what it wrote so far">Cancel</button>{/if}
      <span aria-hidden="true">·</span>
    {:else if draftedAt && (subject.trim() || body.trim())}
      <span use:announceShown={{ text: 'Draft ready. Review the message before committing.' }} title="Drafted by the agent from the diff — edit it before you commit">Drafted from the diff ·</span>
    {/if}
    <span class="wc-shortcut"><kbd>⌘ / Ctrl + Enter</kbd> {verb}{pushTo ? ' and push' : ''}</span>
    <span data-testid="commit-card-included">{included}</span>
    {#if pushTo}<span class="wc-destination" title={staleDestination ? `Last known destination: ${pushTo}. Otto will check again before pushing.` : `Push to ${pushTo}`}>{staleDestination ? 'Last known destination' : 'Push to'} <bdi class="mono" dir="ltr">{pushTo}</bdi></span>{/if}
    {#if amend}<span class="chip wc-chip">Amend</span>{/if}
    {#if signOn}<span class="chip wc-chip">Signed</span>{/if}
  </p>
  {#if draftError && !drafting}
    <LoadState variant="compact" what="the message" errorTitle="Couldn’t draft the message" error={draftError} empty onretry={ondraft} />
  {/if}
  <div class="wc-actions">
    {#if !drafting && !draftError}
      <!-- The one way to get a drafted message: an agent turn, on request only. -->
      <button type="button" class="wc-link draft-btn" aria-label="Draft with agent" data-testid="commit-card-draft" aria-disabled={draftOff ? 'true' : undefined}
        title={draftOff || 'An agent writes a draft message from the included changes — you edit it before committing'}
        onclick={() => { if (!draftOff) ondraft(); }}><Icon name="sparkle" size={12} /><span>Draft<span class="wc-agent">&nbsp;with agent</span></span></button>
    {/if}
    <div class="wc-commit-group">
      <button type="button" class="icon-btn wc-more" aria-haspopup="menu" aria-label="Commit options" title="Amend, sign, recent messages" onclick={(e) => void moreMenu(e)}>
        <Icon name="more" size={16} />
      </button>
      {#if pushTo}
        <button class="btn wc-btn wc-commit-only" disabled={!canCommit || commitBusy} onclick={() => oncommit(false)} title={commitHint || `${verb} without pushing`}>
          {committing ? `${verb === 'Amend' ? 'Amending' : 'Committing'}…` : `${verb} only`}
        </button>
      {/if}
      <button
        class="btn primary small wc-btn wc-commit" aria-keyshortcuts="Meta+Enter Control+Enter"
        disabled={!canCommit || commitBusy || (!!pushTo && !!held?.remote)}
        onclick={() => oncommit(!!pushTo)}
        title={commitHint || (pushTo ? `${verb}, then push to ${pushTo} (⌘↵)` : `${verb} (⌘↵)`)}
        aria-describedby={commitHint ? hintId : undefined}
      >
        <Icon name={pushTo ? 'arrowUp' : 'commit'} size={14} />
        {committing
          ? `${verb === 'Amend' ? 'Amending' : 'Committing'}…`
          : pushTo
            ? `${verb} and push`
            : `${verb}${stagedCount > 0 ? ` (${stagedCount})` : ''}`}
      </button>
    </div>
  </div>
  {#if drafting && draftPreview}
    <p class="wc-preview" dir="auto" data-testid="commit-card-draft-preview">{draftPreview}</p>
  {/if}
  {#if amendPublished}
    <div class="amend-warn" role="note">
      <Icon name="warning" size={12} />
      <span>This commit is already on {amendPublished}. Amending rewrites it — the next push will need a force push with lease.</span>
    </div>
  {/if}
  {#if signOn || effectiveIdentity.authorDiffersFromSigner || (amend && liveIdentity)}
    <div class="wc-sign-id" role="note" data-testid="commit-signing-identity" class:warn={effectiveIdentity.warnings.length > 0}>
      <Icon name={effectiveIdentity.warnings.length > 0 ? 'warning' : 'lock'} size={12} />
      <div class="wc-sign-id-copy">
        <span dir="auto">{effectiveIdentity.detailLine}</span>
        {#each effectiveIdentity.warnings as w (w)}
          <span class="wc-sign-warn">{w}</span>
        {/each}
      </div>
    </div>
  {/if}
  {@render signError?.()}
  {#if commitError}
    <!-- G-138: a refused commit (a hook's lint report, a signing error) stays
         here, beside the button that failed, until dismissed. -->
    <div class="wc-fail" data-testid="commit-failure" bind:this={failure}>
      <div class="wc-fail-head">
        <Icon name="warning" size={14} /><strong>Commit failed</strong>
        <button type="button" class="wc-link" onclick={() => reportOpen = true}>View report</button>
        <button type="button" class="wc-link" onclick={() => void copyText(commitError ?? '')}>Copy</button>
        <button type="button" class="icon-btn" aria-label="Dismiss the commit failure" title="Dismiss" onclick={() => ondismisserror?.()}><Icon name="x" size={12} /></button>
      </div>
      <div class="wc-summary" dir="auto">{reportSummary}</div>
    </div>
  {/if}
  {#if commitHint}<span id={hintId} class="sr-only">{commitHint}</span>{/if}
</div>

{#if reportOpen && commitError}
  <Modal title="Commit failed" width={620} onclose={() => reportOpen = false}>
    <p>Your draft is still here. Review the report before trying again.</p>
    <pre class="wc-fail-out mono" dir="ltr">{commitError}</pre>
    {#snippet footer()}
      <button type="button" class="btn" onclick={() => void copyText(commitError ?? '')}>Copy report</button>
      <button type="button" class="btn primary" data-autofocus onclick={() => reportOpen = false}>Back to draft</button>
    {/snippet}
  </Modal>
{/if}

<style>
  /* Files and diff keep the available height. On very short screens and
     long hook failures the footer scrolls independently. */
  .wp-composer {
    flex: none;
    max-block-size: 52%;
    overflow-y: auto;
    overscroll-behavior: contain;
    padding: 10px 12px;
    border-block-start: 1px solid var(--separator);
    background: var(--surface);
    font-size: var(--fs-s);
  }
  .wp-composer > * + * { margin-block-start: 8px; }
  .wp-composer.compact { padding-block: 0; }
  .wp-composer.compact > :not(.wc-resume) { display: none; }
  .wc-resume, .wc-copy {
    color: var(--accent-text);
    background: transparent;
    border: 0;
    inline-size: 100%;
    padding: 0;
    min-block-size: 32px;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
    text-align: start;
    cursor: pointer;
  }
  .wc-resume { display: flex; align-items: center; gap: 12px; min-block-size: 44px; }
  .wc-resume span { flex: 1; color: var(--text); overflow: hidden; text-overflow: ellipsis; }
  .wp-composer.editor-only { flex: 1; max-block-size: 100%; padding-block-start: 0; border: none; }
  .wc-files {
    display: flex;
    align-items: center;
    gap: 4px;
    min-block-size: 44px;
    padding: 0;
    border: none;
    background: transparent;
    color: var(--accent-text);
    cursor: pointer;
  }
  .wc-files:dir(rtl) :global(svg) { transform: scaleX(-1); }
  .wc-shortcut { display: none; }
  .wc-text:focus-within + .wc-sub .wc-shortcut { display: inline; color: var(--text); }
  .wc-text:focus-within + .wc-sub [data-testid="commit-card-included"] { display: none; }
  .wc-text {
    background: var(--surface-2);
    border: 1px solid var(--control-border);
    border-radius: var(--radius-m);
  }
  .wc-text:focus-within {
    border-color: var(--accent-text);
    box-shadow: 0 0 0 3px var(--accent-soft-strong);
  }
  .wc-text :is(.subject-input, .body-input) {
    display: block;
    width: 100%;
    border: none;
    background: transparent;
    box-shadow: none;
  }
  .wc-text :is(.subject-input, .body-input):focus { background: var(--surface); }
  .wc-text .body-input { border-block-start: 1px solid var(--separator); }
  .wc-subject {
    position: relative;
  }
  .subject-input {
    width: 100%;
    height: 32px;
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .wc-subject:has(.wc-len) .subject-input {
    padding-inline-end: 36px;
  }
  .wc-len {
    position: absolute;
    inset-block: 0;
    inset-inline-end: 8px;
    display: grid;
    place-items: center;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
    pointer-events: none;
  }
  .wc-len.over {
    color: var(--warning);
  }
  .wc-sub {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 6px;
    margin-block-end: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .wc-destination {
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .wc-chip {
    font-size: var(--fs-xs);
  }
  .wc-link {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 0;
    border: none;
    background: none;
    color: var(--accent-text);
    font: inherit;
    cursor: pointer;
  }
  .wc-link:hover:not([aria-disabled='true']) {
    text-decoration: underline;
  }
  .wc-link[aria-disabled='true'] {
    color: var(--text-dim);
    cursor: default;
  }
  .wc-actions,
  .wc-commit-group {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    align-items: center;
    gap: 6px;
    flex-shrink: 0;
  }
  .wc-commit-group { margin-inline-start: auto; }
  .wc-commit {
    gap: 6px;
  }
  .body-input {
    width: 100%;
    min-height: 32px;
    max-height: 18dvh;
    resize: vertical;
  }
  .wc-preview {
    max-height: 6em;
    overflow: auto;
    overflow-wrap: anywhere;
    margin-block-end: 0;
    white-space: pre-wrap;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .amend-warn {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    color: var(--text);
    font-size: var(--fs-s);
  }
  .amend-warn :global(svg) {
    flex-shrink: 0;
    margin-block-start: 2px;
    color: var(--warning);
  }
  .wc-sign-id {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    border: 1px solid var(--separator);
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .wc-sign-id.warn {
    background: var(--warning-soft);
    border-color: color-mix(in srgb, var(--warning) 35%, var(--separator));
    color: var(--text);
  }
  .wc-sign-id :global(svg) {
    flex-shrink: 0;
    margin-block-start: 2px;
    color: var(--accent-text);
  }
  .wc-sign-id.warn :global(svg) {
    color: var(--warning);
  }
  .wc-sign-id-copy {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-inline-size: 0;
    overflow-wrap: anywhere;
  }
  .wc-sign-warn {
    color: var(--warning);
  }
  .wc-fail {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    background: var(--danger-soft);
    color: var(--text);
    font-size: var(--fs-s);
  }
  .wc-fail-head {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .wc-fail-head strong {
    flex: 1;
  }
  .wc-fail-head :global(svg) {
    color: var(--danger);
  }
  .wc-fail-out {
    margin: 0;
    padding: 10px;
    border: 1px solid var(--separator);
    border-radius: var(--radius-m);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    font-size: var(--fs-s);
  }
  .wc-summary { overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
  .wc-actions .draft-btn { margin-inline-end: auto; }
  /* A second row of actions pushes Commit out of view on a phone on its
     side. Keep its full label and the destination above it. */
  @container wip (max-width: 490px) {
    .wp-composer { padding: 6px 8px; max-block-size: max(52%, min(194px, 66%)); }
    .wp-composer > * + * { margin-block-start: 4px; }
    .wc-agent { display: none; }
    .wc-actions, .wc-commit-group { gap: 4px; }
    .wc-btn { padding-inline: 8px; }
  }
  @container wip (max-width: 380px) {
    .draft-btn > span, .wc-commit :global(svg) { display: none; }
    .draft-btn { justify-content: center; min-inline-size: 44px; }
  }
  @media (max-width: 1024px), (pointer: coarse) {
    .subject-input {
      font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */
      height: 44px;
    }
    .body-input {
      font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */
      line-height: 1.45;
    }
    .wc-btn,
    .wc-link,
    .wc-more {
      min-height: 44px;
    }
    .wc-btn {
      font-size: var(--fs-l);
    }
    .wc-more {
      min-width: 44px;
    }
  }
</style>
