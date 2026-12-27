import type { RoomMember, RoomSubscriptionTier } from '../../lib/api/room-types';

export interface TrackOwner { getTracks(): { stop(): void }[] }

/** Owns a capture across asynchronous permission pickers and room revocations. */
export class CaptureSlot<T extends TrackOwner> {
  value: T | null = null;
  private epoch = 0;

  async acquire(capture: () => Promise<T>, allowed: () => boolean): Promise<T | null> {
    const epoch = ++this.epoch;
    const stream = await capture();
    if (epoch !== this.epoch || !allowed()) {
      for (const track of stream.getTracks()) track.stop();
      return null;
    }
    const previous = this.value;
    this.value = stream;
    if (previous && previous !== stream) for (const track of previous.getTracks()) track.stop();
    return stream;
  }

  stop(): void {
    this.epoch++;
    const previous = this.value;
    this.value = null;
    if (previous) for (const track of previous.getTracks()) track.stop();
  }
}

/** How the media of one connection travels. Unknown counts as relayed. */
export type VideoPath = 'direct' | 'relayed';
export interface VideoDemand {
  key: string; viewerId: string; tier: RoomSubscriptionTier; width: number; height: number;
  path?: VideoPath;
}
export interface VideoBudget extends VideoDemand {
  active: boolean; maxBitrate: number; maxFramerate: number; scaleResolutionDownBy: number;
  /** What the encoder gives up last when the connection cannot carry the limit. */
  degradation: 'maintain-framerate' | 'maintain-resolution';
}
/** Everything sent to relayed viewers together: a relay is paid for by the byte and shared. */
export const VIDEO_EGRESS_CEILING = 8_000_000;
/** Everything sent to directly connected viewers together. */
export const VIDEO_DIRECT_CEILING = 25_000_000;
/** The largest picture any viewer can ask for, and so the largest one captured. */
export const CAPTURE_LIMIT = { width: 2560, height: 1440, frameRate: 60 } as const;

/** The path of a connection from its statistics: relayed when either end uses a
 * relay. Null until the browser has chosen a pair of addresses. */
export function selectedPath(rows: readonly Record<string, unknown>[]): VideoPath | null {
  const byId = new Map(rows.map(row => [row.id, row]));
  const chosen = rows.find(row => row.type === 'transport' && row.selectedCandidatePairId)?.selectedCandidatePairId;
  // Firefox marks the pair itself; older WebKit only says which one succeeded.
  const pair = byId.get(chosen) ?? rows.find(row => row.type === 'candidate-pair' && row.selected === true)
    ?? rows.find(row => row.type === 'candidate-pair' && row.nominated === true && row.state === 'succeeded');
  const local = byId.get(pair?.localCandidateId)?.candidateType, remote = byId.get(pair?.remoteCandidateId)?.candidateType;
  if (local === 'relay' || remote === 'relay') return 'relayed';
  return local && remote ? 'direct' : null;
}

/** Host playback is the host's minus-self mix too. Room mute is authoritative. */
export function audioContributors(members: readonly RoomMember[], recipientId: string): string[] {
  return members.filter(m => m.id !== recipientId && m.admission === 'admitted'
    && m.connected && m.audio_joined && !m.muted && !m.room_muted).map(m => m.id);
}

export const tierRank: Record<RoomSubscriptionTier, number> = { hidden: 0, preview: 1, grid: 2, full: 3 };
export function highestTier(tiers: readonly RoomSubscriptionTier[]): RoomSubscriptionTier {
  return tiers.reduce((best, tier) => tierRank[tier] > tierRank[best] ? tier : best, 'hidden');
}

/** Separates deliberate quality scaling from platform-observable source resizing. */
export class CaptureGeometry {
  private observed: { width: number; height: number };
  private content: { width: number; height: number };

  constructor(width: number, height: number) {
    this.observed = { width, height }; this.content = { width, height };
  }
  qualityChanged(width: number, height: number): void {
    if (this.valid(width, height)) this.observed = { width, height };
  }
  observe(width: number, height: number): { width: number; height: number } | null {
    if (!this.valid(width, height) || (width === this.observed.width && height === this.observed.height)) return null;
    this.content = { width: Math.max(1, Math.min(8192, Math.round(this.content.width * width / this.observed.width))),
      height: Math.max(1, Math.min(8192, Math.round(this.content.height * height / this.observed.height))) };
    this.observed = { width, height };
    return { ...this.content };
  }
  private valid(width: number, height: number): boolean {
    return Number.isFinite(width) && Number.isFinite(height) && width > 0 && height > 0;
  }
}

