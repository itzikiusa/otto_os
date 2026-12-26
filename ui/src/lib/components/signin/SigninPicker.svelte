<script lang="ts">
  // "Sign-in" in a connection's form: which of the person's sign-ins gets the
  // connection past Cloudflare Access. The form saves the connection first (a
  // new one has no id before), then calls `save(id)`. Someone else's sign-in
  // shows by name; choosing another replaces it.
  import { onMount } from 'svelte';
  import { signinsApi } from '../../api/signins';
  import type { SigninBinding, SigninConsumerKind } from '../../api/types';
  import { loadErrorText } from '../../loadError';
  import { mismatch, signinWord } from '../../signinModel';
  import { phoneDevice } from '../../stores/phoneDevice.svelte';
  import { followSignins, signins } from '../../stores/signins.svelte';
  import Badge from '../Badge.svelte';
  import LoadState from '../LoadState.svelte';

  interface Props {
    kind: SigninConsumerKind;
    /** The connection; null while it is being added. */
    consumerId: string | null;
    /** Its address, as typed: a sign-in works for its own address only. */
    url?: string;
    disabled?: boolean;
    /** Why the choice can't be saved, or ''. */
    problem?: string;
    onchange?: () => void;
  }
  let { kind, consumerId, url = '', disabled = false, problem = $bindable(''), onchange }: Props = $props();

  const NEW = 'new';
  const uid = $props.id();
  let binding = $state.raw<SigninBinding | null>(null);
  let choice = $state('');
  let tcp = $state(false);
  let loading = $state(true);
  let error = $state('');

  followSignins();
  void phoneDevice.ensure();

  async function load(): Promise<void> {
    loading = true;
    error = '';
    try {
      const [b] = await Promise.all([consumerId ? signinsApi.binding(kind, consumerId) : null, signins.load(signins.loaded)]);
      binding = b;
      reset();
      if (!signins.loaded && !signins.refused) error = signins.error;
    } catch (e) {
      error = loadErrorText(e);
    } finally {
      loading = false;
    }
  }
  onMount(() => void load());

  /** Back to what is stored (the form's changes were discarded). */
  export function reset(): void {
    choice = binding?.signin_id ?? '';
    tcp = binding?.options.tcp ?? false;
  }

  const chosen = $derived(signins.get(choice));
  const theirs = $derived(binding && !binding.yours ? binding : null);
  const changed = $derived(choice !== (binding?.signin_id ?? '') || (!!choice && tcp !== (binding?.options.tcp ?? false)));
  const wrong = $derived(mismatch(kind, url, chosen));
  $effect(() => {
    problem = wrong;
  });

  function pick(value: string, el: HTMLSelectElement): void {
    if (value === NEW) {
      el.value = choice;
      signins.add(url.startsWith('https://') ? url : undefined, (s) => {
        choice = s.id;
        onchange?.();
      });
      return;
    }
    choice = value;
    onchange?.();
  }

  /** Store the choice for the saved connection. Throws what the daemon answers. */
  export async function save(id: string): Promise<void> {
    if (loading || error || !changed) return;
    if (choice) binding = await signinsApi.bind(kind, id, choice, { tcp: kind === 'k8s' && tcp });
    else {
      await signinsApi.unbind(kind, id);
      binding = null;
    }
  }
</script>

{#if !signins.refused && !phoneDevice.isPairedPhone}
  <div class="field" data-testid="signin-picker">
    <label for="{uid}-signin">Sign-in <span class="dim">(optional)</span></label>
    <LoadState variant="compact" what="your sign-ins" {loading} {error} empty={loading || !!error} onretry={() => void load()}>
      <div class="pick">
        <select id="{uid}-signin" class="input" value={choice} {disabled} onchange={(e) => pick(e.currentTarget.value, e.currentTarget)}>
          <option value="">None</option>
          {#if theirs}<option value={theirs.signin_id}>{theirs.signin_name} (added by someone else)</option>{/if}
          {#each signins.list as s (s.id)}<option value={s.id}>{s.name}</option>{/each}
          <option value={NEW}>New sign-in…</option>
        </select>
        {#if chosen}
          {@const word = signinWord(chosen)}
          <Badge tone={word.tone} label={word.label} live={word.live} />
          {#if chosen.state !== 'signed_in'}
            <button type="button" class="btn small" onclick={() => signins.open(chosen.id, { start: chosen.state === 'signed_out' })}>Sign in</button>
          {/if}
        {/if}
      </div>
    </LoadState>
    {#if wrong}
      <span class="hint bad">{wrong}</span>
    {:else}
      <span class="hint">
        {#if kind === 'k8s'}For a cluster behind Cloudflare Access.
        {:else if kind === 'api_env'}For services behind Cloudflare Access. Used when you press Send yourself, never by agents or runs.
        {:else}For a server behind Cloudflare Access. Otto signs in by itself and you confirm the second factor.{/if}
        {#if choice && kind !== 'api_env'}Everyone who can use this connection goes through your session.{/if}
      </span>
    {/if}
    {#if kind === 'k8s' && choice}
      <label class="check">
        <input type="checkbox" bind:checked={tcp} {disabled} onchange={() => onchange?.()} data-testid="signin-tcp" />
        <span>Published as TCP <span class="dim">(what <code>cloudflared access tcp</code> connects to). Needed when the cluster signs you in with a client certificate.</span></span>
      </label>
    {/if}
  </div>
{/if}

<style>
  .field {
    margin: 0;
  }
  .pick {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--sp-4);
  }
  .pick select {
    flex: 1 1 200px;
    inline-size: auto;
    min-inline-size: 0;
  }
  .hint {
    line-height: 1.5;
  }
  .field .hint.bad {
    color: var(--danger);
  }
  .check {
    display: flex;
    gap: var(--sp-4);
    align-items: flex-start;
    font-size: var(--fs-s);
    line-height: 1.5;
    color: var(--text);
  }
  .dim {
    color: var(--text-dim);
    font-weight: 400;
  }
  code {
    font-family: var(--font-mono);
  }
</style>
