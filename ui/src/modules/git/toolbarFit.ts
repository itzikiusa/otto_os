// Pure arithmetic squeeze calculation for GitToolbar (replaces iterative
// flushSync() reflow loops with a single batched width read).

/**
 * Given the toolbar's full unsqueezed width (`fullWidth`), the available width
 * when showing state words (`availWant`), the available width once tabs are at
 * their floor (`availFloor`), and the width saved by each squeeze step in order
 * (`stepSavings`: [state, stash, pop, fetch, pull, push]), compute the smallest
 * squeeze level `0..stepSavings.length` that fits within a 4px slack.
 */
export function computeSqueezeLevel(
  fullWidth: number,
  availWant: number,
  availFloor: number,
  stepSavings: readonly number[],
  slack = 4,
): number {
  if (fullWidth <= availWant + slack) return 0;
  let width = fullWidth;
  for (let i = 0; i < stepSavings.length; i++) {
    width -= Math.max(0, stepSavings[i]);
    if (width <= availFloor + slack) return i + 1;
  }
  return stepSavings.length;
}
