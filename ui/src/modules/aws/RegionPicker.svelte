<script lang="ts">
  // Shared region switcher for the regional AWS views (A-1). Seeds from the
  // last region picked for this account + service (localStorage, per viewer),
  // falling back to the account's default region. `allowAll` adds the
  // "All enabled regions" option (EC2 / EKS / RDS fan out server-side).
  import { untrack } from 'svelte';
  import PickButton from './PickButton.svelte';
  import { aws } from '../../lib/stores/aws.svelte';
  import { ALL_REGIONS } from '../../lib/api/aws';
  import type { AwsAccount } from '../../lib/api/types';

  interface Props {
    account: AwsAccount;
    /** Storage key part — `sqs`, `athena`, `ec2`, … */
    service: string;
    region: string;
    allowAll?: boolean;
    /** False when the view owns the region (Logs keeps it in its link). */
    remember?: boolean;
  }
  let { account, service, region = $bindable(), allowAll = false, remember = true }: Props = $props();

  const key = (a: AwsAccount) => `otto.aws.region.${a.id}.${service}`;

  // Restore once per mount (AwsPage remounts the view per account + service).
  $effect(() => {
    untrack(() => {
      void aws.loadRegions();
      if (!remember) return;
      try {
        const saved = localStorage.getItem(key(account));
        if (saved && (saved !== ALL_REGIONS || allowAll)) region = saved;
      } catch {
        // storage blocked (private window / preview) — keep the default
      }
    });
  });

  function pick(v: string): void {
    region = v;
    if (!remember) return;
    try {
      if (v === account.region) localStorage.removeItem(key(account));
      else localStorage.setItem(key(account), v);
    } catch {
      // ignore — the pick still applies for this view
    }
  }
</script>

<div class="sel">
  <span class="lbl">Region</span>
  {#if aws.regions.length}
    <PickButton label="Region" value={region} onpick={pick} options={[
      ...(allowAll ? [{ value: ALL_REGIONS, label: 'All enabled regions' }] : []),
      ...aws.regions.map((r) => ({ value: r.code, hint: r.code === account.region ? `${r.name} · default` : r.name })),
    ]} />
  {:else}
    <input dir="ltr" class="mono" value={region} onchange={(e) => pick((e.currentTarget as HTMLInputElement).value.trim() || account.region)} aria-label="Region" title="The region list didn’t load. Type a region code, e.g. eu-west-1." size={14} />
  {/if}
</div>

<style>
  .sel {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-s);
  }
  .lbl {
    color: var(--text-dim);
  }
  .sel input {
    height: 26px;
    border: 1px solid var(--control-border);
    border-radius: var(--radius-m);
    background: var(--bg);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-s);
    padding: 0 4px;
  }
</style>
