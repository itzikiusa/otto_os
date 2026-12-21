<script lang="ts">
  import Modal from '../../lib/components/Modal.svelte';
  import { formatBytes } from '../../lib/metric-format';
  import type { ContainersStatusResp } from '../../lib/api/types/containers';

  let { st, contextLabel, onclose }: {
    st: ContainersStatusResp;
    contextLabel: string;
    onclose: () => void;
  } = $props();
  const cores = $derived(st.vm?.cpus ?? st.ncpu);
  const memory = $derived(st.vm?.memory_ceiling_bytes ?? st.mem_total_bytes);
</script>

<Modal title={`${contextLabel} · Capacity`} {onclose}>
    <p>CPU · {cores ?? '—'} allocated / {st.host_cpus ?? '—'} host threads</p>
    <p>Memory · {memory ? formatBytes(memory) : '—'} limit / {st.host_memory_bytes ? formatBytes(st.host_memory_bytes) : '—'} on host</p>
    {#if st.vm?.memory_target_bytes}<p>VM memory target · {formatBytes(st.vm.memory_target_bytes)}</p>{/if}
    {#if (cores && st.host_cpus && cores >= st.host_cpus) || (memory && st.host_memory_bytes && memory >= st.host_memory_bytes)}
      <p>The engine can use all available host capacity. Leave room for other apps when adjusting the runtime.</p>
    {/if}
</Modal>
