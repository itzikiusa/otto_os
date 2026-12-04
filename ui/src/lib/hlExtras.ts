// On-demand highlight.js grammars outside `highlight.js/lib/common`.
// Kept in a separate lazy module so Vite's dynamic-import map for these 16
// extra grammars stays out of `hl.ts` and `panel:outputs` until an extended
// language is actually requested.
import type { LanguageFn } from 'highlight.js';

const LOADERS: Record<string, () => Promise<{ default: LanguageFn }>> = {
  dockerfile: () => import('highlight.js/lib/languages/dockerfile'),
  protobuf: () => import('highlight.js/lib/languages/protobuf'),
  groovy: () => import('highlight.js/lib/languages/groovy'),
  nginx: () => import('highlight.js/lib/languages/nginx'),
  powershell: () => import('highlight.js/lib/languages/powershell'),
  cmake: () => import('highlight.js/lib/languages/cmake'),
  nix: () => import('highlight.js/lib/languages/nix'),
  elixir: () => import('highlight.js/lib/languages/elixir'),
  scala: () => import('highlight.js/lib/languages/scala'),
  dart: () => import('highlight.js/lib/languages/dart'),
  http: () => import('highlight.js/lib/languages/http'),
  dos: () => import('highlight.js/lib/languages/dos'),
  awk: () => import('highlight.js/lib/languages/awk'),
  properties: () => import('highlight.js/lib/languages/properties'),
  gradle: () => import('highlight.js/lib/languages/gradle'),
  handlebars: () => import('highlight.js/lib/languages/handlebars'),
};

export async function loadExtraGrammar(id: string): Promise<LanguageFn | null> {
  if (!Object.hasOwn(LOADERS, id)) return null;
  const mod = await LOADERS[id]();
  return mod.default;
}
