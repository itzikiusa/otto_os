<script lang="ts">
  // The one line under the URL, only while a {{variable}} the request uses has
  // no value: say which one, and set it right here. A message shows it too,
  // above its parts: that one isn't sent before every variable has a value.
  import { tick } from 'svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import type { VarResolution } from '../../lib/api/apiVars';
  import type { ApiEnvironment } from '../../lib/api/types';
  import { environmentLabel } from './environmentLabels.svelte';
  import { setMissingValue } from './variableActions';

  interface Props {
    missing: VarResolution[];
    env: ApiEnvironment | null;
    canEdit: boolean;
    /** Without a value it isn't sent at all (a request goes out as typed). */
    blocks?: boolean;
    /** The last missing variable was set: this line is gone, so move focus on. */
    ondone?: () => void;
  }
  let { missing, env, canEdit, blocks = false, ondone }: Props = $props();

  let picked = $state<string | null>(null);
  const current = $derived(missing.find((v) => v.name === picked) ?? missing[0]);
  const saves = $derived(!!env && canEdit);
  // The typed text belongs to one variable in one environment. Kept with both,
  // it can never be saved under another name after a tab or environment switch.
  const owner = $derived(`${env?.id ?? ''}:${current?.name ?? ''}`);
  let typed = $state({ owner: '', text: '' });
  const value = $derived(typed.owner === owner ? typed.text : '');
  let busy = $state(false);

  async function set(): Promise<void> {
    if (!current || !value || busy) return;
    busy = true;
    try {
      if (!(await setMissingValue(current.name, value, env, canEdit))) return;
      typed = { owner: '', text: '' };
      await tick();
      if (missing.length === 0) ondone?.();
    } finally {
      busy = false;
    }
  }

  function pick(e: MouseEvent): void {
    ctxMenu.show(e, missing.map((v) => ({ label: v.name, checked: v.name === current?.name, action: () => (picked = v.name) })), {
      filter: missing.length >= 8, filterPlaceholder: 'Find a variable',
    });
  }
</script>

{#if current}
  <form class="missing-var" data-testid="missing-variable" onsubmit={(e) => { e.preventDefault(); void set(); }}>
    <span class="what" use:announceShown={`${current.name} has no value.`} title={blocks ? 'The message isn’t sent until it has a value.' : 'Until it has a value it is sent as typed.'}><span class="mono" dir="ltr">{current.name}</span> has no value{blocks ? ', so the message can’t be sent' : ''}.</span>
    <input
      class="input mono mv-value"
      dir="ltr"
      value={value}
      placeholder={saves && env ? `Value for ${environmentLabel(env)}` : 'Value for this session'}
      aria-label="Value of {current.name}"
      spellcheck="false"
      autocomplete="off"
      oninput={(e) => (typed = { owner, text: e.currentTarget.value })}
    />
    <button type="submit" class="btn small mv-action" disabled={!value || busy}>Set</button>
    {#if missing.length > 1}
      <button type="button" class="btn small ghost mv-action" aria-haspopup="menu" title="Choose which variable to set" onclick={pick}>{missing.length - 1} more</button>
    {/if}
  </form>
{/if}

<style>
  .missing-var { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; min-width: 0; font-size: var(--fs-s); }
  .what { color: var(--warning); font-weight: 600; overflow-wrap: anywhere; }
  .mv-value { inline-size: 180px; min-width: 0; block-size: 26px; font-size: var(--fs-s); }
  @media (max-width: 640px), (pointer: coarse) {
    .mv-value { flex: 1 1 160px; min-block-size: 44px; }
    .mv-action { min-block-size: 44px; }
  }
</style>
