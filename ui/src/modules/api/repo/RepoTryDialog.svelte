<script lang="ts">
  // Try the collection's GET requests on an environment. A separate step: the
  // person picks the environment, sees its host, and confirms before anything
  // is sent. Production is refused, here and in the daemon; when neither the
  // environment nor the host says what it is, the person has to.
  import { onDestroy } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { api } from '../../../lib/api/client';
  import type { Id, RepoTryPlan, RepoTryReq, RepoTryResult } from '../../../lib/api/types';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { plural } from '../../../lib/plural';
  import { apiClient } from '../../../lib/stores/apiClient.svelte';
  import { environmentLabel } from '../environmentLabels.svelte';
  import { isProdApiEnv } from '../prodGuard';
  import { repoBase } from './repoLinks.svelte';
  import { mayTry, resultWords } from './repoModel';

  interface Props { id: Id; environmentId: Id | null; onclose: () => void }
  let { id, environmentId, onclose }: Props = $props();
  const uid = $props.id();

  // svelte-ignore state_referenced_locally
  let envId = $state(environmentId ?? '');
  let plan = $state.raw<RepoTryPlan | null>(null);
  let error = $state('');
  let loading = $state(false);
  let left = $state.raw<ReadonlySet<Id>>(new Set());
  let results = $state.raw<ReadonlyMap<Id, RepoTryResult>>(new Map());
  let sending = $state<Id | null>(null);
  let notProd = $state(false);
  let stop = false;
  onDestroy(() => (stop = true));

  const base = (): string => `${repoBase(apiClient.wsId() ?? '')}/collections/${encodeURIComponent(id)}/repo/try`;

  let seq = 0;
  async function load(): Promise<void> {
    const env = envId;
    const mine = ++seq;
    plan = null;
    results = new Map();
    left = new Set();
    notProd = false;
    error = '';
    if (!env) return;
    loading = true;
    try {
      const got = await api.get<RepoTryPlan>(`${base()}?environment_id=${encodeURIComponent(env)}`);
      if (mine === seq) plan = got;
    } catch (e) {
      if (mine === seq) error = loadErrorText(e);
    } finally {
      if (mine === seq) loading = false;
    }
  }
  $effect(() => void load());

  const sendable = $derived(plan && !plan.refused && plan.origin ? plan.requests.filter((r) => !r.skip) : []);
  const skipped = $derived(plan ? plan.requests.filter((r) => r.skip) : []);
  const picked = $derived(sendable.filter((r) => !left.has(r.request_id)));

  async function send(): Promise<void> {
    const p = plan;
    if (!p?.host || !p.origin || !picked.length || sending || !mayTry(p, notProd)) return;
    const todo = picked;
    const host = p.host;
    const ok = await confirmer.ask(`Send ${plural(todo.length, 'GET request')} to ${host}?`, {
      title: `Try on ${p.environment}`,
      confirmLabel: `Send to ${p.environment}`,
      danger: false,
      detail: {
        label: 'Requests',
        text: todo.map((r) => `GET ${r.url}`).join('\n'),
        audience: `${p.environment} at ${p.origin}. Redirects are not followed. Only GET is sent, with this environment’s login.`,
      },
    });
    if (!ok || plan !== p) return;
    stop = false;
    let newHost = false;
    // One at a time: the person can stop between two requests.
    for (const r of todo) {
      if (stop || plan !== p) break;
      sending = r.request_id;
      let result = await one(p, r.request_id, newHost);
      if (result.needs_confirm && !stop) {
        newHost = await confirmer.ask(`The login of “${r.name}” has not been sent to ${host} before. Send it there?`, {
          title: 'New host for this login', confirmLabel: `Send to ${host}`, danger: false,
        });
        if (!newHost) stop = true;
        else result = await one(p, r.request_id, true);
      }
      if (plan !== p) break;
      results = new Map(results).set(r.request_id, result);
    }
    sending = null;
  }
  async function one(p: RepoTryPlan, request: Id, newHost: boolean): Promise<RepoTryResult> {
    try {
      const body: RepoTryReq = {
        environment_id: p.environment_id,
        origin: p.origin ?? '',
        request_ids: [request],
        ...(newHost ? { confirm_new_host: true } : {}),
        ...(p.unsure && notProd ? { confirm_unknown: true } : {}),
      };
      const [got] = await api.long.post<RepoTryResult[]>(base(), body);
      if (got) return got;
      throw new Error('No answer came back.');
    } catch (e) {
      // A refusal (production, another host now) holds for the rest too.
      stop = true;
      return { request_id: request, status: null, duration_ms: null, history_id: null, fits: null, note: null, redirects_to: null, needs_confirm: false, error: loadErrorText(e) };
    }
  }
  function toggle(request: Id): void {
    const next = new Set(left);
    if (!next.delete(request)) next.add(request);
    left = next;
  }
