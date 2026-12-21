// 3D animation clip collection, AnimationMixer world-space foot pose sampling,
// and ground-plane foot-sliding detection (OT-34.20).

export interface FootKeyframe {
  foot: string;
  timeSec: number;
  position: [number, number, number];
}

export interface FootSlideSegment {
  foot: string;
  startSec: number;
  endSec: number;
  slideDistanceM: number;
  peakSpeedMps: number;
  severity: 'low' | 'medium' | 'high';
}

export interface FootSlideReport {
  versionSeq: number;
  groundY: number;
  slideCount: number;
  totalSlideDistanceM: number;
  segments: FootSlideSegment[];
  clean: boolean;
}

export function detectAnimationFootSliding(
  versionSeq: number,
  keyframes: readonly FootKeyframe[],
  groundY = 0,
  contactHeightTol = 0.03,
  maxSlideSpeedMps = 0.05,
): FootSlideReport {
  const byFoot = new Map<string, FootKeyframe[]>();
  for (const kf of keyframes) {
    const list = byFoot.get(kf.foot) ?? [];
    list.push(kf);
    byFoot.set(kf.foot, list);
  }

  const segments: FootSlideSegment[] = [];
  let totalDist = 0;

  for (const [foot, frames] of byFoot.entries()) {
    frames.sort((a, b) => a.timeSec - b.timeSec);
    let active: { start: number; end: number; dist: number; peak: number } | null = null;

    for (let i = 0; i < frames.length - 1; i++) {
      const a = frames[i];
      const b = frames[i + 1];
      const dt = b.timeSec - a.timeSec;
      if (dt <= 1e-6) continue;
      const plantedA = Math.abs(a.position[1] - groundY) <= contactHeightTol;
      const plantedB = Math.abs(b.position[1] - groundY) <= contactHeightTol;
      const horizDist = Math.hypot(b.position[0] - a.position[0], b.position[2] - a.position[2]);
      const speed = horizDist / dt;

      if (plantedA && plantedB && speed > maxSlideSpeedMps) {
        active = active
          ? { start: active.start, end: b.timeSec, dist: active.dist + horizDist, peak: Math.max(active.peak, speed) }
          : { start: a.timeSec, end: b.timeSec, dist: horizDist, peak: speed };
      } else if (active) {
        totalDist += active.dist;
        segments.push(makeSlideSegment(foot, active.start, active.end, active.dist, active.peak));
        active = null;
      }
    }
    if (active) {
      totalDist += active.dist;
      segments.push(makeSlideSegment(foot, active.start, active.end, active.dist, active.peak));
    }
  }

  return {
    versionSeq,
    groundY,
    slideCount: segments.length,
    totalSlideDistanceM: round4(totalDist),
    segments,
    clean: segments.length === 0,
  };
}

const FOOT_NAME_RE = /foot|ankle|toe|heel/i;

export interface ThreeLikeTrack {
  name?: string;
  times?: ArrayLike<number>;
  values?: ArrayLike<number>;
  type?: string;
}

export interface ThreeLikeClip {
  name?: string;
  duration?: number;
  tracks?: ThreeLikeTrack[];
}

export interface ThreeLikeObject {
  name?: string;
  userData?: Record<string, unknown>;
  animations?: ThreeLikeClip[];
  matrixWorld?: { elements?: ArrayLike<number> };
  traverse?: (cb: (node: ThreeLikeObject) => void) => void;
  updateMatrixWorld?: (force?: boolean) => void;
  getObjectByName?: (name: string) => ThreeLikeObject | undefined;
  getWorldPosition?: (target: { x: number; y: number; z: number }) => { x: number; y: number; z: number };
}

export interface ThreePoseEvalApi {
  AnimationClip: {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    parse: (json: any) => any;
  };
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  AnimationMixer: new (root: any) => {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    clipAction: (clip: any) => {
      setLoop: (mode: number, repetitions: number) => unknown;
      clampWhenFinished: boolean;
      reset: () => unknown;
      play: () => unknown;
    };
    setTime: (time: number) => unknown;
    stopAllAction: () => unknown;
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    uncacheRoot: (root: any) => unknown;
  };
  Vector3: new (x?: number, y?: number, z?: number) => { x: number; y: number; z: number };
  LoopOnce: number;
}