type Limit = readonly [width: number, height: number, frameRate: number, bitrate: number];
/** `full` is the one screen a viewer looks at, `grid` each of two side by side:
 * half the rate, in a picture that suits half the window. */
type Limits = Readonly<Record<'full' | 'grid', Limit>>;
const RELAYED: Limits = { full: [1920, 1080, 15, 2_000_000], grid: [1280, 720, 15, 1_000_000] };
const DIRECT: Limits = { full: [CAPTURE_LIMIT.width, CAPTURE_LIMIT.height, CAPTURE_LIMIT.frameRate, 12_000_000],
  grid: [1920, 1080, CAPTURE_LIMIT.frameRate, 6_000_000] };
/** Every copy is an encoder on the host: for three viewers, smaller pictures
 * keep all of them at 60 frames per second. */
const DIRECT_FOR_THREE: Limits = { full: [1920, 1080, CAPTURE_LIMIT.frameRate, 8_000_000],
  grid: [1280, 720, CAPTURE_LIMIT.frameRate, 4_000_000] };

/** Per-recipient encodings: one screen in full or two side by side, the rest as small previews. */
export function allocateVideoBudget(demands: readonly VideoDemand[]): VideoBudget[] {
  /** Halves of its limit each viewer has used. */
  const halves = new Map<string, number>();
  const large = (tier: RoomSubscriptionTier): tier is 'full' | 'grid' => tier === 'full' || tier === 'grid';
  const directViewers = new Set(demands.filter(d => large(d.tier) && d.path === 'direct').map(d => d.viewerId)).size;
  const direct = directViewers >= 3 ? DIRECT_FOR_THREE : DIRECT;
  const result = demands.map((d): VideoBudget => {
    let tier = d.tier;
    if (large(tier)) {
      const used = (halves.get(d.viewerId) ?? 0) + (tier === 'full' ? 2 : 1);
      if (used > 2) tier = 'preview';
      else halves.set(d.viewerId, used);
    }
    if (!Number.isFinite(d.width) || !Number.isFinite(d.height) || d.width <= 0 || d.height <= 0) tier = 'hidden';
    const smooth = large(tier) && d.path === 'direct';
    const [width, height, fps, bitrate]: Limit = large(tier) ? (smooth ? direct : RELAYED)[tier]
      : tier === 'preview' ? [320, 180, 2, 100_000] : [1920, 1080, 0, 0];
    return { ...d, tier, active: tier !== 'hidden', maxBitrate: bitrate, maxFramerate: fps,
      degradation: smooth ? 'maintain-framerate' : 'maintain-resolution',
      scaleResolutionDownBy: tier === 'hidden' ? 1 : Math.max(1, d.width / width, d.height / height) };
  });
  // A viewer on a relay never pays for one on a direct connection, or the other way.
  holdCeiling(result.filter(b => b.path !== 'direct'), VIDEO_EGRESS_CEILING);
  holdCeiling(result.filter(b => b.path === 'direct'), VIDEO_DIRECT_CEILING);
  return result;
}

/** Normally the four-person topology fits: 6.6 Mbps relayed, 24.6 direct.
 * Protect the aggregate invariant even while tabs change; previews yield
 * before full detail. */
function holdCeiling(budgets: readonly VideoBudget[], ceiling: number): void {
  let excess = budgets.reduce((sum, b) => sum + b.maxBitrate, 0) - ceiling;
  for (const tier of ['preview', 'grid', 'full'] as const) {
    const group = budgets.filter(b => b.tier === tier);
    if (excess <= 0 || group.length === 0) continue;
    const available = group.reduce((sum, b) => sum + b.maxBitrate, 0);
    const ratio = Math.max(0, (available - excess) / available);
    for (const b of group) {
      const reduced = Math.floor(b.maxBitrate * ratio);
      excess -= b.maxBitrate - reduced;
      b.maxBitrate = reduced;
      if (reduced === 0) { b.active = false; b.maxFramerate = 0; }
    }
  }
}
