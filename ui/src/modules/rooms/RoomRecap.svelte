<script lang="ts">
  import {onDestroy, untrack} from 'svelte';
  import {recapStateLabel} from '../../lib/labels';
  import {plural} from '../../lib/plural';
  import type {RoomSnapshot, RoomAction} from '../../lib/api/room-types';
  import type {RecapCapabilities, RecapDetail} from '../../lib/api/room-recap-types';
  import type {RoomRecapAudioSource} from './room-media';
  import {RoomRecapCapture, type RecapCaptureStatus} from './recap-capture';
  import {recapRequest} from './recap-client';
  import {auth} from '../../lib/stores/auth.svelte';
  import {confirmer} from '../../lib/confirm.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import RecapSettingsModal from './RecapSettingsModal.svelte';
  import RecapPanel from './RecapPanel.svelte';
  import type {Review} from './recap-review';
  // Review notes live only for this page, including while switching modes.
  const reviews = new Map<string, Review>();
  import {loadErrorText} from '../../lib/loadError';
  import {announce} from '../../lib/announce.svelte';
  let {room, connected, send, audioSources, screenStreams}: {room: RoomSnapshot; connected: boolean; send: (action: RoomAction) => boolean; audioSources: () => ReadonlyMap<string, RoomRecapAudioSource>; screenStreams: () => ReadonlyMap<string, MediaStream>} = $props();
  let prepare = $state(false), panel = $state(false), settings = $state(false), busy = $state(false), partial = $state(false);
  /** What failed (a sentence) + why (dim), and whether it was the engine check (the only one "Retry checks" re-runs). */
  let error = $state<{what: string; detail: string; check: boolean} | null>(null);
  // A failed engine check renders as LoadState's error view (an alert that speaks itself);
  // other failures are plain lines announced here, at the edge.
  function fail(what: string, e: unknown, check: boolean) { error = {what, detail: loadErrorText(e), check}; if (!check) announce(`${what} ${error.detail}`, {assertive: true}); }
  let speechAvailable = $state(false);
  let capability = $state<RecapCapabilities | null>(null);
  let captureStatus = $state<RecapCaptureStatus>({audioSources: 0, screenSources: 0, gaps: [], speechIssue: null});
  let capture: RoomRecapCapture | null = null;
  const host = $derived(room.member_id === room.host_member_id && (!room.owner_member_id || room.member_id === room.owner_member_id));
  // Known from the snapshot (no loading state): without a recap nobody has consented.
  const consented = $derived(room.recap ? room.recap.consented_member_ids.includes(room.member_id) : false);
  // Narrow reactive dependencies so chat messages / annotations don't rerun capture.update().
  const captureRecapId = $derived(room.recap?.id ?? null);
  const captureRecapState = $derived(room.recap?.state ?? null);
  const captureRecapEpoch = $derived(room.recap?.epoch ?? -1);
  const capturePresentations = $derived(room.presentations);
  const captureMembers = $derived(room.members);
  $effect(() => {
    void room.recap?.consented_member_ids;
    void captureRecapId;
    void captureRecapState;
    void captureRecapEpoch;
    void capturePresentations;
    void captureMembers;
    const isHost = host;
    const isConnected = connected;
    const hasSpeech = speechAvailable;
    untrack(() => {
      if (isHost) {
        capture ??= new RoomRecapCapture(audioSources, screenStreams, status => captureStatus = status, () => send({type:'recap_pause'}));
        capture.update(room, isConnected, hasSpeech);
      } else {
        capture?.dispose();
        capture = null;
      }
    });
  });
  const hostRecapId = $derived(host ? (room.recap?.id ?? null) : null);
  $effect(() => {
    const id = hostRecapId;
    if (!id) { speechAvailable = false; return; }
    let live = true;
    void recapRequest<RecapDetail>(`/room-recaps/${id}?limit=1`).then(detail => { if (live) speechAvailable = detail.metadata.speech_available; }).catch(() => { if (live) speechAvailable = false; });
    return () => { live = false; };
  });
  onDestroy(() => { prepareSeq++; capture?.dispose(); });
  export async function finishCapture() { await capture?.finish(); }
  const self = $derived(room.members?.find(m => m.id === room.member_id));
  async function labelVoice() {
    const id = room.recap?.id;
    if (!id || !self) return;
    const label = (await confirmer.promptText('Everyone in the room will see this label for your microphone. The host can apply it to earlier speech when reviewing the recap.', {title:'Correct my speaker name',initial:self.recap_speaker ?? self.name,confirmLabel:'Share correction'}))?.trim();
    if (label && !destroyed && connected && room.recap?.id === id) send({type:'recap_speaker',recap_id:id,label});
  }
  function start() { capture?.prepareAudio(); send({type: 'recap_start', epoch: room.recap!.epoch}); }
  let prepareSeq = 0;
  function closePrepare() { prepareSeq++; prepare = false; busy = false; }
  /** `retry` keeps the failed check (and its focused Retry) on screen until the new answer. */
  async function openPrepare(retry = false) {
    const hasSeq = typeof prepareSeq === 'number';
    const seq = hasSeq ? ++prepareSeq : 0;
    partial = false; prepare = true; busy = true; capability = null;
    if (!retry) error = null;
    try {
      const cap = await recapRequest<RecapCapabilities>('/room-recap-capabilities');
      if (!prepare || (hasSeq && seq !== prepareSeq)) return;
      capability = cap;
      error = null;
      if (!capability.speech_ready) announce('Speech recognition is not ready. You can continue without a spoken transcript.');
    } catch (e) { if (prepare && (!hasSeq || seq === prepareSeq)) fail('Couldn’t check the local recap engines.', e, true); } finally { if (!hasSeq || seq === prepareSeq) busy = false; }
  }
  async function create() { busy = true; error = null; try { await recapRequest(`/rooms/${encodeURIComponent(room.room_id)}/recaps`, {allow_unavailable_speech: partial}); prepare = false; } catch (e) { fail('Couldn’t prepare the recap.', e, false); } finally { busy = false; } }
  // Speech-capture trouble is announced at its edge; the visible line is not a live region.
  $effect(() => { const issue = captureStatus.speechIssue; if (issue) announce(`Speech capture is paused: ${issue}`); });
  let withdrawing = false;
  let destroyed = false;
  $effect(() => () => { destroyed = true; });
  async function withdraw(): Promise<void> {
    if (!room.recap || (typeof withdrawing === 'boolean' && withdrawing) || (typeof destroyed === 'boolean' && destroyed)) return;
    const targetRoom = room.room_id;
    const targetEpoch = room.recap.epoch;
    if (!consented && !capturing) {
      send({type: 'recap_consent', epoch: targetEpoch, allow: false});
      return;
    }
    if (typeof withdrawing === 'boolean') withdrawing = true;
    let ok = false;
    try {
      const individual = room.recap.speech_only && room.host_member_id !== room.member_id;
      ok = await confirmer.ask(individual ? 'Your microphone will be excluded. Other approved microphones continue.' : 'The host stops capturing speech, chat and screens until everyone consents again.', {
        title: individual ? 'Withdraw microphone consent?' : 'Pause capture for everyone?',
        confirmLabel: individual ? 'Withdraw consent' : 'Pause capture',
        danger: true,
      });
    } finally {
      if (typeof withdrawing === 'boolean') withdrawing = false;
    }
    if (!ok || (typeof destroyed === 'boolean' && destroyed) || room.room_id !== targetRoom || !room.recap || room.recap.epoch !== targetEpoch) return;
    capture?.cancelCapture();
    send({type: 'recap_consent', epoch: targetEpoch, allow: false});
  }
  /** One always-mounted consent button: the server echo swaps its label and action
   *  instead of unmounting the focused control. */
  function consentButton() { if (consented) void withdraw(); else send({type: 'recap_consent', epoch: room.recap!.epoch, allow: true}); }
  /** One always-mounted capture toggle (Start ↔ Pause), for the same reason. */
  const capturing = $derived(room.recap?.state === 'capturing');
  const consentedNames = $derived.by(() => {
    const ids = new Set(room.recap?.consented_member_ids ?? []);
    return (room.members ?? []).filter((m) => ids.has(m.id)).map((m) => m.name).join(', ');
  });
  function captureToggle() { if (capturing) void stop(false); else start(); }
  /** The one status for capture edges (the visible lines are inserted with their text). */
  const recapAnnouncement = $derived(!room.recap ? '' : room.recap.state === 'finalizing' ? 'Recap finishing. No new content is being captured.' : room.recap.state === 'paused' ? 'Capture paused.' : `Recap ${recapStateLabel(room.recap.state).toLowerCase()}.`);
  async function stop(final: boolean) { busy = true; try { if (final) await capture?.finish(); else capture?.cancelCapture(); send({type: final ? 'recap_stop' : 'recap_pause'}); } finally { busy = false; } }
