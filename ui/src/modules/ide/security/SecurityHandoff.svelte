<script lang="ts">
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { untrack } from 'svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import { getPrComposer } from '../../../lib/prComposer';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { git } from '../../../lib/stores/git.svelte';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import { canOpenPrs } from '../../../lib/api/git';
  import { copyWithToast } from '../../../lib/clipboard';
  import { openExternal, safeHttpUrl } from '../../../lib/external';
  import { loadErrorText } from '../../../lib/loadError';
  import type { CreateIssueResp, SecurityFinding, SecurityScanSummary, PrSummary } from '../../../lib/api/types';
  import { forgetReceipt, readReceipt, receiptKey, recordReceipt } from './pendingReviewLink';
  import { remediationDraft } from './securityReportActions';
  import { sha256Hex } from '../../../lib/sha256';
  import SecurityJira from './SecurityJira.svelte';
  import JiraIssueStatus from './JiraIssueStatus.svelte';
  import { saveTrail, type ReviewTrail } from './reviewTrail';
  import SecurityBuild from './SecurityBuild.svelte';

  let { projectId, finding, scan, onclose, onlink }: {
    projectId?: string;
    finding: SecurityFinding; scan: SecurityScanSummary; onclose: () => void;
    onlink: (repo: string, number: number, reconcile: boolean) => Promise<void>;
  } = $props();
  const CreatePr = getPrComposer();
  const initial = untrack(() => remediationDraft(finding, scan));
  const owner = untrack(() => auth.me?.id);
  const workspace = untrack(() => ws.currentId);
  let trailNotice = $state('');
  function keepLink(patch: Partial<ReviewTrail>) {
    if (owner !== auth.me?.id || workspace !== ws.currentId) return;
    trailNotice = saveTrail(owner, workspace, followUpId, patch)
      ? 'Link available in Review history for this tab.'
      : 'Couldn’t save this link for the next reload.';
  }

  const followUpId = $derived(projectId ? sha256Hex(JSON.stringify([projectId, scan.id, finding.fingerprint])) : undefined);
  let title = $state(initial.title);
  let description = $state(initial.description);
  let pane = $state<'jira' | 'jenkins' | 'git' | ''>('');
  let busy = $state(false);
  let issue = $state.raw<CreateIssueResp | null>(null);
  let linked = $state(false);
  let issueAccount = $state('');
  const key = untrack(() => receiptKey(owner, workspace, projectId, scan.id, finding.fingerprint));
  const pending = readReceipt(key);
  let repoId = $state(pending?.repo ?? '');
  let created = $state.raw<Pick<PrSummary, 'number'> | null>(pending ?? null);
  let linkError = $state(pending ? 'The link may not have been saved. Retry checks the existing decision and never creates a new PR.' : '');
  let volatile = $state(false);
  const candidates = $derived(git.allRepos.filter(r => r.path === finding.root
    && r.workspace_id === ws.currentId && canOpenPrs(r)));

  function addLine(line: string) {
    description = [description.trimEnd(), line].filter(Boolean).join('\n\n');
    pane = '';
  }

  function addIssue(result: CreateIssueResp, existing: boolean, account: string) {
    issue = result;
    issueAccount = account;
    keepLink({ issue: { accountId: account, key: result.key } });
    linked = existing;
    if (!existing || !description.split('\n').some(line => line.trim() === result.key)) addLine(result.key);
    else pane = '';
  }

  async function chooseRepo() {
    pane = 'git';
    busy = true;
    try { await git.loadAllRepos(true); }
    finally { busy = false; }
  }

  // One link write per attempt. The receipt's Retry reads "Retrying…" and is
  // disabled while a save is in flight (loading={busy}); the guard also drops a
  // repeat that lands before that re-render (a double-click, a held Enter).
  // The failed receipt stays up meanwhile, so focus stays in its region.
  async function link(pr: Pick<PrSummary, 'number'>) {
    if (busy) return;
    busy = true;
    const reconcile = !!created;
    created = pr;
    const receipt = { repo: repoId, number: pr.number };
    volatile = !recordReceipt(key, receipt);
    try {
      if (owner !== auth.me?.id || workspace !== ws.currentId) throw new Error('Reopen this report in the original workspace.');
      await onlink(repoId, pr.number, reconcile);
      forgetReceipt(key, receipt);
      onclose();
    } catch (e) { linkError = loadErrorText(e); }
    finally { busy = false; }
  }
</script>

