import { safeJsonParseObject } from '../../../lib/safeJson.ts';
import { getCollator, getNumberFormat } from '../../../lib/intlCache.ts';
// Pure grouping, status formatting, preferences, and menu builders for DesignArena.
import type { MenuItem } from '../../../lib/contextmenu.svelte';
import { plural } from '../../../lib/plural';
import { rel } from '../../../lib/stores/now.svelte';
import { toasts } from '../../../lib/toast.svelte';
import { downloadText } from '../../../lib/components/exporters';
import {
  emptyScene,
  exportSceneToGlb,
  type Scene3dDoc,
  type Scene3dObject,
  type ValidationIssue,
} from '../../../lib/design/scene3d';
import {
  FORMATS,
  GROUP_ORDER,
  groupOf,
  isTextKind,
  kindOf,
  type ArtifactKind,
} from '../../../lib/design/format';
import { DESIGN_TEMPLATES, type DesignTemplate } from '../../../lib/design/templates';
import {
  canvasToPng,
  downloadBlob,
  downloadSource,
  excalidrawToPng,
  excalidrawToSvg,
  mermaidToPng,
  mermaidToSvg,
  withExt,
} from './exporters';
import { DESIGN_FORMATS, type DesignFormat, type ProductAttachment, type ProductStory } from '../types';

export interface ArenaRow {
  att: ProductAttachment;
  owner: ProductStory | null;
}

const GROUP_RANK = new Map<string, number>(GROUP_ORDER.map((g, i) => [g, i]));
const ARENA_COLLATOR = getCollator();
const ARENA_NUM_FMT = getNumberFormat();

export function groupArenaRows(visibleRows: ArenaRow[]): { name: string; rows: ArenaRow[] }[] {
  const byName = new Map<string, ArenaRow[]>();
  for (const r of visibleRows) {
    const g = groupOf(r.att);
    let list = byName.get(g);
    if (!list) { list = []; byName.set(g, list); }
    list.push(r);
  }
  const names = [...byName.keys()].sort((a, b) =>
    (GROUP_RANK.get(a) ?? 99) - (GROUP_RANK.get(b) ?? 99) || ARENA_COLLATOR.compare(a, b));
  return names.map((name) => ({ name, rows: byName.get(name)! }));
}

export function buildModelSceneDoc(att: ProductAttachment): Scene3dDoc {
  const base = emptyScene();
  const hero: Scene3dObject = {
    id: 'model',
    name: att.filename,
    type: 'gltf',
    attachment_id: att.id,
    position: [0, 0, 0],
    rotation: [0, 0, 0],
    scale: [1, 1, 1],
  };
  return { ...base, objects: [...base.objects, hero] };
}

export function loadArenaPref(key: string, dflt: string): string {
  try {
    return localStorage.getItem(key) ?? dflt;
  } catch {
    return dflt;
  }
}

export function saveArenaPref(key: string, v: string): void {
  try {
    localStorage.setItem(key, v);
  } catch {
    /* storage unavailable — non-fatal */
  }
}

export function formatArenaSaveLabel(
  att: ProductAttachment | null,
  localInvalid: ValidationIssue[] | null,
  saveState: string,
  savedAt: number | undefined,
): string {
  if (!att) return '';
  if (localInvalid) return `invalid document — not saved (${plural(localInvalid.length, 'issue')})`;
  switch (saveState) {
    case 'dirty': return 'unsaved';
    case 'saving': return 'saving…';
    case 'error': return 'save failed';
    case 'conflict': return 'conflict — newer version on the server';
    default: return savedAt ? `saved ${rel(savedAt)}` : 'saved';
  }
}

export function formatArenaCountLabel(
  att: ProductAttachment | null,
  kind: ArtifactKind,
  isText: boolean,
  source: string,
  sceneDoc: Scene3dDoc | null,
): string {
  if (!att) return '';
  if (kind === 'scene3d' && sceneDoc) return `${sceneDoc.objects.length} objects · ${sceneDoc.lights.length} lights`;
  if (kind === 'excalidraw') {
    const parsed = safeJsonParseObject<{ elements?: unknown[] }>(source, {});
    if (!Array.isArray(parsed.elements)) return 'board';
    return `${parsed.elements.length} elements`;
  }
  if (isText) return `${ARENA_NUM_FMT.format(source.length)} chars`;
  return `${(att.size_bytes / 1024).toFixed(1)} KB`;
}

export function buildArenaNewMenuItems(
  createBlank: (f: DesignFormat) => void,
  createFromTemplate: (t: DesignTemplate) => void,
): MenuItem[] {
  const items: MenuItem[] = DESIGN_FORMATS.map((f) => ({
    label: `${FORMATS[f].label}${f === 'html' ? ' (HTML screen)' : f === 'mermaid' ? ' (Mermaid)' : f === 'excalidraw' ? ' (Excalidraw)' : ''}`,
    icon: FORMATS[f].icon,
    action: () => createBlank(f),
  }));
  items.push({ separator: true });
  for (const t of DESIGN_TEMPLATES) {
    items.push({ label: `Template: ${t.name}`, icon: 'layers', action: () => createFromTemplate(t) });
  }
  return items;
}

