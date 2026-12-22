<script lang="ts">
  // Native 3D Asset Generator Modal. Otto Forge (local) is THE generator: with
  // nothing else set up there is no provider picker, and a Mac without Forge gets
  // one install step instead of a form. Tencent Hunyuan3D-Omni (multi-modal
  // conditioning: point/voxel/bbox/pose), Microsoft TRELLIS.2 (PBR O-Voxel GLB),
  // user-added custom HTTP/CLI providers and Local Otto + Blender MCP wait behind
  // a closed "Advanced" disclosure until one is set up (enabled and ready).
  import { onDestroy, untrack } from 'svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { ApiError } from '../../../lib/api/client';
  import * as mapi from '../../../lib/api/media';
  import { loadErrorText } from '../../../lib/loadError';
  import type { Poller } from '../../../lib/poll';
  import { pagePollWhileVisible } from '../../../lib/pagePoll.svelte';
  import { usePageActive } from '../../../lib/pageActive.svelte';
  import { useResourceSync } from '../../../lib/resourceSync.svelte';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { toastError } from '../../../lib/toastError';
  import { createStore } from '../create/createStore.svelte';
  import Gen3dProviderList from './Gen3dProviderList.svelte';
  import Provider3DManagerModal from './Provider3DManagerModal.svelte';
  import {
    OTTO_FORGE_ID,
    licenseWarningFor,
    pickDefault3dProvider,
    split3dProviders,
    type Gen3dContext,
    type Gen3dKind,
    type Gen3dQuality,
  } from './providers';
  import {
    LOCAL_FORMA_ID,
    buildNative3dJobRequest,
    runLocalBlenderAssist,
    runLocalFormaAssist,
    stageTitleFor,
    validate3dImageFile,
  } from './generateHelpers';
  import type {
    DesignArtifact,
    DesignAssistTurn,
    GameAssetPreset,
    Media3dControlType,
    Media3dJob,
    Media3dOutputFormat,
    Media3dPipelineStage,
    Media3dProvider,
  } from '../../../lib/api/types';

  interface Props {
    kind: Gen3dKind;
    artifact: DesignArtifact;
    ctx: Gen3dContext;
    /** Pipeline stage (`generate` default, or `gameready` / `rig` / `animate` on the current 3D model). */
    stage?: Media3dPipelineStage;
    sourceVersionId?: string | null;
    /** Pre-filled prompt (e.g. from "Regenerate with Polygon Feedback"). */
    initialPrompt?: string;
    onclose: () => void;
    onstarted: (turn: DesignAssistTurn, label: string) => void;
    /** Called when a native 3D job produces a new or updated Design Hall artifact. */
    onartifactready?: (artifactId: string) => void;
  }
  let {
    kind,
    artifact,
    ctx,
    stage = 'generate',
    sourceVersionId = null,
    initialPrompt = '',
    onclose,
    onstarted,
    onartifactready,
  }: Props = $props();

  const isPageActive = usePageActive();
  const LOCAL_ID = 'local-blender';
  const canAdmin = $derived(auth.can('design', 'admin'));

  let providers = $state.raw<Media3dProvider[]>([]);
  let presets = $state.raw<GameAssetPreset[]>([]);
  let loadingProviders = $state(true);
  let loadingPresets = $state(true);
  let providersError = $state<string | null>(null);
  let presetsError = $state<string | null>(null);
  const loadingMeta = $derived(loadingProviders || loadingPresets);
  let selectedId = $state<string>(OTTO_FORGE_ID);
  let manageOpen = $state(false);

  // Inputs
  let prompt = $state(untrack(() => initialPrompt));
  let title = $state('');
  let image = $state<File | null>(null);
  let imageUrl = $state<string | null>(null);
  let dragOver = $state(false);
  let quality = $state<Gen3dQuality>('standard');
  let presetId = $state<string>('stylized_character');
  let polyBudget = $state<number>(25_000);
  let outputFormat = $state<Media3dOutputFormat>('glb');
  let seed = $state<string>('');
  let updateCurrentArtifact = $state(untrack(() => artifact.format === 'glb' || artifact.format === 'gltf' || artifact.format === 'obj'));

  // Hunyuan3D-Omni multi-modal controls
  let controlType = $state<Media3dControlType>('none');
  let controlFile = $state<File | null>(null);
  let bboxW = $state(1.0);
  let bboxH = $state(1.0);
  let bboxD = $state(1.0);
  let useEma = $state(true);
  let flashvdm = $state(true);

  // TRELLIS.2 PBR controls
  let trellisRes = $state<number>(1024);
  let trellisTex = $state<number>(2048);
  let trellisPbr = $state(true);
  let trellisRemesh = $state(true);
  let steps = $state<number>(12);
  let guidance = $state<number>(7.5);

  // Job state
  let busy = $state(false);
  let error = $state<string | null>(null);
  let activeJob = $state<Media3dJob | null>(null);
  let poller: Poller | null = null;

  const isStageTransform = $derived(stage !== 'generate');
  const stageTitle = $derived(stageTitleFor(stage));
  const visibleProviders = $derived(
    isStageTransform
      ? providers.filter((p) => p.capabilities?.supported_stages?.includes(stage))
      : providers,
  );
  const split = $derived(split3dProviders(visibleProviders));
  /** No picker when Forge is the only set-up provider: Advanced lists Forge first then, to come back to it. */
  const advancedPicks = $derived(split.shown.length > 1 ? split.advanced : [...split.shown, ...split.advanced]);
  const selectedBackend = $derived(visibleProviders.find((p) => p.id === selectedId) ?? null);
  const forgeMissing = $derived(!loadingMeta && selectedBackend?.id === OTTO_FORGE_ID && selectedBackend.enabled && !selectedBackend.ready);
  const isLocalForma = $derived(!isStageTransform && selectedId === LOCAL_FORMA_ID);
  const isLocal = $derived(!isStageTransform && (selectedId === LOCAL_ID || selectedId === LOCAL_FORMA_ID));
  const selectedLicenseWarn = $derived(selectedBackend ? licenseWarningFor(selectedBackend) : null);
  const canSubmit = $derived.by(() => {
    if (busy || activeJob) return false;
    if (!ctx.canEdit) return false;
    if (!isStageTransform && kind === 'image' && !image) return false;
    if (isLocal) {
      if (ctx.busy || ctx.dirty) return false;
      return kind === 'text' ? prompt.trim().length > 2 : !!image;
    }
    if (!selectedBackend || !selectedBackend.ready || !selectedBackend.enabled) return false;
    if (isStageTransform) return true;
    return kind === 'image' ? !!image : prompt.trim().length > 0 || !!image;
  });

  let metaSeq = 0;
  async function loadProviders(quiet = false): Promise<void> {
    const my = ++metaSeq;
    if (!quiet) { loadingProviders = true; providersError = null; }
    try {
      const ps = await mapi.list3dProviders();
      if (my !== metaSeq) return;
      providers = ps;
      const pool = stage !== 'generate' ? ps.filter((p) => p.capabilities?.supported_stages?.includes(stage)) : ps;
      const picked = pickDefault3dProvider(pool);
      const isPickedLocal = selectedId === LOCAL_ID || selectedId === LOCAL_FORMA_ID;
      if ((!quiet && selectedId === OTTO_FORGE_ID) || (!isPickedLocal && !pool.some((p) => p.id === selectedId))) selectedId = picked;
    } catch (e) {
      if (my === metaSeq && !(quiet && providers.length)) providersError = loadErrorText(e);
    } finally {
      if (my === metaSeq) loadingProviders = false;
    }
  }

  let presetsSeq = 0;
  async function loadPresets(): Promise<void> {
    const my = ++presetsSeq;
    loadingPresets = true;
    presetsError = null;
    try {
      const pr = await mapi.list3dPresets();
      if (my !== presetsSeq) return;
      presets = pr;
    } catch (e) {
      if (my === presetsSeq) presetsError = loadErrorText(e);
    } finally {
      if (my === presetsSeq) loadingPresets = false;
    }
  }

  async function loadProvidersAndPresets(): Promise<void> {
    await Promise.allSettled([loadProviders(), loadPresets()]);
  }

  $effect(() => {
    untrack(() => void loadProvidersAndPresets());
  });
  useResourceSync({ kinds: ['media_provider'], refetch: () => loadProviders(true) });

  $effect(() => {
    const existing = createStore.activeJobForArtifact(artifact.id);
    if (existing && !activeJob) {
      untrack(() => {
        activeJob = existing;
        startJobPoll(existing.id);
      });
    }
  });

  let destroyed = false, pollSeq = 0;
  onDestroy(() => {
    destroyed = true; pollSeq++; poller?.stop(); poller = null;
    if (imageUrl) URL.revokeObjectURL(imageUrl);
  });

  function applyPreset(p: GameAssetPreset): void {
    presetId = p.id;
    polyBudget = p.poly_budget;
    trellisRes = p.resolution;
    trellisTex = p.texture_size;
    outputFormat = p.output_format;
  }

  function acceptImageFile(f: File | null): void {
    const err = validate3dImageFile(f);
    if (err) {
      error = err;
      return;
    }
    error = null;
    if (imageUrl) URL.revokeObjectURL(imageUrl);
    image = f;
    imageUrl = f ? URL.createObjectURL(f) : null;
  }

  function onDrop(e: DragEvent): void {
    e.preventDefault();
    dragOver = false;
    acceptImageFile(e.dataTransfer?.files?.[0] ?? null);
  }

  function startJobPoll(jobId: string): void {
    const seq = ++pollSeq;
    poller?.stop();
    if (destroyed) return;
    poller = pagePollWhileVisible(
      async (sig) => {
        try {
          const j = await mapi.get3dJob(jobId);
          if (destroyed || seq !== pollSeq || sig.aborted) return;
          activeJob = j;
          if (j.status === 'succeeded') {
            poller?.stop(); poller = null;
            toasts.success('3D model generated', j.title);
            if (j.artifact_id) onartifactready?.(j.artifact_id);
            onclose();
          } else if (j.status === 'failed' || j.status === 'cancelled') {
            poller?.stop(); poller = null;
            if (j.status === 'failed') error = j.error || '3D generation job failed.';
            else toasts.info('Generation canceled');
            activeJob = null;
          }
        } catch (e) {
          if (destroyed || seq !== pollSeq || sig.aborted) return;
          error = loadErrorText(e);
          if (e instanceof ApiError && (e.status === 401 || e.status === 403 || e.status === 404)) { poller?.stop(); poller = null; activeJob = null; }
          return false;
        }
      },
      { ms: 1500, immediate: false },
      isPageActive,
    );
  }

  async function cancelActive(): Promise<void> {
    if (!activeJob) return;
    const jobId = activeJob.id;
    pollSeq++; poller?.stop(); poller = null;
    try {
      await createStore.stop(jobId);
      if (destroyed) return;
      activeJob = null; toasts.info('Generation canceled');
    } catch (e) {
      if (destroyed) return;
      toastError('Couldn’t cancel the job', e);
      if (activeJob?.id === jobId) startJobPoll(jobId);
    }
  }

  async function generate(): Promise<void> {
    if (!canSubmit) return;
    busy = true; error = null;
    try {
      if (isLocal) {
        const runner = isLocalForma ? runLocalFormaAssist : runLocalBlenderAssist;
        const { turn, label } = await runner({ artifact, kind, prompt, quality, image });
        if (destroyed) return;
        onstarted(turn, label); onclose();
        return;
      }
      const req = await buildNative3dJobRequest({
        provider: selectedBackend!,
        artifact, stage, isStageTransform, sourceVersionId, updateCurrentArtifact,
        title, prompt, image, outputFormat, presetId, polyBudget, seed,
        steps, guidance, controlType, controlFile, bbox: [bboxW, bboxH, bboxD],
        useEma, flashvdm, trellisRes, trellisTex, trellisPbr, trellisRemesh,
      });
      if (destroyed) return;
      const job = await mapi.start3dJob(req);
      createStore.track(job);
      if (destroyed) return;
      activeJob = job;
      if (job.status === 'succeeded') {
        toasts.success('3D model generated', job.title);
        if (job.artifact_id) onartifactready?.(job.artifact_id);
        onclose();
      } else startJobPoll(job.id);
    } catch (e) {
      if (destroyed) return;
      error = e instanceof ApiError && e.status === 409 ? 'Another generation is already running on this design.' : loadErrorText(e);
    } finally { if (!destroyed) busy = false; }
  }
