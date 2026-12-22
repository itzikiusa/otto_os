<script lang="ts">
  import Badge from '../../../lib/components/Badge.svelte';
  import { badgeTone } from '../../../lib/status';
  import type { StatusMeta } from './flowModel';

  interface Props {
    meta: StatusMeta;
    text?: string;
    testid?: string;
  }
  let { meta, text, testid }: Props = $props();
  const tone = $derived(meta.tone === 'accent' ? 'accent' : badgeTone(meta.tone === 'muted' ? 'neutral' : meta.tone));
</script>

<Badge {tone} label={text ?? meta.label} live={meta.pulse} {testid} />
