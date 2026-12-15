// WeakMap-memoized HTML miniature renderer for Site Studio's Blocks palette
// (`LeftPanel.svelte`), mirroring `SiteCanvas.svelte`: each catalog `SectionDef`
// and library `SiteSection` renders once per `RenderCtx` (`theme`), avoiding
// redundant HTML generation and `{@html}` churn on filter keystrokes or panel updates.
import type { SectionDef } from './engine/catalog';
import { renderSection, type RenderCtx } from './engine/render';
import type { SiteSection } from './engine/types';

export interface TilePreviewMemo {
  catalog(def: SectionDef, ctx: RenderCtx): string;
  library(section: SiteSection, ctx: RenderCtx): string;
}

export function createTilePreviewMemo(): TilePreviewMemo {
  let catalogMemo = new WeakMap<SectionDef, string>();
  let libraryMemo = new WeakMap<SiteSection, string>();
  let memoCtx: RenderCtx | null = null;

  const syncCtx = (ctx: RenderCtx): void => {
    if (ctx !== memoCtx) {
      catalogMemo = new WeakMap();
      libraryMemo = new WeakMap();
      memoCtx = ctx;
    }
  };

  return {
    catalog(def: SectionDef, ctx: RenderCtx): string {
      syncCtx(ctx);
      let html = catalogMemo.get(def);
      if (html === undefined) {
        html = renderSection(
          {
            id: `tile-${def.block.replace('/', '-')}`,
            block: def.block,
            props: def.props,
            style: def.style,
            blocks: def.blocks.map((b, i) => ({ ...b, id: `t${i}` })),
          },
          ctx,
        );
        catalogMemo.set(def, html);
      }
      return html;
    },
    library(section: SiteSection, ctx: RenderCtx): string {
      syncCtx(ctx);
      let html = libraryMemo.get(section);
      if (html === undefined) {
        html = renderSection(section, ctx);
        libraryMemo.set(section, html);
      }
      return html;
    },
  };
}
