<script lang="ts">
  import Badge from '../../lib/components/Badge.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { plural } from '../../lib/plural';
  import { formatPreflightBytes, hasPreflightIssues, type PushPreflightConfirmOpts, type PushPreflightReq, type PushPreflightResp } from './pushPreflight';
  import { buildFirstPushTrackingPreview } from './gitWorktreeSubmoduleWorktree';

  let {
    resp,
    req,
    opts,
    localBranch,
    existingUpstream = null,
    remoteBranchExists = null,
    targetRemoteBranch = null,
    onfinish,
  }: {
    resp: PushPreflightResp;
    req: PushPreflightReq;
    opts: PushPreflightConfirmOpts;
    localBranch?: string;
    existingUpstream?: string | null;
    remoteBranchExists?: boolean | null;
    targetRemoteBranch?: string | null;
    onfinish: (accepted: boolean) => void;
  } = $props();

  const resolvedLocal = $derived((localBranch || req.expected_target?.branch || req.branch || '').trim());
  const resolvedDest = $derived((targetRemoteBranch || req.branch || resolvedLocal).trim());
  const target = $derived([req.remote, resolvedDest].filter(Boolean).join('/') || 'the remote');
  const hasIssues = $derived(hasPreflightIssues(resp));
  const trackingPreview = $derived(
    resolvedLocal
      ? buildFirstPushTrackingPreview({
          localBranch: resolvedLocal,
          existingUpstream,
          targetRemote: req.remote || 'origin',
          targetRemoteBranch: resolvedDest,
          remoteBranchExists,
          commitsAhead: resp.commits_ahead ?? 0,
        })
      : null,
  );
  const groups = $derived([
    { title: 'Potential secrets', items: resp.secrets ?? [] },
    { title: 'Sensitive control paths', items: resp.control_paths ?? [] },
    { title: 'Large files', hint: '> 5 MiB', items: resp.large_blobs ?? [] },
  ].filter(group => group.items.length));
  const total = $derived(groups.reduce((n, group) => n + group.items.length, 0));
  const oversized = $derived(resp.oversized_patches ?? []);
  const pageSize = 6;
  let limits = $state<Record<string, number>>({});
</script>

<Modal title={opts.title} width={580} onclose={() => onfinish(false)}>
  <div class="review">
    <div class="target">
      <Icon name="gitPush" size={16} />
      <div>
        {resp.commits_ahead ? plural(resp.commits_ahead, 'outgoing commit') : 'Outgoing changes'} to
        <strong dir="ltr">{target}</strong>
      </div>
    </div>
    {#if trackingPreview}
      <div class="tracking-preview" data-testid={trackingPreview.isFirstPush ? 'first-push-tracking-preview' : 'existing-upstream-tracking'}>
        <Icon name="branch" size={14} />
        <div>
          <div>{trackingPreview.summary}</div>
          <code dir="ltr">{trackingPreview.gitCommand}</code>
        </div>
      </div>
    {/if}
    {#if resp.incomplete || (hasIssues && !total)}
      <div class="notice">
        <Icon name="warning" size={16} />
        <div>
          {resp.incomplete ? 'Part of this push could not be checked.' : 'The safety check flagged an issue in the outgoing push.'}
          {#if oversized.length}
            Patch over 128 MiB. Content check incomplete for <code dir="ltr">{oversized.slice(0, 3).join(', ')}</code>{oversized.length > 3 ? ' and ' + (oversized.length - 3) + ' more' : ''}.
          {/if}
        </div>
      </div>
    {/if}
    {#each groups as group (group.title)}
      {@const limit = limits[group.title] ?? pageSize}
      <section>
        <h3>{group.title} <Badge>{group.items.length}</Badge>{#if group.hint}<span>{group.hint}</span>{/if}</h3>
        <ul>
          {#each group.items.slice(0, limit) as item}
            {@const size = item.bytes ?? item.size_bytes}
            {@const sizeText = size != null && size > 0 ? formatPreflightBytes(size) : ''}
            {@const reason = (item.detail ?? item.message ?? '').trim()}
            {@const detail = sizeText && reason.startsWith(sizeText) ? reason.slice(sizeText.length).trim() : reason}
            {@const showDetail = detail && detail !== '(' + group.hint + ')'}
            <li class:compact={!!sizeText && !showDetail}>
              <code dir="ltr">{(item.path ?? item.file_path ?? '').trim() || 'Unknown path'}{item.line && item.line > 0 ? ':' + item.line : ''}</code>
              {#if detail || sizeText || item.commit}
                <div class="metadata">
                  {#if sizeText}<strong title={size + ' bytes'}>{sizeText}</strong>{/if}
                  {#if showDetail}<span>{detail}</span>{/if}
                  {#if item.commit}<code dir="ltr">{item.commit.slice(0, 7)}</code>{/if}
                </div>
              {/if}
            </li>
          {/each}
        </ul>
        {#if group.items.length > limit}
          <button class="btn small ghost" onclick={() => limits[group.title] = limit + pageSize}>
            Show {Math.min(pageSize, group.items.length - limit)} more
            <span class="sr-only">{group.title}</span>
          </button>
        {/if}
      </section>
    {/each}
    <div>Cancel to review the changes, or push them to the remote as they are.</div>
  </div>
  {#snippet footer()}
    <button class="btn" data-autofocus onclick={() => onfinish(false)}>Cancel</button>
    <button class="btn" class:danger-solid={opts.danger} onclick={() => onfinish(true)}>{opts.confirmLabel}</button>
  {/snippet}
</Modal>

<style>
  .review { display: grid; gap: 12px; overflow-wrap: anywhere; font-size: var(--fs-s); color: var(--text-dim); }
  .target, .notice { display: flex; align-items: flex-start; gap: 8px; }
  .target :global(svg), .notice :global(svg) { flex: none; }
  .target strong { color: var(--text); }
  .notice { color: var(--warning); background: var(--warning-soft); border-radius: var(--radius-s); padding: 8px; }
  .tracking-preview { display: flex; align-items: flex-start; gap: 8px; color: var(--accent-text); background: var(--accent-soft); border-radius: var(--radius-s); padding: 8px; }
  .tracking-preview :global(svg) { flex: none; margin-block-start: 2px; }
  .tracking-preview code { display: block; margin-block-start: 4px; font-size: var(--fs-xs); color: var(--text); }
  h3 { display: flex; align-items: center; gap: 6px; margin: 0 0 6px; color: var(--text); font-size: var(--fs-s); }
  h3 span { font-size: var(--fs-xs); color: var(--text-dim); font-variant-numeric: tabular-nums; }
  ul { list-style: none; background: var(--surface); border: 1px solid var(--separator); border-radius: var(--radius-m); padding: 0; margin: 0; }
  li { padding: 8px 10px; }
  li.compact { display: flex; flex-wrap: wrap; gap: 4px 10px; align-items: baseline; }
  li.compact > code { flex: 1 1 18ch; min-inline-size: 0; }
  li.compact .metadata { margin-block-start: 0; font-variant-numeric: tabular-nums; }
  li + li { border-block-start: 1px solid var(--separator); }
  code { font: inherit; font-family: var(--font-mono); }
  li > code { display: block; color: var(--text); }
  .metadata { display: flex; align-items: baseline; flex-wrap: wrap; gap: 4px 8px; margin-block-start: 4px; }
  .metadata code { font-size: var(--fs-xs); margin-inline-start: auto; }
  section > button { margin-block-start: 4px; }
</style>
