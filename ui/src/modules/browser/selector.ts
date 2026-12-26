// The mark-selector algorithm lives in lib/, where the agent UI-control handlers
// can share it. Re-exported for the module's own callers (ReaderView).
export { buildSelector, MAX_SELECTOR_LEN } from '../../lib/browserSelector';
