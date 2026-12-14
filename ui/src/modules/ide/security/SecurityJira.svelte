<script lang="ts">
  import JiraIssueStatus from './JiraIssueStatus.svelte';
  import JiraCreateReview from './JiraCreateReview.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { onMount, untrack } from 'svelte';
  import { listIssueAccounts, listIssueProjects, listIssueTypes } from '../../../lib/api/issues';
  import { api, ApiError } from '../../../lib/api/client';
  import type {
    CreateIssueReq, CreateIssueResp, IssueAccount, IssueFollowUp, IssueProject, RecoverIssueFollowUp,
  } from '../../../lib/api/types';
  import { loadErrorText } from '../../../lib/loadError';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { openExternal, safeHttpUrl } from '../../../lib/external';

  let { title, description, followUpId, busy = $bindable(), oncreated }: {
    title: string; description: string; followUpId?: string; busy: boolean;
    oncreated: (result: CreateIssueResp, existing: boolean, account: string) => void;
  } = $props();

  const owner = untrack(() => auth.me?.id);
  let accounts = $state.raw<IssueAccount[]>([]);
  let projects = $state.raw<IssueProject[]>([]);
  let types = $state.raw<string[]>([]);
  let account = $state('');
  let project = $state('');
  let kind = $state('');
  let truncated = $state(false);
  let loading = $state(true);
  let error = $state('');
  let receipt = $state.raw<IssueFollowUp>();
  let receiptError = $state(false);
  let notice = $state('');
  let rejectedFields = $state('');
  let uncertain = $state(false);
  let existingKey = $state('');
  let keyAttempt = '';
  let read: AbortController | undefined;
  let confirming = '';
  let submitting = false;
  let alive = true;
  const destination = $derived(accounts.find(a => a.id === account));
  // A clear receipt only covers the selected account. Keep unresolved hints
  // within this mounted follow-up, without reading other accounts on return.
  let unresolved = $state.raw<string[]>([]);
  function rememberAttempt(id: string, pending: boolean) {
    const others = unresolved.filter(a => a !== id);
    unresolved = pending ? [...others, id] : others;
  }
  function tracker(url: string) {
    return url.replace(/\/+$/, '');
  }
  const accountHint = $derived.by(() => {
    if (!followUpId || accounts.length < 2 || auth.me?.id !== owner) return '';
    const site = destination && tracker(destination.base_url);
    const others = accounts.filter(a => a.id !== account && (!site || tracker(a.base_url) === site));
    if (!others.length) return '';
    const prior = others.find(a => unresolved.includes(a.id));
    return prior
      ? `An earlier attempt with ${prior.label} may have created an issue here. Check that account before continuing to avoid a duplicate.`
      : 'Otto checks each Jira account separately. To avoid a duplicate, choose the account you used before.';
  });
  const path = $derived('/issue/' + encodeURIComponent(account) + '/issues');
  const endpoint = $derived(followUpId ? path + '?follow_up_id=' + encodeURIComponent(followUpId) : path);
  const pending = $derived(receipt?.status === 'pending' ? receipt : null);
  const key = $derived(existingKey.trim().toUpperCase());
  const validKey = $derived(pending && key.startsWith(pending.project_key.toUpperCase() + '-')
    && /^[1-9]\d*$/.test(key.slice(pending.project_key.length + 1)));

  onMount(() => {
    void load();
    return () => {
      alive = false;
      read?.abort();
      if (confirming && confirmer.open && confirmer.message === confirming) confirmer.dismiss();
      if (submitting) busy = false;
    };
  });

  function current() {
    return alive && auth.me?.id === owner && auth.can('issues', 'edit');
  }

  // Check the local receipt before contacting Jira for choices. A late reply
  // from another account must never authorize a write to the current one.
  async function load(id = '', selection?: string) {
    read?.abort();
    read = new AbortController();
    const { signal } = read;
    const changed = id !== account;
    if (changed) {
      projects = [];
      project = kind = keyAttempt = existingKey = notice = rejectedFields = '';
      truncated = false;
    }
    account = id;
    types = [];
    loading = true;
    error = '';
    receiptError = false;
    try {
      if (!id) {
        const rows = await listIssueAccounts(signal);
        if (signal.aborted || !current()) return;
        accounts = rows.filter(a => a.provider === 'jira');
        if (accounts.length === 1) await load(accounts[0].id);
        return;
      }
      if (selection !== undefined) {
        project = selection;
        kind = notice = rejectedFields = '';
      } else {
        receipt = undefined;
        if (followUpId) {
          try {
            const result = await api.get<IssueFollowUp>(endpoint, signal, { noDedupe: true });
            if (signal.aborted || !current()) return;
            if (result.status === 'linked') {
              if (!result.issue?.key) throw new Error('Missing Jira key');
              rememberAttempt(id, false);
              notice = existingKey = '';
              receipt = result;
              return;
            }
            if (result.status === 'pending') {
              if (!result.attempt_id || !result.project_key || typeof result.can_retry !== 'boolean') throw new Error('Missing Jira attempt');
              rememberAttempt(id, true);
              if (result.attempt_id !== keyAttempt) existingKey = '';
              keyAttempt = result.attempt_id;
              if (project !== result.project_key) kind = '';
              project = result.project_key;
              receipt = result;
              if (!result.can_retry) return;
            } else if (result.status === 'clear') {
              rememberAttempt(id, false);
              receipt = result;
              existingKey = '';
            } else throw new Error('Unknown Jira receipt');
          } catch {
            if (!signal.aborted && current()) receiptError = true;
            return;
          }
        }
        if (!pending && !projects.some(p => p.key === project)) {
          project = kind = '';
          const page = await listIssueProjects(id, {}, signal);
          if (signal.aborted || !current()) return;
          projects = page.items;
          truncated = page.truncated;
          return;
        }
      }
      const result = await listIssueTypes(id, project);
      if (signal.aborted || !current()) return;
      types = result;
      if (!types.includes(kind)) kind = types.find(t => t === 'Task') ?? types[0] ?? '';
    } catch (e) {
      if (!signal.aborted && current()) error = loadErrorText(e);
    } finally {
      if (!signal.aborted && current()) loading = false;
    }
  }

  // A provider error may quote the draft. Surface field requirements only.
  function validationError(error: ApiError) {
    const reason = loadErrorText(error);
    const missing = reason.match(/required fields missing:\s*([^\n—]+)/i)?.[1]?.trim();
    if (missing) {
      // Prefer field labels over internal Jira IDs. The failed submission is
      // stronger evidence than an older preview, even after a receipt reread.
      rejectedFields = missing.replace(/\s*\(`?[\w.-]+`?\)(?=,|$)/g, '').trim() || 'Additional Jira fields';
      return '';
    }
    if (/sub-task type/i.test(reason)) return 'This issue type requires a parent. Choose another type or create the subtask in Jira.';
    if (/issue type/i.test(reason)) return 'Choose an issue type supported by this Jira project.';
    return 'Jira couldn’t accept this draft. Check the project, issue type and required fields.';
  }

  async function submit(link = false) {
    if (!current() || !destination || busy || (!link && loading) || receiptError || (followUpId && !receipt)) return;
    if (receipt?.status === 'linked') return;
    if (link) {
      if (!pending || !followUpId || !validKey) return;
    } else if ((pending && !pending.can_retry) || !types.includes(kind) || !title.trim()) return;
    const target = destination.base_url;
    const attempt = pending;
    const create: CreateIssueReq = {
      project_key: attempt?.project_key ?? project, issue_type: kind, summary: title.trim(), description: description.trim(),
    };
    const recover: RecoverIssueFollowUp | null = link && attempt && followUpId
      ? { follow_up_id: followUpId, attempt_id: attempt.attempt_id, key } : null;
    const warning = attempt
      ? 'Only retry if you checked Jira and found no issue. Jira may have accepted the first request. Trying again could create a duplicate.\n\n'
      : accountHint ? accountHint + '\n\n' : '';
    const identity = `Jira account: ${destination.label}\n`;
    const action = recover ? 'Link issue' : attempt ? 'Retry creation' : 'Create issue';
    confirming = recover
      ? `${identity}Verify ${key} in ${project} on ${target}? Otto sends the key to Jira, saves the link for this finding and adds the key to your draft. No ticket is created or edited.`
      : `${warning}${identity}Create a ${kind} in ${project} on ${target}? People with issue access can read the title and description. Jira may notify them.\n\n${create.summary}\n\n${create.description}`;
    submitting = busy = true;
    try {
      const ok = await confirmer.ask(confirming, {
        title: recover ? 'Link existing issue?' : attempt ? 'Retry Jira creation?' : 'Create Jira issue?',
        confirmLabel: action, danger: !!attempt && !recover,
      });
      confirming = '';
      if (!ok || !current()) return;
      const retry = attempt ? '&retry_attempt_id=' + encodeURIComponent(attempt.attempt_id) : '';
      const result = recover ? await api.put<CreateIssueResp>(path, recover)
        : await api.post<CreateIssueResp>(endpoint + retry, create);
      if (!current()) return;
      toasts.success(`${recover ? 'Linked' : 'Created'} ${result.key}`);
      oncreated(result, !!recover, account);
    } catch (e) {
      if (!current()) return;
      uncertain = !(e instanceof ApiError && e.status === 400);
      if (uncertain && followUpId) rememberAttempt(account, true);
      notice = e instanceof ApiError && e.status === 409
        ? 'This follow-up changed. Review the current receipt before continuing.'
        : recover ? 'Couldn’t confirm the link. Check the issue key and your Jira access.'
        : e instanceof ApiError && e.status === 400 ? validationError(e)
        : 'Couldn’t confirm issue creation.';
      // Never repeat a write on transport failure or conflict. Jira may have
      // accepted the issue even if this browser missed the response.
      if (followUpId) void load(account);
    } finally {
      submitting = false;
      if (alive) busy = false;
    }
  }
