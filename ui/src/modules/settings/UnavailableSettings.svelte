<script lang="ts">
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import { router } from '../../lib/router.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { inDesktopApp, type SettingsSection } from './sections';
  import { FEATURE_LABELS } from './featureGrants';

  const { section, pageId, sheet, goPage }: {
    section?: SettingsSection;
    pageId: string;
    sheet: { onclose: () => void } | null;
    goPage: (id: string) => Promise<void>;
  } = $props();
  function gateHint(s: SettingsSection): string {
    const g = s.gate;
    if (g === 'root') return 'Only the root account can open this section.';
    return g ? `Ask a workspace admin for ${g.level} access to ${FEATURE_LABELS[g.feature]}.` : '';
  }
</script>

{#if section}
  {@const desktopRequired = section.desktopOnly && !inDesktopApp()}
  <PageHeader title={section.label} />
  <PageBody>
    <EmptyState
      variant="page"
      icon={desktopRequired ? 'download' : 'lock'}
      title={desktopRequired ? 'Updates are available in the Mac app' : `You don’t have access to ${section.label}`}
      body={desktopRequired ? 'Open Otto on the Mac you want to update and choose Settings → Updates.' : gateHint(section)}
      actionLabel={desktopRequired ? 'Copy Mac instructions' : 'Open Appearance'}
      onaction={() => desktopRequired ? void copyWithToast('Open Otto on the Mac you want to update and choose Settings → Updates.', 'the Mac instructions') : goPage('appearance')}
    >
      {#if router.canBack && !sheet}
        <button class="btn ghost" onclick={() => router.back()}>Go back</button>
      {/if}
    </EmptyState>
  </PageBody>
{:else}
  <PageHeader title="Settings" />
  <PageBody>
    <EmptyState
      variant="page"
      icon="gear"
      title={`No settings section called “${pageId}”`}
      body="The link may be out of date. Pick a section from the list, or filter it by name."
      actionLabel="Open Appearance"
      onaction={() => goPage('appearance')}
    />
  </PageBody>
{/if}
