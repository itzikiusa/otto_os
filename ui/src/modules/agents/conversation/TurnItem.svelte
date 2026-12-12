<script lang="ts" module>
  const FULL_TIME_FMT = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'medium' });
  // Hoisted out of per-turn instances so long chats don't recompile regexes up to 300x.
  const IMAGE_LINE = /^(?:\[Image:\s*(.+?)\]|(file:\/\/(?:localhost)?\/[^\s]+\.(?:png|jpe?g|gif|webp|svg|avif|bmp)(?:[?#][^\s]*)?))\s*$/gim;
  const PEER_MESSAGE_RE = /^\[Message from (?:session\s+)?([^\]]+)\]:?\s*([\s\S]*)$/i;
  const PAREN_ID_RE = /\(([A-Za-z0-9_-]{6,})\)\s*$/;
  const STRIP_PAREN_ID_RE = /\s*\([A-Za-z0-9_-]{6,}\)\s*$/;
  const FILE_URI_RE = /^file:\/\//i;
  function fmtFullTime(ts: string | null | undefined): string {
    if (!ts) return '';
    const d = new Date(ts);
    return Number.isNaN(d.getTime()) ? '' : FULL_TIME_FMT.format(d);
  }
</script>

<script lang="ts">
  // One render item of the chat — two speakers, told apart at a glance:
  //   • You: a right-aligned BLUE bubble (accent tint) with the time, Copy and
  //     "Edit & resend" under it.
  //   • The agent: a GREEN identity — its mark in a green disc + name + model +
  //     time — and the response on a faint green surface hanging off a green
  //     rail. A settled response keeps its FIRST and FINAL message visible and
  //     folds the work between them (tool groups, narration, plan snapshots)
  //     into "Worked for 2m 7s · 7 steps ›" (t3code); a live one stays flat.
  //     Under it: the changed-files card and a footer with duration, model and
  //     where the tokens went (in · thinking · out · cache).
  // Thinking is its own violet, italic marker — never mistaken for the answer.
  // Per-turn system notes stay a chip that expands in place.
  import { copyTextOrThrow } from '../../../lib/clipboard';
  import { fileUriToPath } from '../../../lib/fileUri';
  import { getContext } from 'svelte';
  import { toastError } from '../../../lib/toastError';
  import Icon, { type IconName } from '../../../lib/components/Icon.svelte';
  import ProviderIcon from '../../../lib/components/ProviderIcon.svelte';
  import AgentChip from '../../../lib/components/AgentChip.svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import Markdown from './Markdown.svelte';
  import WorkSteps from './WorkSteps.svelte';
  import TasksBlock from './TasksBlock.svelte';
  import ImageBlock from './ImageBlock.svelte';
  import LocalImageThumb from './LocalImageThumb.svelte';
  import ThinkingMarker from './ThinkingMarker.svelte';
  import UsageLine from './UsageLine.svelte';
  import ChangedFiles from './ChangedFiles.svelte';
  import { transcript } from '../../../lib/stores/transcript.svelte';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import { router } from '../../../lib/router.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { changedFiles, fmtClock, fmtDuration, foldResponse, foldStats, joinThinkingText, providerName, segment, type RenderItem, type Segment } from './format';
  import type { Artifact, SystemNote } from '../../../lib/api/types';
  import { CONV_CTX, type ConvContext } from './context';

  interface Props {
    item: RenderItem;
    /** True for the newest response while the agent works on it (flat, step groups start open). */
    live?: boolean;
    /** Newest response of a session that is still alive: calls without a
     *  result are in progress / waiting on you, not interrupted. */
    active?: boolean;
    /** Stopped on its open call, waiting for you (permission / question). */
    waiting?: boolean;
    /** Inside a subagent card — no attribution header, tighter chrome. */
    nested?: boolean;
    /** Matches the conversation search (soft highlight) / is the current match. */
    hit?: boolean;
    current?: boolean;
    /** Threads' calm chrome: no agent badge, token usage only on hover/focus,
     *  and the model only where it changed (`showModel`). Agents keeps it all. */
    quiet?: boolean;
    showModel?: boolean;
  }
  let {
    item,
    live = false,
    active = live,
    waiting = false,
    nested = false,
    hit = false,
    current = false,
    quiet = false,
    showModel = true,
  }: Props = $props();

  // Copy: built on click so long chats don't allocate/join strings per turn on every delta.
  const hasCopyText = $derived(
    item.blocks.some(
      (b) =>
        (b.kind === 'text' && b.md.trim().length > 0) ||
        b.kind === 'tool_call' ||
        (b.kind === 'queued' && b.op === 'enqueue'),
    ),
  );
  const hasPromptText = $derived(
    item.role === 'user' && item.blocks.some((b) => b.kind === 'text' && b.md.trim().length > 0),
  );
  function buildCopyText(): string {
    const parts: string[] = [];
    for (const b of item.blocks) {
      if (b.kind === 'text') parts.push(b.md.trim());
      else if (b.kind === 'tool_call') parts.push(`[${b.name}] ${b.title}`.trim());
      else if (b.kind === 'queued' && b.op === 'enqueue') parts.push(`Queued: ${b.text}`);
    }
    return parts.filter(Boolean).join('\n\n');
  }
  function buildPromptText(): string {
    return item.role === 'user'
      ? item.blocks.flatMap((b) => (b.kind === 'text' ? [b.md] : [])).join('\n\n').trim()
      : '';
  }
  interface ParsedUserText {
    md: string;
    images: string[];
    peerSender: string | null;
    peerSessionId: string | null;
  }

  function resolvePeerSessionId(sender: string): string | null {
    const paren = PAREN_ID_RE.exec(sender);
    if (paren?.[1]) return paren[1];
    const clean = sender.trim();
    const byId = ws.getSession(clean);
    if (byId) return byId.id;
    const lower = clean.toLowerCase();
    const byTitle = ws.sessions.find((s) => s.title.toLowerCase() === lower);
    return byTitle?.id ?? null;
  }

  function parseUserBlock(rawMd: string): ParsedUserText {
    let working = rawMd;
    let peerSender: string | null = null;
    let peerSessionId: string | null = null;
    const pm = PEER_MESSAGE_RE.exec(working.trim());
    if (pm) {
      const rawSender = pm[1]!.trim();
      peerSessionId = resolvePeerSessionId(rawSender);
      peerSender = rawSender.replace(STRIP_PAREN_ID_RE, '').trim() || rawSender;
      working = pm[2] ?? '';
    }
    const images: string[] = [];
    const rest = working.replace(IMAGE_LINE, (_m, bracketPath?: string, fileUrl?: string) => {
      const raw = (bracketPath ?? fileUrl ?? '').trim();
      if (raw) {
        images.push(FILE_URI_RE.test(raw) ? fileUriToPath(raw) : raw);
      }
      return '';
    });
    return {
      md: images.length || peerSender ? rest.trim() : working,
      images,
      peerSender,
      peerSessionId,
    };
  }

  function openPeerSession(id: string): void {
    ws.openSession(id);
    router.go(router.module === 'threads' ? `threads/${encodeURIComponent(id)}` : `agents/${encodeURIComponent(id)}`);
  }
  async function copyTurn(): Promise<void> {
    const text = buildCopyText();
    if (!text) return;
    try {
      await copyTextOrThrow(text);
      toasts.info('Copied', item.role === 'user' ? 'Your message' : 'The response');
    } catch (e) {
      toastError('Couldn’t copy to the clipboard', e);
    }
  }
  const ctx = getContext<ConvContext>(CONV_CTX);

  const segs = $derived(segment(item.blocks));
  const showSystem = $derived(transcript.showSystem);
  const isCodex = $derived(ctx.provider === 'codex');
  const agentName = $derived(providerName(ctx.provider));
  let localSystem = $state(false);
  const sysOpen = $derived(ctx.detail?.('system:' + item.id) ?? localSystem);
  function toggleSystem(): void {
    if (ctx.setDetail) ctx.setDetail('system:' + item.id, !sysOpen);
    else localSystem = !sysOpen;
  }
  const sysNotes = $derived<SystemNote[]>(item.system);
  const visibleBlocks = $derived(
    segs.filter((s) => {
      if (s.kind !== 'block') return true;
      const b = s.block;
      if (b.kind === 'queued') return b.op === 'enqueue' && ctx.queuedLive.includes(b.text) && (showSystem || !b.injected);
      if (b.kind === 'notice') return showSystem;
      return true;
    }),
  );
  // Live / waiting responses stay flat: the reader follows the work as it happens.
  const fold = $derived(nested || live || waiting ? null : foldResponse(visibleBlocks));
  /** Your own open / close of this fold; null follows "Show all work". */
  let localFold = $state<boolean | null>(null);
  const foldPref = $derived(ctx.detail?.('fold:' + item.id) ?? localFold);
  const foldShown = $derived(!!fold && (current || ctx.revealId === item.id || (foldPref ?? !!ctx.expandAll)));
  function toggleFold(): void {
    const next = !foldShown;
    if (!next && ctx.revealId === item.id) ctx.revealId = null;
    if (ctx.setDetail) ctx.setDetail('fold:' + item.id, next);
    else localFold = next;
  }
  const stats = $derived(fold ? foldStats(fold.body) : null);
  const firstStepsIdx = $derived(visibleBlocks.findIndex((s) => s.kind === 'steps'));
  const lastTextIdx = $derived(visibleBlocks.findLastIndex((s) => s.kind === 'block' && s.block.kind === 'text'));
  // Only the response's LAST plan snapshot starts open; earlier ones fold.
  const lastTasks = $derived(visibleBlocks.findLast((s) => s.kind === 'block' && s.block.kind === 'tasks') ?? null);
  // The first thinking marker carries the response's thinking-token count.
  const firstThink = $derived(visibleBlocks.find((s) => s.kind === 'steps' && s.steps.every((b) => b.kind === 'thinking')) ?? null);
  const changed = $derived(item.role === 'assistant' && !nested && !live ? changedFiles(item.blocks) : []);
  const clock = $derived(fmtClock(item.ts));
  const fullTime = $derived(fmtFullTime(item.ts));
  const workedFor = $derived(item.duration_ms != null ? `Worked for ${fmtDuration(item.duration_ms)}` : 'Worked');
  const revealMatch = $derived(current || ctx.revealId === item.id);

  function artifactIcon(a: Artifact): IconName {
    return a.kind === 'pr' ? 'pr' : a.kind === 'image' ? 'image' : a.kind === 'url' ? 'link' : a.kind === 'report' ? 'note' : 'file';
  }
  function openArtifact(a: Artifact): void {
    if (a.url) ctx?.openUrl?.(a.url);
    else if (a.path) ctx?.openPreview?.({ kind: 'file', path: a.path });
  }
</script>

{#snippet pendingChip(text: string)}
  <div class="pending" data-pending title="Sent while the agent was busy — the CLI delivers it when the current turn ends">
    <Icon name="clock" size={12} />
    <span class="pending-label">Queued</span>
    <span class="pending-text">{text}</span>
  </div>
{/snippet}

{#snippet sysChip()}
  {#if sysNotes.length}
    <button class="sys-chip" class:on={sysOpen} onclick={toggleSystem} aria-expanded={sysOpen || showSystem} title="System notes attached to this turn (reminders, hooks, attachments)">
      <Icon name="info" size={12} /> {sysNotes.length} system
    </button>
  {/if}
{/snippet}

{#snippet seg(s: Segment, i: number)}
  {#if s.kind === 'steps'}
    {#if s.steps.every((b) => b.kind === 'thinking')}
      <ThinkingMarker
        count={s.steps.reduce((n, b) => n + (b.kind === 'thinking' ? b.count : 0), 0)}
        text={joinThinkingText(s.steps)}
        tokens={s === firstThink ? (item.usage?.thinking_tokens ?? null) : null}
        {agentName}
      />
    {:else}
      <WorkSteps steps={s.steps} durationMs={!fold && i === firstStepsIdx ? item.duration_ms : null} {live} {active} {waiting} forceOpen={revealMatch} />
    {/if}
  {:else if s.block.kind === 'text'}
    <Markdown md={s.block.md} streaming={live && !fold && i === lastTextIdx} />
  {:else if s.block.kind === 'tasks'}
    <TasksBlock tasks={s.block.tasks} folded={s !== lastTasks} />
  {:else if s.block.kind === 'image'}
    <ImageBlock id={s.block.id} alt={s.block.alt} mediaType={s.block.media_type} />
  {:else if s.block.kind === 'queued'}
    {@render pendingChip(s.block.text)}
  {:else if s.block.kind === 'artifact'}
    {@const a = s.block.artifact}
    <button class="chip turn-artifact" dir="ltr" onclick={() => openArtifact(a)} title={a.url ?? a.path ?? a.label}>
      <Icon name={artifactIcon(a)} size={12} /> {a.label}
      {#if a.path && !a.url}<Icon name="eye" size={12} />{/if}
    </button>
  {:else if s.block.kind === 'notice'}
    <div class="notice" title={s.block.note.kind}>
      <Icon name="info" size={12} /> <strong>{s.block.note.title}</strong>
      {#if s.block.note.body}<span class="dim"> — {s.block.note.body.slice(0, 400)}</span>{/if}
    </div>
  {/if}
{/snippet}

<article
  class="turn {item.role}"
  class:nested
  class:live
  class:hit
  class:current
  class:quiet
  data-turn-id={item.id}
  data-role={item.role}
  aria-label={item.role === 'user' ? `You${clock ? `, ${clock}` : ''}` : `${agentName}${clock ? `, ${clock}` : ''}`}
>
  {#if item.role === 'user'}
    <div class="bubble chat-bubble-end">
      {#each item.blocks as b, i (i)}
        {#if b.kind === 'text'}
          {@const parts = parseUserBlock(b.md)}
          {#if parts.peerSender}
            {#if parts.peerSessionId}
              <button
                type="button"
                class="peer-msg-head clickable"
                onclick={() => openPeerSession(parts.peerSessionId!)}
                title="Open peer session {parts.peerSender}"
              >
                <Icon name="people" size={12} />
                <span>From <strong>{parts.peerSender}</strong> · Peer session</span>
                <Icon name="external" size={12} />
              </button>
            {:else}
              <div class="peer-msg-head">
                <Icon name="people" size={12} />
                <span>From <strong>{parts.peerSender}</strong> · Peer session</span>
              </div>
            {/if}
          {/if}
          {#if parts.md}
            <div class="user-text"><Markdown md={parts.md} emoji={false} /></div>
          {/if}
          {#if parts.images.length}
            <div class="attach" data-attachments={parts.images.length}>
              {#each parts.images as p (p)}
                <LocalImageThumb path={p} />
              {/each}
            </div>
          {/if}
        {:else if b.kind === 'image'}
          <ImageBlock id={b.id} alt={b.alt} mediaType={b.media_type} />
        {:else if b.kind === 'queued' && b.op === 'enqueue' && ctx.queuedLive.includes(b.text) && (showSystem || !b.injected)}
          {@render pendingChip(b.text)}
        {:else if b.kind === 'notice' && showSystem}
          <div class="turn-note"><Badge label={b.note.title} title={b.note.body ?? ''} /></div>
        {/if}
      {/each}
    </div>
    <div class="meta">
      {@render sysChip()}
      {#if ctx.reusePrompt && hasPromptText}
        <button class="act-btn" onclick={() => ctx.reusePrompt?.(buildPromptText())} title="Edit & resend — put this message back in the composer" aria-label="Edit and resend"><Icon name="edit" size={12} /></button>
      {/if}
      {#if hasCopyText}
        <button class="act-btn copy-btn" onclick={() => void copyTurn()} title="Copy message" aria-label="Copy message"><Icon name="copy" size={12} /></button>
      {/if}
      {#if clock}<time class="ts" datetime={item.ts ?? undefined} title={fullTime}>{clock}</time>{/if}
    </div>
  {:else}
    {#if !nested}
      <header class="agent-head">
        <span class="avatar" aria-hidden="true"><ProviderIcon provider={ctx.provider} size={13} /></span>
        <span class="agent-name">{agentName}</span>
        {#if !quiet}<AgentChip />{/if}
        {#if item.model && showModel}<span class="agent-model mono" dir="ltr" title="Model">{item.model}</span>{/if}
        {#if clock}<time class="ts" datetime={item.ts ?? undefined} title={fullTime}>{clock}</time>{/if}
      </header>
    {/if}
    <div class="resp">
      {#if isCodex && item.reasoning_steps > 0}
        <ThinkingMarker codex count={item.reasoning_steps} tokens={item.usage?.thinking_tokens ?? null} {agentName} />
      {/if}
      {#if fold}
        {#each fold.head as s, i (i)}{@render seg(s, i)}{/each}
        <div class="fold" class:open={foldShown}>
          <button class="fold-row" onclick={toggleFold} aria-expanded={foldShown} data-fold-toggle title={foldShown ? 'Hide the work' : 'Show the work: tool calls, narration and plan updates'}>
            <span class="fold-label">{workedFor}</span>
            <Icon name={foldShown ? 'chevronDown' : 'chevronRight'} size={12} />
            {#if stats}
              <span class="fold-meta">{`${stats.steps} ${stats.steps === 1 ? 'step' : 'steps'}${stats.thinking ? ` · thought ${stats.thinking}×` : ''}`}</span>
              {#if stats.failed}<span class="fold-fail">{stats.failed} failed</span>{/if}
            {/if}
          </button>
          {#if foldShown}
            <div class="fold-body">
              {#each fold.body as s, i (i)}{@render seg(s, i)}{/each}
            </div>
          {/if}
        </div>
        {#each fold.tail as s, i (i)}{@render seg(s, i)}{/each}
      {:else}
        {#each visibleBlocks as s, i (i)}{@render seg(s, i)}{/each}
      {/if}
      {#if !visibleBlocks.length && !(isCodex && item.reasoning_steps > 0)}
        <div class="dim empty">(no visible content{sysNotes.length ? ' — system notes only' : ''})</div>
      {/if}
      {#if changed.length}
        <ChangedFiles files={changed} />
      {/if}
    </div>
    <footer class="meta">
      <UsageLine usage={item.usage ?? null} durationMs={fold ? null : item.duration_ms} model={nested ? item.model : null} />
      <span class="meta-grow"></span>
      {@render sysChip()}
      {#if nested && clock}<time class="ts" datetime={item.ts ?? undefined} title={fullTime}>{clock}</time>{/if}
      {#if hasCopyText}
        <button class="act-btn copy-btn" onclick={() => void copyTurn()} title="Copy response" aria-label="Copy response"><Icon name="copy" size={12} /></button>
      {/if}
    </footer>
  {/if}
  {#if sysNotes.length && (sysOpen || showSystem)}
    <div class="sys-list" data-system-notes={sysNotes.length}>
      {#each sysNotes as n, i (i)}
        <details class="sys-note">
          <summary><span class="sys-kind mono">{n.kind}</span> {n.title}</summary>
          {#if n.body}<pre class="mono" dir="ltr">{n.body.length > 4000 ? n.body.slice(0, 4000) + '\n…' : n.body}</pre>{/if}
        </details>
      {/each}
    </div>
  {/if}
</article>

<style>
  .turn {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 10px 0;
    min-width: 0;
    scroll-margin-block: 16px;
  }
  /* While paging, the overlap is measured before moving the scroll position.
     WebKit swaps estimated heights during that move, triggering a resize
     loop. Keep the bounded history window measurable and defer the live tail. */
  :global(:not(.chat-history)) > .turn:not(.current):not(.live) {
    content-visibility: auto;
    contain-intrinsic-size: auto 180px;
    contain: layout style;
  }
  .turn.nested {
    padding: 4px 6px;
  }
  .turn.user {
    align-items: flex-end;
    padding-block: 14px 2px;
  }
  /* You: a blue bubble on the trailing side. */
  .bubble {
    max-width: min(80%, 78ch);
    background: color-mix(in srgb, var(--you) 16%, var(--surface));
    border: 1px solid color-mix(in srgb, var(--you) 34%, var(--border));
    padding: 8px 14px;
    min-width: 0;
    box-shadow: 0 1px 0 color-mix(in srgb, var(--you) 10%, transparent);
  }
  .bubble :global(.md) {
    --prose-measure: none;
  }
  .user-text {
    unicode-bidi: plaintext;
    text-align: start;
    min-width: 0;
  }
  .peer-msg-head {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    margin-block-end: 6px;
    padding: 2px 10px;
    border-radius: 999px;
    border: 1px solid color-mix(in srgb, var(--warning) 42%, var(--border));
    background: var(--warning-soft);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-xs);
    line-height: 1.3;
    max-width: 100%;
  }
  .peer-msg-head :global(svg) {
    color: var(--warning);
    flex-shrink: 0;
  }
  .peer-msg-head strong {
    font-weight: 600;
  }
  .peer-msg-head.clickable {
    cursor: pointer;
  }
  .peer-msg-head.clickable:hover {
    border-color: var(--warning);
  }
  .peer-msg-head.clickable:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 2px;
  }
  .attach {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin-block: 6px 2px;
  }
  /* The agent: green disc + name + model + time, then the response. */
  .agent-head {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-s);
    min-width: 0;
  }
  .avatar {
    display: inline-grid;
    place-items: center;
    width: 24px;
    height: 24px;
    border-radius: 50%;
    flex-shrink: 0;
    background: color-mix(in srgb, var(--agent) 18%, var(--surface));
    border: 1px solid var(--border-strong);
    color: var(--text);
  }
  .agent-name {
    font-weight: 600;
  }
  /* Quiet (Threads): usage pills appear on hover / keyboard focus only. */
  .turn.quiet .meta :global(.usage) {
    display: none;
  }
  .turn.quiet:hover .meta :global(.usage),
  .turn.quiet:focus-within .meta :global(.usage) {
    display: inline-flex;
  }
  @media (hover: none) {
    .turn.quiet .meta :global(.usage) {
      display: inline-flex;
    }
  }
  .agent-model {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
    unicode-bidi: isolate;
  }
  .ts {
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  /* The response: a faint green surface on a green rail, the avatar's column. */
  .resp {
    display: flex;
    flex-direction: column;
    gap: 6px;
    min-width: 0;
    margin-inline-start: 10px;
    padding-block: 10px 12px;
    padding-inline: 18px 16px;
    border-inline-start: 2px solid var(--border-strong);
    background: color-mix(in srgb, var(--agent) 5%, transparent);
    border-start-end-radius: var(--radius-l);
    border-end-end-radius: var(--radius-l);
  }
  .turn.nested .resp {
    border: 0;
    padding: 0;
    margin: 0;
    background: none;
  }
  /* "Worked for 2m 7s ›": the settled response's work, folded (t3code). */
  .fold {
    min-width: 0;
    margin: 2px 0;
  }
  .fold-row {
    display: flex;
    align-items: center;
    gap: 6px;
    width: 100%;
    padding: 4px 6px 6px;
    border: 0;
    border-bottom: 1px solid var(--border);
    border-radius: 0;
    background: none;
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-s);
    cursor: pointer;
    text-align: start;
    font-variant-numeric: tabular-nums;
  }
  .fold-row:hover {
    color: var(--text);
  }
  .fold-row:hover .fold-label {
    text-decoration: underline;
    text-decoration-color: var(--border-strong);
  }
  .fold-row:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
    border-radius: var(--radius-s);
  }
  .fold-label {
    color: var(--text);
    font-weight: 500;
  }
  .fold-meta {
    font-size: var(--fs-xs);
    margin-inline-start: 4px;
  }
  .fold-fail {
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--danger);
    background: var(--danger-soft);
    border-radius: 999px;
    padding: 1px 6px;
  }
  .fold-body {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding-block: 8px 6px;
    padding-inline: 12px 0;
    border-inline-start: 1px dashed var(--border-strong);
    margin-block: 4px 2px;
    margin-inline: 2px 0;
  }
  .meta {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 22px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    flex-wrap: wrap;
    padding-inline-start: 32px;
    min-width: 0;
  }
  .meta-grow {
    flex: 1;
  }
  .turn.nested .meta {
    padding-inline-start: 0;
  }
  .turn.user .meta {
    justify-content: flex-end;
    padding-inline-start: 0;
  }
  /* Quiet until wanted: the action buttons fade in on hover / keyboard focus
     (always shown on touch); facts (tokens, time) stay. */
  .act-btn {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 24px;
    height: 22px;
    background: none;
    border: 0;
    border-radius: var(--radius-s);
    padding: 0;
    color: var(--text-dim);
    cursor: pointer;
    opacity: 0;
    transition: opacity var(--dur-fast);
  }
  .turn:hover .act-btn,
  .turn:focus-within .act-btn {
    opacity: 1;
  }
  @media (hover: none) {
    .act-btn {
      opacity: 1;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .act-btn {
      transition: none;
    }
  }
  .act-btn:hover {
    color: var(--text);
    background: var(--hover);
  }
  .act-btn:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 1px;
  }
  .turn.hit .bubble,
  .turn.hit .resp {
    box-shadow: 0 0 0 2px var(--warning-soft);
  }
  .turn.current .bubble,
  .turn.current .resp {
    box-shadow: 0 0 0 2px var(--status-warn);
  }
  .sys-chip {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    background: none;
    border: 1px solid var(--border);
    border-radius: 999px;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    padding: 0 6px;
    height: 18px;
    cursor: pointer;
  }
  .sys-chip:hover,
  .sys-chip.on {
    color: var(--text);
    border-color: var(--border-strong);
  }
  .sys-list {
    display: flex;
    flex-direction: column;
    gap: 2px;
    width: 100%;
  }
  .turn.user .sys-list {
    align-self: flex-end;
    max-width: min(80%, 78ch);
  }
  .sys-note {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    background: var(--surface-2);
    border: 1px dashed var(--border);
    border-radius: var(--radius-s);
    padding: 2px 8px;
  }
  .sys-note summary {
    cursor: pointer;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .sys-kind {
    font-size: var(--fs-xs);
    opacity: 0.8;
  }
  .sys-note pre {
    margin: 4px 0 2px;
    font-size: var(--fs-xs);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    max-height: 260px;
    overflow: auto;
    text-align: start;
  }
  .pending {
    display: flex;
    align-items: baseline;
    gap: 8px;
    align-self: stretch;
    padding: 6px 10px;
    border-radius: var(--radius-m);
    background: var(--warning-soft);
    border: 1px dashed color-mix(in srgb, var(--warning) 55%, var(--border));
    color: var(--text);
    font-size: var(--fs-s);
    min-width: 0;
  }
  .pending :global(svg) {
    color: var(--warning);
    align-self: center;
    flex-shrink: 0;
  }
  .pending-label {
    font-weight: 600;
    color: var(--warning);
    white-space: nowrap;
  }
  .pending-text {
    overflow-wrap: anywhere;
    min-width: 0;
  }
  .turn-note { align-self: flex-start; max-inline-size: 100%; }
  .turn-artifact {
    align-self: flex-start;
    color: var(--text);
    unicode-bidi: isolate;
  }
  .turn-artifact:hover {
    border-color: var(--border-strong);
  }
  .notice {
    display: flex;
    align-items: baseline;
    gap: 4px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    padding: 4px 8px;
    border-inline-start: 2px solid var(--border);
    overflow-wrap: anywhere;
  }
  .empty {
    font-size: var(--fs-s);
  }
  /* A narrow pane: the response hugs the edge, the rail stays. */
  @container (max-width: 480px) {
    .resp {
      margin-inline-start: 4px;
      padding-inline: 10px 8px;
    }
    .meta {
      padding-inline-start: 16px;
    }
    .bubble {
      max-width: 92%;
    }
  }
</style>
