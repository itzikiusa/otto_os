// Menu builders and scene-document helpers for Studio3D.
import type { MenuItem } from '../../../lib/contextmenu.svelte';
import { copyWithToast } from '../../../lib/clipboard';
import { confirmer } from '../../../lib/confirm.svelte';
import { downloadText } from '../../../lib/components/exporters';
import {
  emptyScene,
  glbFileName,
  removeCameraPreset,
  updateCameraPreset,
  type EnvPresetId,
  type Scene3dDoc,
} from '../../../lib/design/scene3d';
import { blenderSourceOf, downloadBlenderScript } from '../exportMenu';
import type { DesignArtifact, Media3dPipelineStage, Media3dProvider } from '../../../lib/api/types';

export function buildSyntheticModelDoc(artifact: DesignArtifact, envPreset: EnvPresetId): Scene3dDoc {
  const base = emptyScene();
  return {
    ...base,
    environment: { preset: envPreset, background: true, intensity: 1 },
    // No 20 m floor slab under a standalone model: the grid marks the ground and the slab
    // hid whatever of the model (an animated character's legs) dipped below it.
    objects: [
      { id: 'model', name: artifact.title, type: 'gltf', attachment_id: artifact.id, position: [0, 0, 0], rotation: [0, 0, 0], scale: [1, 1, 1] },
    ],
  };
}

export function hasColorToken(objs: Scene3dDoc['objects']): boolean {
  for (let i = 0; i < objs.length; i++) {
    const mat = objs[i].material;
    if (!mat) continue;
    if (typeof mat.color === 'string' && mat.color.startsWith('token:color.')) return true;
    if (typeof mat.emissive === 'string' && mat.emissive.startsWith('token:color.')) return true;
  }
  return false;
}

export function buildPipelineMenuItems(
  isModelArtifact: boolean,
  stageProviders: Media3dProvider[],
  canEdit: boolean,
  openStage: (s: Media3dPipelineStage) => void,
): MenuItem[] {
  if (!isModelArtifact || !stageProviders.length) return [];
  const has = (s: Media3dPipelineStage) => stageProviders.some((p) => p.capabilities.supported_stages.includes(s));
  const off = !canEdit;
  return [
    { label: 'Make game-ready (retopo / bake)…', icon: 'zap', disabled: off || !has('gameready'), action: () => openStage('gameready') },
    { label: 'Rig skeleton…', icon: 'layers', disabled: off || !has('rig'), action: () => openStage('rig') },
    { label: 'Animate model…', icon: 'play', disabled: off || !has('animate'), action: () => openStage('animate') },
  ];
}

export function buildGenerateMenuItems(opts: {
  canGen: boolean;
  isModelArtifact: boolean;
  readonly: boolean;
  onText: () => void;
  onImage: () => void;
  onBlockout: () => void;
  onManageProviders: () => void;
  onRefineBlender: () => void;
}): MenuItem[] {
  return [
    { label: 'Generate 3D asset…', title: 'Otto Forge on this Mac; other generators are under Advanced', icon: 'sparkle', disabled: !opts.canGen, action: opts.onText },
    { label: 'Image → 3D model…', icon: 'image', disabled: !opts.canGen, action: opts.onImage },
    ...(!opts.isModelArtifact ? [{ label: 'Blockout from prompt…', title: 'A fresh scene of simple shapes from a brief', icon: 'box' as const, disabled: opts.readonly, action: opts.onBlockout }] : []),
    { separator: true },
    { label: 'Manage 3D providers…', icon: 'gear', action: opts.onManageProviders },
    ...(!opts.isModelArtifact ? [{ label: 'Refine in Blender (MCP)…', icon: 'layers' as const, disabled: opts.readonly, action: opts.onRefineBlender }] : []),
  ];
}

