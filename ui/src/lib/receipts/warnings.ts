// A repeat submission can report the same unresolved receipt several times.
// Only the latest notice owns the action. Its close handler also releases it
// on expiry or eviction. Independent destinations must never clear each other.
const warnings = new Map<string, () => void>();

export function trackWarning(id: string, dismiss: () => void) {
  clearWarning(id);
  warnings.set(id, dismiss);
  return () => {
    if (warnings.get(id) === dismiss) warnings.delete(id);
  };
}

export function clearWarning(id: string) {
  const dismiss = warnings.get(id);
  warnings.delete(id);
  dismiss?.();
}
