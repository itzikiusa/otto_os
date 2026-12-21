import { api } from '../../lib/api/client';
import { SCRATCH_WORKSPACE_ID } from '../../lib/stores/workspace.svelte';
import type {
  AccountQuotaSnapshot,
  WorkspaceAccountPinPolicy,
} from '../../lib/providerSwitchAccounts';
import {
  hydrateQuotaSnapshotFromServer,
  type ServerQuotaRow,
} from '../../lib/providerSwitchSettingsHelpers';
import { accountIsolationKey } from '../../lib/providerSwitchHandoff';
import {
  attributeNativeLoginFailure,
  type AdapterExecutableReport,
  type NativeLoginFailureRecord,
} from '../../lib/providerSwitchProfiles';

/** Per-page reads. The calling effects invalidate pending results on scope changes. */
export class AccountDiagnostics {
  // OT-04.06: Quota snapshots retained per isolated account across transient probe errors.
  quotaSnapshots = $state.raw<Record<string, AccountQuotaSnapshot>>({});
  // OT-04.07: Workspace approved-account pin policy persisted via daemon.
  workspacePinPolicy = $state<WorkspaceAccountPinPolicy>({
    workspaceId: SCRATCH_WORKSPACE_ID,
    approvedAccountIds: [],
    allowDefaultCli: true,
    enforceStrict: false,
  });
  // OT-04.18: Profile-isolated native login failure diagnostics keyed by isolation key.
  loginFailures = $state.raw<Record<string, NativeLoginFailureRecord>>({});
  // OT-04.19: Concrete CLI executables selected by adapters.
  adapterExecutables = $state.raw<AdapterExecutableReport[]>([]);
  // OT-04.20: Non-secret workspace default vs native profile overrides.
  workspaceDefaults = $state.raw<Record<string, string>>({});
  profileSettings = $state.raw<Record<string, string>>({});
  profileSourceFile = $state('');
  async loadGovernance(wsId: string, active: () => boolean): Promise<void> {
    try {
      const pin = await api.get<{
        workspace_id: string;
        approved_account_ids: string[];
        allow_default_cli: boolean;
        enforce_strict: boolean;
      }>(`/workspaces/${encodeURIComponent(wsId)}/runtime-sessions/account-pins`);
      if (active() && pin) {
        this.workspacePinPolicy = {
          workspaceId: pin.workspace_id,
          approvedAccountIds: pin.approved_account_ids ?? [],
          allowDefaultCli: pin.allow_default_cli ?? true,
          enforceStrict: pin.enforce_strict ?? false,
        };
      }
    } catch {
      if (active()) {
        this.workspacePinPolicy = { ...this.workspacePinPolicy, workspaceId: wsId };
      }
    }
    try {
      const execs = await api.get<Array<{
        provider: string;
        adapter_id: string;
        account_id?: string;
        requested_program: string;
        resolved_path?: string;
        resolution_source: 'explicit_absolute_path' | 'path_lookup' | 'missing';
        available: boolean;
        error?: string;
      }>>('/runtime-sessions/adapters/executables');
      if (active() && Array.isArray(execs)) {
        this.adapterExecutables = execs.map((e) => ({
          provider: e.provider,
          adapterId: e.adapter_id,
          accountId: e.account_id,
          requestedProgram: e.requested_program,
          resolvedPath: e.resolved_path,
          resolutionSource: e.resolution_source,
          available: e.available,
          error: e.error,
        }));
      }
    } catch {
      // Keep previous diagnostics intact on transient errors.
    }
    try {
      const quotas = await api.get<ServerQuotaRow[]>('/runtime-sessions/accounts/quotas');
      if (active() && Array.isArray(quotas)) {
        const next = { ...this.quotaSnapshots };
        for (const q of quotas) {
          const key = accountIsolationKey(q.provider, q.account_id ?? undefined);
          next[key] = hydrateQuotaSnapshotFromServer(next[key], q);
        }
        this.quotaSnapshots = next;
      }
    } catch {
      // OT-04.06: preserve last successful quota readings on transient fetch failure.
    }
  }

  async loadAccountDiff(wsId: string, prov: string, acctId: string, active: () => boolean): Promise<void> {
    if (!acctId) {
      this.workspaceDefaults = {};
      this.profileSettings = {};
      this.profileSourceFile = '';
      return;
    }
    try {
      const diff = await api.get<{
        entries: Array<{ key: string; workspace_default?: string; native_profile_value?: string; source_file: string }>;
      }>(`/workspaces/${encodeURIComponent(wsId)}/runtime-sessions/accounts/${encodeURIComponent(acctId)}/settings-diff?provider=${encodeURIComponent(prov)}`);
      if (!active()) return;
      const wsMap: Record<string, string> = {};
      const profMap: Record<string, string> = {};
      let src = '';
      for (const e of diff.entries ?? []) {
        if (e.workspace_default !== undefined) wsMap[e.key] = e.workspace_default;
        if (e.native_profile_value !== undefined) profMap[e.key] = e.native_profile_value;
        if (!src && e.source_file) src = e.source_file;
      }
      this.workspaceDefaults = wsMap;
      this.profileSettings = profMap;
      this.profileSourceFile = src || `${prov}/${acctId}/settings.json`;
    } catch {
      // Keep non-secret diff empty when no overrides exist.
    }
    try {
      const fail = await api.get<{
        failure_id: string;
        provider: string;
        account_id: string;
        account_label: string;
        profile_home_dir: string;
        cli_executable: string;
        exit_code?: number;
        sanitized_error: string;
        occurred_at_ms: number;
      } | null>(`/runtime-sessions/accounts/${encodeURIComponent(acctId)}/login-failure?provider=${encodeURIComponent(prov)}`);
      if (active() && fail) {
        const key = accountIsolationKey(prov, acctId);
        this.loginFailures = {
          ...this.loginFailures,
          [key]: attributeNativeLoginFailure({
            failureId: fail.failure_id,
            provider: fail.provider,
            accountId: fail.account_id,
            accountLabel: fail.account_label,
            profileHomeDir: fail.profile_home_dir,
            cliExecutable: fail.cli_executable,
            exitCode: fail.exit_code,
            rawStderr: fail.sanitized_error,
            occurredAtMs: fail.occurred_at_ms,
          }),
        };
      }
    } catch {
      // No failure recorded for this account.
    }
  }
}
