import type {
  ActiveScheduleRequest,
  PassiveAuditCandidate,
  PassiveAuditTarget,
  SecurityEngineVersion,
} from '../../../lib/api/types';

export interface ConfirmPrompt {
  message: string;
  title: string;
  confirmLabel: string;
}

export function confirmPassivePrompt(candidate: PassiveAuditCandidate, scheduled: boolean): ConfirmPrompt {
  return {
    message: [
      `Audit destination ${candidate.url}`,
      'Default audits are passive: Otto checks OWASP security headers, CORS, cookies, and unauthenticated protected routes on concrete discovered GET/HEAD endpoints without credentials or cookies. Redirects are disabled.',
      candidate.public ? 'This is a public destination.' : '',
      scheduled ? 'Also allow scheduled passive audits while the saved run configuration is running.' : '',
    ].filter(Boolean).join('\n\n'),
    title: candidate.public ? 'Confirm public audit target' : 'Confirm audit target',
    confirmLabel: candidate.public ? 'Confirm public URL' : 'Confirm URL',
  };
}

export function scheduledActivePrompt(
  offer: ActiveScheduleRequest,
  configName: string | undefined,
  nextRuns: string[],
  until: string,
  when: (date: string, timeZone?: string) => string,
): ConfirmPrompt {
  return {
    message: [
      `Target: ${offer.url}${configName ? ` · run configuration “${configName}”` : ''} · confirmed ${when(offer.confirmed_at)}`,
      `Resolves to: ${offer.addresses.join(', ')}`,
      `How often: on the schedule ${offer.cron} (${offer.timezone})${nextRuns.length ? `, next ${nextRuns.map((run) => when(run, offer.timezone)).join(', ')}` : ''}`,
      'Checks: Nuclei exposure templates (configs, files, APIs, logs). DoS, fuzzing, intrusive and brute-force templates are excluded. At most 20 requests per second. No external callbacks.',
      `Runs as you until ${until}.`,
      'Each run sends test HTTP requests to this target while it is running in Otto. Any change to the target, its addresses or the schedule stops scheduled active checks until you allow them again.',
    ].join('\n\n'),
    title: 'Allow scheduled active checks?',
    confirmLabel: 'Allow scheduled active checks',
  };
}

export function activeDastPrompt(confirmed: PassiveAuditTarget): ConfirmPrompt {
  return {
    message: [
      `Active DAST target: ${confirmed.url}`,
      'Active checks run Nuclei and send rate-limited test HTTP requests to this target and discovered safe routes to detect exposures and misconfigurations. Safe development defaults apply (DoS, fuzzing, intrusive, and brute-force templates are excluded), but active requests still exercise live endpoints.',
      confirmed.allow_public ? 'This is a public destination. Confirm that you are authorized to send active test requests to it.' : '',
    ].filter(Boolean).join('\n\n'),
    title: 'Run active DAST scan?',
    confirmLabel: 'Run active scan',
  };
}

export function owaspZapPrompt(confirmed: PassiveAuditTarget, zapVersion: SecurityEngineVersion | null): ConfirmPrompt {
  const backendNote = zapVersion
    ? `Engine ready: OWASP ZAP (${zapVersion.version}).`
    : 'Requires Docker running (pulls ghcr.io/zaproxy/zaproxy:stable automatically) or local ZAP.app.';
  return {
    message: [
      `OWASP ZAP Baseline target: ${confirmed.url}`,
      `Runs OWASP ZAP in strictly passive/safe mode (zap-api-scan.py -S using statically discovered OpenAPI routes, or zap-baseline.py when no routes exist). No active attack or fuzzing payloads are sent. ${backendNote}`,
      confirmed.allow_public ? 'This is a public destination. Confirm that you are authorized to send baseline scan requests to it.' : '',
    ].filter(Boolean).join('\n\n'),
    title: 'Run OWASP ZAP baseline scan?',
    confirmLabel: 'Run OWASP ZAP',
  };
}
