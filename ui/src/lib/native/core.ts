// The Rune host injects this object into the main frame of bundled documents
// only. Browser clients, preview frames and remote views have no native access.
export interface DesktopBridge {
  metadata: { currentWebview: { label: string } };
  invoke<T>(command: string, args?: Record<string, unknown>): Promise<T>;
  transformCallback(callback: (value: unknown) => void): number;
  unregisterCallback(id: number): void;
}

export function bridge(): DesktopBridge {
  const host = (window as typeof window & { __OTTO_DESKTOP__?: DesktopBridge }).__OTTO_DESKTOP__;
  if (!host) throw new Error('This action requires the Otto desktop app.');
  return host;
}

export async function invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  return bridge().invoke<T>(command, args);
}
