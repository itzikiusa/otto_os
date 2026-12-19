// A thread owns one inspector. Explicitly opening the shell panel replaces
// it, and vice versa. A saved shell preference is only hidden for this visit.
import { untrack } from 'svelte';
import { usePageActive } from '../../lib/pageActive.svelte';
import { openFile } from '../../lib/stores/openfile.svelte';
import { pageChrome } from '../../lib/stores/pageChrome.svelte';
import { ui } from '../../lib/stores/ui.svelte';
import { threads } from './threadsStore.svelte';

export function useThreadPanels(fileKey: () => string): void {
  const inspector = {
    id: 'thread-inspector-content',
    get open() { return threads.inspectorVisible; },
    toggle: () => threads.toggleInspector(),
  };
  const active = usePageActive();
  let mounted = $state(false);
  let shellWasOpen = false;
  // A hidden, kept-alive page cannot keep claiming file links, the status
  // bar, or the shared shortcut. Restore only the transient state we own.
  function claim(): () => void {
    const restoreChrome = pageChrome.set({ hideStatusBar: true });
    const hide = !ui.rightTransient && ui.rightOpen;
    if (hide) ui.rightTransient = { open: false, tab: ui.rightTab };
    const hidden = hide ? ui.rightTransient : null;
    const release = openFile.claim((request) => threads.consumeOpenFileRequest(fileKey(), request));
    ui.pagePanel = inspector;
    mounted = true;
    return () => {
      mounted = false;
      shellWasOpen = false;
      if (ui.pagePanel === inspector) ui.pagePanel = null;
      release();
      restoreChrome();
      if (hidden && ui.rightTransient === hidden && !hidden.open) ui.rightTransient = null;
    };
  }
  $effect.pre(() => active() ? untrack(claim) : undefined);

  $effect.pre(() => {
    if (!mounted || !active()) return;
    const shellOpen = ui.rightOpenNow;
    if (shellOpen && threads.inspectorVisible) {
      if (shellWasOpen) ui.setRight(false, ui.rightTabNow);
      else threads.setInspectorOpen(false);
    }
    // Only an explicit switch changes which panel the next ⌘J reopens.
    if (threads.inspectorVisible) ui.pagePanel = inspector;
    else if (ui.rightOpenNow) ui.pagePanel = null;
    shellWasOpen = ui.rightOpenNow;
  });
}
