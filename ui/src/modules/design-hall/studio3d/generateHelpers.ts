// Pure helpers and request builders for GenerateModal (3D asset generation).
import { localPrompt, type Gen3dKind, type Gen3dQuality } from './providers.ts';
import type {
  DesignArtifact,
  DesignArtifactFormat,
  DesignAssistTurn,
  Media3dControlType,
  Media3dOutputFormat,
  Media3dPipelineStage,
  Media3dProvider,
  StartMedia3dJobReq,
} from '../../../lib/api/types.ts';

export const LOCAL_FORMA_ID = 'local-forma';

export function stageTitleFor(stage: Media3dPipelineStage): string {
  if (stage === 'gameready') return 'Make Game-Ready (Retopo / Bake)';
  if (stage === 'rig') return 'Rig 3D Skeleton';
  if (stage === 'animate') return 'Animate 3D Model';
  return 'Generate 3D asset';
}

export function validate3dImageFile(f: File | null): string | null {
  if (!f) return null;
  if (!/^image\/(png|jpeg|webp)$/.test(f.type)) return 'Pick a PNG, JPEG or WebP image.';
  if (f.size > 12 * 1024 * 1024) return 'That image is over 12 MB.';
  return null;
}

export function blobToBase64(f: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const fr = new FileReader();
    fr.onerror = () => reject(fr.error);
    fr.onload = () => resolve(String(fr.result).split(',')[1] ?? '');
    fr.readAsDataURL(f);
  });
}

/**
 * Build the Local Forma assist prompt. Directs the agent to follow the staged
 * `forma-3d` skill (`forma` or `npx -y forma-3d@latest`) for higher geometric
 * accuracy, watertight pass rates, and volumetric IoU at 3.5–15× fewer tokens
 * than Blender, producing a verified `.glb` + 4-view studio `preview.png`.
 */
export function buildLocalFormaAssistPrompt(
  kind: Gen3dKind,
  prompt: string,
  quality: Gen3dQuality,
  imageRef?: string | null,
): string {
  const what = prompt.trim() || (kind === 'image' ? 'the object in the reference image' : 'a parametric 3D prop');
  const detail =
    quality === 'draft'
      ? 'Keep it a crisp parametric blockout with primary volumes, clean bevels, and accurate proportions.'
      : 'Build a detailed, production-clean parametric model with chamfered/beveled edges, accurate wall thicknesses, cutouts/fasteners where appropriate, and distinct PBR materials.';
  const image = kind === 'image' && imageRef ? ` Match the proportions, silhouette, and finishes of reference image [${imageRef}].` : '';
  return (
    `Model ${what} using **Forma** (follow the staged \`forma-3d\` skill in \`./skills/forma-3d/SKILL.md\`).${image} ` +
    `${detail} ` +
    'Auto-detect native `forma` on PATH (check `forma --version`; prefer `@latest` if a newer feature is needed) or run zero-install `npx -y forma-3d@latest` ' +
    '(or the Forma MCP server `npx -y -p forma-3d@latest forma-3d-mcp` if configured). ' +
    'Run `forma spec` (or `npx -y forma-3d@latest spec`) first if you need syntax reminders, author a clean Forma-Pipe `.forma` script with `units("mm")` or `units("m")`, ' +
    'and evaluate it with `eval --strict --out model.glb --render preview.png --draw blueprint.svg script.forma` to enforce watertight manifold geometry. ' +
    'Inspect the 4-view studio `preview.png` to verify proportions and seating, iterate if needed, then save/attach the watertight `model.glb` into this 3D Studio artifact ' +
    '(or reference the uploaded attachment in `scene.json` via `type: "gltf"` + `attachment_id`, keeping the scene valid).'
  );
}

async function uploadReferenceImage(artifact: DesignArtifact, image: File | null): Promise<string | null> {
  if (!image) return null;
  const { createArtifact } = await import('../../../lib/api/design');
  const fmt = (image.type === 'image/jpeg' ? 'jpeg' : image.type === 'image/webp' ? 'webp' : 'png') as DesignArtifactFormat;
  const res = await createArtifact({
    workspace_id: artifact.workspace_id,
    project_id: artifact.project_id ?? undefined,
    studio: 'graphics',
    format: fmt,
    title: `${image.name.replace(/\.[a-z0-9]+$/i, '') || 'Reference'} (3D reference)`,
    content_b64: await blobToBase64(image),
    tags: ['3d-reference'],
    message: `Reference image for ${artifact.title}`,
  });
  return res.artifact.id;
}

