<script module lang="ts">
  import { getDateTimeFormat } from '../../lib/intlCache';
  // Hoisted once per module — avoids allocating a TextDecoder/DateTimeFormat per event.
  const utf8Decoder = new TextDecoder();
  const eventTimeFmt = getDateTimeFormat(undefined, { timeStyle: 'medium' });

  function formatEventTime(iso: string): string {
    const d = new Date(iso);
    return Number.isNaN(d.getTime()) ? iso : eventTimeFmt.format(d);
  }

  function decodeTerminalBase64(data: string): string {
    try {
      const bin = atob(data);
      const bytes = new Uint8Array(bin.length);
      for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
      return utf8Decoder
        .decode(bytes)
        .replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, '')
        .replace(/\x1b\][^\x07]*(?:\x07|\x1b\\)/g, '');
    } catch {
      return 'Terminal text couldn’t be decoded.';
    }
  }
</script>

<script lang="ts">
  import {onMount, tick} from 'svelte';
  import {recapStateLabel, sentenceCase} from '../../lib/labels';
  import {pollWhileVisible} from '../../lib/poll';
  import type {RecapDetail, RecapDraft, RecapEventData, RecapRevision} from '../../lib/api/room-recap-types';
  import {recapRequest, recapExportStream} from './recap-client';
  import {confirmer} from '../../lib/confirm.svelte';
  import {copyTextOrThrow} from '../../lib/clipboard';
  import {formatBytes} from '../../lib/metric-format';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Tabs, {type TabItem} from '../../lib/components/Tabs.svelte';
  import {router} from '../../lib/router.svelte';
  import {ws} from '../../lib/stores/workspace.svelte';
  import {loadErrorText} from '../../lib/loadError';
  import {reviewText, type Review} from './recap-review';
  import RecapExcerpt from './RecapExcerpt.svelte';
  import RecapImage from './RecapImage.svelte';
  import {announce} from '../../lib/announce.svelte';
  import {queueRecapActionThread} from './recapThreadHandoff';
  let {recapId, transcriptOnly = false, speakers, reviews, onstartthread}: {recapId: string; reviews?: Map<string, Review>; speakers?: import('../../lib/api/room-types').RoomMember[]; transcriptOnly?: boolean; onstartthread?: () => void} = $props();
  let excerpt = $state<{seq:number; text:string} | null>(null);
  let review = $state<Review>({speakers:{}, decisions:[], accepted:[]});
  let target = $state<number | null>(null);
  async function correct(seq:number, original:string) {
    const next = await confirmer.promptText('Correct the speaker for the reviewed copy. The source timeline stays intact.', {title:'Correct speaker', initial:review.speakers[seq] ?? original, confirmLabel:'Apply correction'});
    if (live && next?.trim()) {review.speakers[seq] = next.trim().slice(0,120); copied = false;}
  }
  async function decide(seq:number) {
    const text = await confirmer.promptText('Record a decision linked to this moment in your review.', {title:'Record decision', confirmLabel:'Add decision'});
    if (live && text?.trim()) {review.decisions.push({text:text.trim(),seq}); copied = false;}
  }
  async function jump(seq:number) {
    if (loading || seq < 1 || !Number.isSafeInteger(seq)) return;
    tab = 'transcript'; target = seq;
    if (!detail?.events.some(e => e.seq === seq)) {
      previous = [...previous,after]; after = seq - 1;
      if (!await load()) return;
    }
    await tick();
    const el = document.getElementById('recap-event-'+recapId+'-'+seq);
    el?.focus(); el?.scrollIntoView({block:'nearest'});
  }
  let detail = $state<RecapDetail | null>(null), error = $state(''), actionError = $state(''), loading = $state(true), busy = $state(false), copied = $state(false), cancelling = $state(false), exporting = $state(false);
  // a11y-6-01: status and error edges are announced; the visible lines are not live regions.
  const summaryRunning = $derived(['queued', 'running'].includes(detail?.metadata.summary_status ?? ''));
  const summaryError = $derived(detail?.metadata.summary_error ?? '');
  $effect(() => { if (summaryRunning) announce('Codex is preparing a draft…'); });
  $effect(() => { if (summaryError) announce(summaryError, {assertive: true}); });
  $effect(() => { if (actionError) announce(actionError, {assertive: true}); });
  // A failed refresh over a loaded recap is LoadState's stale bar ("Couldn’t
  // refresh this recap — …" + Retry), which announces itself (ux-design-6w1-01).
  let tab = $state<'transcript' | 'activity' | 'summary'>('transcript'), after = $state(0), previous = $state<number[]>([]);
  const RECAP_TABS: TabItem<'transcript' | 'activity' | 'summary'>[] = [
    {id: 'transcript', label: 'Transcript'},
    {id: 'activity', label: 'Activity & screens'},
    {id: 'summary', label: 'Summary'},
  ];
  let live = true, request = 0, loadingBody = false, copiedTimer: ReturnType<typeof setTimeout> | null = null;
  let exportAbort: AbortController | null = null;
  const exportTimers = new Map<ReturnType<typeof setTimeout>, string>();
  let revision: RecapRevision | null = null, loadedAfter: number | null = null;
  $effect(() => { void detail?.draft; copied = false; if (copiedTimer) { clearTimeout(copiedTimer); copiedTimer = null; } });
  onMount(() => {
    const id = recapId;
    const existing = reviews?.get(id);
    if (existing) review = existing;
    const poller = pollWhileVisible(signal => busy ? undefined : poll(signal), {ms: 4000});
    return () => {
      if (reviews) {
        if (review.decisions.length || Object.keys(review.speakers).length || review.accepted.length) reviews.set(id, $state.snapshot(review));
        else reviews.delete(id);
      }
      live = false; request++; poller.stop();
      exportAbort?.abort(); exportAbort = null;
      if (copiedTimer) { clearTimeout(copiedTimer); copiedTimer = null; }
      for (const [timer, url] of exportTimers) { clearTimeout(timer); URL.revokeObjectURL(url); }
      exportTimers.clear();
    };
  });
  function readRevision(signal?: AbortSignal) {
    return recapRequest<RecapRevision>(`/room-recaps/${encodeURIComponent(recapId)}/revision`, undefined, signal);
  }
  function sameBody(a: RecapRevision, b: RecapRevision) {
    return a.events_revision === b.events_revision && a.draft_revision === b.draft_revision;
  }
  async function poll(signal?: AbortSignal) {
    if (loadingBody) return;
    if (!detail || !revision || loadedAfter !== after) return load(!detail, signal);
    const seq = ++request;
    try {
      const next = await readRevision(signal);
      if (!live || seq !== request) return;
      // Older complete pages are immutable. Refresh the current tail when it
      // grows, including the exact full-page boundary that exposes Next events.
      if (next.draft_revision !== revision.draft_revision ||
          (next.events_revision !== revision.events_revision && detail.next_cursor === null)) {
        return load(false, signal, next);
      }
      detail = {...detail, metadata: next.metadata};
      revision = next;
      error = '';
    } catch (e) {
      if (live && seq === request) error = loadErrorText(e);
      return false;
    }
  }
  async function load(showLoading = true, signal?: AbortSignal, knownRevision?: RecapRevision) {
    if (showLoading) loading = true;
    loadingBody = true;
    const seq = ++request, requestedAfter = after;
    try {
      let before = knownRevision ?? await readRevision(signal);
      // A changed archive may race the body request. Retry once, then leave the
      // body unacknowledged so the next visible tick recovers without a loop.
      for (let attempt = 0; attempt < 2; attempt++) {
        if (!live || seq !== request) return false;
        const value = await recapRequest<RecapDetail>(`/room-recaps/${encodeURIComponent(recapId)}?after=${requestedAfter}&limit=100${transcriptOnly ? "&transcript_only=true" : ""}`, undefined, signal);
        if (!live || seq !== request) return false;
        const latest = await readRevision(signal);
        if (!live || seq !== request) return false;
        if (sameBody(before, latest)) {
          detail = {...value, metadata: latest.metadata};
          revision = latest;
          loadedAfter = requestedAfter;
          error = '';
          return true;
        }
        if (attempt === 1) {
          detail = value;
          revision = null;
          loadedAfter = requestedAfter;
          error = '';
        }
        before = latest;
      }
      return true;
    } catch (e) {
      if (live && seq === request) error = loadErrorText(e);
      return false;
    } finally {
      if (seq === request) { loading = false; loadingBody = false; }
    }
  }
  // Memoize decoded terminal text by event seq so metadata polls never re-run
  // base64 + UTF-8 + ANSI stripping on already-decoded events.
  const terminalCache = new Map<number, string>();
  $effect(() => {
    void recapId;
    terminalCache.clear();
  });

  function terminalText(seq: number, data: string): string {
    const hit = terminalCache.get(seq);
    if (hit !== undefined) return hit;
    const text = decodeTerminalBase64(data);
    if (terminalCache.size >= 400) terminalCache.clear();
    terminalCache.set(seq, text);
    return text;
  }

  // Codex UX #127: state-aware privacy copy reflecting what is local-only vs
  // what generating a Codex summary will actually transmit.
  const summarySourcesList = $derived(
    detail?.metadata.speech_available
      ? 'captured speech, room chat, terminal text, and representative shared-screen samples'
      : 'captured room chat, terminal text, and representative shared-screen samples (no speech transcript in this archive)',
  );
  const summaryPrivacyNote = $derived(
    !detail
      ? ''
      : ['queued', 'running'].includes(detail.metadata.summary_status)
        ? `Sending ${summarySourcesList} to Codex using your ChatGPT subscription. Your local archive stays on this Mac.`
        : detail.draft
          ? `This draft was generated by Codex from ${summarySourcesList}. Your full archive stays local on this Mac.`
          : `Everything in this archive stays local on this Mac until you generate a summary, which sends ${summarySourcesList} to Codex using your ChatGPT subscription.`,
  );

  async function generate() {
    const sourcesText = detail?.metadata.speech_available
      ? 'captured speech, room chat, terminal text, and representative shared-screen samples'
      : 'captured room chat, terminal text, and representative shared-screen samples (no speech transcript in this archive)';
    if (
      !(await confirmer.ask(
        `Send ${sourcesText} to Codex using your ChatGPT subscription to create a draft. This uses your subscription allowance. Not every saved image is included; the draft reports coverage. The local archive remains available if generation fails.`,
        { title: 'Generate recap summary?', confirmLabel: 'Generate summary' },
      ))
    ) {
      return;
    }
    busy = true;
    actionError = '';
    try {
      await recapRequest(`/room-recaps/${recapId}/summary`, {});
      tab = 'summary';
      await load(false);
    } catch (e) {
      actionError = `Couldn’t start the summary. ${loadErrorText(e)}`;
    } finally {
      busy = false;
    }
  }
  async function cancel() { cancelling = true; try { await recapRequest(`/room-recaps/${recapId}/summary`, undefined, undefined, 'DELETE'); await load(false); } catch { actionError = 'Couldn’t cancel generation. Try again.'; } finally { cancelling = false; } }
  async function exportArchive() {
    if (exporting) { exportAbort?.abort(); return; }
    exporting = true;
    actionError = '';
    const ac = new AbortController();
    exportAbort = ac;
    try {
      const res = await recapExportStream(`/room-recaps/${recapId}/export`, `room-recap-${recapId}.jsonl`, ac.signal);
      if (res.revokeUrl) {
        const url = res.revokeUrl;
        const timer = setTimeout(() => { exportTimers.delete(timer); URL.revokeObjectURL(url); }, 30000);
        exportTimers.set(timer, url);
      }
    } catch (e) {
      if (!(e instanceof Error && e.name === 'AbortError')) actionError = 'Couldn’t export the recap timeline. Try again.';
    } finally {
      if (exportAbort === ac) exportAbort = null;
      exporting = false;
    }
  }
  function draftText(draft: RecapDraft) {return reviewText(draft, review);}
  async function copyDraft() { if (!detail?.draft) return; try { await copyTextOrThrow(draftText(detail.draft)); copied = true; if (copiedTimer) clearTimeout(copiedTimer); copiedTimer = setTimeout(() => { copied = false; copiedTimer = null; }, 2500); } catch { actionError = 'Couldn’t copy the draft. Select the text and copy it manually.'; } }
  function activity(payload: RecapEventData): string {
    switch (payload.type) {
      case 'capture': return `Capture ${recapStateLabel(payload.state).toLowerCase()}${payload.reason ? `: ${payload.reason}` : ''}`;
      case 'participants': return `Participants: ${payload.members.map(m => m.name).join(', ')}`;
      case 'presentation': return `${payload.operation}: ${payload.presentation.title}`;
      case 'annotation': return `${payload.annotation.tool} annotation on source ${payload.annotation.source_id}`;
      case 'annotations_cleared': return 'Shared-screen annotations cleared';
      case 'annotation_removed': return 'Shared-screen annotation removed';
      case 'audio_pending': return `Transcribing ${payload.member_name}’s audio…`;
      default: return '';
    }
  }
  function startThreadFromAction(action: string) {
    if (!detail) return;
    queueRecapActionThread({ sessionTitle: detail.metadata.session_title, action, overview: detail.draft?.overview, workspaceId: ws.currentId });
    onstartthread?.();
    router.go('threads');
  }
