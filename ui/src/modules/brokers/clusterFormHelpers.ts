// Pure helpers for ClusterForm.svelte (connection-settings divergence check
// and topmost modal sheet check for ⌘Enter).
import type { SaslMechanism, SecurityProtocol } from '../../lib/api/types';

export interface ClusterConnDraft {
  bootstrap: string;
  security: SecurityProtocol;
  mechanism: SaslMechanism;
  saslUser: string;
  saslPass: string;
  tlsSkip: boolean;
  srUrl: string;
  srUser: string;
  srPass: string;
  metricsUrl: string;
  tunnelOpen: boolean;
  tunHost: string;
  tunPort: string;
  tunUser: string;
  tunIdentity: string;
}

/** Canonical snapshot of connection-affecting fields so ClusterForm can detect
 *  when the on-screen draft diverges from saved settings or the last Test result. */
export function connectionSettingsKey(d: ClusterConnDraft): string {
  const usesSasl = d.security === 'sasl_plaintext' || d.security === 'sasl_ssl';
  const usesTls = d.security === 'ssl' || d.security === 'sasl_ssl';
  const hasSr = d.srUrl.trim().length > 0;
  return JSON.stringify({
    bootstrap: d.bootstrap.trim(),
    security: d.security,
    mechanism: usesSasl ? d.mechanism : null,
    saslUser: usesSasl ? d.saslUser.trim() : '',
    saslPassSet: usesSasl && d.saslPass.length > 0 ? d.saslPass : '',
    tlsSkip: usesTls ? d.tlsSkip : false,
    srUrl: d.srUrl.trim(),
    srUser: hasSr ? d.srUser.trim() : '',
    srPassSet: hasSr && d.srPass.length > 0 ? d.srPass : '',
    metricsUrl: d.metricsUrl.trim(),
    tunnel: d.tunnelOpen
      ? {
          host: d.tunHost.trim(),
          port: d.tunPort.trim(),
          user: d.tunUser.trim(),
          identity: d.tunIdentity.trim(),
        }
      : null,
  });
}

/** True only when `formEl`'s owning modal sheet is currently the topmost
 *  modal dialog in the DOM (prevents underlying forms from handling ⌘Enter
 *  when a nested picker or confirmation modal is open). */
export function isTopmostModalSheet(formEl: HTMLElement | null | undefined): boolean {
  if (!formEl || typeof document === 'undefined') return false;
  const ownSheet = formEl.closest<HTMLElement>('.sheet[role="dialog"][aria-modal="true"]');
  if (!ownSheet) return false;
  const sheets = document.querySelectorAll<HTMLElement>(
    '.sheet[role="dialog"][aria-modal="true"]',
  );
  return sheets.length > 0 && sheets[sheets.length - 1] === ownSheet;
}
