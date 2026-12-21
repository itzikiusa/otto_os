<script lang="ts">
  import Modal from '../../../lib/components/Modal.svelte';
  import ReportQualityOverview from './ReportQualityOverview.svelte';
  import ReportQualityPolicyAndExport from './ReportQualityPolicyAndExport.svelte';
  import ReportQualityConfidenceGuidance from './ReportQualityConfidenceGuidance.svelte';
  import { formatDuration } from './securityReportLabels';
  import { api } from '../../../lib/api/client';
  import { savedReviewCounts } from './savedReviewCounts';
  import {
    buildReportQualitySnapshot,
    estimateDownstreamTestScope,
    loadConfiguredSuppressions,
    loadConfiguredWaivers,
    loadInternalGuidance,
    loadLicenseDecisions,
    loadLifecycleEvents,
    loadOwnershipConfig,
    loadRepoMoveMappings,
    loadReviewerConfidence,
    loadWorkspaceDefinitions,
    parsePolicyLimitInput,
    previewSharedConstraintChange,
    recordLifecycleEvent,
    saveConfiguredSuppressions,
    saveConfiguredWaivers,
    saveLicenseDecisions,
    saveOwnershipConfig,
    saveRepoMoveMappings,
    saveWorkspaceDefinitions,
    type CiReviewPolicy,
    type ConfidenceInput,
    type ConfiguredSuppression,
    type FindingLifecycleInput,
    type InternalRemediationGuidance,
    type OwnershipRule,
    type PackageLicenseDecision,
    type RepoMoveMapping,
    type ReportScanInput,
    type SavedReviewCounts,
    type WaiverDescriptor,
    type WorkspaceDefinition,
  } from './reportQuality';

  let {
    detail,
    projectId = 'default',
    base = '',
    onclose,
  }: {
    detail: ReportScanInput;
    projectId?: string;
    base?: string;
    onclose: () => void;
  } = $props();

  const scopeKey = $derived(projectId || 'default');

  // Persisted governance records (survive closing & reopening modal: OT-18.05, 07, 09, 10, 12, 13, 17, 18, 21, 24, 25)
  let confidenceInputs = $state<ConfidenceInput[]>([]);
  let guidanceLibrary = $state<InternalRemediationGuidance[]>([]);
  let repoMoves = $state<RepoMoveMapping[]>([]);
  let ownershipRules = $state<OwnershipRule[]>([]);
  let repositoryMaintainer = $state('repository-maintainer');
  let licenseDecisions = $state<PackageLicenseDecision[]>([]);
  let configuredWaivers = $state<WaiverDescriptor[]>([]);
  let configuredSuppressions = $state<ConfiguredSuppression[]>([]);
  let workspaceDefs = $state<WorkspaceDefinition[]>([]);
  let lifecycleEvents = $state<FindingLifecycleInput[]>([]);
  let daemonReviewCounts = $state<SavedReviewCounts | null>(null);

  $effect(() => {
    const scanId = detail.scan.id;
    const scope = scopeKey;
    confidenceInputs = loadReviewerConfidence(scanId);
    guidanceLibrary = loadInternalGuidance(scope);
    repoMoves = loadRepoMoveMappings(scope);
    const own = loadOwnershipConfig(scope);
    ownershipRules = own.rules;
    repositoryMaintainer = own.repository_maintainer;
    licenseDecisions = loadLicenseDecisions(scope);
    configuredWaivers = loadConfiguredWaivers(scope);
    configuredSuppressions = loadConfiguredSuppressions(scope);
    workspaceDefs = loadWorkspaceDefinitions(scope);
    lifecycleEvents = loadLifecycleEvents(scanId);
    daemonReviewCounts = null;
    if (base && scanId && detail.scan.status === 'completed') {
      const controller = new AbortController();
      void api
        .get<unknown>(`${base}/scans/${encodeURIComponent(scanId)}/review-status`, controller.signal)
        .then((raw) => {
          if (controller.signal.aborted) return;
          const parsed = savedReviewCounts(raw);
          if (parsed) {
            daemonReviewCounts = {
              ...parsed,
              false_positives: parsed.false_positives ?? 0,
            };
          }
        })
        .catch(() => {
          // Fallback to exact local saved-status projection when offline or unavailable.
        });
      return () => controller.abort();
    }
  });

  // Actual CI review-status policy inputs (OT-18.22, OT-18.23)
  let ciMaxOpenInput = $state('0');
  let ciMaxInProgressInput = $state('');

  const ciMaxOpenParsed = $derived(parsePolicyLimitInput(ciMaxOpenInput));
  const ciMaxInProgressParsed = $derived(parsePolicyLimitInput(ciMaxInProgressInput));

  const ciPolicy = $derived<CiReviewPolicy>({
    max_open: ciMaxOpenParsed.valid ? ciMaxOpenParsed.value : null,
    max_in_progress: ciMaxInProgressParsed.valid ? ciMaxInProgressParsed.value : null,
  });

  const snapshot = $derived(
    buildReportQualitySnapshot(detail, {
      fallbackMaintainer: repositoryMaintainer,
      ownershipRules,
      workspaces: workspaceDefs.length > 0 ? workspaceDefs : detail.scan.workspaces,
      manifests: detail.scan.manifest_health,
      licenseDecisions,
      repoMoves,
      waivers: configuredWaivers,
      configuredSuppressions,
      lifecycles: lifecycleEvents,
      ciPolicy,
      daemonReviewCounts,
      confidenceInputs,
      guidanceLibrary,
    }),
  );

  // Dependency constraint & downstream test scope preview (OT-18.10, OT-18.12)
  const affectedPackages = $derived(
    [...new Set(detail.findings.map((f) => f.package_name).filter((p): p is string => Boolean(p)))].sort(),
  );
  let selectedPkg = $state('');
  const effectivePkg = $derived(selectedPkg || affectedPackages[0] || '');
  let proposedVersion = $state('');
  const currentPkgVersion = $derived.by(() => {
    const hit = detail.findings.find((f) => f.package_name === effectivePkg);
    return hit?.installed_version ?? '0.0.0';
  });
  const effectiveTargetVersion = $derived.by(() => {
    if (proposedVersion.trim()) return proposedVersion.trim();
    const hit = detail.findings.find((f) => f.package_name === effectivePkg && f.fixed_version);
    return hit?.fixed_version ?? currentPkgVersion;
  });
  const constraintPreview = $derived(
    effectivePkg
      ? previewSharedConstraintChange(
          detail,
          snapshot.workspaces,
          effectivePkg,
          `^${currentPkgVersion}`,
          `^${effectiveTargetVersion}`,
        )
      : null,
  );
  const testScopePreview = $derived(
    effectivePkg
      ? estimateDownstreamTestScope(
          detail,
          snapshot.workspaces,
          effectivePkg,
          currentPkgVersion,
          effectiveTargetVersion,
        )
      : null,
  );

  // Interactive parent license decision (OT-18.13)
  let licensePkg = $state('');
  let licenseSpdx = $state('MIT');
  let licenseDecision = $state('allowed');
  let licenseRationale = $state('');

  function addLicenseDecision() {
    const pkg = licensePkg.trim();
    if (!pkg) return;
    const updated: PackageLicenseDecision[] = [
      ...licenseDecisions.filter((d) => d.package_name.toLowerCase() !== pkg.toLowerCase()),
      {
        package_name: pkg,
        spdx_id: licenseSpdx.trim() || 'UNKNOWN',
        decision: licenseDecision.trim() || 'allowed',
        decided_by: 'maintainers',
        rationale: licenseRationale.trim() || 'Approved for workspace use',
      },
    ];
    licenseDecisions = updated;
    saveLicenseDecisions(scopeKey, updated);
    licensePkg = '';
    licenseRationale = '';
  }

  // Interactive ownership rule & repository maintainer (OT-18.17)
  let rulePrefix = $state('');
  let ruleOwner = $state('');

  function saveMaintainerAndRule() {
    const nextRules =
      rulePrefix.trim() && ruleOwner.trim()
        ? [
            ...ownershipRules.filter((r) => r.path_prefix !== rulePrefix.trim()),
            { path_prefix: rulePrefix.trim(), owner: ruleOwner.trim(), active: true },
          ]
        : ownershipRules;
    ownershipRules = nextRules;
    saveOwnershipConfig(scopeKey, {
      repository_maintainer: repositoryMaintainer.trim() || 'repository-maintainer',
      rules: nextRules,
    });
    rulePrefix = '';
    ruleOwner = '';
  }

  // Interactive repository move mapping (OT-18.21)
  let oldRootInput = $state('');
  let newRootInput = $state('');
  let newUriInput = $state('');

  function addRepoMove() {
    const oldRoot = oldRootInput.trim();
    const newRoot = newRootInput.trim();
    if (!oldRoot || !newRoot) return;
    const updated: RepoMoveMapping[] = [
      ...repoMoves.filter((m) => m.old_root !== oldRoot),
      {
        old_root: oldRoot,
        new_root: newRoot,
        new_repo_uri: newUriInput.trim() || null,
      },
    ];
    repoMoves = updated;
    saveRepoMoveMappings(scopeKey, updated);
    oldRootInput = '';
    newRootInput = '';
    newUriInput = '';
  }

  // Interactive scoped waiver & configured suppression records (OT-18.05, OT-18.07)
  let waiverPkg = $state('');
  let waiverRule = $state('');
  let waiverPathPrefix = $state('');
  let waiverPinnedVersion = $state('');
  let waiverJustification = $state('');

  function addScopedWaiver() {
    const pkg = waiverPkg.trim();
    if (!pkg) return;
    const id = `waiver:${pkg}:${waiverPathPrefix.trim() || 'all'}:${waiverRule.trim() || 'any'}`;
    const updatedWaivers: WaiverDescriptor[] = [
      ...configuredWaivers.filter((w) => w.waiver_id !== id),
      {
        waiver_id: id,
        source_file: '.ottoignore',
        package_name: pkg,
        rule: waiverRule.trim() || null,
        path_prefix: waiverPathPrefix.trim() || null,
        pinned_version: waiverPinnedVersion.trim() || null,
        justification: waiverJustification.trim() || 'Configured scoped waiver',
      },
    ];
    configuredWaivers = updatedWaivers;
    saveConfiguredWaivers(scopeKey, updatedWaivers);

    const updatedSup: ConfiguredSuppression[] = [
      ...configuredSuppressions.filter((s) => s.suppression_id !== id),
      {
        suppression_id: id,
        source_file: '.ottoignore',
        package_name: pkg,
        rule: waiverRule.trim() || null,
        justification: waiverJustification.trim() || 'Configured scoped waiver',
      },
    ];
    configuredSuppressions = updatedSup;
    saveConfiguredSuppressions(scopeKey, updatedSup);
    waiverPkg = '';
    waiverRule = '';
    waiverPathPrefix = '';
    waiverPinnedVersion = '';
    waiverJustification = '';
  }

  // Interactive workspace definition config (OT-18.09, OT-18.10, OT-18.12)
  let wsName = $state('');
  let wsPathPrefix = $state('');
  let wsTeam = $state('');
  let wsDepsInput = $state('');
  let wsTargetsInput = $state('');
  let wsTestCmdInput = $state('');

  function addWorkspaceDef() {
    const name = wsName.trim();
    const path_prefix = wsPathPrefix.trim();
    if (!name || !path_prefix) return;
    const workspace_id = `ws-${name}`;
    const updated: WorkspaceDefinition[] = [
      ...workspaceDefs.filter((w) => w.workspace_id !== workspace_id),
      {
        workspace_id,
        name,
        path_prefix,
        owner_team: wsTeam.trim() || 'unknown',
        dependencies: wsDepsInput
          .split(',')
          .map((s) => s.trim())
          .filter(Boolean),
        build_targets: wsTargetsInput
          .split(',')
          .map((s) => s.trim())
          .filter(Boolean),
        test_command: wsTestCmdInput.trim() || null,
      },
    ];
    workspaceDefs = updated;
    saveWorkspaceDefinitions(scopeKey, updated);
    wsName = '';
    wsPathPrefix = '';
    wsTeam = '';
    wsDepsInput = '';
    wsTargetsInput = '';
    wsTestCmdInput = '';
  }

  // Interactive timestamped confirmation & verified resolution lifecycle event (OT-18.18)
  let lifecycleFp = $state('');
  const effectiveLifecycleFp = $derived(lifecycleFp || detail.findings[0]?.fingerprint || '');
  let lifecycleConfirmedAt = $state('');
  let lifecycleVerifiedAt = $state('');
  let lifecycleVerified = $state(true);

  function saveLifecycleRecord() {
    if (!effectiveLifecycleFp) return;
    const nowIso = new Date().toISOString();
    const confirmed = lifecycleConfirmedAt.trim() || detail.scan.created_at;
    const resolved = lifecycleVerified ? (lifecycleVerifiedAt.trim() || nowIso) : null;
    lifecycleEvents = recordLifecycleEvent(detail.scan.id, {
      finding_fingerprint: effectiveLifecycleFp,
      first_detected_at: detail.scan.created_at,
      confirmed_at: confirmed,
      verified_resolved_at: resolved,
      resolution_verified: lifecycleVerified && Boolean(resolved),
    });
    lifecycleConfirmedAt = '';
    lifecycleVerifiedAt = '';
  }