</script>
<div class="recap-panel">
  <LoadState what="this recap" variant="compact" {loading} {error} empty={!detail} onretry={() => load()}>
  {#if actionError}<p class="error">{actionError}</p>{/if}
  {#if detail}
    <div class="recap-heading"><div><strong>{detail.metadata.session_title}</strong><p>{recapStateLabel(detail.metadata.status)} · {formatBytes(detail.metadata.bytes_used)} of {formatBytes(detail.metadata.quota_bytes)}</p></div><button class="btn small" disabled={loading} onclick={() => load()}>Refresh</button><button class="btn small" title="Download the event timeline as NDJSON (.jsonl)" onclick={exportArchive}>{exporting ? 'Cancel export' : 'Export timeline'}</button></div>
    {#if !detail.metadata.speech_available}<p class="coverage">Speech is unavailable: {detail.metadata.speech_error ?? 'The archive contains available room activity only.'}</p>{/if}
    {#if transcriptOnly}<p class="hint">Transcript only · Speech, room chat and gaps. Some pages may contain only excluded events.</p>
    {:else}<div class="recap-tabs"><Tabs label="Recap sections" idBase="recap-sec" tabs={RECAP_TABS} value={tab} onchange={(v) => (tab = v)} /></div>{/if}
    {#if review.decisions.length}
      <h3>Confirmed decisions</h3>
      {#each review.decisions as decision,i}
        <p><button class="btn small" onclick={() => jump(decision.seq)}>#{decision.seq}</button> {decision.text}
          <button class="btn small" onclick={() => {review.decisions.splice(i,1); copied=false;}}>Undo</button></p>
      {/each}
    {/if}
    {#if tab === 'summary'}
      <p class="hint">{summaryPrivacyNote}</p>
      <div class="summary-actions">{#if ['queued', 'running'].includes(detail.metadata.summary_status)}<p>Codex is preparing a draft…</p><button class="btn" disabled={cancelling} onclick={cancel}>{cancelling ? 'Canceling…' : 'Cancel generation'}</button>{:else}<button class="btn" disabled={busy} onclick={generate}>{detail.draft ? 'Regenerate summary…' : 'Generate summary…'}</button>{/if}</div>
      {#if detail.metadata.summary_error}<p class="error">{detail.metadata.summary_error}</p>{/if}
      {#if detail.metadata.summary_error?.includes('3 MiB')}<p class="coverage">This timeline is larger than the 3 MiB automatic summary limit. Use Export timeline (.jsonl) above to download and summarize sections directly.</p>{/if}
      {#if detail.draft}<article class="draft"><header><strong>Codex draft</strong><button class="btn small" onclick={copyDraft}>{copied ? 'Copied' : 'Copy reviewed draft'}</button></header><p>{detail.draft.overview}</p>
        <p class="hint">Copy the reviewed draft before leaving this page to keep your changes. The archive and timeline export retain the original evidence.</p>
        {#each [{title: 'Draft decisions', items: detail.draft.decisions, isActions: false}, {title: 'Proposed actions', items: detail.draft.actions.filter(a => !review.accepted.includes(a)), isActions: true}, {title:'Accepted commitments',items:detail.draft.actions.filter(a => review.accepted.includes(a)),isActions:true}, {title: 'Open questions', items: detail.draft.open_questions, isActions: false}, {title: 'Coverage', items: detail.draft.coverage, isActions: false}] as group}<h3>{group.title}</h3>{#if group.items.length}<ul>{#each group.items as item}<li class:action-item={group.isActions}><span>{item}</span>{#if group.isActions}
          <button class="btn small" onclick={() => {review.accepted = review.accepted.includes(item) ? review.accepted.filter(a => a!==item) : [...review.accepted,item]; copied = false;}}>{review.accepted.includes(item) ? 'Move to proposed' : 'Accept commitment'}</button>
          <button type="button" class="btn small ghost" data-testid="recap-action-start-thread" title="Open a new thread prefilled with this action" onclick={() => startThreadFromAction(item)}><Icon name="threads" size={12} /> Start thread</button>{/if}</li>{/each}</ul>{:else}<p>None recorded.</p>{/if}{/each}
        <p class="hint">Source events: {detail.draft.source_event_ids.join(', ') || 'Not supplied'}</p>
        {#if detail.metadata.summary_through_seq !== null && detail.metadata.last_seq > detail.metadata.summary_through_seq}<p class="coverage">New activity arrived after this draft. Generate again to include it.</p>{/if}
      </article>{:else}<p>No summary yet. Your transcript and activity remain available independently.</p>{/if}
    {:else}
      <p class="hint">Archive events {detail.events[0]?.seq ?? 0}–{detail.events.at(-1)?.seq ?? 0}. Speech and room activity are paginated; Export timeline downloads the full event journal (.jsonl).</p>
      <div class="events">{#each detail.events as event (event.seq)}{@const payload = event.payload}
        {#if tab === 'activity' || ['speech', 'chat', 'terminal', 'gap', 'capture', 'audio_pending'].includes(payload.type)}<article id={`recap-event-${recapId}-${event.seq}`} tabindex="-1" class:target={target === event.seq} class:gap={payload.type === 'gap'}>
          <header><span>#{event.seq} · {formatEventTime(event.created_at)}</span><span>{sentenceCase(payload.type)}</span></header>
          {#if payload.type === 'speech'}
            {@const proposed = speakers?.find(m => m.id === payload.member_id)?.recap_speaker}
            {#if proposed && proposed !== (review.speakers[event.seq] ?? payload.member_name)}
              <button class="btn small" onclick={() => {review.speakers[event.seq] = proposed; copied = false;}}>Apply participant correction · {proposed}</button>
            {/if}
            <strong>{review.speakers[event.seq] ?? payload.member_name}</strong> <button class="btn small" onclick={() => correct(event.seq,payload.member_name)}>Correct speaker…</button>{#each payload.segments as segment}<p>{segment.text}</p>{/each}
          {:else if payload.type === 'chat'}<strong>{payload.message.name}</strong><p>{payload.message.text}</p>
          {:else if payload.type === 'terminal'}<pre>{terminalText(event.seq, payload.data_base64)}</pre>
          {:else if payload.type === 'screen'}<strong>{payload.title}</strong><p>{payload.text || 'No readable text detected; inspect the saved sample.'}</p><RecapImage {recapId} imageId={payload.image_id} title={payload.title} />
          {:else if payload.type === 'gap'}<p><strong>Coverage gap:</strong> {payload.reason}</p>
          {:else}<p>{activity(payload)}</p>{/if}
          {#if payload.type === 'speech' || payload.type === 'chat'}
            {@const text = payload.type === 'speech' ? payload.segments.map(s => s.text).join(' ') : payload.message.text}
            <div class="summary-actions">
              <button class="btn small" onclick={() => decide(event.seq)}>Record decision…</button>
              <button class="btn small" onclick={() => excerpt = {seq:event.seq,text}}>Redact for a task…</button>
            </div>
          {/if}
        </article>{/if}
      {/each}</div>
      {#if !detail.events.length}<p>No accepted activity yet.</p>{/if}
      <div class="pagination"><button class="btn" disabled={!previous.length || loading} onclick={() => { after = previous.at(-1) ?? 0; previous = previous.slice(0, -1); void load(); }}>Earlier events</button><button class="btn" disabled={detail.next_cursor === null || loading} onclick={() => { previous = [...previous, after]; after = detail!.next_cursor!; void load(); }}>Next events</button></div>
    {/if}
  {/if}
  </LoadState>
</div>
{#if excerpt}<RecapExcerpt seq={excerpt.seq} text={excerpt.text} onclose={() => excerpt = null} />{/if}
<style>
  article.target {background:var(--accent-soft);}
  li.action-item {flex-wrap:wrap;overflow-wrap:anywhere;}
  .recap-panel { min-width: 0; } .recap-heading, header, .pagination, .summary-actions { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; } .recap-heading, header { justify-content: space-between; } p { white-space: pre-wrap; overflow-wrap: anywhere; line-height: 1.5; } .recap-tabs { margin-block: 12px; }
  .hint, header, .recap-heading p { font-size: var(--fs-s); color: var(--text-dim); } .error { color: var(--danger); } .coverage, .gap { background: var(--warning-soft); padding: 12px; }
  article { border-bottom: 1px solid var(--border); padding-block: 12px; } article p { margin-block: 8px; } pre { white-space: pre-wrap; overflow-wrap: anywhere; overflow: auto; max-height: 240px; padding: 12px; background: var(--surface-2); font-size: var(--fs-s); } h3 { font-size: var(--fs-m); } li { margin-block: 8px; line-height: 1.5; } li.action-item { display: flex; align-items: flex-start; justify-content: space-between; gap: 8px; } li.action-item > button { flex-shrink: 0; } .pagination { margin-block: 16px; }
</style>