</script>
<section class="recap-banner" aria-label="Room recap">
  <!-- Always mounted (empty until a recap exists), so the first state and every
       later edge are changes to an existing region, which a screen reader speaks. -->
  <p class="sr-only" role="status">{recapAnnouncement}</p>
  {#if room.recap}
    <div class="status"><strong>Recap {recapStateLabel(room.recap.state).toLowerCase()}</strong><span>{room.recap.speech_only ? 'Approved microphones only · chat, screens and terminal excluded' : 'Saved locally by the host · speech, room activity and sampled screens'}</span></div>
    {#if room.recap.state === 'finalizing'}<p>Finishing {plural(room.recap.pending_jobs, 'accepted media job')}. No new content is being captured.</p><p class="hint">This can take up to three minutes. Withdrawing consent cancels unfinished work immediately.</p>{/if}
    {#if consented || room.recap.state === 'stopped'}<button class="btn small" disabled={!connected} onclick={labelVoice}>Speaker · {self?.recap_speaker ?? self?.name}…</button>{/if}
    {#if room.recap.reason}<p>{room.recap.reason}</p>{/if}
    {#if room.recap.state !== 'stopped'}
      <p>Consent allows the host to save your separate microphone locally. Saving room activity and screen samples also requires everyone’s consent and a separate start. {room.recap.speech_only && !host ? 'You can withdraw your microphone independently.' : 'Withdrawing pauses capture for everyone.'}</p>
      <div class="actions">
        {#if consented}<span>You consented</span>{/if}
        <button class="btn small" disabled={!connected || busy} onclick={consentButton}>{consented ? 'Withdraw consent' : 'I consent to capture'}</button>
        {#if !consented && !room.recap.speech_only}<button class="btn small" disabled={!connected || busy} onclick={() => void withdraw()}>Do not consent</button>{/if}
        {#if host && room.recap.state !== 'finalizing'}
          {#if speechAvailable && consented && !capturing && (room.recap.state === 'awaiting_consent' || room.recap.state === 'ready')}
            <button class="btn small" disabled={!connected || busy} onclick={() => {capture?.prepareAudio(); send({type: 'recap_speech_start', epoch: room.recap!.epoch});}}>Start approved microphones only</button>
          {/if}
          <button class="btn small" disabled={busy || (!capturing && (!connected || room.recap.state !== 'ready'))} title={capturing ? 'Pause immediately; unfinished speech is discarded' : undefined} onclick={captureToggle}>{capturing ? 'Pause capture' : 'Start capture'}</button>
          <button class="btn small" disabled={busy || (!capturing && !connected)} onclick={() => stop(true)}>Finish recap</button>
        {/if}
      </div>
      <p class="hint">Consented: {consentedNames || 'Waiting for everyone'}</p>
    {/if}
    {#if host}<div class="actions"><button class="btn small" onclick={() => panel = true}>Open recap</button>{#if room.recap.state === 'stopped'}<button class="btn small" onclick={() => openPrepare()}>Prepare another recap…</button>{/if}</div>
      {#if room.recap.state === 'capturing'}<p class="hint">Capturing {captureStatus.audioSources} microphone {captureStatus.audioSources === 1 ? 'source' : 'sources'} and sampling {captureStatus.screenSources} shared {captureStatus.screenSources === 1 ? 'screen' : 'screens'}. Hidden or unavailable screens have reduced coverage.</p>
        {#if captureStatus.speechIssue}<p class="speech-issue">Speech capture is paused: {captureStatus.speechIssue}</p><button class="btn small" onclick={() => capture?.resumeAudio()}>Resume speech capture</button>{/if}{/if}
      {#if captureStatus.gaps.length}<details><summary>Capture coverage notes ({captureStatus.gaps.length})</summary><ul>{#each captureStatus.gaps as gap}<li>{gap}</li>{/each}</ul></details>{/if}
    {/if}
  {:else if host}<button class="btn small" onclick={() => openPrepare()}>Prepare a full recap…</button><span class="hint">Full capture requires everyone’s consent.</span>{/if}
  {#if error && !prepare}<p class="error"><strong>{error.what}</strong> <span>{error.detail}</span></p>{/if}
</section>
{#if prepare}<Modal title="Prepare a room recap" width={600} onclose={closePrepare}>
  <p>Ask everyone to consent to a local archive of speech, chat, terminal output, shared-source changes, sampled screen images and annotations. The host keeps the archive after the room ends.</p>
  <p>Only content shared after capture starts is included. Images are sampled up to every 15 seconds, not recorded as video. Withdrawal or connection loss pauses full capture. In microphone-only mode the other approved speakers can continue.</p>
  <LoadState what="the local recap engines" variant="compact" rows={1} loading={busy && !capability} error={error?.check ? error.detail : null} empty={!capability} onretry={() => openPrepare(true)}>
    {#if capability && !capability.speech_ready}<p class="error">Speech recognition is not ready: {capability.configuration_error ?? 'Configure a local whisper.cpp executable and multilingual model.'}</p><label class="check"><input type="checkbox" bind:checked={partial} /> Continue with room activity and screen samples, without a spoken transcript</label>{/if}
  </LoadState>
  {#if error && !error.check}<p class="error"><strong>{error.what}</strong> <span>{error.detail}</span></p>{/if}
  {#if auth.isRoot}<button class="btn" onclick={() => settings = true}>Configure local engines…</button>{/if}
  {#snippet footer()}<button class="btn" onclick={closePrepare}>Cancel</button><button class="btn primary" disabled={busy || !capability || (!capability.speech_ready && !partial)} onclick={create}>Ask everyone to consent</button>{/snippet}
</Modal>{/if}
{#if settings}<RecapSettingsModal onclose={() => { settings = false; void openPrepare(); }} />{/if}
{#if panel && room.recap}<Modal title="Room recap" width={960} onclose={() => panel = false}>{#key room.recap.id}<RecapPanel {reviews} recapId={room.recap.id} speakers={room.members} onstartthread={() => panel = false} />{/key}</Modal>{/if}
<style>
  .recap-banner { padding: 8px 16px; border-bottom: 1px solid var(--border); background: var(--surface); max-height: 35%; overflow: auto; }
  .recap-banner:empty { display: none; } .status, .actions { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; } .status span, .hint { font-size: var(--fs-s); color: var(--text-dim); } p, li { line-height: 1.5; overflow-wrap: anywhere; } .recap-banner p { margin-block: 8px; font-size: var(--fs-s); } .error { color: var(--danger); } .error span { color: var(--text-dim); } .speech-issue { color: var(--warning); } .check { display: flex; gap: 8px; align-items: start; margin-block: 16px; } details { margin-block-start: 8px; font-size: var(--fs-s); }
</style>