</script>

<Modal title="Report quality & governance" width={780} {onclose}>
  <div class="rq-root">
    <ReportQualityOverview {snapshot} />

    <!-- OT-18.08, OT-18.09, OT-18.10, OT-18.11, OT-18.12, OT-18.13 -->
    <section class="rq-card" aria-label="Dependencies, workspaces, upgrades and licenses">
      <h3>Dependency maintenance, workspaces &amp; upgrade preview</h3>
      <div class="rq-grid">
        <div class="rq-stat"><span>Direct</span><span class="rq-num">{snapshot.responsibilities.direct.length}</span></div>
        <div class="rq-stat"><span>Transitive</span><span class="rq-num">{snapshot.responsibilities.transitive.length}</span></div>
        <div class="rq-stat"><span>Unknown</span><span class="rq-num">{snapshot.responsibilities.unknown.length}</span></div>
        <div class="rq-stat"><span>Compatible upgrade sets</span><span class="rq-num">{snapshot.upgradeSets.length}</span></div>
      </div>

      {#if snapshot.responsibilities.direct.length + snapshot.responsibilities.transitive.length + snapshot.responsibilities.unknown.length > 0}
        <ul class="rq-list" data-testid="rq-responsibilities">
          {#each [...snapshot.responsibilities.direct, ...snapshot.responsibilities.transitive, ...snapshot.responsibilities.unknown] as entry (entry.trace.finding_fingerprint)}
            <li>
              <span class="rq-strong">{entry.trace.package_name}@{entry.trace.installed_version ?? '?'}</span>
              [{entry.responsibility}{#if entry.direct_parent} via {entry.direct_parent}{/if}]
              ({entry.trace.disposition}) · {entry.maintenance_action}
            </li>
          {/each}
        </ul>
      {/if}

      {#if snapshot.workspaceOwnership.length > 0}
        <div class="rq-divider"></div>
        <strong>Workspace package ownership</strong>
        <ul class="rq-list" data-testid="rq-workspace-ownership">
          {#each snapshot.workspaceOwnership as ws (ws.workspace_id)}
            <li>
              <span class="rq-strong">{ws.workspace_name}</span> ({ws.owner_team}) ·
              packages: {ws.affected_packages.join(', ')} ·
              occurrences: {ws.traces.map((t) => `${t.finding_fingerprint} [${t.disposition}]`).join(', ')}
            </li>
          {/each}
        </ul>
      {/if}

      <div class="rq-divider"></div>
      <strong>Workspace definitions &amp; scoped waivers</strong>
      <div class="rq-form-grid">
        <label>
          Workspace name
          <input type="text" dir="ltr" placeholder="shared" bind:value={wsName} />
        </label>
        <label>
          Path prefix
          <input type="text" dir="ltr" placeholder="packages/shared" bind:value={wsPathPrefix} />
        </label>
        <label>
          Owner team
          <input type="text" dir="ltr" placeholder="platform-team" bind:value={wsTeam} />
        </label>
        <label>
          Dependencies (comma-separated)
          <input type="text" dir="ltr" placeholder="api, lodash" bind:value={wsDepsInput} />
        </label>
        <label>
          Build targets (comma-separated)
          <input type="text" dir="ltr" placeholder="web:bundle" bind:value={wsTargetsInput} />
        </label>
        <label>
          Test command
          <input type="text" dir="ltr" placeholder="npm test --workspace packages/shared" bind:value={wsTestCmdInput} />
        </label>
        <div class="rq-actions">
          <button type="button" class="btn small" onclick={addWorkspaceDef}>Save workspace</button>
        </div>
      </div>

      <div class="rq-form-grid">
        <label>
          Waiver package
          <input type="text" dir="ltr" placeholder="lodash" bind:value={waiverPkg} />
        </label>
        <label>
          Rule / CVE (optional)
          <input type="text" dir="ltr" placeholder="CVE-2026-1001" bind:value={waiverRule} />
        </label>
        <label>
          Scope path prefix (optional)
          <input type="text" dir="ltr" placeholder="packages/api" bind:value={waiverPathPrefix} />
        </label>
        <label>
          Pinned version (optional)
          <input type="text" dir="ltr" placeholder="4.17.19" bind:value={waiverPinnedVersion} />
        </label>
        <label>
          Justification
          <input type="text" dir="auto" placeholder="Compensating control" bind:value={waiverJustification} />
        </label>
        <div class="rq-actions">
          <button type="button" class="btn small" onclick={addScopedWaiver}>Save scoped waiver</button>
        </div>
      </div>

      {#if snapshot.upgradeSets.length > 0}
        <div class="rq-divider"></div>
        <strong>Compatible upgrade sets</strong>
        <ul class="rq-list">
          {#each snapshot.upgradeSets as set (set.set_id)}
            <li>{set.summary}</li>
          {/each}
        </ul>
      {/if}

      {#if affectedPackages.length > 0}
        <div class="rq-divider"></div>
        <strong>Shared constraint &amp; downstream test scope preview</strong>
        <div class="rq-form-grid">
          <label>
            Package
            <select bind:value={selectedPkg}>
              {#each affectedPackages as pkg (pkg)}
                <option value={pkg}>{pkg}</option>
              {/each}
            </select>
          </label>
          <label>
            Proposed version
            <input type="text" dir="ltr" placeholder={effectiveTargetVersion} bind:value={proposedVersion} />
          </label>
        </div>
        {#if constraintPreview && testScopePreview}
          <p class="rq-dim" data-testid="rq-constraint-preview">
            {constraintPreview.summary}
            {#if constraintPreview.affected_build_targets.length > 0}
              · Builds: {constraintPreview.affected_build_targets.join(', ')}
            {/if}
          </p>
          <p class="rq-dim" data-testid="rq-test-scope-preview">
            Blast radius: <strong>{testScopePreview.blast_radius}</strong> ({testScopePreview.semver_risk}) ·
            Direct workspaces: {testScopePreview.directly_affected_workspaces.join(', ') || 'none'} ·
            Transitive workspaces: {testScopePreview.transitively_affected_workspaces.join(', ') || 'none'}
            {#if testScopePreview.recommended_test_commands.length > 0}
              · Commands: <code dir="ltr">{testScopePreview.recommended_test_commands.join(' && ')}</code>
            {/if}
          </p>
        {/if}

        <div class="rq-divider"></div>
        <strong>Inherited license decisions</strong>
        <div class="rq-form-grid">
          <label>
            Parent package
            <input type="text" dir="ltr" placeholder="express" bind:value={licensePkg} />
          </label>
          <label>
            SPDX ID
            <input type="text" dir="ltr" placeholder="MIT" bind:value={licenseSpdx} />
          </label>
          <label>
            Decision
            <input type="text" dir="ltr" placeholder="allowed" bind:value={licenseDecision} />
          </label>
          <label>
            Rationale
            <input type="text" dir="auto" placeholder="Approved by legal" bind:value={licenseRationale} />
          </label>
          <div class="rq-actions">
            <button type="button" class="btn small" onclick={addLicenseDecision}>Save license decision</button>
          </div>
        </div>
        {#if snapshot.inheritedLicenses.length > 0}
          <ul class="rq-list" data-testid="rq-inherited-licenses">
            {#each snapshot.inheritedLicenses as lic (lic.trace.finding_fingerprint)}
              <li>
                <span class="rq-strong">{lic.package_name}</span> ({lic.trace.disposition}):
                {lic.effective_decision} ({lic.spdx_id}) inherited from <code dir="ltr">{lic.inherited_from}</code>
                ({lic.locally_overridden ? 'overridden locally' : 'inherited'})
              </li>
            {/each}
          </ul>
        {/if}
      {/if}
    </section>

    <!-- OT-18.14, OT-18.17, OT-18.18, OT-18.21: Inventory, Ownership, Timelines, Repo Moves -->
    <section class="rq-card" aria-label="Inventory, ownership routing, timelines and repository moves">
      <h3>Inventory, ownership &amp; resolution timelines</h3>
      <div class="rq-grid">
        <div class="rq-stat"><span>Manifest coverage</span><span class="rq-num">{snapshot.manifestInventory.coverage_percent}%</span></div>
        <div class="rq-stat"><span>Manifest issues</span><span class="rq-num">{snapshot.manifestInventory.issues.length}</span></div>
        <div class="rq-stat"><span>Verified resolved</span><span class="rq-num">{snapshot.resolutionTimelines.verified_resolved_count}</span></div>
        <div class="rq-stat"><span>Unverified closures</span><span class="rq-num">{snapshot.resolutionTimelines.unverified_closure_count}</span></div>
      </div>

      {#if snapshot.manifestInventory.issues.length > 0}
        <ul class="rq-list" data-testid="rq-manifest-issues">
          {#each snapshot.manifestInventory.issues as issue (issue.manifest_path + issue.kind)}
            <li><code dir="ltr">{issue.manifest_path}</code> ({issue.kind}): {issue.detail}</li>
          {/each}
        </ul>
      {/if}

      {#if snapshot.resolutionTimelines.entries.length > 0}
        <div class="rq-divider"></div>
        <strong>Resolution timelines</strong>
        <ul class="rq-list" data-testid="rq-resolution-timelines">
          {#each snapshot.resolutionTimelines.entries as tl (tl.trace.finding_fingerprint)}
            <li>
              <span class="rq-strong">{tl.trace.rule}</span> ({tl.trace.disposition}{#if tl.trace.duplicate_of} · dup of {tl.trace.duplicate_of}{/if}):
              {tl.resolution_verified
                ? `Verified in ${formatDuration(tl.confirmed_to_verified_secs)}`
                : `Unverified / open (${formatDuration(tl.elapsed_open_since_confirmed_secs)})`}
            </li>
          {/each}
        </ul>
      {/if}
      {#if detail.findings.length > 0}
        <div class="rq-form-grid">
          <label>
            Finding lifecycle
            <select bind:value={lifecycleFp}>
              {#each detail.findings.slice(0, 50) as f (f.fingerprint)}
                <option value={f.fingerprint}>{f.rule} · {f.path}</option>
              {/each}
            </select>
          </label>
          <label>
            Confirmed at (ISO)
            <input type="text" dir="ltr" placeholder={detail.scan.created_at} bind:value={lifecycleConfirmedAt} />
          </label>
          <label>
            Verified resolved at (ISO)
            <input type="text" dir="ltr" placeholder="2026-12-13T18:00:00Z" bind:value={lifecycleVerifiedAt} />
          </label>
          <label class="rq-check">
            <input type="checkbox" bind:checked={lifecycleVerified} />
            Resolution verified on clean re-scan
          </label>
          <div class="rq-actions">
            <button type="button" class="btn small" onclick={saveLifecycleRecord}>Save lifecycle</button>
          </div>
        </div>
      {/if}

      <div class="rq-divider"></div>
      <strong>Ownership routing &amp; repository maintainer fallback</strong>
      <div class="rq-form-grid">
        <label>
          Repository maintainer
          <input type="text" dir="ltr" bind:value={repositoryMaintainer} />
        </label>
        <label>
          Path prefix rule
          <input type="text" dir="ltr" placeholder="packages/api" bind:value={rulePrefix} />
        </label>
        <label>
          Owner
          <input type="text" dir="ltr" placeholder="api-team@acme.test" bind:value={ruleOwner} />
        </label>
        <div class="rq-actions">
          <button type="button" class="btn small" onclick={saveMaintainerAndRule}>Save ownership</button>
        </div>
      </div>
      {#if snapshot.ownershipRouting.length > 0}
        <ul class="rq-list" data-testid="rq-ownership-routing">
          {#each snapshot.ownershipRouting.slice(0, 8) as r (r.trace.finding_fingerprint)}
            <li>
              <code dir="ltr">{r.trace.evidence_path}</code> ({r.trace.disposition}) →
              <span class="rq-strong">{r.assigned_owner}</span>
              {#if r.routed_to_maintainer}(fallback){/if} · {r.routing_reason}
            </li>
          {/each}
        </ul>
      {/if}

      <div class="rq-divider"></div>
      <strong>Repository move mappings (evidence link navigation)</strong>
      <div class="rq-form-grid">
        <label>
          Original root
          <input type="text" dir="ltr" placeholder={detail.scan.scanned_roots?.[0] ?? '/old/repo'} bind:value={oldRootInput} />
        </label>
        <label>
          Relocated root
          <input type="text" dir="ltr" placeholder="/new/repo" bind:value={newRootInput} />
        </label>
        <label>
          New repo URL (optional)
          <input type="text" dir="ltr" placeholder="https://github.com/org/repo" bind:value={newUriInput} />
        </label>
        <div class="rq-actions">
          <button type="button" class="btn small" onclick={addRepoMove}>Save relocation</button>
        </div>
      </div>
      {#if repoMoves.length > 0}
        <ul class="rq-list">
          {#each repoMoves as move (move.old_root)}
            <li><code dir="ltr">{move.old_root}</code> → <code dir="ltr">{move.new_root}</code></li>
          {/each}
        </ul>
      {/if}
    </section>

    <ReportQualityPolicyAndExport
      {detail}
      {snapshot}
      {daemonReviewCounts}
      bind:ciMaxOpenInput
      bind:ciMaxInProgressInput
    />

    <ReportQualityConfidenceGuidance
      {detail}
      {scopeKey}
      {snapshot}
      bind:confidenceInputs
      bind:guidanceLibrary
    />
  </div>
</Modal>

<style>
  .rq-root { display: grid; gap: var(--sp-4); font-size: var(--fs-s); }
  .rq-card { display: grid; gap: var(--sp-3); padding: var(--sp-4); border: 1px solid var(--separator); border-radius: var(--radius-m); background: var(--surface); }
  h3 { margin: 0; font-size: var(--fs-m); font-weight: 600; }
  .rq-dim { margin: 0; color: var(--text-dim); line-height: 1.5; }
  .rq-strong { font-weight: 600; }
  .rq-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(130px, 1fr)); gap: var(--sp-3); }
  .rq-stat { display: grid; gap: var(--sp-1); padding: var(--sp-3); border-radius: var(--radius-s); background: var(--surface-2); }
  .rq-num { font-size: var(--fs-l); font-weight: 600; font-variant-numeric: tabular-nums; }
  .rq-list { margin: 0; padding-inline-start: var(--sp-6); display: grid; gap: var(--sp-2); color: var(--text-dim); }
  .rq-form-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(170px, 1fr)); gap: var(--sp-3); align-items: end; }
  label { display: grid; gap: var(--sp-1); color: var(--text-dim); min-inline-size: 0; }
  label.rq-check { display: flex; align-items: center; gap: var(--sp-2); }
  label.rq-check input { inline-size: auto; }
  input, select { inline-size: 100%; min-inline-size: 0; color: var(--text); background: var(--surface-2); border: 1px solid var(--control-border); border-radius: var(--radius-s); padding: var(--sp-2) var(--sp-3); font-size: var(--fs-s); }
  .rq-actions { display: flex; align-items: end; }
  .rq-divider { block-size: 1px; background: var(--separator); margin-block: var(--sp-2); }
</style>
