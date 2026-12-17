<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  import { onDestroy, untrack } from 'svelte';
  import { plural } from '../../lib/plural';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  // PublishDialog — shared modal for both "Publish as Jira Story" and
  // "Publish as Confluence RFC" actions. Also used for "Convert RFC → Story".
  import Modal from '../../lib/components/Modal.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { router } from '../../lib/router.svelte';
  import { api, ApiError } from '../../lib/api/client';
  import { listConfluenceSpaces, listIssueProjects, listIssueTypes } from '../../lib/api/issues';
  import { issueAccounts } from '../../lib/stores/issueAccounts.svelte';
  import { product } from '../../lib/stores/product.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import type { IssueAccount, IssueProject } from '../../lib/api/types';
  import { truncatedNote } from '../../lib/listingPage';
  import { loadErrorText, providerErrorText } from '../../lib/loadError';
  import ConfluencePagePicker from '../../lib/components/ConfluencePagePicker.svelte';
  import type { ConfluenceSpace, ProductStoryVersion, ProductStoryDetail, ReviewedContent } from './types';

  interface Props {
    mode: 'story' | 'rfc';
    onclose: () => void;
  }
  let { mode, onclose }: Props = $props();
  /** Why Publish is disabled once another story is selected underneath the dialog. */
  const STORY_CHANGED =
    'A different story is open now. Close this dialog and open Publish again to review what will be sent.';
  let alive = true;
  onDestroy(() => { alive = false; });

  // ── Accounts (shared) ─────────────────────────────────────────────────────
  let accounts: IssueAccount[] = $state.raw([]);
  let accountsLoading = $state(true);
  let accountId = $state('');

  // ── Story-mode: projects + issue types ───────────────────────────────────
  let projects: IssueProject[] = $state.raw([]);
  let projectsLoading = $state(false);
  /** The project list stopped at its page cap (S5-22). */
  let projectsTruncated = $state(false);
  let projectKey = $state('');
  let projectsError = $state('');
  let projectsSequence = 0;

  let issueTypes: string[] = $state.raw([]);
  let issueTypesLoading = $state(false);
  let issueType = $state('Story');
  let issueTypesSequence = 0;

  // ── RFC-mode: spaces + optional parent + optional title ──────────────────
  let spaces: ConfluenceSpace[] = $state.raw([]);
  let spacesLoading = $state(false);
  /** The space list stopped at its page cap (S5-22). */
  let spacesTruncated = $state(false);
  let spaceKey = $state('');
  let spacesError = $state('');
  let spacesSequence = 0;
  // Parent page: picked by TITLE (PC-9), stored by id — the confirm copy names it.
  let parentId = $state<string | null>(null);
  let parentTitle = $state<string | null>(null);
  let rfcTitle = $state('');

  // ── Submit ────────────────────────────────────────────────────────────────
  let submitting = $state(false);
  // Errors are a human title plus the raw cause as a dim detail line — never
  // the bare exception text on its own.
  let formError = $state('');
  let formErrorDetail = $state('');

  function setError(what: string, e: unknown): void {
    const raw = typeof loadErrorText === 'function' ? loadErrorText(e) : String(e);
    let why = '';
    if (e instanceof ApiError) {
      if (e.status === 401 || e.status === 403) why = ' The account was refused — check its token in Settings → Integrations → Jira & Linear accounts.';
      else if (e.status === 404) why = ' The project, space or parent page was not found.';
      else if (e.status === 409) why = ' It conflicts with the current state on the server.';
    } else if (e instanceof TypeError) why = " Otto can’t reach the daemon.";
    formError = `${what}.${why}`.replace(/\.$/, '');
    formErrorDetail = raw;
  }

  const selectedAccount = $derived(accounts.find((a) => a.id === accountId) ?? null);
  /** The selected account's tracker (a story publishes to Jira or Linear;
   *  Confluence needs an Atlassian account). */
  const tracker = $derived(selectedAccount?.provider === 'linear' ? 'Linear' : 'Jira');
  const container = $derived(tracker === 'Linear' ? 'team' : 'project');
  const title = $derived(mode === 'story' ? `Publish as ${tracker} story` : 'Publish as Confluence RFC');

  // ── Preview: WHAT is sent (the same version the daemon publishes — newest
  // suggested, else draft, else source; mirrors `best_content_version`). ─────
  let reviewedContent = $state<ReviewedContent | null>(null);
  const storyTitle = $derived(reviewedContent?.title ?? '');
  const isDraft = $derived(product.detail?.story.source_kind === 'draft');
  let previewError = $state('');
  let previewStoryId = $state<string | null>(null);
  let previewSequence = 0;
  let previewBody = $state<string | null>(null); // null = loading
  // Converting a Confluence RFC → story: the daemon prepends a "> RFC: <url>"
  // reference line to the Jira description (`publish_as_story`), so the
  // preview shows it too — the confirm must match what is actually sent.
  const rfcRef = $derived.by(() => {
    const s = reviewedContent;
    return mode === 'story' && s?.source_kind === 'confluence' && s.url ? `> RFC: ${s.url}` : '';
  });
  const PREVIEW_LINES = 6;
  const previewLines = $derived.by(() => {
    const body = rfcRef ? `${rfcRef}\n\n${previewBody ?? ''}` : (previewBody ?? '');
    const lines = body ? body.split('\n') : [];
    return { body, head: lines.slice(0, PREVIEW_LINES), more: Math.max(0, lines.length - PREVIEW_LINES) };
  });

  let publishUtf8Encoder: TextEncoder | null = null;
  async function loadPreview(sid: string | null): Promise<void> {
    const seq = ++previewSequence;
    previewBody = null; previewError = ''; previewStoryId = null; reviewedContent = null;
    if (!sid) { previewError = 'Select a story before publishing.'; return; }
    const current = () => seq === previewSequence && product.selectedId === sid;
    try {
      const encSid = encodeURIComponent(sid);
      const [{ story }, vs] = await Promise.all([
        api.get<ProductStoryDetail>(`/product/stories/${encSid}`),
        api.get<ProductStoryVersion[]>(`/product/stories/${encSid}/versions`),
      ]);
      let suggested: ProductStoryVersion | undefined;
      let draft: ProductStoryVersion | undefined;
      let source: ProductStoryVersion | undefined;
      for (let i = 0; i < vs.length; i++) {
        const v = vs[i];
        if (!suggested && v.kind === 'suggested') { suggested = v; break; }
        if (!draft && v.kind === 'draft') draft = v;
        else if (!source && v.kind === 'source') source = v;
      }
      const pick = suggested ?? draft ?? source;
      const body = pick ? (pick.body_md || (await product.getVersion(pick.id)).body_md) : '';
      const enc = typeof publishUtf8Encoder !== 'undefined' ? (publishUtf8Encoder ??= new TextEncoder()) : new TextEncoder();
      const digest = await crypto.subtle.digest('SHA-256', enc.encode(body));
      const body_sha256 = Array.from(new Uint8Array(digest), byte => byte.toString(16).padStart(2, '0')).join('');
      if (current()) {
        reviewedContent = { version_id: pick?.id ?? null, body_sha256, title: story.title, source_kind: story.source_kind, url: story.url };
        previewBody = body; previewStoryId = sid;
      }
    } catch (e) {
      if (current()) previewError = `Couldn’t load the content preview. ${providerErrorText(e)}`;
    }
  }

  // ── WHO sees it ───────────────────────────────────────────────────────────
  const visibility = $derived.by(() => {
    if (mode === 'story') {
      const p = projects.find((x) => x.key === projectKey);
      return p
        ? `Creates a ${issueType || 'Story'} in ${p.name} (${p.key}), visible to everyone with access to that ${tracker} ${container}.`
        : '';
    }
    const sp = spaces.find((x) => x.key === spaceKey);
    return sp
      ? `Creates a page in the ${sp.name} (${sp.key}) space${parentId ? `, under “${parentTitle ?? `page ${parentId}`}”` : ''}, visible to everyone who can view that space.`
      : '';
  });

  // Pin the story that was open when Publish opened: if another story is
  // selected underneath, the dialog MUST stay locked to this story so the
  // STORY_CHANGED banner fires and Publish disables instead of silently
  // retargeting the outward write.
  const initialStoryId = untrack(() => product.selectedId);
  let loadedInitial = false;
  let accountsSequence = 0;
  $effect(() => {
    if (loadedInitial) return;
    loadedInitial = true;
    untrack(() => {
      void loadAccounts();
      void loadPreview(initialStoryId);
    });
  });

  async function loadAccounts(): Promise<void> {
    const seq = ++accountsSequence;
    const current = () => alive && seq === accountsSequence;
    accountsLoading = true;
    try {
      const all = await issueAccounts.load();
      if (!current()) return;
      accounts = mode === 'story' ? all : all.filter((a) => a.provider === 'jira');
      if (accounts.length > 0) {
        accountId = accounts[0].id;
        await onAccountChange();
      }
    } catch (e) {
      if (current()) setError("Couldn’t load your issue-tracker accounts", e);
    } finally {
      if (current()) accountsLoading = false;
    }
  }

  async function onAccountChange(): Promise<void> {
    if (!accountId) return;
    if (mode === 'story') {
      await loadProjects();
    } else {
      await loadSpaces();
    }
  }

  async function loadProjects(): Promise<void> {
    const account = accountId, sequence = ++projectsSequence;
    const current = () => sequence === projectsSequence && accountId === account && mode === 'story';
    projectsLoading = true;
    projectsError = ''; projects = []; projectsTruncated = false;
    issueTypesSequence++; issueTypesLoading = false;
    projectKey = '';
    issueTypes = [];
    issueType = '';
    try {
      const next = await listIssueProjects(account, { meta: true });
      if (!current()) return;
      projects = next.items;
      projectsTruncated = next.truncated;
      if (projects.length > 0) {
        projectKey = projects[0].key;
        await loadIssueTypes();
      }
    } catch (e) {
      if (!current()) return;
      projectsError = `Couldn’t load ${tracker} ${container}s. ${providerErrorText(e)}`;
    } finally {
      if (current()) projectsLoading = false;
    }
  }

  async function loadIssueTypes(): Promise<void> {
    if (!accountId || !projectKey) {
      issueTypesSequence++;
      issueTypesLoading = false;
      issueTypes = [];
      issueType = '';
      return;
    }
    const account = accountId, project = projectKey, sequence = ++issueTypesSequence;
    const current = () => sequence === issueTypesSequence && accountId === account && projectKey === project && mode === 'story';
    issueTypesLoading = true;
    issueTypes = [];
    issueType = '';
    try {
      const next = await listIssueTypes(account, project);
      if (!current()) return;
      issueTypes = next;
      issueType = issueTypes.includes('Story')
        ? 'Story'
        : issueTypes[0] ?? 'Story';
    } catch {
      if (!current()) return;
      // Non-fatal — default to 'Story'.
      issueTypes = [];
      issueType = 'Story';
    } finally {
      if (current()) issueTypesLoading = false;
    }
  }

  async function loadSpaces(): Promise<void> {
    const account = accountId, sequence = ++spacesSequence;
    const current = () => sequence === spacesSequence && accountId === account && mode === 'rfc';
    spacesLoading = true;
    spacesError = ''; spaces = []; spacesTruncated = false;
    spaceKey = '';
    try {
      const next = await listConfluenceSpaces(account);
      if (!current()) return;
      spaces = next.items;
      spacesTruncated = next.truncated;
      if (spaces.length > 0) spaceKey = spaces[0].key;
    } catch (e) {
      if (!current()) return;
      spacesError = `Couldn’t load Confluence spaces. ${providerErrorText(e)}`;
    } finally {
      if (current()) spacesLoading = false;
    }
  }

  async function submit(): Promise<void> {
    if (submitting || previewBody === null || !reviewedContent || previewError || previewStoryId !== product.selectedId) return;
    formError = '';
    formErrorDetail = '';
    if (!accountId) { formError = 'Select an account.'; return; }

    submitting = true;
    const ownsSelection = product.captureSelection();
    const current = () => alive && ownsSelection();
    try {
      const reviewedAccountUrl = typeof selectedAccount !== 'undefined' ? (selectedAccount?.base_url ?? null) : null;
      if (mode === 'story') {
        if (!projectKey) { formError = `Select a ${container}.`; submitting = false; return; }
        if ((typeof issueTypesLoading !== 'undefined' && issueTypesLoading) || !issueType) {
          formError = 'Wait for issue types to finish loading.';
          submitting = false;
          return;
        }
        const detail = await product.publishAsStory({
          reviewed_account_url: reviewedAccountUrl,
          reviewed_content: reviewedContent,
          account_id: accountId,
          project_key: projectKey,
          issue_type: issueType,
        });
        toasts.success(`Published as ${tracker} story`, detail.story.title);
        if (!current()) return;
        // Select the resulting story (best-effort — external publish already succeeded).
        if (detail.story.id !== product.selectedId) {
          try { await product.select(detail.story.id); } catch { /* publish already succeeded */ }
        }
      } else {
        if (!spaceKey) { formError = 'Select a Confluence space.'; submitting = false; return; }
        const detail = await product.publishAsRfc({
          reviewed_account_url: reviewedAccountUrl,
          reviewed_content: reviewedContent,
          account_id: accountId,
          space_key: spaceKey,
          parent_id: parentId,
          title: rfcTitle.trim() || null,
        });
        toasts.success('Published as Confluence RFC', detail.story.title);
      }
      if (current()) onclose();
    } catch (e) {
      if (!current()) return;
      setError(mode === 'story' ? `Couldn’t publish to ${tracker}` : "Couldn’t publish to Confluence", e);
      if (e instanceof ApiError && e.status === 409) {
        reviewedContent = null;
        previewError = 'The content changed. Select Retry preview and review it again before publishing.';
      }
    } finally {
      submitting = false;
    }
  }
