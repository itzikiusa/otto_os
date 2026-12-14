// Search and navigation need the section metadata on every route. Only
// Settings renders these scope badges and their accessible descriptions.
import type { SettingsScope, SettingsSection } from './sections';

export const SCOPE_LABEL: Record<SettingsScope, string> = {
  device: 'Device',
  me: 'You',
  workspace: 'Workspace',
  everyone: 'Everyone',
};

/** The tooltip / accessible description behind each label. */
const SCOPE_HINT: Record<SettingsScope, string> = {
  device: 'Saved on this device only',
  me: 'Yours only; other users have their own',
  workspace: 'Applies to the current workspace only',
  everyone: 'Applies to everyone using this Otto',
};

/** The section's scope as one line: "Workspace — Applies to the current…". */
export function scopeDescription(section: SettingsSection): string {
  const base = `${SCOPE_LABEL[section.scope]}: ${SCOPE_HINT[section.scope]}.`;
  return section.scopeNote ? `${base} ${section.scopeNote}` : base;
}
