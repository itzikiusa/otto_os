import type { ApprovalLike } from './mcpHome.ts';

/** Pending requests first — newest first, as the list arrives. */
export const pendingOf = <T extends ApprovalLike>(list: readonly T[]): T[] => list.filter((a) => a.status === 'pending');
