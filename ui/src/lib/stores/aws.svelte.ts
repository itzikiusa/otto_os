import { connectionLabels } from '../connectionLabels';
// AWS console store: CLI install status, accounts (+ per-account permission
// probes), the active "Sign in" PTY sheet, and per-account/service list caches
// so switching services in the rail is instant. Like the scheduled-tasks store
// it does NOT import events.svelte.ts — the dispatcher calls `aws.applyEvent`.
//
// Svelte 5 gotchas honoured here (see sftp.svelte.ts): readers like `account()`
// / `perms()` never mutate `$state` (templates read them inside `$derived`);
// creation/mutation lives in loaders called from effects/handlers.

import type { IconName } from '../components/Icon.svelte';
import { resourceAccess, type ResourceAccessChange } from './resource-access.svelte';
import { awsApi } from '../api/aws';
import { ApiError } from '../api/client';
import { providerErrorText } from '../loadError';
import type {
  AthenaTable,
  AthenaWorkgroup,
  AwsAccount,
  AwsPermissions,
  AwsRegion,
  AwsRegionError,
  AwsService,
  AwsStatus,
  EksClusterSummary,
  Ec2Instance,
  Id,
  OttoEvent,
  RdsInstance,
  S3Bucket,
  SqsQueue,
  SqsQueueAttributesResp,
  UpsertAwsAccountReq,
} from '../api/types';
import { announceModule } from '../lazyModule';
import { latestByKey, latestOnly } from '../latest';

/** Athena catalog for one account (databases → tables → columns). */
export interface AthenaCatalog {
  workgroups: AthenaWorkgroup[];
  databases: string[];
  /** database → tables (loaded on expand). */
  tables: Record<string, AthenaTable[]>;
}

export const AWS_SERVICES: { id: AwsService; label: string; icon: IconName }[] = [
  { id: 's3', label: 'S3', icon: 'archive' },
  { id: 'sqs', label: 'SQS', icon: 'send' },
  { id: 'ec2', label: 'EC2', icon: 'box' },
  { id: 'athena', label: 'Athena', icon: 'db' },
  { id: 'eks', label: 'EKS', icon: 'helm' },
  { id: 'rds', label: 'RDS', icon: 'db' },
];

const INSTALL_POLL_MS = 1500;
/** SQS attribute replies merged per store write ({@link AwsStore.fanOutSqsAttrs}). */
const SQS_ATTR_FLUSH = 8;

/** Changes that repoint the same saved account ID to a different target. */
export function accountTarget(a: AwsAccount): string {
  return JSON.stringify([a.id, a.auth_mode, a.profile, a.access_key_id, a.role_arn, a.endpoint_url, a.region]);
}

class AwsStore {
  private readonly targets = new Map<Id, AbortController>();
  inventorySignal(id: Id): AbortSignal {
    let ctl = this.targets.get(id);
    if (!ctl) {
      ctl = new AbortController();
      this.targets.set(id, ctl);
    }
    return ctl.signal;
  }

  private reconcileAccounts(accounts: AwsAccount[]): void {
    const next = new Map(accounts.map(a => [a.id, accountTarget(a)]));
    for (const a of this.accounts) {
      if (accountTarget(a) !== next.get(a.id)) this.forgetAccount(a.id);
    }
    this.accounts = accounts;
  }

  accessRevision = $state(0);
  onAccessChange(change: ResourceAccessChange): void {
    if (
      change.type === 'decision' &&
      (change.kind !== 'aws_account' ||
        !change.before ||
        !Object.keys(change.before.operations).some(
          (op) => change.before?.operations[op]?.allowed && !change.after?.operations[op]?.allowed,
        ))
    )
      return;
    this.accessRevision++;
    if (change.type === 'decision') {
      this.forgetAccount(change.id);
      // Queue attributes are keyed by URL, so their account cannot be proven.
      this.sqsAttrs = {};
    } else {
      this.accounts = [];
      this.permissions = {};
      this.s3Buckets = {};
      this.sqsQueues = {};
      this.sqsAttrs = {};
      this.ec2 = {};
      this.eks = {};
      this.rds = {};
      this.athena = {};
      this.login = null;
    }
    this.accountsLoaded = false;
    this.accountsLoading = false;
    this.permLoading = {};
  }

