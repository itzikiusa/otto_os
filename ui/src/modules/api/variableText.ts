// What one {{variable}} resolves to, in words. Secrets never show their value.
import type { VarResolution } from '../../lib/api/apiVars';

type NamedEnv = { name: string } | null;

export function sourceLabel(v: VarResolution, env: NamedEnv): string {
  switch (v.kind) {
    case 'session': return 'Source: Session override';
    case 'env': return env ? `Source: Environment “${env.name}”` : 'Source: Environment';
    case 'secret': return env ? `Source: Secret in “${env.name}”` : 'Source: Secret (Keychain)';
    case 'dynamic': return 'Source: Built-in (generated)';
    default: return 'Source: Unset';
  }
}

const cut = (raw: string, max: number): string => (raw.length > max ? `${raw.slice(0, max)}…` : raw);

/** The value alone, short enough for a menu row. */
export function shortValue(v: VarResolution): string {
  if (v.kind === 'secret') return '•••••• (Keychain)';
  if (v.kind === 'dynamic') return '(generated at send time)';
  if (v.kind === 'missing') return '(not set)';
  return v.value ? cut(v.value, 44) : '(empty)';
}

/** The tooltip over a variable in the URL: "https://staging.example.com, from Staging". */
export function variableHint(v: VarResolution, env: NamedEnv): string {
  switch (v.kind) {
    case 'missing': return `${v.name} has no value. It is sent as typed.`;
    case 'dynamic': return `${v.name} is generated at send time`;
    case 'secret': return `Secret, from ${env?.name ?? 'the Keychain'}`;
    case 'session': return `${v.value ? cut(v.value, 120) : '(empty)'}, set for this session`;
    default: return `${v.value ? cut(v.value, 120) : '(empty)'}, from ${env?.name ?? 'the environment'}`;
  }
}