</script>

<label>Jira account
  <select class="input jira-target" dir="ltr" value={account} title={destination?.label} disabled={busy} onchange={e => void load(e.currentTarget.value)}>
    <option value="" disabled>Choose account</option>
    {#each accounts as a (a.id)}<option value={a.id}>{a.label} · {a.base_url}</option>{/each}
  </select>
</label>
{#if destination}
  <p class="jira-destination" dir="ltr">{destination.base_url}</p>
{/if}
{#if receipt?.status === 'linked'}
  {@const issue = receipt.issue}
  <div class="receipt">
    <strong dir="auto" use:announceShown={{ text: 'Linked ' + issue.key }}>Linked {issue.key}</strong>
    <p dir="auto">Otto saved the link locally. Editing this draft won’t change the Jira issue.</p>
    {#key receipt}
      <JiraIssueStatus {account} issueKey={issue.key} />
    {/key}
    <div class="actions">
      {#if safeHttpUrl(issue.url)}
        <button type="button" class="btn small" onclick={() => openExternal(issue.url)}>Open in Jira</button>
      {/if}
      <button type="button" class="btn small" onclick={() => oncreated(issue, true, account)}>Add key to draft</button>
    </div>
  </div>
{:else}
  {#if accountHint && !pending && !receiptError && !notice}
    <p class="jira-destination" dir="auto" use:announceShown={{ text: accountHint }}>{accountHint}</p>
  {/if}
  {#if notice}
    <p dir="auto" use:announceShown={{ text: notice, assertive: true }}>{notice}
      {#if uncertain && !pending}Check Jira before retrying to avoid a duplicate.{/if}
    </p>
  {/if}
  {#if receiptError}
    <div class="receipt">
      <strong dir="auto" use:announceShown={{ text: 'Couldn’t check the Jira receipt.', assertive: true }}>Couldn’t check the Jira receipt.</strong>
      <p dir="auto">Check Jira for this issue before trying again. Rechecking only reads the saved receipt.</p>
      <button type="button" class="btn small" onclick={() => void load(account)}>Recheck Jira receipt</button>
    </div>
  {:else}
    {#if pending}
      <div class="receipt">
        <strong dir="auto" use:announceShown={{ text: 'Jira may have created an issue in ' + project, assertive: true }}>Jira may have created an issue in {project}.</strong>
        <p dir="auto">Check Jira before retrying to avoid a duplicate. If you find the issue, link its key here.</p>
        <label>Existing issue key
          <input class="input" dir="ltr" bind:value={existingKey} placeholder={project + '-123'} disabled={busy} autocomplete="off" />
        </label>
        {#if key && !validKey}<p dir="auto">Enter an issue key for {project}, such as {project}-123.</p>{/if}
        <button type="button" class="btn small" dir="auto" disabled={busy || !validKey} onclick={() => submit(true)}>Link existing issue…</button>
        {#if !pending.can_retry}<p dir="auto">Recheck the receipt after five minutes to see if you can retry.</p>{/if}
        <button type="button" class="btn small" disabled={busy} onclick={() => void load(account)}>Recheck Jira receipt</button>
      </div>
    {:else if account && projects.length && (!followUpId || receipt?.status === 'clear')}
      <label>Jira project
        <select class="input" value={project} disabled={busy} onchange={e => void load(account, e.currentTarget.value)}>
          <option value="" disabled>Choose project</option>
          {#each projects as p (p.key)}<option value={p.key}>{p.key} · {p.name}</option>{/each}
        </select>
      </label>
      {#if truncated}<span>Jira returned a partial project list.</span>{/if}
    {/if}
    {#if loading || (busy && error)}
      <LoadState variant="compact" what="Jira" loading empty />
    {:else if error}
      <LoadState variant="compact" what="Jira" {error} empty onretry={() => void load(account)} />
    {:else if !accounts.length}
      <span>Connect a Jira account in Settings to create issues.</span>
    {:else if pending && !pending.can_retry}
      <!-- The pending receipt above is the only available action. -->
    {:else if account && !pending && !projects.length}
      <span>This account has no visible projects.</span>
    {:else if project && !types.length}
      <span>No available issue types for this project.</span>
    {:else if kind}
      <label>Issue type
        <select class="input" bind:value={kind} disabled={busy} onchange={() => { notice = rejectedFields = ''; }}>
          {#each types as t (t)}<option>{t}</option>{/each}
        </select>
      </label>
      {#key JSON.stringify([account, project, kind])}
        <JiraCreateReview {account} {project} {kind} {description} {title} {busy} bind:rejectedFields
          retry={!!pending} onreview={() => submit()} />
      {/key}
    {/if}
  {/if}
{/if}

<style>
  .jira-target { text-overflow: ellipsis; }
  .jira-destination { overflow-wrap: anywhere; }
  .receipt { display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--sp-2); }
  .actions { display: flex; flex-wrap: wrap; gap: var(--sp-2); }
  p { margin: 0; color: var(--text-dim); }
  @media (pointer: coarse) {
    .receipt button:global(.btn.small) { min-block-size: 44px; }
    .receipt button:global(.btn.small)::after { inset: 0; }
  }
</style>
