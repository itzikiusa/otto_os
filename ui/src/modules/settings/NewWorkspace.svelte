<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  // Add-workspace sheet: name + project directory. The backend expands `~`
  // and creates the directory if missing, then makes the creator its admin.
  import Modal from '../../lib/components/Modal.svelte';
  import { toastError, workspaceCreationScope } from '../../lib/toastError';
  import FolderPicker from '../../lib/components/FolderPicker.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { router } from '../../lib/router.svelte';
  import { toasts } from '../../lib/toast.svelte';

  interface Props {
    onclose: () => void;
  }
  let { onclose }: Props = $props();

  // The opener owns the destination for this instance, even if a menu fires again.
  const continueSetup = ui.newWorkspaceOpen === 'continue-setup';
  let dismissed = false;
  function close(): void {
    dismissed = true;
    onclose();
  }

  let name = $state('');
  let rootPath = $state('~/');
  let busy = $state(false);
  let pickerOpen = $state(false);

  // Suggest a workspace name from the last path segment as the user types,
  // unless they've already typed a name themselves.
  let nameTouched = $state(false);
  $effect(() => {
    if (nameTouched) return;
    const seg = rootPath.replace(/\/+$/, '').split('/').pop() ?? '';
    if (seg !== '' && seg !== '~') name = seg;
  });

  const canCreate = $derived(name.trim() !== '' && rootPath.trim() !== '' && !busy);

  async function create(): Promise<void> {
    if (!canCreate) return;
    const scope = workspaceCreationScope(auth.me?.id, rootPath);
    busy = true;
    try {
      const w = await ws.createWorkspace(name, rootPath);
      toasts.resolveErrors(scope);
      // A late response must not close a newer sheet or navigate away from it.
      if (!dismissed) {
        onclose();
        if (!continueSetup) {
          router.go('agents');
          // Let the modal restore focus first. Only repair a lost target
          // when navigation has replaced the opener.
          requestAnimationFrame(() => {
            if (document.activeElement === document.body && router.parts[0] === 'agents' && !ui.newWorkspaceOpen) {
              document.getElementById('app-content')?.focus({ preventScroll: true });
            }
          });
        }
      }
      toasts.success('Workspace created', w.name);
    } catch (e) {
      toastError('Couldn’t create workspace', e, scope);
    } finally {
      busy = false;
    }
  }

  function onKeydown(e: KeyboardEvent): void {
    if (e.key === 'Enter' && !isImeComposing(e) && (e.metaKey || e.ctrlKey)) void create();
  }
</script>

<Modal title="Add Workspace" onclose={close}>
  <div class="field">
    <label for="nw-name">Name</label>
    <input dir="auto"
      id="nw-name"
      class="input"
      bind:value={name}
      oninput={() => (nameTouched = true)}
      onkeydown={onKeydown}
      placeholder="My Project"
    />
  </div>

  <div class="field">
    <label for="nw-path">Project directory</label>
    <div class="path-row">
      <input dir="ltr" id="nw-path" class="input mono" bind:value={rootPath} spellcheck="false" onkeydown={onKeydown} placeholder="~/code/my-project" />
      <button class="btn" type="button" onclick={() => (pickerOpen = true)}>Browse…</button>
    </div>
    <span class="hint">Created if it doesn’t exist. Sessions and repos run inside it. <code>~</code> expands to your home.</span>
  </div>

  <p class="hint">You become the workspace administrator. Creating it sends no invitations. Members you add later may see shared repositories, sessions and workspace context according to their access. Choose a project folder to limit what sessions can reach.</p>

  {#snippet footer()}
    <button class="btn" onclick={close}>{busy ? 'Hide' : 'Cancel'}</button>
    <button class="btn primary" disabled={!canCreate} onclick={create}>
      {busy ? 'Creating…' : 'Create Workspace'}
    </button>
  {/snippet}
</Modal>

{#if pickerOpen}
  <FolderPicker
    title="Choose project directory"
    start={rootPath}
    onpick={(p) => {
      rootPath = p;
      nameTouched = false;
      pickerOpen = false;
    }}
    onclose={() => (pickerOpen = false)}
  />
{/if}

<style>
  .path-row {
    display: flex;
    gap: 8px;
    align-items: center;
  }
  .path-row input {
    flex: 1;
  }
  .hint code {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    padding: 0 2px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
  }
</style>