export async function runLocalBlenderAssist(opts: {
  artifact: DesignArtifact;
  kind: Gen3dKind;
  prompt: string;
  quality: Gen3dQuality;
  image: File | null;
}): Promise<{ turn: DesignAssistTurn; label: string }> {
  const { artifact, kind, prompt, quality, image } = opts;
  const { startAssist } = await import('../assist/api');
  const refId = await uploadReferenceImage(artifact, image);
  const turn = await startAssist(artifact.id, {
    prompt: localPrompt(kind, prompt, quality, refId ? 'R1' : null),
    mode: 'refine',
    references: refId ? [refId] : undefined,
  });
  const label = prompt.trim() ? `Modeling “${prompt.trim().slice(0, 40)}”` : 'Modeling from the image';
  return { turn, label };
}

export async function runLocalFormaAssist(opts: {
  artifact: DesignArtifact;
  kind: Gen3dKind;
  prompt: string;
  quality: Gen3dQuality;
  image: File | null;
}): Promise<{ turn: DesignAssistTurn; label: string }> {
  const { artifact, kind, prompt, quality, image } = opts;
  const { startAssist } = await import('../assist/api');
  const refId = await uploadReferenceImage(artifact, image);
  const turn = await startAssist(artifact.id, {
    prompt: buildLocalFormaAssistPrompt(kind, prompt, quality, refId ? 'R1' : null),
    mode: 'refine',
    references: refId ? [refId] : undefined,
  });
  const label = prompt.trim() ? `Forma: “${prompt.trim().slice(0, 40)}”` : 'Forma modeling from the image';
  return { turn, label };
}

export async function buildNative3dJobRequest(opts: {
  provider: Media3dProvider;
  artifact: DesignArtifact;
  stage: Media3dPipelineStage;
  isStageTransform: boolean;
  sourceVersionId: string | null;
  updateCurrentArtifact: boolean;
  title: string;
  prompt: string;
  image: File | null;
  outputFormat: Media3dOutputFormat;
  presetId: string;
  polyBudget: number;
  seed: string;
  steps: number;
  guidance: number;
  controlType: Media3dControlType;
  controlFile: File | null;
  bbox: [number, number, number];
  useEma: boolean;
  flashvdm: boolean;
  trellisRes: number;
  trellisTex: number;
  trellisPbr: boolean;
  trellisRemesh: boolean;
}): Promise<StartMedia3dJobReq> {
  const { provider: p, artifact, stage, isStageTransform } = opts;
  const params: Record<string, unknown> = { steps: opts.steps, guidance_scale: opts.guidance };
  if (p.kind === 'hunyuan3d_omni') {
    params.control_type = opts.controlType;
    params.use_ema = opts.useEma;
    params.flashvdm = opts.flashvdm;
    if (opts.controlType === 'bbox') params.bbox = opts.bbox;
    if (opts.controlType !== 'none' && opts.controlType !== 'bbox' && opts.controlFile) {
      params.control_input_b64 = await blobToBase64(opts.controlFile);
      params.control_filename = opts.controlFile.name;
    }
  } else if (p.kind === 'trellis_2') {
    params.resolution = opts.trellisRes;
    params.texture_size = opts.trellisTex;
    params.decimation_target = opts.polyBudget;
    params.pbr = opts.trellisPbr;
    params.remesh = opts.trellisRemesh;
  }

  const parsedSeed = opts.seed.trim() ? Number(opts.seed.trim()) : null;
  return {
    workspace_id: artifact.workspace_id,
    project_id: artifact.project_id ?? null,
    stage,
    source_artifact_id: isStageTransform ? artifact.id : null,
    source_version_id: isStageTransform ? opts.sourceVersionId : null,
    target_artifact_id: isStageTransform || opts.updateCurrentArtifact ? artifact.id : null,
    title:
      opts.title.trim() ||
      (isStageTransform ? `${artifact.title} (${stage})` : opts.prompt.trim().slice(0, 48) || `${artifact.title} (3D)`),
    provider_id: p.id,
    prompt: opts.prompt.trim() || null,
    image_b64: opts.image ? await blobToBase64(opts.image) : null,
    image_mime: opts.image?.type || null,
    output_format: opts.outputFormat,
    preset: opts.presetId || null,
    poly_budget: opts.polyBudget,
    seed: Number.isFinite(parsedSeed) ? parsedSeed : null,
    params,
    auto_save_artifact: true,
  };
}