  status: AwsStatus | null = $state.raw(null);
  /** Set when `/aws/status` itself fails (404 = daemon predates the module). */
  statusError = $state('');
  statusLoaded = $state(false);
  installBusy = $state(false);

  accounts: AwsAccount[] = $state.raw([]);
  readonly accountLabels = $derived(connectionLabels(this.accounts, a => a.region || a.environment));
  accountsLoading = $state(false);
  accountsLoaded = $state(false);
  accountsError = $state('');

  regions: AwsRegion[] = $state.raw([]);

  /** account id → last permission probe (seeded from the account row). */
  permissions: Record<Id, AwsPermissions> = $state.raw({});
  permLoading: Record<Id, boolean> = $state.raw({});

  /** The open "Sign in" sheet — the `aws sso login` PTY session for an account. */
  login: { accountId: Id; sessionId: Id } | null = $state(null);

  // --- per-service caches (keyed by account id, or `${account}:${region}`) ---
  // Rows and continuation must survive service switches and access resets together.
  s3Buckets: Record<Id, { buckets: S3Bucket[]; next_token?: string | null }> = $state.raw({});
  sqsQueues: Record<Id, SqsQueue[]> = $state.raw({});
  /** queue url → attributes (approx counts). */
  sqsAttrs: Record<string, SqsQueueAttributesResp> = $state.raw({});
  ec2: Record<string, Ec2Instance[]> = $state.raw({});
  eks: Record<string, EksClusterSummary[]> = $state.raw({});
  rds: Record<string, RdsInstance[]> = $state.raw({});
  /** `${account}:all` fan-outs → the regions that failed (shown inline). */
  regionErrors: Record<string, AwsRegionError[]> = $state.raw({});
  /** Keyed `${account}:${region}` (A-1: workgroups/catalogs are per region). */
  athena: Record<string, AthenaCatalog> = $state.raw({});

  private installTimer: ReturnType<typeof setTimeout> | null = null;

  // ── readers (pure) ───────────────────────────────────────────────────────

  account(id: Id | null | undefined): AwsAccount | null {
    if (!id) return null;
    return this.accounts.find((a) => a.id === id) ?? null;
  }

  perms(id: Id): AwsPermissions | null {
    return this.permissions[id] ?? this.account(id)?.permissions ?? null;
  }

  /** Whether an account's own IAM permits a service (`unknown` → optimistic). */
  serviceAllowed(id: Id, svc: AwsService): boolean {
    const p = this.perms(id);
    if (!p) return true;
    return p.services[svc] !== 'denied';
  }

  get installed(): boolean {
    return this.status?.installed === true;
  }

  get installing(): boolean {
    return this.status?.install.state === 'running';
  }

  // ── status / install ─────────────────────────────────────────────────────

  private readonly statusReads = latestOnly();
  async loadStatus(): Promise<void> {
    const request = this.statusReads.begin();
    try {
      const status = await awsApi.status(request.signal);
      if (!request.current) return;
      this.status = status;
      this.statusError = '';
    } catch (e) {
      if (!request.current) return;
      this.statusError =
        e instanceof ApiError && e.status === 404
          ? 'The running daemon has no AWS console routes (update Otto).'
          : providerErrorText(e);
    } finally {
      if (request.current) this.statusLoaded = true;
    }
    this.scheduleInstallPoll();
  }

  /** Kick off the CLI install and poll `/status` every 1.5 s until it settles. */
  async startInstall(): Promise<void> {
    this.installBusy = true;
    try {
      const job = await awsApi.install();
      if (this.status) this.status = { ...this.status, install: job };
    } finally {
      this.installBusy = false;
    }
    await this.loadStatus();
  }

  private scheduleInstallPoll(): void {
    if (this.installTimer) {
      clearTimeout(this.installTimer);
      this.installTimer = null;
    }
    if (!this.installing) return;
    this.installTimer = setTimeout(() => {
      this.installTimer = null;
      void this.loadStatus();
    }, INSTALL_POLL_MS);
  }

  // ── accounts ─────────────────────────────────────────────────────────────

