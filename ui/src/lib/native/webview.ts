import { bridge, invoke } from './core';
import { listen } from './event';

export function getCurrentWebview() {
  return {
    label: bridge().metadata.currentWebview.label,
    listen,
    setZoom: (scale: number) => invoke<void>('view_zoom', { scale }),
  };
}