export function buildExportMenuItems(opts: {
  artifact: DesignArtifact;
  source: string | null;
  isModelArtifact: boolean;
  canEdit: boolean;
  vpUnavailable: boolean;
  onExportWorkspace: () => void;
  onExportAs: (kind: 'glb' | 'usdz' | 'png' | 'sheet') => void;
  onOptimize: () => void;
}): MenuItem[] {
  const { artifact, source, isModelArtifact, canEdit, vpUnavailable } = opts;
  const vpTip = vpUnavailable ? 'Exit Scene JSON source mode to use the 3D viewport' : undefined;
  return [
    ...(isModelArtifact ? [{ label: 'Export to Workspace…', icon: 'folder' as const, disabled: !canEdit, action: opts.onExportWorkspace }, { separator: true as const }] : []),
    { label: 'GLB (.glb)', icon: 'download', disabled: vpUnavailable, title: vpTip, action: () => opts.onExportAs('glb') },
    { label: 'USDZ (.usdz) — AR Quick Look', icon: 'download', disabled: vpUnavailable, title: vpTip, action: () => opts.onExportAs('usdz') },
    { label: 'PNG snapshot', icon: 'image', disabled: vpUnavailable, title: vpTip, action: () => opts.onExportAs('png') },
    { label: 'PNG turntable (8 frames)', icon: 'image', disabled: vpUnavailable, title: vpTip, action: () => opts.onExportAs('sheet') },
    ...(!isModelArtifact ? [{ label: 'Scene JSON', icon: 'file' as const, disabled: !source, action: () => source && downloadText(source, `${glbFileName(artifact.title).replace(/\.glb$/, '')}.scene3d.json`, 'application/json') }] : []),
    { separator: true },
    { label: 'Optimize for web (meshopt)…', icon: 'zap', disabled: vpUnavailable, title: vpTip, action: opts.onOptimize },
    ...(blenderSourceOf(artifact) ? [{ label: 'Blender script (.py)', icon: 'file' as const, action: () => void downloadBlenderScript(artifact) }] : []),
  ];
}

export function buildViewMenuItems(opts: {
  artifactId: string;
  doc: Scene3dDoc;
  camId: string;
  readonly: boolean;
  vpOff: boolean;
  goToView: (cam: NonNullable<Scene3dDoc['cameras']>[number]) => void;
  currentView: () => Partial<NonNullable<Scene3dDoc['cameras']>[number]> | null;
  edit: (next: Scene3dDoc) => void;
}): MenuItem[] | null {
  const { artifactId, doc, camId, readonly, vpOff, goToView, currentView, edit } = opts;
  const cam = doc.cameras?.find((c) => c.id === camId);
  if (!cam) return null;
  return [
    { label: 'Go to view', icon: 'eye', disabled: vpOff, action: () => goToView(cam) },
    {
      label: 'Update to the current view',
      icon: 'refresh',
      disabled: readonly || vpOff,
      action: () => {
        const cur = currentView();
        if (cur) edit(updateCameraPreset(doc, camId, cur));
      },
    },
    {
      label: 'Rename…',
      icon: 'edit',
      disabled: readonly,
      action: async () => {
        const n = await confirmer.promptText('View name', { title: 'Rename view', confirmLabel: 'Rename', initial: cam.name ?? cam.id });
        if (n) edit(updateCameraPreset(doc, camId, { name: n }));
      },
    },
    {
      label: 'Copy embed reference',
      icon: 'link',
      action: () => void copyWithToast(`otto://design/${artifactId}@approved#view:${camId}`, 'embed reference'),
    },
    { separator: true },
    {
      label: 'Delete view…',
      icon: 'trash',
      danger: true,
      disabled: readonly,
      action: async () => {
        const ok = await confirmer.ask(`Delete the view “${cam.name ?? cam.id}”? Embeds that point at #view:${camId} fall back to the default camera.`, {
          title: 'Delete view',
          confirmLabel: 'Delete',
          danger: true,
        });
        if (ok) edit(removeCameraPreset(doc, camId));
      },
    },
  ];
}
