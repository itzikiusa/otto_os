// Dragging in the connection list: a Kafka cluster dropped on a section is filed
// there, a section dropped on another moves into it, and Ungrouped takes either
// one out. Open now and Pinned take nothing. "Move to section" and "Move into"
// do the same from the menus. Unit-tested in ui/unit/directoryDrag.test.ts.
import type { ConnectionSection, Id } from '../../lib/api/types';
import type { ListGroup } from './connectionRows';

/** Would `id` end up inside itself under `parentId`? True for the section
 *  itself and for everything below it. */
export function nestsInItself(sections: readonly ConnectionSection[], id: Id, parentId: Id | null): boolean {
  const parents = new Map(sections.map((s) => [s.id, s.parent_id ?? null]));
  const seen = new Set<Id>();
  for (let at = parentId; at && !seen.has(at); at = parents.get(at) ?? null) {
    if (at === id) return true;
    seen.add(at);
  }
  return false;
}

/** The section a drop on this group's heading means: null takes it out of its
 *  section, undefined means the heading takes no drop. */
function dropSection(group: ListGroup): Id | null | undefined {
  return group.section ? group.section.id : group.key === 'ungrouped' ? null : undefined;
}

const DRAG_TYPE = 'application/x-otto-connection';

export function directoryDrag(move: {
  cluster(id: Id, sectionId: Id | null): void;
  section(id: Id, parentId: Id | null): void;
}) {
  let dragged = $state.raw<{ kind: 'cluster' | 'section'; id: Id } | null>(null);
  const end = () => { dragged = null; };

  function source(kind: 'cluster' | 'section', id: Id) {
    return {
      draggable: true,
      ondragstart: (e: DragEvent) => {
        e.stopPropagation();
        e.dataTransfer?.setData(DRAG_TYPE, id);
        dragged = { kind, id };
      },
      ondragend: end,
    };
  }

  function takes(group: ListGroup): boolean {
    return !!dragged && dropSection(group) !== undefined && !(dragged.kind === 'section' && dragged.id === group.section?.id);
  }

  return {
    /** Forget a drag whose row left the list before it ended. */
    end,
    /** Is something dragged that this group's heading would take? */
    takes,
    /** A Kafka cluster's row. */
    row: (id: Id) => source('cluster', id),
    /** A group's heading: a section can be dragged, it and Ungrouped take drops. */
    heading(group: ListGroup) {
      const to = dropSection(group);
      if (to === undefined) return undefined;
      return {
        ...(group.section ? source('section', group.section.id) : { title: 'Drop here to take a cluster out of its section, or to move a section to the top level' }),
        ondragover: (e: DragEvent) => { if (takes(group)) e.preventDefault(); },
        ondrop: (e: DragEvent) => {
          if (!dragged || !takes(group)) return;
          e.preventDefault();
          e.stopPropagation();
          const { kind, id } = dragged;
          end();
          move[kind](id, to);
        },
      };
    },
    /** Ungrouped is always there to drop on, also when nothing is in it yet. */
    groups(all: ListGroup[]): ListGroup[] {
      if (!dragged || all.some((g) => g.key === 'ungrouped')) return all;
      return [...all, { key: 'ungrouped', label: 'Ungrouped', items: [], section: null }];
    },
  };
}
