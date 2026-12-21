<script lang="ts">
  import LoadState from '../../lib/components/LoadState.svelte';
  import {onMount} from 'svelte';
  import {api} from '../../lib/api/client';
  import type {ShareInfo} from '../../lib/api/types';
  import {formatDateTime} from '../../lib/intlCache';
  import {confirmer} from '../../lib/confirm.svelte';
  import {loadErrorText} from '../../lib/loadError';
  let {sessionId}: {sessionId:string} = $props();
  let rows = $state<ShareInfo[]>([]), busy = $state(false), error = $state('');
  let live = true;
  onMount(() => { void load(); return () => {live=false;}; });
  async function load() {
    if (busy) return;
    busy = true; error = '';
    try {
      const result = await api.get<{shares:ShareInfo[]}>(`/sessions/${encodeURIComponent(sessionId)}/shares`);
      rows = result.shares.filter(row => row.session_id === sessionId);
    } catch (e) {error = 'Couldn’t verify session links. '+loadErrorText(e);}
    finally {busy=false;}
  }
  async function revoke(row:ShareInfo) {
    if (busy) return;
    const target = sessionId;
    const name = row.label?.trim() || 'Unlabelled link';
    if (!await confirmer.ask(`Everyone using “${name}” (${row.id.slice(0,8)}, ${row.role}) loses access through this link. Labels are supplied by the owner. Individual holders cannot be identified. Other viewers may have to reconnect. Other links remain valid.`, {title:'Revoke session link?',confirmLabel:'Revoke link',danger:true})) return;
    if (!live || busy || target !== sessionId || !rows.some(r => r.id === row.id)) return;
    busy = true; error = '';
    try {
      await api.del(`/auth/shares/${encodeURIComponent(row.id)}`);
      rows = rows.filter(r => r.id !== row.id);
    } catch (e) {error = 'Couldn’t revoke the link. '+loadErrorText(e);}
    finally {busy=false;}
  }
</script>
<section aria-label="Independent session links">
  <header><strong>Links that survive room closure</strong>
    <button class="btn small" disabled={busy} onclick={load}>{busy ? 'Checking…' : 'Refresh'}</button>
  </header>
  <LoadState what="session links" variant="compact" loading={busy} {error} empty={!rows.length} onretry={load}>
    {#snippet emptyView()}<p>No separate session links.</p>{/snippet}
  {#each rows as row (row.id)}
    <div><span>{row.label || 'Unlabelled link'} · {row.id.slice(0,8)} · {row.role} · {row.dormant ? 'Expired, renewable by email' : `Expires ${formatDateTime(row.expires_at)}`}</span>
      <button class="btn small danger" disabled={busy} onclick={() => revoke(row)}>Revoke…</button>
    </div>
  {/each}
  </LoadState>
</section>
<style>
  section {padding-block:12px; border-block-start:1px solid var(--border); font-size:var(--fs-s); line-height:1.5;}
  div,header {display:flex;align-items:center;justify-content:space-between;gap:8px;margin-block:8px;}
  span {overflow-wrap:anywhere;}
</style>
