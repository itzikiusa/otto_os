import type { IconName } from '../../lib/components/Icon.svelte';
import type { Anno, Tool } from './annotations';

export const PALETTE = ['#e5484d', '#f76b15', '#ffe629', '#46a758', '#0090ff', '#8e4ec6', '#1c2024', '#ffffff'] as const;
export const STROKES = [3, 5, 9] as const;
export const FONTS = [16, 24, 36] as const;

export const TOOLS: { id: Tool; label: string; icon: IconName; title: string; key: string }[] = [
  { id: 'select', label: 'Select', icon: 'cursor', title: 'Select / move (V)', key: 'v' },
  { id: 'rect', label: 'Box', icon: 'rectangle', title: 'Rectangle (R)', key: 'r' },
  { id: 'ellipse', label: 'Ellipse', icon: 'ellipse', title: 'Ellipse (O)', key: 'o' },
  { id: 'arrow', label: 'Arrow', icon: 'arrow', title: 'Arrow (A)', key: 'a' },
  { id: 'line', label: 'Line', icon: 'line', title: 'Line (L)', key: 'l' },
  { id: 'pen', label: 'Pen', icon: 'edit', title: 'Freehand (P)', key: 'p' },
  { id: 'highlight', label: 'Highlight', icon: 'marker', title: 'Highlighter (H)', key: 'h' },
  { id: 'text', label: 'Text', icon: 'text', title: 'Text (T)', key: 't' },
  { id: 'pixelate', label: 'Blur', icon: 'grid', title: 'Pixelate region (B)', key: 'b' },
  { id: 'badge', label: 'Step', icon: 'step', title: 'Numbered step (N)', key: 'n' },
];

export const COLOR_NAMES = ['Red', 'Orange', 'Yellow', 'Green', 'Blue', 'Purple', 'Black', 'White'] as const;
export const SIZE_NAMES = ['Small', 'Medium', 'Large'] as const;

export function countUndoPoints(stack: Anno[][]): number {
  let total = 0;
  for (const snap of stack) for (const a of snap) total += a.points?.length ?? 1;
  return total;
}

export function isTypingTarget(t: EventTarget | null): boolean {
  const el = t as HTMLElement | null;
  return !!el && (el.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(el.tagName));
}

export function isCanvasKeyboardContext(t: EventTarget | null, canvasEl?: HTMLCanvasElement): boolean {
  const el = t as HTMLElement | null;
  if (!el || el === canvasEl || el === document.body || el === document.documentElement) return true;
  if (isTypingTarget(el)) return false;
  return !el.closest('header, [role="toolbar"], button, a, input, textarea, select');
}
