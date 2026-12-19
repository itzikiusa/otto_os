import { bridge, invoke } from './core';

export interface DesktopEvent<T> { event: string; payload: T }
export type UnlistenFn = () => void;

export async function listen<T>(event: string, receive: (value: DesktopEvent<T>) => void): Promise<UnlistenFn> {
  const host = bridge();
  const handler = host.transformCallback(value => receive(value as DesktopEvent<T>));
  try {
    const target = { kind: 'Webview', label: host.metadata.currentWebview.label };
    const id = await host.invoke<number>('plugin:event|listen', { event, handler, target });
    return () => {
      host.unregisterCallback(handler);
      void host.invoke('plugin:event|unlisten', { event, eventId: id }).catch(() => {});
    };
  } catch (error) {
    host.unregisterCallback(handler);
    throw error;
  }
}

export function emitTo(target: { kind: 'Webview'; label: string }, event: string, payload: unknown): Promise<void> {
  return invoke('pane_event', { target: target.label, event, payload });
}
