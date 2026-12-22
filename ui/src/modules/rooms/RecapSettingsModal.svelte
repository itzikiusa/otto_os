<script lang="ts">
  import {onDestroy, onMount} from 'svelte';
  import {announceShown} from '../../lib/announce.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import PathField from '../../lib/components/PathField.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import {loadErrorText} from '../../lib/loadError';
  import {recapRequest} from './recap-client';
  import type {RecapCapabilities, RecapEngineSettings} from '../../lib/api/room-recap-types';
  let {onclose}: {onclose: () => void} = $props();
  let config = $state<RecapEngineSettings>({whisper_executable: '', whisper_model: '', language: 'auto', threads: 2});
  let capability = $state<RecapCapabilities | null>(null), loading = $state(true), busy = $state(false), error = $state(''), loaded = $state(false), loadError = $state('');
  let loadSeq = 0, loadAbort: AbortController | null = null, destroyed = false;
  onMount(() => { void load(); });
  onDestroy(() => { destroyed = true; loadSeq++; loadAbort?.abort(); loadAbort = null; });
  async function load() {
    const seq = ++loadSeq; loadAbort?.abort(); const ctl = typeof AbortController !== 'undefined' ? new AbortController() : null; loadAbort = ctl;
    loading = true; error = ''; loadError = '';
    try {
      const [nextCfg, nextCap] = await Promise.all([recapRequest<RecapEngineSettings>('/room-recap-settings', undefined, ctl?.signal), recapRequest<RecapCapabilities>('/room-recap-capabilities', undefined, ctl?.signal)]);
      if (destroyed || seq !== loadSeq || ctl?.signal.aborted) return;
      config = nextCfg; capability = nextCap; loaded = true;
    } catch (e) {
      if (destroyed || seq !== loadSeq || ctl?.signal.aborted) return;
      loadError = loadErrorText(e); if (loaded) error = loadError;
    } finally {
      if (!destroyed && seq === loadSeq) loading = false;
      if (loadAbort === ctl) loadAbort = null;
    }
  }
  async function save() {
    if (busy) return;
    busy = true; error = '';
    try { await recapRequest('/room-recap-settings', config, undefined, 'PUT'); if (!destroyed) await load(); } catch (e) { if (!destroyed) error = e instanceof TypeError ? loadErrorText(e) : e instanceof Error ? e.message : 'Couldn’t save settings.'; } finally { if (!destroyed) busy = false; }
  }
</script>
<Modal title="Local recap engines" width={600} {onclose}>
  <p>Spoken transcription runs locally with whisper.cpp and a multilingual model. Summary generation uses your signed-in Codex subscription. No API key is needed.</p>
  {#if !loaded}
    <!-- Never offer the form before the saved values arrived: Save would overwrite them with defaults. -->
    <LoadState what="local engine settings" variant="compact" {loading} error={loadError} empty={true} onretry={load} />
  {:else}<div class="fields">
    <label>whisper.cpp executable <PathField files bind:value={config.whisper_executable}><input class="input mono" dir="ltr" bind:value={config.whisper_executable} placeholder="/absolute/path/to/whisper-cli" spellcheck="false" /></PathField></label>
    <label>Multilingual model file <PathField files bind:value={config.whisper_model}><input class="input mono" dir="ltr" bind:value={config.whisper_model} placeholder="/absolute/path/to/ggml-model.bin" spellcheck="false" /></PathField></label>
    <label>Speech language <select class="input" bind:value={config.language}><option value="auto">Detect automatically</option><option value="en">English</option><option value="he">Hebrew</option></select></label>
    <label>CPU threads for recognition <select class="input" bind:value={config.threads}>{#each [1, 2, 3, 4] as threads}<option value={threads}>{threads}</option>{/each}</select></label>
  </div>
  {#if capability}<dl><dt>Speech recognition</dt><dd>{capability.speech_ready ? 'Ready' : capability.configuration_error ?? 'Setup needed'}</dd><dt>Codex subscription</dt><dd>{capability.codex_subscription_ready ? 'Ready' : 'Sign in to the local Codex CLI'}</dd><dt>Screen text recognition</dt><dd>{capability.screen_text_ready ? 'Ready' : 'Unavailable on this computer'}</dd></dl><p>{capability.setup}</p>{/if}{/if}
  {#if error}<p class="form-error" use:announceShown={{text: error, assertive: true}}>{error}</p>{/if}
  {#snippet footer()}<button class="btn" onclick={onclose}>Done</button><button class="btn primary" disabled={!loaded || loading || busy} onclick={save}>{busy ? 'Checking…' : 'Save and check'}</button>{/snippet}
</Modal>
<style>
  p { line-height: 1.5; color: var(--text-dim); } .fields, label { display: grid; gap: 8px; } .fields { gap: 16px; } label { font-size: var(--fs-s); } input, select { width: 100%; } dl { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 2fr); gap: 8px; } dd { margin: 0; overflow-wrap: anywhere; } .form-error { color: var(--danger); }
</style>
