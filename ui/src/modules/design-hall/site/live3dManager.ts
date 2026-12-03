// Live 3D embed lifecycle manager for SiteCanvas.
// Each 3D embed with a source gets the 3D Studio's embed runtime, mounted in
// a layer INSIDE the scaled frame but OUTSIDE the {@html} sections — so a
// re-render of the section (every edit) never tears the WebGL scene down —
// and positioned over the embed's stage. It is transparent (the stand-in orb
// stays behind the model) and click-through (selection still works). The
// stand-in card / poster hide once the first frame is up; on failure the
// stand-in simply stays.
import { flag, str } from './engine/render';
import type { SitePage } from './engine/types';

interface LiveEntry {
  key: string;
  src: string;
  host: HTMLDivElement;
  ready: boolean;
  handle: { destroy(): void } | null;
}

export interface Live3dSyncArgs {
  live3d: boolean;
  page: SitePage;
  siteEl: HTMLDivElement | null;
  frameEl: HTMLDivElement | null;
  liveLayer: HTMLDivElement | null;
  scale: number;
}

export class Live3dManager {
  private lives = new Map<string, LiveEntry>();
  private published: ReadonlySet<string> = new Set();

  constructor(
    private readonly onLiveSrcsChange: (next: ReadonlySet<string>) => void,
    private readonly onMeasure: () => void,
  ) {}

  /** Publish which sources have a scene up (only when that changes — it re-renders). */
  private refreshLiveSrcs(): void {
    const next = new Set([...this.lives.values()].filter((l) => l.ready).map((l) => l.src));
    if (next.size === this.published.size && [...next].every((s) => this.published.has(s))) return;
    this.published = next;
    this.onLiveSrcsChange(next);
  }

  destroyAll(): void {
    if (!this.lives.size) return;
    for (const l of this.lives.values()) {
      l.handle?.destroy();
      l.host.remove();
    }
    this.lives.clear();
    this.refreshLiveSrcs();
  }

  dispose(): void {
    for (const l of this.lives.values()) {
      l.handle?.destroy();
      l.host.remove();
    }
    this.lives.clear();
  }

  sync(args: Live3dSyncArgs): void {
    const { live3d, page, siteEl, frameEl, liveLayer, scale: z } = args;
    if (!live3d) {
      this.destroyAll();
      return;
    }
    if (!siteEl || !frameEl || !liveLayer) return;
    const frame = frameEl.getBoundingClientRect();
    const seen = new Set<string>();
    for (const fig of Array.from(siteEl.querySelectorAll<HTMLElement>('figure.os-embed-3d[data-os-block]'))) {
      const id = fig.dataset.osBlock ?? '';
      const b = page.sections.flatMap((s) => s.blocks ?? []).find((x) => x.id === id);
      const src = b ? str(b.props, 'src').trim() : '';
      const stage = fig.querySelector<HTMLElement>('.os-embed-3d__stage');
      if (!b || !src.startsWith('otto://design/') || !stage) continue;
      seen.add(id);
      const key = `${src}|${flag(b.props, 'auto_rotate', true)}`;
      let l = this.lives.get(id);
      if (l && l.key !== key) {
        l.handle?.destroy();
        l.host.remove();
        this.lives.delete(id);
        l = undefined;
      }
      if (!l) {
        const host = document.createElement('div');
        host.className = 'live3d';
        liveLayer.appendChild(host);
        const entry: LiveEntry = { key, src, host, ready: false, handle: null };
        this.lives.set(id, entry);
        const label = str(b.props, 'alt') || '3D model';
        void import('../studio3d/embed')
          .then((m) =>
            m.mountScene3dEmbed(host, {
              src,
              autoRotate: flag(b.props, 'auto_rotate', true),
              drag: false,
              tiltOnHover: false,
              background: 'transparent',
              label,
            }),
          )
          .then(async (h) => {
            if (this.lives.get(id) !== entry) return h.destroy();
            entry.handle = h;
            await h.ready;
            if (this.lives.get(id) !== entry) return;
            entry.ready = true;
            this.refreshLiveSrcs();
            this.onMeasure();
          })
          .catch(() => {
            // The stand-in stays; don't retry this key.
            host.remove();
            entry.handle = { destroy() {} };
          });
        l = entry;
      }
      const r = stage.getBoundingClientRect();
      l.host.style.left = `${(r.left - frame.left) / z}px`;
      l.host.style.top = `${(r.top - frame.top) / z}px`;
      l.host.style.width = `${r.width / z}px`;
      l.host.style.height = `${r.height / z}px`;
      l.host.style.display = r.width > 0 ? '' : 'none';
    }
    for (const [id, l] of this.lives) {
      if (seen.has(id)) continue;
      l.handle?.destroy();
      l.host.remove();
      this.lives.delete(id);
    }
    this.refreshLiveSrcs();
  }
}