  private readonly accountReads = latestOnly();
  async loadAccounts(): Promise<void> {
    const revision = this.accessRevision;
    const request = this.accountReads.begin();
    const current = () => request.current && revision === this.accessRevision;
    this.accountsLoading = true;
    try {
      const accounts = await awsApi.listAccounts(request.signal);
      if (!current()) return;
      this.reconcileAccounts(accounts);
      this.accountsError = '';
      // The rows carry the daemon's last probe (it caches 10 min): take it
      // unless this window has a newer one. A sign-in that expired, or was
      // renewed in another window, shows without a re-check here.
      const next = { ...this.permissions };
      for (const a of this.accounts) {
        const seen = next[a.id]?.checked_at;
        if (a.permissions && !(seen && Date.parse(seen) >= Date.parse(a.permissions.checked_at))) next[a.id] = a.permissions;
      }
      this.permissions = next;
    } catch (e) {
      if (current()) this.accountsError = providerErrorText(e);
    } finally {
      if (current()) {
        this.accountsLoading = false;
        this.accountsLoaded = true;
      }
    }
  }

  async loadRegions(): Promise<void> {
    if (this.regions.length) return;
    try {
      this.regions = (await awsApi.regions()).regions;
    } catch {
      this.regions = [];
    }
  }

  private readonly permissionReads = latestByKey();
  /** Accounts whose last check failed (the page's poll backs off). */
  readonly permFailed = new Set<Id>();

  async loadPermissions(id: Id, refresh = false): Promise<AwsPermissions | null> {
    const revision = this.accessRevision;
    if (!refresh && this.permLoading[id]) return this.permissions[id] ?? null;
    const request = this.permissionReads.begin(id);
    const current = () => request.current && revision === this.accessRevision;
    this.permLoading = { ...this.permLoading, [id]: true };
    try {
      const p = await awsApi.permissions(id, refresh, request.signal);
      if (!current()) return null;
      this.permissions = { ...this.permissions, [id]: p };
      this.permFailed.delete(id);
      return p;
    } catch {
      if (current()) this.permFailed.add(id);
      return this.permissions[id] ?? null;
    } finally {
      if (current()) this.permLoading = { ...this.permLoading, [id]: false };
    }
  }

  async createAccount(body: UpsertAwsAccountReq): Promise<AwsAccount> {
    const a = await awsApi.createAccount(body);
    await this.loadAccounts();
    return a;
  }

  async updateAccount(id: Id, body: Partial<UpsertAwsAccountReq>): Promise<AwsAccount> {
    const revision = this.accessRevision;
    const a = await awsApi.updateAccount(id, body);
    if (revision === this.accessRevision) this.reconcileAccounts(this.accounts.map(row => row.id === id ? a : row));
    await this.loadAccounts();
    return a;
  }

  async deleteAccount(id: Id): Promise<void> {
    await awsApi.deleteAccount(id);
    this.forgetAccount(id);
    await this.loadAccounts();
  }

  private forgetAccount(id: Id): void {
    this.accounts = this.accounts.filter((a) => a.id !== id);
    const drop = <T>(rec: Record<string, T>): Record<string, T> =>
      Object.fromEntries(Object.entries(rec).filter(([k]) => k !== id && !k.startsWith(`${id}:`)));
    this.targets.get(id)?.abort();
    this.targets.delete(id);
    this.permissionReads.cancel(id);
    // Queue attributes are URL keyed. Discard entries for the retiring inventory.
    const attrs = { ...this.sqsAttrs };
    for (const [key, queues] of Object.entries(this.sqsQueues)) {
      if (key.startsWith(`${id}:`)) for (const q of queues) delete attrs[q.url];
    }
    this.sqsAttrs = attrs;
    this.permLoading = drop(this.permLoading);
    this.permissions = drop(this.permissions);
    this.s3Buckets = drop(this.s3Buckets);
    this.sqsQueues = drop(this.sqsQueues);
    this.ec2 = drop(this.ec2);
    this.eks = drop(this.eks);
    this.rds = drop(this.rds);
    this.regionErrors = drop(this.regionErrors);
    this.athena = drop(this.athena);
    if (this.login?.accountId === id) this.login = null;
  }

  // ── sign in (aws sso login PTY) ──────────────────────────────────────────

  async beginLogin(accountId: Id, workspaceId: Id): Promise<void> {
    const revision=this.accessRevision;
    const s = await awsApi.login(accountId, workspaceId);
    if(revision!==this.accessRevision)return ;
    this.login = { accountId, sessionId: s.id };
  }

