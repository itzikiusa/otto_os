<script lang="ts">
  // The composer's one "+": attach a file or image (the same intake as paste
  // and drop), mention a file or an agent (types "@"), Plan mode, and the
  // thread's access — the controls that left the composer's bottom row,
  // which shows them only while they differ from the calm default.
  import type { RuntimeAccessMode } from '../../../lib/api/types';
  import Icon from '../../../lib/components/Icon.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { accessMenu } from './accessModes';
  import { pickFiles } from './textFiles';

  interface Props {
    extraItems?: () => MenuItem[];
    canImages: boolean;
    canFiles: boolean;
    /** Plan mode is offered (`caps.plan`) and whether it is on. */
    canPlan: boolean;
    planOn: boolean;
    /** Null: the access cannot change here (read-only thread, or the host fixes it). */
    access: RuntimeAccessMode | null;
    agent: string;
    cwd: string;
    disabled: boolean;
    attachTestId: string;
    onfiles: (files: FileList) => void;
    onmention: () => void;
    onemoji: () => void;
    onplan: (on: boolean) => void;
    onrecover?: () => void;
    oncontext?: () => void;
    onaccess: (m: RuntimeAccessMode) => void;
  }
  let { extraItems, canImages, canFiles, canPlan, planOn, access, agent, cwd, disabled, attachTestId, onfiles, onmention, onemoji, onplan, onrecover, onaccess, oncontext }: Props = $props();
  let fileEl = $state<HTMLInputElement | null>(null);
  let trigger = $state<HTMLButtonElement | null>(null);

  export function chooseAccess(): void {
    if (trigger && !disabled && access) ctxMenu.showAt(trigger, accessMenu(access, agent, cwd, onaccess));
  }

  function open(e: MouseEvent): void {
    const items: MenuItem[] = [
      ...(canImages || canFiles ? [{ label: canFiles ? (canImages ? 'Attach an image or PDF…' : 'Attach a PDF…') : 'Attach an image…', icon: 'image', hint: 'or paste / drop', action: () => pickFiles(fileEl, { images: canImages, files: canFiles }) }] : []),
      { label: 'Attach text or code…', icon: 'file', hint: 'up to 128 KiB', action: () => pickFiles(fileEl) },
      ...(oncontext ? [{ label: 'Add workspace context…', icon: 'folder', action: oncontext }] : []),
      { label: 'Mention a file or agent', icon: 'link', hint: '@', action: onmention },
      { label: 'Insert emoji…', icon: 'smile', hint: ':', action: onemoji },
      ...(canPlan ? [{ separator: true }, { label: 'Plan mode', icon: 'compass', hint: '⌃⇧P', checked: planOn, title: 'Plan first: the agent researches and proposes, and changes nothing', action: () => onplan(!planOn) }] : []),
      ...(access ? [{ separator: true }, ...accessMenu(access, agent, cwd, onaccess).map((i) => ({ ...i, label: `Access: ${i.label}` }))] : []),
    ];
    if (onrecover) items.push({ separator: true }, { label: 'Start fresh with recent messages…', icon: 'threads', action: onrecover });
    const context = extraItems?.();
    if (context?.length) items.push({ separator: true }, ...context);
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { filter: !!context && items.length > 14 });
  }
</script>

<button
  bind:this={trigger}
  type="button"
  class="icon-btn rt-plus"
  aria-haspopup="menu"
  aria-label="Attach, mention, emoji, plan and access"
  title="Attach, mention, emoji, plan and access"
  data-testid="runtime-plus"
  {disabled}
  onclick={open}
>
  <Icon name="plus" size={16} />
</button>
<input
  bind:this={fileEl}
  type="file"
  multiple
  hidden
  data-testid={attachTestId}
  onchange={(e) => {
    if (e.currentTarget.files) onfiles(e.currentTarget.files);
    e.currentTarget.value = '';
  }}
/>

<style>
  .rt-plus {
    inline-size: 30px;
    block-size: 30px;
    border-radius: 50%;
  }
  @media (pointer: coarse) {
    .rt-plus {
      inline-size: calc(var(--hit-min) + 8px);
      block-size: calc(var(--hit-min) + 8px);
    }
  }
</style>
