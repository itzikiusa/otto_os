import { invoke } from './core';
import { listen } from './event';

export type Window = ReturnType<typeof getCurrentWindow>;

export function getCurrentWindow() {
  return {
    close: () => invoke<void>('window_close'),
    destroy: () => invoke<void>('window_destroy'),
    setFocus: () => invoke<void>('window_focus'),
    startDragging: () => invoke<void>('window_drag'),
    toggleMaximize: () => invoke<void>('window_toggle_maximize'),
    onCloseRequested: (receive: (event: { preventDefault(): void }) => void) =>
      listen('otto://close-requested', () => {
        let prevented = false;
        receive({ preventDefault() { prevented = true; } });
        if (!prevented) void invoke('window_destroy');
      }),
  };
}
