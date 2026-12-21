// Pass 5 Security Report Quality — Severity divergence & waiver hygiene
// (OT-18.04, OT-18.05, OT-18.06, OT-18.07).

import {
  detectDuplicateLinks,
  traceRefForFinding,
  type ReportScanInput,
  type ReportTraceRef,
} from './reportQualityTypes.ts';

export * from './reportQualitySeverity.ts';

// ---------------------------------------------------------------------------
// OT-18.05: Show when a waiver applies to multiple dependency versions
// ---------------------------------------------------------------------------

export interface WaiverDescriptor {
  waiver_id: string;
  source_file: string;
  rule?: string | null;
  package_name?: string | null;
  pinned_version?: string | null;
  /** Optional workspace/path prefix scoping this waiver (OT-18.05). */
  path_prefix?: string | null;
  justification: string;
  author?: string | null;
  expires_at?: string | null;
}

function normScopePrefix(raw: string | null | undefined): string {
  return (raw ?? '').trim().replace(/^\.\//, '').replace(/\/+$/, '');
}

function pathMatchesPrefix(findingPath: string, prefix: string): boolean {
  if (!prefix) return true;
  const clean = normScopePrefix(findingPath);
  return clean === prefix || clean.startsWith(`${prefix}/`);
}

function scopeDirFromSourceFile(sourceFile: string): string {
  const clean = normScopePrefix(sourceFile);
  const slash = clean.lastIndexOf('/');
  return slash > 0 ? clean.slice(0, slash) : '';
}

export interface WaiverVersionMatch {
  installed_version: string;
  traces: ReportTraceRef[];
}

export interface MultiVersionWaiverMatch {
  waiver_id: string;
  source_file: string;
  package_name: string;
  justification: string;
  author: string | null;
  expires_at: string | null;
  version_unpinned: boolean;
  matched_versions: WaiverVersionMatch[];
  distinct_version_count: number;
  summary: string;
}

export function detectMultiVersionWaivers(
  scan: ReportScanInput,
  waivers: readonly WaiverDescriptor[],
): MultiVersionWaiverMatch[] {
  const dupLinks = detectDuplicateLinks(scan);
  const results: MultiVersionWaiverMatch[] = [];
  const seen = new Set<string>();

  // Evaluate caller-supplied/configured waiver descriptors strictly within
  // their configured package, rule, version, and path_prefix scope. Never
  // promote a single-occurrence inline suppression into a global unpinned
  // waiver that matches unsuppressed findings in other workspaces (OT-18.05).
  for (const waiver of waivers) {
    const scopePrefix = normScopePrefix(waiver.path_prefix);
    const byPkgVer = new Map<string, Map<string, ReportTraceRef[]>>();
    for (const finding of scan.findings) {
      const pkg = finding.package_name;
      const ver = finding.installed_version;
      if (!pkg || !ver) continue;
      const pkgMatch = !waiver.package_name || waiver.package_name.toLowerCase() === pkg.toLowerCase();
      const ruleMatch =
        !waiver.rule ||
        finding.rule.toLowerCase() === waiver.rule.toLowerCase() ||
        (finding.cve_ids ?? []).some((c) => c.toLowerCase() === waiver.rule!.toLowerCase());
      const verMatch = !waiver.pinned_version || waiver.pinned_version === ver;
      const pathMatch = pathMatchesPrefix(finding.path, scopePrefix);
      if (!pkgMatch || !ruleMatch || !verMatch || !pathMatch) continue;

      let verMap = byPkgVer.get(pkg);
      if (!verMap) {
        verMap = new Map();
        byPkgVer.set(pkg, verMap);
      }
      const list = verMap.get(ver) ?? [];
      list.push(traceRefForFinding(scan, finding, dupLinks));
      verMap.set(ver, list);
    }

    for (const [pkg, versions] of byPkgVer) {
      if (versions.size < 2) continue;
      seen.add(`${waiver.waiver_id}\0${pkg.toLowerCase()}`);
      const matched_versions: WaiverVersionMatch[] = [...versions.entries()]
        .sort(([a], [b]) => a.localeCompare(b))
        .map(([installed_version, traces]) => ({ installed_version, traces }));
      const verList = matched_versions.map((v) => v.installed_version).join(', ');
      results.push({
        waiver_id: waiver.waiver_id,
        source_file: waiver.source_file,
        package_name: pkg,
        justification: waiver.justification,
        author: waiver.author ?? null,
        expires_at: waiver.expires_at ?? null,
        version_unpinned: !waiver.pinned_version,
        matched_versions,
        distinct_version_count: matched_versions.length,
        summary: `Waiver “${waiver.waiver_id}” covers ${matched_versions.length} versions of ${pkg} (${verList}).`,
      });
    }
  }

  // Group ONLY occurrences that actually carry the shared inline suppression
  // (respecting any directory scope implied by `source_file`).
  const inline = new Map<
    string,
    {
      source_file: string;
      justification: string;
      package_name: string;
      author: string | null;
      expires_at: string | null;
      versions: Map<string, ReportTraceRef[]>;
    }
  >();
  for (const finding of scan.findings) {
    const pkg = finding.package_name;
    const ver = finding.installed_version;
    if (!pkg || !ver) continue;
    for (const sup of finding.suppressions ?? []) {
      const source_file = sup.source_file ?? sup.kind;
      const scopeDir = scopeDirFromSourceFile(source_file);
      if (!pathMatchesPrefix(finding.path, scopeDir)) continue;
      const justification = sup.justification ?? '';
      const key = `${source_file}\0${scopeDir}\0${justification}\0${pkg.toLowerCase()}`;
      let entry = inline.get(key);
      if (!entry) {
        entry = {
          source_file,
          justification,
          package_name: pkg,
          author: sup.author ?? null,
          expires_at: sup.expires_at ?? null,
          versions: new Map(),
        };
        inline.set(key, entry);
      }
      const list = entry.versions.get(ver) ?? [];
      list.push(traceRefForFinding(scan, finding, dupLinks));
      entry.versions.set(ver, list);
    }
  }

  for (const entry of inline.values()) {
    if (entry.versions.size < 2) continue;
    const synthId = `${entry.source_file}:${entry.package_name}`;
    if (seen.has(`${synthId}\0${entry.package_name.toLowerCase()}`)) continue;
    const matched_versions: WaiverVersionMatch[] = [...entry.versions.entries()]
      .sort(([a], [b]) => a.localeCompare(b))
      .map(([installed_version, traces]) => ({ installed_version, traces }));
    const verList = matched_versions.map((v) => v.installed_version).join(', ');
    results.push({
      waiver_id: synthId,
      source_file: entry.source_file,
      package_name: entry.package_name,
      justification: entry.justification,
      author: entry.author,
      expires_at: entry.expires_at,
      version_unpinned: true,
      matched_versions,
      distinct_version_count: matched_versions.length,
      summary: `Suppression applies across ${matched_versions.length} versions of ${entry.package_name} (${verList}).`,
    });
  }

  return results;
}

// ---------------------------------------------------------------------------
// OT-18.06: Notify owners before a temporary exception expires
// ---------------------------------------------------------------------------

export type ExpiryUrgency = 'expired' | 'critical_24h' | 'soon_7d' | 'upcoming_14d';

const URGENCY_RANK: Record<ExpiryUrgency, number> = {
  expired: 0,
  critical_24h: 1,
  soon_7d: 2,
  upcoming_14d: 3,
};

export interface ExpiryNotification {
  trace: ReportTraceRef;
  recipient: string;
  recipient_source: 'finding_owner' | 'waiver_author' | 'repository_maintainer';
  source_file: string;
  expires_at: string;
  hours_remaining: number;
  urgency: ExpiryUrgency;
  retire_instead_of_renew: boolean;
  message: string;
}

export function planExpiryNotifications(
  scan: ReportScanInput,
  nowIso: string,
  leadDays: number,
  ownerByFingerprint: ReadonlyMap<string, string>,
  fallbackMaintainer: string,
): ExpiryNotification[] {
  const dupLinks = detectDuplicateLinks(scan);
  const nowMs = Date.parse(nowIso);
  if (!Number.isFinite(nowMs)) return [];
  const maxHours = Math.max(1, leadDays) * 24;
  const notes: ExpiryNotification[] = [];

  for (const finding of scan.findings) {
    const trace = traceRefForFinding(scan, finding, dupLinks);
    for (const sup of finding.suppressions ?? []) {
      if (!sup.expires_at) continue;
      const expMs = Date.parse(sup.expires_at);
      if (!Number.isFinite(expMs)) continue;
      const diffMs = expMs - nowMs;
      // Compare exact timestamps BEFORE rounding hours so a waiver expiring in
      // 30 minutes is classified as critical_24h, NEVER expired (OT-18.06).
      const isExpired = diffMs <= 0;
      const hoursRemaining = isExpired
        ? Math.floor(diffMs / 3_600_000)
        : Math.ceil(diffMs / 3_600_000);
      if (hoursRemaining > maxHours) continue;

      const urgency: ExpiryUrgency = isExpired
        ? 'expired'
        : hoursRemaining <= 24
          ? 'critical_24h'
          : hoursRemaining <= 7 * 24
            ? 'soon_7d'
            : 'upcoming_14d';

      let recipient = fallbackMaintainer;
      let recipientSource: ExpiryNotification['recipient_source'] = 'repository_maintainer';
      const explicitOwner = ownerByFingerprint.get(finding.fingerprint);
      if (explicitOwner) {
        recipient = explicitOwner;
        recipientSource = 'finding_owner';
      } else if (sup.author?.trim()) {
        recipient = sup.author.trim();
        recipientSource = 'waiver_author';
      }

      const retireInstead = trace.disposition === 'resolved';
      const hint = retireInstead
        ? 'Finding is already resolved; retire this temporary exception instead of renewing.'
        : trace.disposition === 'duplicate'
          ? 'Duplicate finding; align expiry with its canonical issue.'
          : isExpired
            ? 'Temporary exception has expired; remediate or re-approve immediately.'
            : 'Review and remediate or renew before expiry.';

      notes.push({
        trace,
        recipient,
        recipient_source: recipientSource,
        source_file: sup.source_file ?? sup.kind,
        expires_at: sup.expires_at,
        hours_remaining: hoursRemaining,
        urgency,
        retire_instead_of_renew: retireInstead,
        message: `Notify ${recipient}: exception on ${finding.rule} (${finding.path}) ${isExpired ? 'expired' : 'expires soon'} (${hoursRemaining}h). ${hint}`,
      });
    }
  }

  return notes.sort(
    (a, b) => URGENCY_RANK[a.urgency] - URGENCY_RANK[b.urgency] || a.hours_remaining - b.hours_remaining,
  );
}

export interface ExpiryNotificationSink {
  notify(notification: ExpiryNotification): void;
}

/**
 * Deliver due temporary-exception expiry notifications to an isolated sink
 * (e.g. toast/alert banner or webhook dispatcher) without requiring the user
 * to open Report Quality modal, deduplicating already-sent keys (OT-18.06).
 */
export function dispatchDueExpiryNotifications(
  scan: ReportScanInput,
  sink: ExpiryNotificationSink,
  opts: {
    nowIso?: string;
    leadDays?: number;
    ownerByFingerprint?: ReadonlyMap<string, string>;
    fallbackMaintainer?: string;
    deliveredKeys?: Set<string>;
  } = {},
): ExpiryNotification[] {
  const planned = planExpiryNotifications(
    scan,
    opts.nowIso ?? new Date().toISOString(),
    opts.leadDays ?? 14,
    opts.ownerByFingerprint ?? new Map(),
    opts.fallbackMaintainer ?? 'repository-maintainer',
  );
  const delivered: ExpiryNotification[] = [];
  for (const item of planned) {
    const dedupKey = `${item.trace.report_id}\0${item.trace.finding_fingerprint}\0${item.expires_at}\0${item.urgency}`;
    if (opts.deliveredKeys?.has(dedupKey)) continue;
    opts.deliveredKeys?.add(dedupKey);
    sink.notify(item);
    delivered.push(item);
  }
  return delivered;
}

function normalizeOwnerId(raw: string | null | undefined): string {
  return (raw ?? '').trim().toLowerCase().replace(/^@/, '');
}

/**
 * Return true iff the resolved exception recipient matches the active viewer
 * identity (e.g. exact email/username match or local-part match).
 */
export function recipientMatchesViewer(
  recipient: string,
  viewerIdentity: string | null | undefined,
): boolean {
  const rec = normalizeOwnerId(recipient);
  const viewer = normalizeOwnerId(viewerIdentity);
  if (!rec || !viewer) return false;
  if (rec === viewer) return true;
  const recLocal = rec.includes('@') ? rec.slice(0, rec.indexOf('@')) : rec;
  const viewerLocal = viewer.includes('@') ? viewer.slice(0, viewer.indexOf('@')) : viewer;
  return recLocal.length > 0 && recLocal === viewerLocal && (!rec.includes('@') || !viewer.includes('@'));
}

/**
 * Route due expiry notifications to the resolved owner's notification surface:
 * - Always delivers to the resolved owner's surface via `onOwnerDispatch`.
 * - Fires `onViewerToast` ONLY when the resolved owner matches `viewerIdentity`
 *   so opening another owner's report never fires their toast on an unrelated
 *   reviewer's screen (OT-18.06).
 */
export function createOwnerRoutedExpirySink(options: {
  viewerIdentity?: string | null;
  onOwnerDispatch: (recipient: string, notification: ExpiryNotification) => void;
  onViewerToast?: (notification: ExpiryNotification) => void;
}): ExpiryNotificationSink {
  return {
    notify(notification: ExpiryNotification) {
      options.onOwnerDispatch(notification.recipient, notification);
      if (
        options.onViewerToast &&
        recipientMatchesViewer(notification.recipient, options.viewerIdentity)
      ) {
        options.onViewerToast(notification);
      }
    },
  };
}

export interface ExpiryReminderMonitorHandle {
  tick(): ExpiryNotification[];
  stop(): void;
}

/**
 * Time-based monitor that checks due temporary-exception reminders on a clock
 * even while individual report views are closed, routing each reminder to its
 * resolved owner's sink and deduplicating delivered urgencies (OT-18.06).
 */
export function startExpiryReminderMonitor<THandle = { stop(): void }>(options: {
  getScans: () => readonly ReportScanInput[];
  getOwnership?: (scan: ReportScanInput) => {
    ownerByFingerprint?: ReadonlyMap<string, string>;
    fallbackMaintainer?: string;
  };
  sink: ExpiryNotificationSink;
  now?: () => number;
  intervalMs?: number;
  leadDays?: number;
  deliveredKeys?: Set<string>;
  schedule?: (fn: () => void, ms: number) => THandle;
  cancel?: (handle: THandle) => void;
}): ExpiryReminderMonitorHandle {
  const deliveredKeys = options.deliveredKeys ?? new Set<string>();
  const nowFn = options.now ?? (() => Date.now());
  const leadDays = options.leadDays ?? 14;
  const intervalMs = Math.max(1_000, options.intervalMs ?? 60_000);

  const tick = (): ExpiryNotification[] => {
    const nowIso = new Date(nowFn()).toISOString();
    const out: ExpiryNotification[] = [];
    for (const scan of options.getScans()) {
      if (scan.scan.status !== 'completed') continue;
      const own = options.getOwnership?.(scan);
      const sent = dispatchDueExpiryNotifications(scan, options.sink, {
        nowIso,
        leadDays,
        ownerByFingerprint: own?.ownerByFingerprint,
        fallbackMaintainer: own?.fallbackMaintainer,
        deliveredKeys,
      });
      out.push(...sent);
    }
    return out;
  };

  tick();
  if (options.schedule) {
    const timer = options.schedule(tick, intervalMs);
    return {
      tick,
      stop() {
        options.cancel?.(timer);
      },
    };
  }

  // Self-rescheduling setTimeout chain avoids raw setInterval overlap and stays
  // pure TypeScript (no Svelte dependency) for headless unit tests; Svelte callers
  // may pass `pollWhileVisible` via `schedule`/`cancel`.
  let stopped = false;
  let timerId: ReturnType<typeof setTimeout> | null = null;
  const arm = () => {
    if (stopped) return;
    timerId = setTimeout(() => {
      timerId = null;
      if (stopped) return;
      tick();
      arm();
    }, intervalMs);
  };
  arm();

  return {
    tick,
    stop() {
      stopped = true;
      if (timerId !== null) {
        clearTimeout(timerId);
        timerId = null;
      }
    },
  };
}

// ---------------------------------------------------------------------------
// OT-18.07: Flag suppressions orphaned by package removal
// ---------------------------------------------------------------------------

export interface ConfiguredSuppression {
  suppression_id: string;
  source_file: string;
  line?: number | null;
  package_name: string;
  rule?: string | null;
  justification: string;
}

export interface OrphanedSuppression {
  suppression_id: string;
  source_file: string;
  line: number | null;
  removed_package: string;
  justification: string;
  historical_traces: ReportTraceRef[];
  recommendation: string;
}

export function detectOrphanedSuppressions(
  scan: ReportScanInput,
  configured: readonly ConfiguredSuppression[],
  activePackages: ReadonlySet<string>,
): OrphanedSuppression[] {
  const dupLinks = detectDuplicateLinks(scan);
  const activeLower = new Set([...activePackages].map((p) => p.toLowerCase()));
  const orphaned: OrphanedSuppression[] = [];

  for (const rule of configured) {
    if (activeLower.has(rule.package_name.toLowerCase())) continue;
    const historical_traces = scan.findings
      .filter((f) => {
        if (!f.package_name || f.package_name.toLowerCase() !== rule.package_name.toLowerCase()) {
          return false;
        }
        if (!rule.rule) return true;
        const rLower = rule.rule.toLowerCase();
        return (
          f.rule.toLowerCase() === rLower ||
          (f.cve_ids ?? []).some((c) => c.toLowerCase() === rLower)
        );
      })
      .map((f) => traceRefForFinding(scan, f, dupLinks));

    orphaned.push({
      suppression_id: rule.suppression_id,
      source_file: rule.source_file,
      line: rule.line ?? null,
      removed_package: rule.package_name,
      justification: rule.justification,
      historical_traces,
      recommendation: `Package “${rule.package_name}” is no longer in the active dependency inventory; remove orphaned suppression “${rule.suppression_id}” from ${rule.source_file}.`,
    });
  }

  return orphaned;
}

/**
 * Compare configured suppression records against the actual installed package
 * inventory (from explicit `explicitActivePackages` or the scan's recorded
 * `scan.scan.installed_packages`).
 *
 * NEVER infers package removal from `disposition === 'resolved'` because
 * updating a package version resolves a finding while leaving the package
 * installed (OT-18.07). When no installed inventory is available, returns `[]`
 * instead of falsely labeling updated packages as orphaned.
 */
export function deriveOrphanedSuppressionsForScan(
  scan: ReportScanInput,
  explicitConfigured?: readonly ConfiguredSuppression[],
  explicitActivePackages?: ReadonlySet<string>,
): OrphanedSuppression[] {
  const activePackages: ReadonlySet<string> | null = explicitActivePackages
    ? explicitActivePackages
    : Array.isArray(scan.scan.installed_packages)
      ? new Set(scan.scan.installed_packages)
      : null;

  if (!activePackages) {
    return [];
  }

  const configured: ConfiguredSuppression[] = [...(explicitConfigured ?? [])];
  const seenIds = new Set(
    configured.map(
      (c) => `${c.source_file}\0${c.package_name.toLowerCase()}\0${(c.rule ?? '').toLowerCase()}`,
    ),
  );
  for (const finding of scan.findings) {
    if (!finding.package_name) continue;
    for (const sup of finding.suppressions ?? []) {
      const source_file = sup.source_file ?? sup.kind;
      const key = `${source_file}\0${finding.package_name.toLowerCase()}\0${finding.rule.toLowerCase()}`;
      if (seenIds.has(key)) continue;
      seenIds.add(key);
      configured.push({
        suppression_id: `${source_file}:${finding.package_name}:${finding.rule}`,
        source_file,
        line: finding.line ?? null,
        package_name: finding.package_name,
        rule: finding.rule,
        justification: sup.justification ?? '',
      });
    }
  }

  return detectOrphanedSuppressions(scan, configured, activePackages);
}
