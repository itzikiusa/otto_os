// Ref-counted GLTF/OBJ template cache with byte-bounded warm retention.
// Templates own shared GPU geometries, materials, and textures; individual
// scene instances clone from the template and never dispose shared resources
// directly. When the last instance using a template leaves the scene, the
// template enters a byte-bounded warm cache and is disposed + its source blob
// released on eviction or viewport teardown.
import type * as THREE_NS from 'three';
import { disposeTree } from './build';

export const WARM_TEMPLATE_MAX_COUNT = 4;
export const WARM_TEMPLATE_MAX_BYTES = 32 * 1024 * 1024;

export interface GltfTemplateEntry {
  ref: string;
  promise: Promise<THREE_NS.Group>;
  template: THREE_NS.Group | null;
  bytes: number;
  instances: Set<string>;
}

/** Estimate GPU/CPU memory footprint of a parsed Three.js scene tree. */
export function estimateTreeBytes(root: THREE_NS.Object3D): number {
  const seenGeo = new Set<THREE_NS.BufferGeometry>();
  const seenTex = new Set<THREE_NS.Texture>();
  let total = 0;

  root.traverse((obj) => {
    const mesh = obj as THREE_NS.Mesh;
    const geo = mesh.geometry;
    if (geo && !seenGeo.has(geo)) {
      seenGeo.add(geo);
      if (geo.index?.array) total += geo.index.array.byteLength;
      if (geo.attributes) {
        for (const attr of Object.values(geo.attributes)) {
          if (attr?.array) total += attr.array.byteLength;
        }
      }
    }
    const mats = Array.isArray(mesh.material) ? mesh.material : mesh.material ? [mesh.material] : [];
    for (const m of mats) {
      if (!m) continue;
      for (const value of Object.values(m as unknown as Record<string, unknown>)) {
        if (value && typeof value === 'object' && (value as THREE_NS.Texture).isTexture) {
          const tex = value as THREE_NS.Texture;
          if (seenTex.has(tex)) continue;
          seenTex.add(tex);
          const img = tex.image as { width?: number; height?: number; data?: ArrayBufferView } | undefined;
          if (img?.data) total += img.data.byteLength;
          else if (img?.width && img?.height) total += img.width * img.height * 4;
        }
      }
    }
  });

  return Math.max(total, 1024);
}

export class GltfTemplateCache {
  private entries = new Map<string, GltfTemplateEntry>();
  private instanceToRef = new Map<string, string>();
  private destroyed = false;
  private maxWarmCount: number;
  private maxWarmBytes: number;
  private onReleaseRef?: (ref: string) => void;
  private disposeFn: (root: THREE_NS.Object3D) => void;

  constructor(opts: {
    maxWarmCount?: number;
    maxWarmBytes?: number;
    onReleaseRef?: (ref: string) => void;
    disposeFn?: (root: THREE_NS.Object3D) => void;
  } = {}) {
    this.maxWarmCount = opts.maxWarmCount ?? WARM_TEMPLATE_MAX_COUNT;
    this.maxWarmBytes = opts.maxWarmBytes ?? WARM_TEMPLATE_MAX_BYTES;
    this.onReleaseRef = opts.onReleaseRef;
    this.disposeFn = opts.disposeFn ?? disposeTree;
  }

  acquire(
    objectId: string,
    ref: string,
    load: () => Promise<THREE_NS.Group>,
  ): Promise<THREE_NS.Group> {
    // If this object previously held another ref, release it first.
    const prevRef = this.instanceToRef.get(objectId);
    if (prevRef && prevRef !== ref) this.release(objectId);

    let entry = this.entries.get(ref);
    if (entry) {
      // Refresh LRU position.
      this.entries.delete(ref);
      this.entries.set(ref, entry);
    } else {
      const created: GltfTemplateEntry = {
        ref,
        promise: Promise.resolve() as unknown as Promise<THREE_NS.Group>,
        template: null,
        bytes: 0,
        instances: new Set<string>(),
      };
      created.promise = load().then(
        (template) => {
          created.template = template;
          created.bytes = estimateTreeBytes(template);
          if (this.destroyed || (created.instances.size === 0 && this.entries.get(ref) !== created)) {
            this.disposeTemplate(created);
          } else if (created.instances.size === 0) {
            this.trimWarm();
          }
          return template;
        },
        (err) => {
          if (this.entries.get(ref) === created) {
            this.entries.delete(ref);
            this.onReleaseRef?.(ref);
          }
          throw err;
        },
      );
      entry = created;
      this.entries.set(ref, entry);
    }

    entry.instances.add(objectId);
    this.instanceToRef.set(objectId, ref);
    return entry.promise;
  }

  hasInstance(objectId: string, ref?: string): boolean {
    const r = this.instanceToRef.get(objectId);
    if (!r) return false;
    return ref === undefined || r === ref;
  }

  release(objectId: string): void {
    const ref = this.instanceToRef.get(objectId);
    if (!ref) return;
    this.instanceToRef.delete(objectId);
    const entry = this.entries.get(ref);
    if (!entry) return;
    entry.instances.delete(objectId);
    if (entry.instances.size === 0) {
      this.trimWarm();
    }
  }

  private disposeTemplate(entry: GltfTemplateEntry): void {
    if (entry.template) {
      this.disposeFn(entry.template);
      entry.template = null;
    }
    this.onReleaseRef?.(entry.ref);
  }

  private trimWarm(): void {
    let warmCount = 0;
    let warmBytes = 0;
    const warmEntries: GltfTemplateEntry[] = [];
    for (const entry of this.entries.values()) {
      if (entry.instances.size === 0) {
        warmEntries.push(entry);
        warmCount += 1;
        warmBytes += entry.bytes;
      }
    }
    for (const entry of warmEntries) {
      if (warmCount <= this.maxWarmCount && warmBytes <= this.maxWarmBytes) break;
      this.entries.delete(entry.ref);
      warmCount -= 1;
      warmBytes -= entry.bytes;
      if (entry.template) this.disposeTemplate(entry);
      // If still loading, the `.then` handler sees `entries.get(ref) !== created` and disposes on resolve.
    }
  }

  clear(): void {
    this.destroyed = true;
    for (const entry of this.entries.values()) {
      entry.instances.clear();
      if (entry.template) this.disposeTemplate(entry);
    }
    this.entries.clear();
    this.instanceToRef.clear();
  }

  stats(): { total: number; activeRefs: number; warmCount: number; warmBytes: number } {
    let activeRefs = 0;
    let warmCount = 0;
    let warmBytes = 0;
    for (const e of this.entries.values()) {
      if (e.instances.size > 0) activeRefs += 1;
      else {
        warmCount += 1;
        warmBytes += e.bytes;
      }
    }
    return { total: this.entries.size, activeRefs, warmCount, warmBytes };
  }
}
