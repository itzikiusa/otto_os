<script lang="ts">
  // From a repository to a collection: pick it, watch it being read, look at
  // what was found, then save. Nothing is saved before the last button, and no
  // request is sent at any point. Closing keeps the reading going.
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { api } from '../../../lib/api/client';
  import type { ApplyRepoJobReq, Id, RepoApplyResp, RepoJob, StartRepoJobReq } from '../../../lib/api/types';
  import { loadErrorText } from '../../../lib/loadError';
  import { plural } from '../../../lib/plural';
  import { useResourceSync } from '../../../lib/resourceSync.svelte';
  import { router } from '../../../lib/router.svelte';
  import { apiClient } from '../../../lib/stores/apiClient.svelte';
  import { toastError } from '../../../lib/toastError';
  import { toasts } from '../../../lib/toast.svelte';
  import RepoChanges from './RepoChanges.svelte';
  import RepoPick from './RepoPick.svelte';
  import RepoProgress from './RepoProgress.svelte';
  import RepoReview from './RepoReview.svelte';
  import { repoBase, repoLinks } from './repoLinks.svelte';
  import { defaultPicks, isOver } from './repoModel';

  interface Props { jobId: Id | null; onclose: () => void }
  let { jobId, onclose }: Props = $props();

  const wid = $derived(apiClient.wsId());
  let job = $state.raw<RepoJob | null>(null);
  let error = $state('');
  let busy = $state(false);
  let source = $state.raw<StartRepoJobReq | null>(null);
  // What the person decides in the review.
  let name = $state('');
  let envId = $state('');
  let envName = $state('');
  let address = $state('');
  let picked = $state.raw<ReadonlySet<string>>(new Set());

  let seq = 0;
  async function load(): Promise<void> {
    const id = jobId;
    if (!id || !wid) return;
    const mine = ++seq;
    try {
      const got = await api.get<RepoJob>(`${repoBase(wid)}/repo/jobs/${encodeURIComponent(id)}`);
      if (mine !== seq || id !== jobId) return;
      // The first sight of the result fills the form; a later cue must not
      // undo what the person typed.
      if (got.review && !job?.review) {
        name = got.name;
        envName = got.name;
        address = got.review.variables.find((v) => !v.secret)?.value ?? '';
        picked = new Set(defaultPicks(got.review.changes ?? []));
      }
      job = got;
      error = '';
    } catch (e) {
      if (mine === seq) error = loadErrorText(e);
    }
  }
  $effect(() => {
    void jobId;
    job = null;
    error = '';
    void load();
  });
  useResourceSync({ kinds: ['api_repo'], refetch: () => (job && isOver(job.stage) ? undefined : load()) });

  async function start(req: StartRepoJobReq): Promise<void> {
    if (!wid || busy) return;
    busy = true;
    error = '';
    source = req;
    try {
      const made = await api.post<RepoJob>(`${repoBase(wid)}/repo/jobs`, req);
      repoLinks.open(made.id);
      void repoLinks.refresh();
    } catch (e) {
      error = loadErrorText(e);
    } finally {
      busy = false;
    }
  }

  function again(): void {
    const req: StartRepoJobReq | null = job?.collection_id
      ? { collection_id: job.collection_id }
      : job?.repo_id ? { repo_id: job.repo_id } : job ? { path: job.root_path } : source;
    if (req) void start(req);
  }

  /** Stop the reading, or forget its result. */
  async function drop(): Promise<void> {
    if (!wid || !job || busy) return;
    busy = true;
    try {
      await api.del(`${repoBase(wid)}/repo/jobs/${encodeURIComponent(job.id)}`);
      void repoLinks.refresh();
      onclose();
    } catch (e) {
      toastError('Couldn’t stop reading the repository', e);
    } finally {
      busy = false;
    }
  }

  const changes = $derived(job?.review?.changes ?? null);
  const canSave = $derived(!!job?.review && !busy && apiClient.home.canEdit && (changes ? picked.size > 0 || changes.length === 0 : job.review.operations.length > 0 && !!name.trim() && (!!envId || !!envName.trim())));
  const saveLabel = $derived(busy ? 'Saving…' : !changes ? 'Create collection' : changes.length === 0 ? 'Done' : `Apply ${plural(picked.size, 'change')}`);

  async function save(): Promise<void> {
    if (!wid || !job?.review || !canSave) return;
    const updating = !!changes;
    const body: ApplyRepoJobReq = changes
      ? { keys: [...picked] }
      : {
          name: name.trim(),
          environment: envId ? { id: envId } : { name: envName.trim() },
          ...(address.trim() ? { base_url: address.trim() } : {}),
        };
    busy = true;
    error = '';
    try {
      const done = await api.post<RepoApplyResp>(`${repoBase(wid)}/repo/jobs/${encodeURIComponent(job.id)}/apply`, body);
      await Promise.all([apiClient.loadAll({ force: true }), repoLinks.refresh()]);
      // The collection's requests need its new environment. One the person
      // chose before stays.
      const made = body.environment?.name ? done.environment_id : null;
      if (made && !apiClient.activeEnv) await apiClient.activateEnvironment(made);
      if (updating) {
        toasts.success('Collection updated', `${done.added} added, ${done.changed} changed, ${done.removed} marked as removed`);
      } else {
        toasts.success('Collection created', plural(done.added, 'request'));
      }
      onclose();
      router.go(`api/repo/${done.collection_id}`);
    } catch (e) {
      error = loadErrorText(e);
    } finally {
      busy = false;
    }
  }

  const running = $derived(!!job && !isOver(job.stage));
  const title = $derived(!jobId ? 'Add a repository' : !job ? 'Repository' : job.collection_id ? `Update from ${job.name}` : `Add the repository “${job.name}”`);
