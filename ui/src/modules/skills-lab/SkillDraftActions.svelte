<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import { daemonOrigin } from '../../lib/api/client';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { draftKey, tabDraft, updateTabDraft, type SkillTabDraft } from './skillTabDrafts';

  let { skill = null, disabled, dirty, capture, restore }: {
    skill?: string | null;
    disabled: boolean;
    dirty: boolean;
    capture: () => SkillTabDraft | null;
    restore: (draft: SkillTabDraft) => void;
  } = $props();

  const identity = $derived(draftKey(daemonOrigin(), auth.realUser?.id, auth.me?.id, null, null));
  const mountedAs = untrack(() => identity);
  const key = $derived(identity === mountedAs
    ? draftKey(daemonOrigin(), auth.realUser?.id, auth.me?.id, ws.currentId, skill) : null);
  let stored = $derived(!!tabDraft(key));
  let disposed = false;
  onDestroy(() => { disposed = true; });

  function open(event: MouseEvent) {
    const slot = key;
    if (!slot) return;
    const active = () => !disabled && !disposed && slot === key;
    const write = (draft: SkillTabDraft | null) => {
      if (!active()) return;
      if (!updateTabDraft(slot, draft)) {
        toasts.error('Tab storage unavailable', 'Keep this tab open and copy your text before reloading.');
        return;
      }
      stored = !!draft;
      if (draft) toasts.success('Draft kept in this tab', 'Reopen this view to restore it. Closing the tab or signing out clears it.');
      else toasts.success('Tab draft cleared');
    };
    ctxMenu.showAt(event.currentTarget as HTMLElement, [
      { label: 'Keep draft in this tab', icon: 'archive', disabled: !dirty, action: async () => {
        if (stored && !(await confirmer.ask('Replace your saved tab draft with the current text?', { title: 'Replace tab draft?', confirmLabel: 'Replace' }))) return;
        if (!active()) return;
        const value = capture();
        if (value) write(value);
      } },
      { label: 'Restore tab draft', icon: 'undo', disabled: !stored, action: async () => {
        if (dirty && !(await confirmer.ask('Replace the text you are editing with the saved tab draft?', { title: 'Restore tab draft?', confirmLabel: 'Restore' }))) return;
        if (!active()) return;
        const value = tabDraft(slot);
        if (value) restore(value);
        else stored = false;
      } },
      { label: 'Clear tab draft…', icon: 'trash', disabled: !stored, danger: true, action: async () => {
        if (active() && await confirmer.ask('Remove the saved copy from this tab? Your current text stays open.', { title: 'Clear tab draft?', confirmLabel: 'Clear', danger: true })) write(null);
      } },
    ]);
  }
</script>

{#if key && (stored || dirty)}
  <button type="button" class="btn small ghost" title="Keep, restore or clear a draft in this tab" aria-haspopup="menu"
    data-testid="skill-tab-draft" {disabled} onclick={open}><Icon name="clock" size={13} /> {stored ? 'Saved draft' : 'Tab draft'}</button>
{/if}