{#if owner !== auth.me?.id || workspace !== ws.currentId}
  <Modal title="Follow up on finding" width={580} {onclose}>The signed-in user or workspace changed. Reopen this finding to start a new draft.</Modal>
{:else if repoId && !created}
  <LazyMount lazy={CreatePr} quiet what="the pull request" onerror={() => repoId = ''} props={{
    repoId, initialDraft: { title, description }, onclose: () => repoId = '', oncreated: link,
  }} />
{:else}
  <Modal title="Follow up on finding" width={580} {onclose} dismissable={!busy}
    dirty={!created && (!issue || linked) && (title !== initial.title || description !== initial.description)}>
    <div class="draft">
      {#if created}
        <strong>PR #{created.number} created</strong>
        {#if volatile && linkError}<p>Keep this PR number before leaving. This computer couldn’t save it.</p>{/if}
        {#if linkError}
          <LoadState variant="compact" what="the PR link" error={linkError} loading={busy} empty onretry={() => created && link(created)} />
        {:else}
          <p>Linking the pull request…</p>
        {/if}
      {:else}
        <p dir="auto">Review this draft before sharing it. Add the context your team needs. Source, local paths and scanner messages are omitted.</p>
        <label>Title<input dir="auto" class="input" bind:value={title} maxlength="255" disabled={busy} /></label>
        <label>Description<textarea dir="auto" class="input" bind:value={description} rows="7" disabled={busy}></textarea></label>
        {#if issue && auth.can('issues', 'edit')}
          <div class="issue-result">
            <strong>{linked ? 'Linked' : 'Created'} {issue.key}</strong>
            <p dir="auto">{linked ? 'Otto saved the link locally. ' : ''}Editing this draft won’t change the Jira issue.</p>
            <JiraIssueStatus account={issueAccount} issueKey={issue.key} />
            {#if safeHttpUrl(issue.url)}
              <button type="button" class="btn small" onclick={() => issue && openExternal(issue.url)}>Open in Jira</button>
            {/if}
            {#if issue.verification?.ok === false}
              <p use:announceShown={{ text: 'Check the created issue in Jira', assertive: true }}>The issue exists. Check these fields in Jira before continuing.</p>
              {#each issue.verification.checks.filter(c => !c.ok) as check, i (i)}<p>{check.name} · {check.detail}</p>{/each}
            {/if}
          </div>
        {/if}
        {#if trailNotice}<p use:announceShown={{ text: trailNotice }}>{trailNotice}</p>{/if}
        <div class="choices">
          {#if auth.can('issues', 'edit') && !issue}
            <button class="btn small" type="button" disabled={busy} aria-pressed={pane === 'jira'}
              onclick={() => pane = pane === 'jira' ? '' : 'jira'}>Jira issue</button>
          {/if}
          {#if auth.can('ci', 'view')}
            <button class="btn small" type="button" disabled={busy} aria-pressed={pane === 'jenkins'}
              onclick={() => pane = pane === 'jenkins' ? '' : 'jenkins'}>Add Jenkins build</button>
          {/if}
          {#if auth.can('git', 'edit') && finding.root}
            <button class="btn small" type="button" disabled={busy || !title.trim()} aria-pressed={pane === 'git'}
              onclick={() => pane === 'git' ? pane = '' : void chooseRepo()}>Prepare pull request</button>
          {/if}
          <button type="button" class="btn small ghost" onclick={() => copyWithToast(title + '\n\n' + description, 'Draft')}>Copy draft</button>
        </div>
        {#if pane === 'jira' && auth.can('issues', 'edit')}
          {#key followUpId}
            <SecurityJira {title} {description} {followUpId} bind:busy oncreated={addIssue} />
          {/key}
        {:else if pane === 'jenkins'}
          <SecurityBuild onadd={(line, build) => { keepLink({ build }); addLine(line); }} />
        {:else if pane === 'git'}
          {#if busy}
            <LoadState variant="compact" what="repositories" loading empty />
          {:else if git.allReposError}
            <LoadState variant="compact" what="repositories" error={git.allReposError} empty onretry={chooseRepo} />
          {:else if !candidates.length}
            <p>Connect this exact folder to GitHub, GitLab or Bitbucket Cloud in this workspace’s Git view.</p>
          {:else}
            <p>Choose a branch with your fix in the next step. Creating the PR marks this finding in progress. Otto leaves the code unchanged.</p>
            {#each candidates as repo (repo.id)}
              <button type="button" class="btn" disabled={!title.trim()} onclick={() => repoId = repo.id}>
                Review PR · {repo.name} · {repo.forge ?? repo.provider ?? 'Git'}
              </button>
            {/each}
          {/if}
        {/if}
      {/if}
    </div>
  </Modal>
{/if}

<style>
  .draft { display: grid; font-size: var(--fs-s); overflow-wrap: anywhere; gap: var(--sp-4); grid-template-columns: minmax(0,1fr); }
  .draft :global(label) { display: grid; gap: var(--sp-2); min-inline-size: 0; }
  .draft :global(.input) { inline-size: 100%; min-inline-size: 0; box-sizing: border-box; }
  .draft p { margin: 0; color: var(--text-dim); }
  .draft textarea { resize: vertical; min-block-size: 7em; }
  .choices { display: flex; flex-wrap: wrap; gap: var(--sp-2); }
  .issue-result { display: grid; gap: var(--sp-2); justify-items: start; }
  .choices [aria-pressed=true] { background: var(--accent-soft); color: var(--accent-text); }
  @media (pointer: coarse) and (max-width: 640px) {
    /* WebKit can keep the old content width when a receipt makes the sheet scroll. */
    :global(.sheet-body):has(.draft) { overflow-y: scroll; }
  }
</style>