</script>

<Modal title="Try on an environment" width={680} dismissable={!sending} {onclose}>
  <div class="field">
    <label for="{uid}-env">Environment</label>
    <select id="{uid}-env" class="input" bind:value={envId} disabled={!!sending}>
      <option value="" disabled>Choose an environment</option>
      {#each apiClient.environments as env (env.id)}
        <option value={env.id} disabled={isProdApiEnv(env.name)}>{environmentLabel(env)}{isProdApiEnv(env.name) ? ' (production, not allowed)' : ''}</option>
      {/each}
    </select>
  </div>
  {#if envId}
    <LoadState what="the requests" {loading} {error} empty={!plan} onretry={() => void load()}>
      {#if plan}
        {#if plan.refused}
          <p class="refused"><Icon name="shield" size={14} />{plan.refused}</p>
        {:else if !plan.host}
          <p class="note">This environment has no address yet. Fill it in first.</p>
        {:else}
          <p class="note">Sends to <strong dir="ltr">{plan.origin}</strong>. Only GET requests, one after another. A redirect is shown, not followed.</p>
          {#if plan.unsure}
            <div class="unsure">
              <p><Icon name="warning" size={14} />Otto can’t tell whether this is production. Neither the environment’s name nor the host clearly says it is not.</p>
              <label><input type="checkbox" bind:checked={notProd} disabled={!!sending} /><span>I checked: <strong dir="ltr">{plan.host}</strong> is not production</span></label>
            </div>
          {/if}
          <ul>
            {#each sendable as r (r.request_id)}
              {@const result = results.get(r.request_id)}
              {@const words = result ? resultWords(result) : null}
              <li>
                <label>
                  <input type="checkbox" checked={!left.has(r.request_id)} disabled={!!sending} onchange={() => toggle(r.request_id)} />
                  <span class="mono ellipsis" dir="ltr" title={r.url}>{r.url}</span>
                </label>
                {#if sending === r.request_id}<span class="spinner" aria-hidden="true"></span>
                {:else if words}<span class="result {words.tone}"><Icon name={words.tone === 'ok' ? 'check' : 'warning'} size={12} />{words.label}</span>{/if}
              </li>
            {/each}
          </ul>
          {#if !sendable.length}<p class="note">No request can be sent here.</p>{/if}
        {/if}
        {#if skipped.length && !plan.refused}
          <details>
            <summary>{plural(skipped.length, 'request')} not sent</summary>
            <ul>{#each skipped as r (r.request_id)}<li><span class="mono ellipsis" dir="ltr" title={r.url}>{r.method} {r.name}</span><span class="note">{r.skip}</span></li>{/each}</ul>
          </details>
        {/if}
      {/if}
    </LoadState>
  {/if}
  <span class="sr-only" role="status">{results.size ? `${results.size} of ${picked.length} answered` : ''}</span>
  {#snippet footer()}
    {#if sending}
      <button class="btn" onclick={() => (stop = true)}>Stop</button>
    {:else}
      <button class="btn" onclick={onclose}>Close</button>
      <button class="btn primary" onclick={() => void send()} disabled={!picked.length || !plan || !mayTry(plan, notProd)}>Send {plural(picked.length, 'GET request')}…</button>
    {/if}
  {/snippet}
</Modal>

<style>
  .note { margin: 8px 0; font-size: var(--fs-s); color: var(--text-dim); }
  .refused { display: flex; align-items: center; gap: 8px; margin: 8px 0; font-size: var(--fs-m); }
  .refused :global(svg) { color: var(--warning); flex-shrink: 0; }
  .unsure { margin: 8px 0; padding: 8px 12px; border: 1px solid var(--warning); border-radius: var(--radius-m); font-size: var(--fs-m); }
  .unsure p { display: flex; align-items: flex-start; gap: 8px; margin: 0; }
  .unsure p :global(svg) { color: var(--warning); flex-shrink: 0; margin-block-start: 2px; }
  .unsure label { display: flex; align-items: center; gap: 8px; min-block-size: 44px; overflow-wrap: anywhere; }
  ul { list-style: none; margin: 0; padding: 0; max-block-size: min(360px, 45vh); overflow-y: auto; font-size: var(--fs-s); }
  li { display: flex; align-items: center; gap: 10px; min-block-size: 32px; border-block-end: 1px solid var(--separator); }
  li .note { margin: 0; }
  li label { flex: 1; min-inline-size: 0; display: flex; align-items: center; gap: 8px; }
  .result { display: flex; align-items: center; gap: 6px; max-inline-size: 55%; overflow-wrap: anywhere; }
  .result.ok :global(svg) { color: var(--success); flex-shrink: 0; }
  .result.warn :global(svg) { color: var(--warning); flex-shrink: 0; }
  summary { cursor: pointer; font-size: var(--fs-s); padding-block: 8px; }
</style>