export interface CollectedAnimationClips {
  clipRoot: ThreeLikeObject;
  clips: ThreeLikeClip[];
}

/**
 * Collect animation clips from a Three.js scene root using the same lookup
 * order as `RigPlayer.syncFromContent`: descendant `userData.ottoAnimations`
 * first (preserved across `Scene3DViewport.contentRoot()` clones), falling
 * back to `node.animations` if no `ottoAnimations` are present.
 */
export function collectAnimationClipsFromRoot(
  root: ThreeLikeObject | null | undefined,
): CollectedAnimationClips | null {
  if (!root || typeof root.traverse !== 'function') return null;
  let ottoRoot: ThreeLikeObject | null = null;
  let ottoClips: ThreeLikeClip[] = [];
  let nativeRoot: ThreeLikeObject | null = null;
  let nativeClips: ThreeLikeClip[] = [];

  root.traverse((o) => {
    const ua = o.userData?.ottoAnimations;
    if (Array.isArray(ua) && ua.length > 0 && ottoClips.length === 0) {
      ottoRoot = o;
      ottoClips = ua as ThreeLikeClip[];
    }
    if (Array.isArray(o.animations) && o.animations.length > 0 && nativeClips.length === 0) {
      nativeRoot = o;
      nativeClips = o.animations;
    }
  });

  if (ottoRoot && ottoClips.length > 0) return { clipRoot: ottoRoot, clips: ottoClips };
  if (nativeRoot && nativeClips.length > 0) return { clipRoot: nativeRoot, clips: nativeClips };
  return null;
}

function transformPointByMatrix(
  p: [number, number, number],
  elements?: ArrayLike<number>,
): [number, number, number] {
  if (!elements || elements.length < 16) return p;
  const [x, y, z] = p;
  return [
    elements[0] * x + elements[4] * y + elements[8] * z + elements[12],
    elements[1] * x + elements[5] * y + elements[9] * z + elements[13],
    elements[2] * x + elements[6] * y + elements[10] * z + elements[14],
  ];
}

function collectSampleTimes(clip: ThreeLikeClip): number[] {
  const times = new Set<number>();
  let maxT = typeof clip.duration === 'number' && Number.isFinite(clip.duration) && clip.duration > 0
    ? clip.duration
    : 0;
  for (const tr of clip.tracks ?? []) {
    if (!tr.times) continue;
    for (let i = 0; i < tr.times.length; i++) {
      const t = Number(tr.times[i]);
      if (Number.isFinite(t) && t >= 0) {
        times.add(t);
        if (t > maxT) maxT = t;
      }
    }
  }
  const sorted = [...times].sort((a, b) => a - b);
  if (sorted.length < 2) return sorted;
  const dense: number[] = [sorted[0]];
  for (let i = 1; i < sorted.length; i++) {
    const prev = sorted[i - 1];
    const next = sorted[i];
    const gap = next - prev;
    if (gap > 0.05) {
      const steps = Math.min(20, Math.ceil(gap / 0.05));
      for (let s = 1; s < steps; s++) {
        dense.push(prev + (gap * s) / steps);
      }
    }
    dense.push(next);
  }
  if (maxT > dense[dense.length - 1] + 1e-6) dense.push(maxT);
  return dense;
}

/**
 * Sample world-space foot/ankle/toe/heel keyframes from the active animation
 * clip on a loaded 3D root using the same clip lookup and `AnimationMixer`
 * pose evaluation as viewport playback.
 */
