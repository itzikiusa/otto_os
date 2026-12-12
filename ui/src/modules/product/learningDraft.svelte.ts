// An in-flight request and its fields belong together, even when leaving the
// mode and opening it again before the response arrives. Keep these in memory.
export type LearningFilter = 'all' | 'pattern' | 'avoid';
type Kind = Exclude<LearningFilter, 'all'>;

function createDraft() {
  const draft = $state({
    filter: 'all' as LearningFilter,
    addOpen: false, addKind: 'pattern' as Kind, addTitle: '', addBody: '', addTags: '', addRefs: '', adding: false,
    editingId: null as string | null, editKind: 'pattern' as Kind,
    editTitle: '', editBody: '', editTags: '', editRefs: '', editSaving: false,
  });
  return draft;
}

const drafts = new Map<string, ReturnType<typeof createDraft>>();

export function learningDraft(scope: string) {
  const existing = drafts.get(scope);
  if (existing) return existing;
  const draft = createDraft();
  drafts.set(scope, draft);
  return draft;
}