  endLogin(): void {
    this.login = null;
  }

  // ── service caches ───────────────────────────────────────────────────────

  async loadS3Buckets(id: Id): Promise<S3Bucket[]> {
    const revision = this.accessRevision;
    const signal = this.inventorySignal(id);
    const r = await awsApi.s3Buckets(id, signal);
    if (revision !== this.accessRevision || signal.aborted) return [];
    // A command's first page must not replace pages already loaded in the browser.
    if (!this.s3Buckets[id]) this.s3Buckets = { ...this.s3Buckets, [id]: r };
    return r.buckets;
  }

  // Only full inventories belong in the shared list used by Send. Prefix
  // searches are command-local and cannot supersede a full refresh.
  private readonly queueReads = latestByKey();
  async loadSqsQueues(id: Id, prefix = '', region = ''): Promise<SqsQueue[]> {
    const revision = this.accessRevision;
    const signal = this.inventorySignal(id);
    const key = `${id}:${region}`;
    const request = prefix ? null : this.queueReads.begin(key);
    const r = await awsApi.sqsQueues(id, prefix, region || undefined, signal);
    if (revision !== this.accessRevision || signal.aborted) return [];
    if (request?.current) this.sqsQueues = { ...this.sqsQueues, [key]: r.queues };
    return r.queues;
  }

  async loadSqsAttrs(id: Id, url: string, region = ''): Promise<SqsQueueAttributesResp | null> {
    const revision = this.accessRevision;
    const signal = this.inventorySignal(id);
    try {
      const a = await awsApi.sqsAttributes(id, url, region || undefined, signal);
      if (revision !== this.accessRevision || signal.aborted) return null;
      this.sqsAttrs = { ...this.sqsAttrs, [url]: a };
      return a;
    } catch {
      return null;
    }
  }

  /** Fetch one queue's attributes WITHOUT writing the store: the queue-list
   *  fan-out collects these and commits them with {@link commitSqsAttrs}, so up
   *  to 40 replies cost a handful of map copies / list re-renders, not 40. */
  async fetchSqsAttrs(id: Id, url: string, region = ''): Promise<SqsQueueAttributesResp | null> {
    try {
      return await awsApi.sqsAttributes(id, url, region || undefined, this.inventorySignal(id));
    } catch {
      return null;
    }
  }

  /** Merge a batch of {@link fetchSqsAttrs} replies in one write. `revision` is
   *  {@link accessRevision} captured before the fetches; a batch from before an
   *  access change is dropped. */
  commitSqsAttrs(batch: Record<string, SqsQueueAttributesResp>, revision: number): void {
    if (revision !== this.accessRevision || Object.keys(batch).length === 0) return;
    this.sqsAttrs = { ...this.sqsAttrs, ...batch };
  }

  /** Fetch the attributes of `urls`, at most 2 in flight (each is an `aws`
   *  process), and commit them {@link SQS_ATTR_FLUSH} at a time — the list
   *  fills in progressively at a handful of map copies per fan-out, not one per
   *  queue. Stops fetching and committing once `live()` turns false (the view
   *  started a newer load). Never rejects. */
  async fanOutSqsAttrs(id: Id, urls: readonly string[], region: string, live: () => boolean): Promise<void> {
    const revision = this.accessRevision;
    const signal = this.inventorySignal(id);
    const queue = [...urls];
    let batch: Record<string, SqsQueueAttributesResp> = {};
    const flush = (): void => {
      if (!signal.aborted && live()) this.commitSqsAttrs(batch, revision);
      batch = {};
    };
    const worker = async (): Promise<void> => {
      for (let url = queue.shift(); url !== undefined && !signal.aborted && live(); url = queue.shift()) {
        const a = await this.fetchSqsAttrs(id, url, region);
        if (a) batch[url] = a;
        if (Object.keys(batch).length >= SQS_ATTR_FLUSH) flush();
      }
    };
    await Promise.all([worker(), worker()]);
    flush();
  }

