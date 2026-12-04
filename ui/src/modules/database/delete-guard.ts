import { confirmer } from '../../lib/confirm.svelte';
import { plural } from '../../lib/plural';
import { partitionSelectedForDelete } from './delete-guard-pure';

/**
 * When a filter hides some (or all) selected rows, ask before building DELETE
 * statements so a user never accidentally deletes hidden records.
 */
export async function resolveDeleteTargets(
  selected: ReadonlySet<number>,
  rowCount: number,
  visibleSet?: ReadonlySet<number>,
): Promise<number[] | null> {
  const { all, visible, hiddenCount } = partitionSelectedForDelete(selected, rowCount, visibleSet);
  if (all.length === 0) return null;
  if (hiddenCount === 0) return visible;

  if (visible.length === 0) {
    const ok = await confirmer.ask(
      `All ${plural(all.length, 'selected row')} ${all.length === 1 ? 'is' : 'are'} currently hidden by your active filter. Do you want to review DELETE for those hidden rows?`,
      {
        title: 'Selected rows are hidden by filter',
        confirmLabel: 'Review DELETE for hidden rows',
        cancelLabel: 'Cancel',
        danger: true,
      },
    );
    return ok ? all : null;
  }

  const { value } = await confirmer.choose(
    `${plural(hiddenCount, 'selected row')} ${hiddenCount === 1 ? 'is' : 'are'} hidden by your active filter (${visible.length} visible). Choose which rows to include in the DELETE statement.`,
    {
      title: 'Some selected rows are hidden by filter',
      options: [
        { label: `Visible only (${visible.length})`, value: 'visible', kind: 'primary' },
        { label: `All selected (${all.length})`, value: 'all', kind: 'danger' },
      ],
    },
  );
  if (value === 'visible') return visible;
  if (value === 'all') return all;
  return null;
}