</script>

<Modal {title} width={jobId && job?.review ? 860 : 560} dismissable={!busy} {onclose}>
  {#if !jobId}
    <RepoPick {busy} onstart={(req) => void start(req)} onshow={(id) => repoLinks.open(id)} />
    {#if error}<p class="problem" use:announceShown={{ text: error, assertive: true }}>{error}</p>{/if}
  {:else if !job}
    <LoadState what="the reading" loading={!error} {error} empty onretry={() => void load()} />
  {:else if running}
    <RepoProgress {job} />
  {:else if !job.review}
    <LoadState what={job.name} errorTitle={job.stage === 'cancelled' ? 'Reading was stopped' : `Couldn’t read ${job.name}`}
      error={job.error ?? 'Nothing was saved.'} empty onretry={again} />
  {:else}
    {#if changes}
      <RepoChanges review={job.review} {changes} root={job.root_path} bind:picked />
    {:else}
      <RepoReview review={job.review} root={job.root_path} bind:name bind:envId bind:envName bind:address />
    {/if}
    {#if error}<p class="problem" use:announceShown={{ text: error, assertive: true }}>{error}</p>{/if}
  {/if}
  {#snippet footer()}
    {#if running}
      <button class="btn" onclick={() => void drop()} disabled={busy}>Stop reading</button>
      <span class="grow"></span>
      <button class="btn primary" onclick={onclose}>Continue in background</button>
    {:else if job?.review}
      <button class="btn" onclick={() => void drop()} disabled={busy}>Throw away</button>
      <span class="grow"></span>
      <button class="btn" onclick={onclose} disabled={busy}>Decide later</button>
      <button class="btn primary" onclick={() => void save()} disabled={!canSave}>
        {#if !busy}<Icon name="check" size={13} />{/if}{saveLabel}
      </button>
    {:else}
      <button class="btn" onclick={onclose}>Close</button>
    {/if}
  {/snippet}
</Modal>

<style>
  .grow { flex: 1; }
  .problem { margin: 8px 0 0; font-size: var(--fs-s); color: var(--danger); overflow-wrap: anywhere; }
</style>