  async loadEc2(id: Id, region: string, state?: string, q?: string): Promise<Ec2Instance[]> {
    const revision = this.accessRevision;
    const signal = this.inventorySignal(id);
    const r = await awsApi.ec2Instances(id, region || undefined, state, q, signal);
    if (revision !== this.accessRevision || signal.aborted) return [];
    // A command response has no association with the EC2 view's cursor.
    // The view publishes its own pages, including the regional warnings.
    return r.instances;
  }

  async loadEks(id: Id, region: string): Promise<EksClusterSummary[]> {
    const revision = this.accessRevision;
    const signal = this.inventorySignal(id);
    const r = await awsApi.eksClusters(id, region || undefined, signal);
    if (revision !== this.accessRevision || signal.aborted) return [];
    this.eks = { ...this.eks, [`${id}:${region}`]: r.clusters };
    this.regionErrors = { ...this.regionErrors, [`${id}:${region}`]: r.region_errors ?? [] };
    return r.clusters;
  }

  async loadRds(id: Id, region: string): Promise<RdsInstance[]> {
    const revision = this.accessRevision;
    const signal = this.inventorySignal(id);
    const r = await awsApi.rdsInstances(id, region || undefined, undefined, signal);
    if (revision !== this.accessRevision || signal.aborted) return [];
    this.rds = { ...this.rds, [`${id}:${region}`]: r.instances };
    this.regionErrors = { ...this.regionErrors, [`${id}:${region}`]: r.region_errors ?? [] };
    return r.instances;
  }

  private readonly catalogReads = latestByKey();
  private readonly tableReads = latestByKey();
  async loadAthenaCatalog(id: Id, region = ''): Promise<AthenaCatalog> {
    const revision = this.accessRevision;
    const signal = this.inventorySignal(id);
    const key = `${id}:${region}`;
    const rg = region || undefined;
    const request = this.catalogReads.begin(key);
    const [wg, dbs] = await Promise.all([
      awsApi.athenaWorkgroups(id, rg, signal),
      awsApi.athenaDatabases(id, 'AwsDataCatalog', rg, signal),
    ]);
    if (revision !== this.accessRevision || signal.aborted) return {workgroups:[],databases:[],tables:{}};
    const cat: AthenaCatalog = {
      workgroups: wg.workgroups,
      databases: dbs.databases,
      tables: this.athena[key]?.tables ?? {},
    };
    if (request.current) this.athena = { ...this.athena, [key]: cat };
    return cat;
  }

  async loadAthenaTables(id: Id, database: string, region = ''): Promise<AthenaTable[]> {
    const revision = this.accessRevision;
    const signal = this.inventorySignal(id);
    const key = `${id}:${region}`;
    const request = this.tableReads.begin(`${key}:${database}`);
    const r = await awsApi.athenaTables(id, database, 'AwsDataCatalog', region || undefined, signal);
    if (revision !== this.accessRevision || signal.aborted) return [];
    if (!request.current) return r.tables;
    const cur = this.athena[key] ?? { workgroups: [], databases: [], tables: {} };
    this.athena = {
      ...this.athena,
      [key]: { ...cur, tables: { ...cur.tables, [database]: r.tables } },
    };
    return r.tables;
  }

  /** Databases, workgroups and the tables of the databases unfolded, read in
   *  the background: a failure keeps what is shown. */
  async refreshAthenaCatalog(id: Id, region: string, open: readonly string[]): Promise<boolean> {
    try {
      const cat = await this.loadAthenaCatalog(id, region);
      for (const db of open.slice(0, 5)) {
        if (cat.databases.includes(db) && cat.tables[db]) await this.loadAthenaTables(id, db, region);
      }
      return true;
    } catch {
      return false;
    }
  }

  // ── live events ──────────────────────────────────────────────────────────

  applyEvent(
    ev: Extract<OttoEvent, { type: 'aws_account_updated' | 'aws_install_updated' }>,
  ): void {
    if (ev.type === 'aws_account_updated') {
      if (ev.deleted) this.forgetAccount(ev.account_id);
      void this.loadAccounts();
    } else if (ev.tool === 'aws') {
      void this.loadStatus();
    }
  }
}

export const aws = new AwsStore();
// Routed by `peek()` in lib/events.svelte.ts (perf H1): let it see this store
// however it was first imported.
announceModule('aws', aws);
resourceAccess.subscribe(change=>aws.onAccessChange(change));