</script>

<Modal {title} width={440} {onclose}>
  {#snippet children()}
    {#if storyTitle}<div class="pd-preview-title">Publishing “{storyTitle}”</div>{/if}
    {#if accountsLoading}
      <LoadState what="your publishing accounts" variant="compact" loading empty />
    {:else if accounts.length === 0 && formError}
      <!-- A failed accounts load is an error with Retry, not "no accounts yet". -->
      <LoadState
        what="your publishing accounts"
        errorTitle={formError}
        variant="compact"
        error={formErrorDetail || formError}
        empty
        onretry={() => { formError = ''; formErrorDetail = ''; void loadAccounts(); }}
      />
    {:else if accounts.length === 0}
      <div class="no-accounts">{mode === 'story' ? 'No Jira or Linear account is connected yet — add one to publish.' : 'No Jira (Atlassian) account is connected yet — Confluence needs one to publish.'}</div>
      <button class="btn small" onclick={() => { onclose(); router.go('settings/jira'); }}>
        <Icon name="plus" size={12} /> Add account in Settings
      </button>
    {:else}
      <!-- Account -->
      <div class="field">
        <label class="label" for="pd-account">Account</label>
        <select
          id="pd-account"
          class="input"
          bind:value={accountId}
          onchange={onAccountChange}
          disabled={submitting}
        >
          {#each accounts as a (a.id)}
            <option value={a.id}>{a.label} ({a.base_url})</option>
          {/each}
        </select>
      </div>

      {#if mode === 'story'}
        <!-- Project -->
        <div class="field">
          <label class="label" for="pd-project">{tracker === 'Linear' ? 'Team' : 'Project'}</label>
          {#if projectsLoading}
            <Skeleton rows={1} height={27} label="projects" />
          {:else if projectsError}
            <LoadState what="{container}s" variant="compact" error={projectsError} empty onretry={loadProjects} />
          {:else}
            <select
              id="pd-project"
              class="input"
              bind:value={projectKey}
              onchange={loadIssueTypes}
              disabled={submitting || projects.length === 0}
            >
              {#if projects.length === 0}
                <option value="">No {container}s found</option>
              {:else}
                {#each projects as p (p.key)}
                  <option value={p.key}>{p.name} ({p.key})</option>
                {/each}
              {/if}
            </select>
            {#if projectsTruncated}
              <p class="trunc-note" role="note">{truncatedNote('projects', projects.length)}</p>
            {/if}
          {/if}
        </div>

        <!-- Issue type -->
        <div class="field">
          <label class="label" for="pd-issuetype">Issue type</label>
          {#if issueTypesLoading}
            <Skeleton rows={1} height={27} label="issue types" />
          {:else}
            <select
              id="pd-issuetype"
              class="input"
              bind:value={issueType}
              disabled={submitting}
            >
              {#if issueTypes.length === 0}
                <option value="Story">Story</option>
              {:else}
                {#each issueTypes as t (t)}
                  <option value={t}>{t}</option>
                {/each}
              {/if}
            </select>
          {/if}
        </div>

      {:else}
        <!-- Space -->
        <div class="field">
          <label class="label" for="pd-space">Space</label>
          {#if spacesLoading}
            <Skeleton rows={1} height={27} label="spaces" />
          {:else if spacesError}
            <LoadState what="spaces" variant="compact" error={spacesError} empty onretry={loadSpaces} />
          {:else}
            <select
              id="pd-space"
              class="input"
              bind:value={spaceKey}
              disabled={submitting || spaces.length === 0}
            >
              {#if spaces.length === 0}
                <option value="">No spaces found</option>
              {:else}
                {#each spaces as sp (sp.key)}
                  <option value={sp.key}>{sp.name} ({sp.key})</option>
                {/each}
              {/if}
            </select>
            {#if spacesTruncated}
              <p class="trunc-note" role="note">{truncatedNote('spaces', spaces.length)}</p>
            {/if}
          {/if}
        </div>

        <!-- Optional parent page, picked by title -->
        <div class="field">
          <ConfluencePagePicker
            id="pd-parent"
            {accountId}
            {spaceKey}
            value={parentId}
            title={parentTitle}
            disabled={submitting}
            onchange={(id, t) => { parentId = id; parentTitle = t; }}
          />
        </div>

        <!-- Optional title override -->
        <div class="field">
          <label class="label" for="pd-title">Title override <span class="dim">(optional)</span></label>
          <input dir="auto"
            id="pd-title"
            class="input"
            bind:value={rfcTitle}
            placeholder="Defaults to story title"
            spellcheck="false"
            disabled={submitting}
          />
        </div>
      {/if}

      <!-- What is sent + who sees it (outward-facing confirm, patterns.md §5). -->
      <div class="pd-preview" data-testid="publish-preview">
        <div class="label">What is published</div>
        <div class="pd-preview-title">{(mode === 'rfc' && rfcTitle.trim()) || storyTitle || 'Untitled'}</div>
        {#if previewError}
          <LoadState what="the preview" variant="compact" error={previewError} empty onretry={() => void loadPreview(initialStoryId)} />
        {:else if previewBody === null}
          <Skeleton rows={4} height={14} label="the content" />
        {:else if previewLines.head.length === 0}
          <div class="loading-inline">No body — only the title is published.</div>
        {:else}
          <pre class="pd-preview-body">{previewLines.head.join('\n')}</pre>
          {#if previewLines.more > 0}
            <details>
              <summary class="pd-preview-more">Review all {plural(previewLines.head.length + previewLines.more, 'line')}</summary>
              <pre class="pd-preview-body">{previewLines.body}</pre>
            </details>
          {/if}
        {/if}
        {#if visibility}
          <div class="pd-visibility" data-testid="publish-visibility">{visibility}</div>
        {/if}
        {#if isDraft}
          <div class="pd-visibility">This draft becomes the published {mode === 'story' ? 'issue' : 'page'}.</div>
        {/if}
      </div>

      {#if previewStoryId && previewStoryId !== product.selectedId}
        <!-- Publish is disabled for this reason: say so instead of a silent grey button. -->
        <div class="field-error" data-testid="publish-story-changed" use:announceShown={STORY_CHANGED}>
          {STORY_CHANGED}
        </div>
      {/if}
      {#if formError}
        <div class="field-error" use:announceShown={{ text: formError, assertive: true }}>
          {formError}
          {#if formErrorDetail}<div class="pd-error-detail">{formErrorDetail}</div>{/if}
        </div>
      {/if}
    {/if}
  {/snippet}

  {#snippet footer()}
    <button class="btn ghost" onclick={onclose} disabled={submitting}>Cancel</button>
    <button
      class="btn primary"
      onclick={submit}
      disabled={submitting || accountsLoading || accounts.length === 0 || (mode === 'story' ? (projectsLoading || issueTypesLoading || !projectKey || !issueType) : (spacesLoading || !spaceKey)) || previewBody === null || !reviewedContent || !!previewError || previewStoryId !== product.selectedId}
    >
      {submitting ? 'Publishing…' : (mode === 'story' ? 'Publish story' : 'Publish RFC')}
    </button>
  {/snippet}
</Modal>

<style>
  .trunc-note {
    margin: 4px 0 0;
    font-size: var(--fs-xs);
    color: var(--warning);
  }
  .loading-inline {
    font-size: var(--fs-s);
    color: var(--text-dim);
    font-style: italic;
    padding: 4px 0;
  }
  .no-accounts {
    padding: 12px 14px;
    background: color-mix(in srgb, var(--text-dim) 8%, transparent);
    border-radius: var(--radius-s);
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.5;
  }
  .dim {
    font-weight: 400;
    text-transform: none;
    letter-spacing: 0;
    font-size: var(--fs-xs);
  }
  .input:disabled {
    opacity: var(--disabled-opacity);
    cursor: not-allowed;
  }
  .pd-preview {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin-bottom: 14px;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: color-mix(in srgb, var(--text-dim) 5%, transparent);
  }
  .pd-preview-title {
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
  }
  .pd-preview-body {
    margin: 0;
    font-family: inherit;
    font-size: var(--fs-s);
    line-height: 1.45;
    color: var(--text-dim);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    max-height: 120px;
    overflow-y: auto;
  }
  .pd-preview-more,
  .pd-visibility,
  .pd-error-detail {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .pd-visibility {
    margin-top: 4px;
  }
  .pd-error-detail {
    margin-top: 4px;
    overflow-wrap: anywhere;
  }
  .field-error {
    font-size: var(--fs-s);
    color: var(--danger);
    margin-bottom: 8px;
    padding: 6px 10px;
    background: color-mix(in srgb, var(--danger) 10%, transparent);
    border-radius: var(--radius-s);
  }
</style>