</script>

<Modal title={stageTitle} width={620} {onclose}>
  <div class="g3" data-testid="gen3d-modal">
    {#if activeJob}
      <div class="g3-job" data-testid="gen3d-job-progress">
        <div class="g3-jhead">
          <strong>Generating “{activeJob.title}”</strong>
          <Badge tone="info" label={activeJob.stage || activeJob.status} />
        </div>
        <div class="g3-bar" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={activeJob.progress_pct} aria-label="3D generation progress">
          <span class="g3-fill" style:inline-size="{Math.max(6, activeJob.progress_pct)}%"></span>
        </div>
        <p class="g3-dim">Progress: {activeJob.progress_pct}% · Automatically saves as a versioned 3D asset in Design Hall.</p>
      </div>
    {:else}
      {#if split.shown.length > 1}
        <Gen3dProviderList providers={split.shown} bind:selectedId legend="Choose 3D generator provider" />
      {/if}

      {#if split.shown.length === 1 && selectedId === OTTO_FORGE_ID && selectedBackend?.ready}
        <p class="g3-dim">Runs on this Mac with Otto Forge.</p>
      {/if}

      {#if forgeMissing}
        <div class="g3-setup" data-testid="gen3d-forge-missing" use:announceShown={'Otto Forge isn’t installed'}>
          <strong>Otto Forge isn’t installed</strong>
          <p class="g3-dim">It generates game-ready models on this Mac. Run this in its folder (~/otto-forge, or put its <code>bin/</code> on PATH), then open Generate again. It downloads about 24 GB.</p>
          <code class="g3-cmd">./install.sh --with-models</code>
        </div>
      {:else}
      {#if selectedLicenseWarn}
        <p class="g3-warn" data-testid="gen3d-license-notice" use:announceShown={selectedLicenseWarn}>
          <Icon name="warning" size={12} /> {selectedLicenseWarn}
        </p>
      {/if}

      {#if providersError}
        <LoadState what="3D providers" variant="compact" error={providersError} empty onretry={() => void loadProviders()} />
      {/if}

      {#if !isLocal && presetsError}
        <LoadState what="game-asset presets" variant="compact" error={presetsError} empty onretry={() => void loadPresets()} />
      {:else if !isLocal && presets.length > 0}
        <div class="g3-field">
          <span class="k">Game-asset preset</span>
          <div class="g3-presets" role="group" aria-label="Game asset presets">
            {#each presets as pr (pr.id)}
              <button
                type="button"
                class="btn small"
                class:on={presetId === pr.id}
                aria-pressed={presetId === pr.id}
                title={pr.description}
                onclick={() => applyPreset(pr)}
              >{pr.label}</button>
            {/each}
          </div>
        </div>
      {/if}

      <div class="g3-field">
        <label class="k" for="g3-prompt">Prompt &amp; design brief</label>
        <textarea
          id="g3-prompt"
          dir="auto"
          rows="3"
          bind:value={prompt}
          maxlength="2400"
          placeholder="Stylized medieval lantern with weathered brass frame and glowing runes…"
          data-testid="gen3d-prompt"
        ></textarea>
      </div>

      <div
        class="g3-drop"
        class:over={dragOver}
        role="group"
        aria-label="Reference image upload"
        ondragover={(e) => { e.preventDefault(); dragOver = true; }}
        ondragleave={() => (dragOver = false)}
        ondrop={onDrop}
      >
        {#if imageUrl}
          <img class="g3-thumb" src={imageUrl} alt="Reference preview" />
        {/if}
        <div class="g3-dbody">
          <span class="k">Reference image {kind === 'image' ? '(required)' : '(optional)'}</span>
          {#if !isStageTransform && kind === 'image' && !image}
            <span class="g3-dim">Drop or choose a PNG, JPEG or WebP image to enable Image → 3D generation.</span>
          {/if}
          <div class="g3-dacts">
            <label class="btn small">
              <Icon name="image" size={12} /> {image ? 'Replace image…' : 'Choose image…'}
              <input class="hidden" type="file" accept="image/png,image/jpeg,image/webp" onchange={(e) => acceptImageFile((e.currentTarget as HTMLInputElement).files?.[0] ?? null)} />
            </label>
            {#if image}
              <button type="button" class="btn small ghost" onclick={() => acceptImageFile(null)}>Clear</button>
            {/if}
          </div>
        </div>
      </div>

      {#if selectedBackend?.kind === 'hunyuan3d_omni'}
        <div class="g3-panel">
          <span class="k">Hunyuan3D-Omni multi-modal conditioning</span>
          <div class="g3-grid2">
            <div class="g3-field">
              <label class="k" for="g3-ctrl">Control modality</label>
              <select id="g3-ctrl" class="input" bind:value={controlType}>
                <option value="none">None (image / prompt only)</option>
                <option value="bbox">3D Bounding Box (W × H × D)</option>
                <option value="point">Point Cloud (.ply / .obj)</option>
                <option value="voxel">Voxel Grid (.ply / .npy)</option>
                <option value="pose">Skeleton Pose (.json)</option>
              </select>
            </div>
            <div class="g3-field">
              <label class="k" for="g3-seed">Seed (optional)</label>
              <input id="g3-seed" dir="ltr" class="input" bind:value={seed} placeholder="Random" />
            </div>
          </div>
          {#if controlType === 'bbox'}
            <div class="g3-grid3">
              <label class="g3-num"><span>W</span><input type="number" step="0.1" min="0.1" class="input" bind:value={bboxW} /></label>
              <label class="g3-num"><span>H</span><input type="number" step="0.1" min="0.1" class="input" bind:value={bboxH} /></label>
              <label class="g3-num"><span>D</span><input type="number" step="0.1" min="0.1" class="input" bind:value={bboxD} /></label>
            </div>
          {:else if controlType !== 'none'}
            <label class="btn small">
              <Icon name="file" size={12} /> {controlFile ? controlFile.name : `Attach ${controlType} file…`}
              <input class="hidden" type="file" onchange={(e) => (controlFile = (e.currentTarget as HTMLInputElement).files?.[0] ?? null)} />
            </label>
          {/if}
          <div class="g3-checks">
            <label class="g3-check"><input type="checkbox" bind:checked={useEma} /><span>Use EMA weights</span></label>
            <label class="g3-check"><input type="checkbox" bind:checked={flashvdm} /><span>FlashVDM fast decode</span></label>
          </div>
        </div>
      {:else if selectedBackend?.kind === 'trellis_2'}
        <div class="g3-panel">
          <span class="k">TRELLIS.2 O-Voxel PBR parameters</span>
          <div class="g3-grid3">
            <div class="g3-field">
              <label class="k" for="g3-res">Resolution</label>
              <select id="g3-res" class="input" bind:value={trellisRes}>
                <option value={512}>512 (Fast)</option>
                <option value={1024}>1024 (Standard)</option>
                <option value={1536}>1536 (Hero)</option>
              </select>
            </div>
            <div class="g3-field">
              <label class="k" for="g3-tex">PBR Texture</label>
              <select id="g3-tex" class="input" bind:value={trellisTex}>
                <option value={1024}>1024 px</option>
                <option value={2048}>2048 px</option>
                <option value={4096}>4096 px</option>
              </select>
            </div>
            <div class="g3-field">
              <label class="k" for="g3-poly">Target tris</label>
              <input id="g3-poly" type="number" min="500" max="500000" step="500" class="input" bind:value={polyBudget} />
            </div>
          </div>
          <div class="g3-checks">
            <label class="g3-check"><input type="checkbox" bind:checked={trellisPbr} /><span>PBR materials</span></label>
            <label class="g3-check"><input type="checkbox" bind:checked={trellisRemesh} /><span>Remesh topology</span></label>
          </div>
        </div>
      {:else if isLocal}
        <div class="g3-field">
          <label class="k" for="g3-qual">Quality</label>
          <select id="g3-qual" class="input" bind:value={quality}>
            <option value="draft">Draft — quick blockout</option>
            <option value="standard">Standard — cleaner model</option>
          </select>
        </div>
        {#if isLocalForma}
          <p class="g3-dim" data-testid="gen3d-forma-hint">Uses <code>forma</code> (or <code>npx -y forma-3d@latest</code>) with strict watertight verification &amp; 4-view preview. Optional MCP: <code>npx -y -p forma-3d@latest forma-3d-mcp</code>.</p>
        {/if}
      {/if}

      {#if !isLocal}
        <div class="g3-grid2">
          <div class="g3-field">
            <label class="k" for="g3-title">Asset title</label>
            <input id="g3-title" dir="auto" class="input" bind:value={title} placeholder={artifact.title} />
          </div>
          <label class="g3-check g3-align">
            <input type="checkbox" bind:checked={updateCurrentArtifact} />
            <span>Save as new version on this design</span>
          </label>
        </div>
      {/if}

      {#if loadingMeta}<p class="g3-dim">Checking configured 3D providers…</p>{/if}
      {#if !isLocal && selectedBackend && !selectedBackend.ready}
        <p class="g3-warn" use:announceShown={selectedBackend.status_detail}>
          <Icon name="warning" size={12} /> {selectedBackend.status_detail} — Advanced › “Manage providers…” configures an endpoint or local CLI.
        </p>
      {/if}
      {/if}

      <details class="g3-adv" data-testid="gen3d-advanced">
        <summary>Advanced</summary>
        <Gen3dProviderList providers={advancedPicks} bind:selectedId legend="Other 3D generators" localId={isStageTransform ? null : LOCAL_ID} />
        {#if !isStageTransform}
          <label class="g3-forma" class:on={selectedId === LOCAL_FORMA_ID} data-testid="gen3d-local-forma">
            <input type="radio" name="gen3d-prov" value={LOCAL_FORMA_ID} bind:group={selectedId} />
            <span class="g3-fbody">
              <span class="g3-fname">Local Forma (Fast · Low-Token) <Badge tone="ok" label="Recommended" /></span>
              <span class="g3-dim">~17 ms pure-Rust 3D engine via <code>forma</code> / <code>npx -y forma-3d@latest</code> — higher geometric accuracy, watertight pass rates &amp; 3.5–15× fewer tokens than Blender.</span>
            </span>
          </label>
        {/if}
        <button type="button" class="btn small ghost g3-manage" onclick={() => (manageOpen = true)} data-testid="gen3d-manage-providers">
          <Icon name="gear" size={12} /> Manage providers…
        </button>
      </details>
    {/if}

    {#if error}
      <p class="g3-err" use:announceShown={{ text: error, assertive: true }}>
        <Icon name="warning" size={12} /> {error}
      </p>
    {/if}
  </div>

  {#snippet footer()}
    {#if activeJob}
      <button type="button" class="btn ghost" onclick={onclose}>Hide</button>
      <button type="button" class="btn" onclick={() => void cancelActive()}>Cancel job</button>
    {:else if forgeMissing}
      <button type="button" class="btn" onclick={onclose}>Close</button>
    {:else}
      <button type="button" class="btn" onclick={onclose}>Cancel</button>
      <button type="button" class="btn primary" disabled={!canSubmit} onclick={() => void generate()} data-testid="gen3d-go">
        {busy ? 'Starting…' : stage === 'gameready' ? 'Make Game-Ready' : stage === 'rig' ? 'Rig model' : stage === 'animate' ? 'Animate model' : 'Generate 3D'}
      </button>
    {/if}
  {/snippet}
</Modal>

{#if manageOpen}
  <Provider3DManagerModal
    {canAdmin}
    onclose={() => (manageOpen = false)}
    onchanged={() => void loadProvidersAndPresets()}
  />
{/if}

<style>
  .g3 {
    display: flex;
    flex-direction: column;
    gap: 12px;
    /* One scroll area: the dialog body scrolls, not this column too. x clipped: touch hit
       areas poke past the edge, never a sideways scrollbar. */
    overflow-x: clip;
  }
  .g3-jhead {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .k {
    font-size: var(--fs-xs);
    font-weight: 600;
    letter-spacing: 0.06em;
    text-transform: uppercase;
    color: var(--text-dim);
  }
  .g3-setup {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
  }
  .g3-cmd {
    align-self: flex-start;
    padding: 4px 8px;
    border-radius: var(--radius-s);
    background: var(--bg);
    font-size: var(--fs-s);
    user-select: all;
  }
  .g3-adv summary {
    cursor: pointer;
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text-dim);
  }
  .g3-adv[open] summary {
    margin-block-end: 8px;
  }
  .g3-manage {
    margin-block-start: 8px;
  }
  .g3-forma { display: flex; align-items: flex-start; gap: 10px; margin-block-start: 6px; padding: 8px 10px; border: 1px solid var(--border); border-radius: var(--radius-m); cursor: pointer; }
  .g3-forma.on { border-color: var(--accent-line-strong); background: var(--accent-soft); }
  .g3-fbody { display: flex; flex-direction: column; gap: 2px; min-inline-size: 0; }
  .g3-fname { display: inline-flex; align-items: center; flex-wrap: wrap; gap: 6px; font-size: var(--fs-m); font-weight: 600; }
  .g3-dim {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .g3-presets {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .g3-presets .on {
    background: var(--accent-soft);
    border-color: var(--accent-line);
    color: var(--accent-text);
  }
  .g3-field {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .g3-field textarea {
    font: inherit;
    font-size: var(--fs-m);
    padding: 6px 8px;
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text);
    resize: vertical;
  }
  .g3-drop {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 10px 12px;
    border: 1px dashed var(--border-strong);
    border-radius: var(--radius-m);
    background: var(--bg);
  }
  .g3-drop.over {
    border-color: var(--accent-line-strong);
    background: var(--accent-faint);
  }
  .g3-thumb {
    inline-size: 56px;
    block-size: 56px;
    object-fit: cover;
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
  }
  .g3-dbody {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .g3-dacts,
  .g3-checks {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 10px;
  }
  .g3-panel {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
  }
  .g3-grid2 {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 10px;
  }
  .g3-grid3 {
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    gap: 8px;
  }
  @media (max-width: 640px) {
    .g3-grid2,
    .g3-grid3 {
      grid-template-columns: 1fr;
    }
  }
  .g3-num {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .g3-check {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-s);
    cursor: pointer;
  }
  .g3-align {
    align-self: end;
    padding-block-end: 6px;
  }
  .g3-job {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--bg);
  }
  .g3-bar {
    block-size: 8px;
    border-radius: 999px;
    background: var(--surface-2);
    overflow: hidden;
  }
  .g3-fill {
    display: block;
    block-size: 100%;
    background: var(--accent-solid);
  }
  .g3-warn {
    margin: 0;
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-s);
    color: var(--warning);
  }
  .g3-err {
    margin: 0;
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 8px 10px;
    border-radius: var(--radius-s);
    background: var(--danger-soft);
    color: var(--danger);
    font-size: var(--fs-s);
  }
  .hidden {
    position: absolute;
    inline-size: 1px;
    block-size: 1px;
    opacity: 0;
    pointer-events: none;
  }
  @media (pointer: coarse) {
    .g3 :global(.input),
    .g3 textarea,
    .g3 select {
      min-block-size: 40px;
      font-size: 16px; /* ui-guards: allow */
    }
    .g3 :global(.btn) {
      min-block-size: 40px;
    }
  }
</style>