export function buildArenaAiMenuItems(createWithAi: (f: DesignFormat) => void): MenuItem[] {
  return DESIGN_FORMATS.map((f) => ({
    label: f === 'html' ? 'HTML screen' : f === 'mermaid' ? 'Diagram' : FORMATS[f].label,
    icon: FORMATS[f].icon,
    action: () => createWithAi(f),
  }));
}

export interface ArenaSceneViewHandle {
  snapshotPng?: () => Promise<Blob | null>;
}

function getSnapshotFn(view: unknown): (() => Promise<Blob | null>) | null {
  if (view && typeof view === 'object' && 'snapshotPng' in view) {
    const fn = (view as ArenaSceneViewHandle).snapshotPng;
    if (typeof fn === 'function') return fn.bind(view);
  }
  return null;
}

export function buildArenaExportMenuItems(opts: {
  att: ProductAttachment;
  kind: ArtifactKind;
  isText: boolean;
  source: string;
  scheme: 'light' | 'dark';
  sceneDoc: Scene3dDoc | null;
  sceneView: unknown;
  viewportEl: HTMLDivElement | null;
  resolveAttachment: (aid: string) => Promise<string>;
  downloadBlenderScript: () => Promise<void>;
  fail: (e: unknown) => void;
}): MenuItem[] {
  const { att: a, kind, isText, source, scheme, sceneDoc, sceneView, viewportEl, resolveAttachment, downloadBlenderScript, fail } = opts;
  const items: MenuItem[] = [];
  if (kind === 'mermaid') {
    items.push({ label: 'PNG', icon: 'image', action: () => void mermaidToPng(source, withExt(a, 'png')).catch(fail) });
    items.push({ label: 'SVG', icon: 'image', action: () => void mermaidToSvg(source).then((s) => downloadText(s, withExt(a, 'svg'), 'image/svg+xml')).catch(fail) });
  } else if (kind === 'excalidraw') {
    items.push({ label: 'PNG', icon: 'image', action: () => void excalidrawToPng(source, scheme === 'dark').then((b) => downloadBlob(b, withExt(a, 'png'))).catch(fail) });
    items.push({ label: 'SVG', icon: 'image', action: () => void excalidrawToSvg(source, scheme === 'dark').then((s) => downloadText(s, withExt(a, 'svg'), 'image/svg+xml')).catch(fail) });
  } else if (kind === 'scene3d') {
    items.push({
      label: 'PNG (viewport snapshot)',
      icon: 'image',
      action: () => {
        const snapshot = getSnapshotFn(sceneView);
        if (snapshot) {
          void snapshot()
            .then((b) => {
              if (b) downloadBlob(b, withExt(a, 'png'));
              else if (!viewportEl || !canvasToPng(viewportEl, withExt(a, 'png'))) toasts.warn('No viewport to snapshot yet');
            })
            .catch(fail);
        } else if (!viewportEl || !canvasToPng(viewportEl, withExt(a, 'png'))) {
          toasts.warn('No viewport to snapshot yet');
        }
      },
    });
    items.push({
      label: 'GLB (three GLTFExporter)',
      icon: 'box',
      action: () => {
        if (!sceneDoc) return;
        void exportSceneToGlb(sceneDoc, resolveAttachment)
          .then(({ blob, skipped }) => {
            downloadBlob(blob, withExt(a, 'glb'));
            if (skipped.length) toasts.warn('Some models were skipped', skipped.join(', '));
          })
          .catch(fail);
      },
    });
    items.push({ label: 'Blender script (.py)', icon: 'file', action: () => void downloadBlenderScript() });
  }
  if (isText) {
    items.push({ label: 'Source file', icon: 'file', action: () => downloadSource(a, source) });
  } else {
    items.push({
      label: 'Download file',
      icon: 'file',
      action: () =>
        void resolveAttachment(a.id)
          .then((u) => fetch(u).then((r) => r.blob()))
          .then((b) => downloadBlob(b, a.filename))
          .catch(fail),
    });
  }
  return items;
}

export function buildArenaRowMenuItems(
  r: ArenaRow,
  actions: {
    onOpen: () => void;
    onRename: () => void;
    onRefine: () => void;
    onRemove: () => void;
  },
): MenuItem[] {
  const k = kindOf(r.att);
  const items: MenuItem[] = [
    { label: 'Open', icon: 'eye', action: actions.onOpen },
    { label: 'Rename…', icon: 'edit', action: actions.onRename },
  ];
  if (isTextKind(k)) items.push({ label: 'Refine with Otto', icon: 'zap', action: actions.onRefine });
  items.push({ separator: true });
  items.push({ label: 'Delete…', icon: 'trash', danger: true, action: actions.onRemove });
  return items;
}

export function buildArenaMoreMenuItems(opts: {
  codeView: boolean;
  isText: boolean;
  onToggleCode: () => void;
  onRename: () => void;
  onRefresh: () => void;
  onRemove: () => void;
}): MenuItem[] {
  return [
    { label: opts.codeView ? 'Hide source' : 'Show source', icon: 'file', disabled: !opts.isText, action: opts.onToggleCode },
    { label: 'Rename…', icon: 'edit', action: opts.onRename },
    { label: 'Refresh list', icon: 'refresh', action: opts.onRefresh },
    { separator: true },
    { label: 'Delete artifact…', icon: 'trash', danger: true, action: opts.onRemove },
  ];
}
