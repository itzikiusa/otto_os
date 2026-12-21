<script lang="ts">
  import {onDestroy} from 'svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import {approvedRegion} from './room-media-policy';
  let {publish, stop, presenting, viewers, hostFreeze = false}: {
    publish: (stream: MediaStream) => Promise<void>; stop: () => void; presenting: boolean; viewers: number; hostFreeze?: boolean;
  } = $props();
  let raw: MediaStream | undefined, outgoing: MediaStream | undefined;
  let video: HTMLVideoElement | undefined;
  let output = $state<HTMLCanvasElement>(), selecting = $state(false), preview = $state(false);
  let frozen = $state(false), busy = $state(false), error = $state('');
  let width = $state(0), height = $state(0), trim = $state([0,0,0,0]);
  let frame = 0;
  function schedule() {
    if (!video) return;
    const next = () => { draw(); schedule(); };
    if (video.requestVideoFrameCallback) frame = video.requestVideoFrameCallback(next);
    else frame = requestAnimationFrame(next);
  }
  let epoch = 0;
  const region = $derived(approvedRegion(width, height, trim));
  function reset() {
    epoch++;
    if (video?.cancelVideoFrameCallback) video.cancelVideoFrameCallback(frame); else cancelAnimationFrame(frame);
    for (const s of [raw, outgoing]) s?.getTracks().forEach(t => t.stop());
    if (video) { video.pause(); video.srcObject = null; }
    raw = outgoing = video = undefined;
    preview = selecting = frozen = busy = false;
  }
  onDestroy(reset);
  function end(message = '') { reset(); stop(); error = message; }
  function draw() {
    if (!video || !output || !region || frozen || hostFreeze || video.readyState < 2) return;
    if (video.videoWidth !== width || video.videoHeight !== height) {
      end('The source changed size. Preview it again to confirm the region.'); return;
    }
    const ctx = output.getContext('2d', {alpha:false});
    if (!ctx) { end('Private cropping is unavailable in this browser.'); return; }
    if (output.width !== region.width || output.height !== region.height) {
      output.width = region.width; output.height = region.height;
    }
    ctx.imageSmoothingEnabled = false;
    ctx.drawImage(video, region.x, region.y, region.w, region.h, 0, 0, region.width, region.height);
  }
  async function pick() {
    reset(); selecting = true; error = '';
    const current = epoch;
    try {
      const stream = await navigator.mediaDevices.getDisplayMedia({
        video:{frameRate:{max:15}}, audio:false, monitorTypeSurfaces:'exclude', surfaceSwitching:'exclude', selfBrowserSurface:'exclude',
      } as DisplayMediaStreamOptions);
      if (epoch !== current) {stream.getTracks().forEach(t => t.stop()); return;}
      raw = stream;
      const track = stream.getVideoTracks()[0];
      const surface = track?.getSettings().displaySurface;
      if (surface !== 'browser' && surface !== 'window') {
        reset(); error = 'Choose a single window or tab. Otto cannot verify an isolated source for this selection.'; return;
      }
      track.addEventListener('ended', () => {if (epoch === current) end();}, {once:true});
      video = document.createElement('video'); video.muted = true; video.playsInline = true; video.srcObject = stream;
      await video.play();
      if (epoch !== current) return;
      width = video.videoWidth; height = video.videoHeight; trim = [0,0,0,0];
      preview = true; selecting = false; schedule();
    } catch { if (epoch === current) {reset(); error = 'Screen selection canceled or unavailable. Check screen recording permission.';} }
  }
  $effect(() => { if (preview && output) draw(); });
  $effect(() => { if (!presenting && !busy && !preview && !selecting && outgoing) reset(); });
  function previewStream(node: HTMLVideoElement, canvas: HTMLCanvasElement) {
    try {
      const stream = canvas.captureStream(15); node.srcObject = stream;
      return {destroy() {node.srcObject = null; stream.getTracks().forEach(t => t.stop());}};
    } catch { reset(); error = 'This browser cannot preview an isolated region.'; }
  }
  async function share() {
    if (!region || !output || busy || !video || video.readyState < 2) return;
    const current = epoch;
    busy = true;
    try {
      draw();
      if (current !== epoch) return;
      outgoing = output.captureStream(15);
      await publish(outgoing);
      if (current === epoch) preview = false;
    } catch { if (current === epoch) end('This client cannot share a cropped frame. Try another browser.'); }
    finally { if (current === epoch) busy = false; }
  }
</script>
{#if presenting}
  {#if hostFreeze}<span>Host froze this frame</span>{/if}
  <button class="btn small" aria-pressed={frozen} onclick={() => frozen = !frozen}>{frozen ? 'Resume live screen' : 'Freeze frame'}</button>
  <button class="btn small" onclick={() => end()}>Stop sharing screen</button>
{:else}
  <button class="btn small" disabled={selecting || busy} onclick={pick}>{selecting ? 'Selecting…' : 'Preview screen…'}</button>
{/if}
{#if error}<span class="failure">{error}</span>{/if}
<!-- The outgoing canvas stays mounted while the private picker closes. -->
<canvas hidden bind:this={output}></canvas>
{#if preview}
  <Modal title="Private preview" onclose={reset} width={720} dismissable={!busy}>
    <p>Only you see this preview. Trim private panes and silence notifications inside this window. Anything that appears in the selected region will be visible to everyone in the room.</p>
    {#if region && output}
      <video muted autoplay playsinline aria-label="Approved region preview" use:previewStream={output}></video>
    {:else}<p class="failure">Reduce the margins to leave a visible region.</p>{/if}
    <div class="margins">
      {#each ['Left','Right','Top','Bottom'] as side,i}
        <label>{side} · {trim[i]}% <input type="range" min="0" max="90" step="1" bind:value={trim[i]} disabled={busy} /></label>
      {/each}
    </div>
    <p>{viewers} other connected {viewers === 1 ? 'participant' : 'participants'} · Future admissions can also watch. Freeze before navigating privately.</p>
    {#snippet footer()}
      <button class="btn" disabled={busy} onclick={reset}>Cancel</button>
      <button class="btn primary" disabled={!region || busy} onclick={share}>Share this region</button>
    {/snippet}
  </Modal>
{/if}
<style>
  video {display:block; width:100%; max-height:36vh; object-fit:contain; background:var(--bg);}
  .margins {display:grid; grid-template-columns:repeat(2,minmax(0,1fr)); gap:12px; margin-block:16px;}
  label {display:grid; gap:4px;} input {min-width:0; width:100%;}
  p,label,.failure {font-size:var(--fs-s); line-height:1.5; overflow-wrap:anywhere;}
  .failure {color:var(--danger);}
</style>
