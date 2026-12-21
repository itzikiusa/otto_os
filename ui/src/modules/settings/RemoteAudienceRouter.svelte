<script lang="ts">
  // Audience-first routing selector (OT-36.26): routes phone pairing, remote
  // Macs, and guest share links through one calm choice with a live preview of
  // scope, expiry, revocation path, reachability, and conflicts.
  import Badge from '../../lib/components/Badge.svelte';
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';
  import SettingsGroup from './SettingsGroup.svelte';
  import { radioKey } from '../../lib/radioKey';
  import { router } from '../../lib/router.svelte';
  import {
    REMOTE_AUDIENCES,
    audienceRoutePreview,
    type AudienceEnv,
    type RemoteAudience,
  } from '../../lib/remoteComputer';
  import { forecastInvitationExpiry } from '../../lib/phonePair';

  interface Props {
    initial?: RemoteAudience;
    currentSection: 'phone-access' | 'remote-computers' | 'sharing';
    env?: AudienceEnv;
    /** Optional active invitation expiry ISO timestamp to warn if setup may outlast it (OT-36.24). */
    invitationExpiresAt?: string | null;
  }

  let { initial = 'phone', currentSection, env = {}, invitationExpiresAt = null }: Props = $props();
  let selected = $state<RemoteAudience>('phone');

  $effect(() => {
    selected = initial;
  });

  const SETUP_ESTIMATE_SECS: Record<RemoteAudience, number> = {
    phone: 90,
    mac: 120,
    guest: 180,
  };
  const expiryForecast = $derived(
    invitationExpiresAt ? forecastInvitationExpiry(invitationExpiresAt, Date.now(), SETUP_ESTIMATE_SECS[selected]) : null,
  );

  const ICONS: Record<RemoteAudience, IconName> = {
    phone: 'phone',
    mac: 'server',
    guest: 'link',
  };

  const LABELS: Record<RemoteAudience, string> = {
    phone: 'My phone',
    mac: 'Another Mac',
    guest: 'Guest share link',
  };

  const preview = $derived(audienceRoutePreview(selected, env));
  const reachBadgeTone = $derived(
    preview.reachability.tone === 'ok'
      ? ('ok' as const)
      : preview.reachability.tone === 'warn'
        ? ('warn' as const)
        : ('info' as const),
  );
  const canNavigate = $derived(preview.destinationSection !== currentSection);
</script>

<SettingsGroup title="Who needs access?">
  <div class="aud-group" role="radiogroup" aria-label="Choose who needs access">
    {#each REMOTE_AUDIENCES as audience (audience)}
      {@const active = selected === audience}
      <button
        type="button"
        role="radio"
        class="aud-opt"
        class:active
        aria-checked={active}
        tabindex={active ? 0 : -1}
        onkeydown={radioKey}
        onclick={() => { selected = audience; }}
      >
        <Icon name={ICONS[audience]} size={14} />
        <span>{LABELS[audience]}</span>
      </button>
    {/each}
  </div>

  <div class="aud-card" role="region" aria-label="{preview.label} access preview">
    <div class="aud-head">
      <strong class="aud-title">{preview.label}</strong>
      <Badge tone={preview.badgeTone} label={preview.badgeLabel} />
      <Badge tone={reachBadgeTone} label={preview.reachability.status} />
    </div>
    <p class="aud-summary">{preview.summary}</p>

    <div class="aud-grid">
      <div class="aud-row">
        <span class="aud-k">Scope</span>
        <span class="aud-v">{preview.scope}</span>
      </div>
      <div class="aud-row">
        <span class="aud-k">Expiry</span>
        <span class="aud-v">{preview.expiry}</span>
      </div>
      <div class="aud-row">
        <span class="aud-k">Revocation</span>
        <span class="aud-v">{preview.revocationPath}</span>
      </div>
      <div class="aud-row">
        <span class="aud-k">Reachability</span>
        <span class="aud-v">{preview.reachability.guidance}</span>
      </div>
    </div>

    {#if expiryForecast?.atRisk && expiryForecast.warning}
      <p class="aud-expiry-warn">
        <Icon name="clock" size={12} />
        <span>{expiryForecast.warning}</span>
      </p>
    {/if}

    {#if preview.conflicts.length > 0}
      <ul class="aud-conflicts" aria-label="Reachability and conflict notes">
        {#each preview.conflicts as note (note)}
          <li>
            <Icon name="warning" size={12} />
            <span>{note}</span>
          </li>
        {/each}
      </ul>
    {/if}

    <div class="aud-foot">
      <span class="aud-dest">Route: {preview.destinationLabel}</span>
      {#if canNavigate}
        <button
          type="button"
          class="btn small"
          onclick={() => router.go(`settings/${preview.destinationSection}`)}
        >
          Open {preview.destinationSection === 'phone-access'
            ? 'Phone access'
            : preview.destinationSection === 'remote-computers'
              ? 'Remote computers'
              : 'Sharing'}
        </button>
      {/if}
    </div>
  </div>
</SettingsGroup>

<style>
  .aud-group {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: var(--sp-3);
  }
  .aud-opt {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: var(--sp-3);
    padding-block: var(--sp-4);
    padding-inline: var(--sp-4);
    min-block-size: var(--hit-min);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-s);
    font-weight: 500;
    cursor: pointer;
  }
  .aud-opt:hover {
    background: var(--hover);
  }
  .aud-opt.active {
    background: var(--accent-soft);
    border-color: var(--accent-line);
    color: var(--accent-text);
  }
  .aud-card {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
    padding: var(--sp-5);
    border: 1px solid var(--separator);
    border-radius: var(--radius-m);
    background: var(--surface-2);
  }
  .aud-head {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    flex-wrap: wrap;
  }
  .aud-title {
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
  }
  .aud-summary {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.45;
  }
  .aud-grid {
    display: grid;
    gap: var(--sp-3);
  }
  .aud-row {
    display: flex;
    gap: var(--sp-5);
    font-size: var(--fs-s);
    flex-wrap: wrap;
  }
  .aud-k {
    min-inline-size: 92px;
    color: var(--text-dim);
    font-weight: 500;
  }
  .aud-v {
    flex: 1 1 200px;
    min-inline-size: 0;
    color: var(--text);
    overflow-wrap: anywhere;
    line-height: 1.45;
  }
  .aud-conflicts {
    margin: 0;
    padding: var(--sp-4);
    list-style: none;
    display: grid;
    gap: var(--sp-3);
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    color: var(--warning);
    font-size: var(--fs-s);
  }
  .aud-expiry-warn {
    margin: 0;
    display: flex;
    align-items: flex-start;
    gap: var(--sp-3);
    padding: var(--sp-3);
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    color: var(--warning);
    font-size: var(--fs-s);
    line-height: 1.4;
  }
  .aud-expiry-warn :global(svg) {
    flex: none;
    margin-block-start: var(--sp-1);
  }
  .aud-conflicts li {
    display: flex;
    align-items: flex-start;
    gap: var(--sp-3);
    line-height: 1.4;
  }
  .aud-conflicts li :global(svg) {
    flex: none;
    margin-block-start: var(--sp-1);
  }
  .aud-foot {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    flex-wrap: wrap;
    padding-block-start: var(--sp-3);
    border-block-start: 1px solid var(--separator);
  }
  .aud-dest {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    margin-inline-end: auto;
  }
  @media (max-width: 640px) {
    .aud-group {
      grid-template-columns: 1fr;
    }
    .aud-opt {
      justify-content: flex-start;
    }
  }
</style>