export function sampleWorldFootKeyframesFromRoot(
  root: ThreeLikeObject | null | undefined,
  activeClipIndex: number,
  threeApi?: ThreePoseEvalApi | null,
): FootKeyframe[] {
  const collected = collectAnimationClipsFromRoot(root);
  if (!root || !collected || collected.clips.length === 0) return [];

  const { clipRoot, clips } = collected;
  const clampedIdx = Math.min(Math.max(0, activeClipIndex), clips.length - 1);
  const rawClip = clips[clampedIdx];
  if (!rawClip) return [];

  root.updateMatrixWorld?.(true);

  const footNodes = new Map<string, ThreeLikeObject>();
  clipRoot.traverse?.((node) => {
    const nm = node.name?.trim();
    if (nm && FOOT_NAME_RE.test(nm) && !footNodes.has(nm)) {
      footNodes.set(nm, node);
    }
  });
  for (const tr of rawClip.tracks ?? []) {
    const rawName = tr.name ?? '';
    const dot = rawName.lastIndexOf('.');
    const nodeName = dot > 0 ? rawName.slice(0, dot) : rawName;
    if (nodeName && FOOT_NAME_RE.test(nodeName) && !footNodes.has(nodeName)) {
      const found = clipRoot.getObjectByName?.(nodeName);
      if (found) footNodes.set(nodeName, found);
    }
  }

  if (threeApi && footNodes.size > 0) {
    const parsedClip =
      typeof (rawClip as { validate?: unknown }).validate === 'function'
        ? rawClip
        : threeApi.AnimationClip.parse(rawClip);
    const sampleTimes = collectSampleTimes(parsedClip);
    if (sampleTimes.length >= 2) {
      const mixer = new threeApi.AnimationMixer(clipRoot);
      const action = mixer.clipAction(parsedClip);
      action.setLoop(threeApi.LoopOnce, 1);
      action.clampWhenFinished = true;
      action.reset();
      action.play();

      const out: FootKeyframe[] = [];
      const tmp = new threeApi.Vector3();
      try {
        for (const t of sampleTimes) {
          mixer.setTime(t);
          root.updateMatrixWorld?.(true);
          for (const [footName, node] of footNodes.entries()) {
            let pos: [number, number, number];
            if (typeof node.getWorldPosition === 'function') {
              const wp = node.getWorldPosition(tmp);
              pos = [wp.x, wp.y, wp.z];
            } else {
              pos = transformPointByMatrix([0, 0, 0], node.matrixWorld?.elements);
            }
            out.push({ foot: footName, timeSec: t, position: pos });
          }
        }
      } finally {
        mixer.stopAllAction();
        mixer.uncacheRoot(clipRoot);
      }
      if (out.length >= 2) return out;
    }
  }

  const out: FootKeyframe[] = [];
  const rootMat = clipRoot.matrixWorld?.elements;
  for (const tr of rawClip.tracks ?? []) {
    const name = tr.name ?? '';
    if (!name.endsWith('.position')) continue;
    const footName = name.replace(/\.position$/, '');
    if (!FOOT_NAME_RE.test(footName) || !tr.times || !tr.values) continue;
    for (let i = 0; i < tr.times.length && i * 3 + 2 < tr.values.length; i++) {
      const local: [number, number, number] = [
        Number(tr.values[i * 3]),
        Number(tr.values[i * 3 + 1]),
        Number(tr.values[i * 3 + 2]),
      ];
      out.push({
        foot: footName,
        timeSec: Number(tr.times[i]),
        position: transformPointByMatrix(local, rootMat),
      });
    }
  }
  return out;
}

function makeSlideSegment(
  foot: string,
  startSec: number,
  endSec: number,
  dist: number,
  peak: number,
): FootSlideSegment {
  const severity: FootSlideSegment['severity'] =
    dist >= 0.08 || peak >= 0.4 ? 'high' : dist >= 0.03 ? 'medium' : 'low';
  return {
    foot,
    startSec: round3(startSec),
    endSec: round3(endSec),
    slideDistanceM: round4(dist),
    peakSpeedMps: round3(peak),
    severity,
  };
}

function round3(v: number): number {
  return Math.round(v * 1000) / 1000;
}
function round4(v: number): number {
  return Math.round(v * 10000) / 10000;
}
