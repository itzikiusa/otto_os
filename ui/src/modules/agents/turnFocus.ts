// Re-export the shared turn-focus coordinator from lib/turnFocus so existing
// Agents callers and unit tests keep their exact import path while structured
// Runtime Threads share the same queue without cross-module imports (OT-05.30).
export {
  clearAllTurnFocus,
  consumeTurnFocus,
  normalizeTurnId,
  peekTurnFocus,
  requestTurnFocus,
  resolveTurnFocusTarget,
  subscribeTurnFocus,
  type TurnFocusRequest,
  type TurnFocusTarget,
} from '../../lib/turnFocus.ts';
