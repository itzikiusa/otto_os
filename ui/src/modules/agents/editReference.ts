// A reference to the immutable source event currently in memory. An upsert
// replacing the event (even with the same ordinal or path) invalidates it.
// Keep raw paths, provider IDs and patches out of summaries and persistence.
export type EditReference = { workspace: string; session: string; source: symbol };
export type EditRevision = { key: string; patch: string; time: number };

const references = new WeakMap<object, symbol>();

export function editSource(event: object): symbol {
  let ref = references.get(event);
  if (!ref) {
    ref = Symbol();
    references.set(event, ref);
  }
  return ref;
}

// The checkpoint key includes the session, turn, tool, checkout and file.
// Only the open checkpoint holds its revision, never the numeric summary.
export function matchesEdit(target: EditReference, revision: EditRevision | undefined, candidate: {
  workspace: string; session: { id: string }; key: string; edit: { source: object; patch?: string; time: number };
}): boolean {
  if (target.workspace !== candidate.workspace || target.session !== candidate.session.id) return false;
  if (!revision) return editSource(candidate.edit.source) === target.source;
  return revision.key === candidate.key && revision.patch === candidate.edit.patch && revision.time === candidate.edit.time;
}
