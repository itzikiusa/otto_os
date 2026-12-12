// A thread owns one inspector. Explicitly opening the shell panel replaces
// it, and vice versa. A saved shell preference is only hidden for this visit.
import { onMount } from 'svelte';
import { openFile } from '../../lib/stores/openfile.svelte';
import { pageChrome } from '../../lib/stores/pageChrome.svelte';
import { ui } from '../../lib/stores/ui.svelte';
import { threads } from './threadsStore.svelte';

export function useThreadPanels(fileKey: () => string): void {
  let mounted = $state(false);
  onMount(() => {
    const restoreChrome = pageChrome.set({ hideStatusBar: true });
    const hadTransient = ui.rightTransient !== null;
    if (!hadTransient && ui.rightOpen) ui.rightTransient = { open: false, tab: ui.rightTab };
    const release = openFile.claim((request) => threads.consumeOpenFileRequest(fileKey(), request));
    mounted = true;
    return () => {
      release();
      restoreChrome();
      if (!hadTransient && ui.rightTransient && !ui.rightTransient.open) ui.rightTransient = null;
    };
  });

  let shellWasOpen = false;
  $effect.pre(() => {
    if (!mounted) return;
    const shellOpen = ui.rightOpenNow;
    if (shellOpen && threads.inspectorVisible) {
      if (shellWasOpen) ui.setRight(false, ui.rightTabNow);
      else threads.setInspectorOpen(false);
    }
    shellWasOpen = shellOpen;
  });
}
