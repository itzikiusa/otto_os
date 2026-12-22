import { announce } from '../../lib/announce.svelte';
import { api } from '../../lib/api/client';
import type {
  TelemetryConfig,
  TelemetryOverview,
  TelemetryProfile,
  TelemetrySpan,
  TelemetryStatus,
  TelemetrySuggestion,
} from '../../lib/api/types';
import { loadErrorText } from '../../lib/loadError';
import { plural } from '../../lib/plural';
import { pollWhileVisible } from '../../lib/poll';
import { syncPollerWithPageActive, type PageActiveGetter } from '../../lib/pageActive.svelte';
import { telemetrySettingsChanged } from '../../lib/telemetryBoot';
import { safeJsonParseObject } from '../../lib/safeJson.ts';

export interface TelemetryScope {
  hours: number;
}

class OttoTelemetryStore {
  config = $state<TelemetryConfig | null>(null);
  savedConfig = $state('');
  get dirty(): boolean {
    return !!this.config && JSON.stringify(this.config) !== this.savedConfig;
  }

  /** Settings saved in another window while `config` has unsaved edits. */
  newer = $state.raw<TelemetryConfig | null>(null);

  status = $state.raw<TelemetryStatus | null>(null);
  // Snapshots are replaced wholesale. Keep thousands of historical points
  // out of deep proxies and retain the settings used to read each snapshot.
  overview = $state.raw<TelemetryOverview | null>(null);
  operationHours = $state(0);
  slowThresholdMs = $state(0);
  operationModule = $state('');
  slowOnly = $state(false);
  suggestions = $state.raw<TelemetrySuggestion[]>([]);
  loading = $state(true);
  loadedOnce = $state(false);

  togglingEnabled = $state(false);
  savingRetention = $state(false);
  clearing = $state(false);
  dismissingId = $state<string | null>(null);
  analyzing = $state(false);
  capturing = $state(false);

  get busy(): boolean {
    return (
      this.togglingEnabled ||
      this.savingRetention ||
      this.clearing ||
      this.analyzing ||
      this.capturing
    );
  }

  error = $state('');
  loadError = $state('');
  message = $state('');

  trace = $state.raw<TelemetrySpan[] | null>(null);
  traceBusy = $state(false);
  traceError = $state('');
  traceId = $state<string | null>(null);
  profile = $state.raw<TelemetryProfile | null>(null);

  hours = $state(24);
  operationPage = $state(0);

  private loadSeq = 0;
  /** A change made elsewhere arrived under a save here. */
  private owed = false;
  private detailSeq = 0;
  private scopeGetter: (() => TelemetryScope) | null = null;

  configure(opts: { getScope?: () => TelemetryScope }): void {
    this.scopeGetter = opts.getScope ?? null;
  }

  private currentHours(): number {
    return this.scopeGetter ? this.scopeGetter().hours : this.hours;
  }

  private setMessage(msg: string): void {
    this.message = msg;
    if (msg) announce(msg);
  }

  private setError(msg: string): void {
    this.error = msg;
    if (msg) announce(msg, { assertive: true });
  }

  /** Back to the saved settings: the newest ones, also when another window saved them. */
  discardChanges(): void {
    if (this.newer) {
      this.config = this.newer;
      this.savedConfig = JSON.stringify(this.newer);
      this.newer = null;
    } else if (this.savedConfig) {
      const restored = safeJsonParseObject<TelemetryConfig | null>(this.savedConfig, null);
      if (restored) this.config = restored;
    }
    this.message = '';
    this.error = '';
  }

  /** What the daemon has now. An untouched form takes it; unsaved edits stay
   *  and a changed version is offered. Collection has no Save of its own (the
   *  switch saves itself), so it always follows. */
  private adopt(cfg: TelemetryConfig): void {
    const saved = this.dirty ? safeJsonParseObject<TelemetryConfig | null>(this.savedConfig, null) : null;
    if (!this.config || !saved) {
      this.config = cfg;
      this.savedConfig = JSON.stringify(cfg);
      this.newer = null;
      return;
    }
    if (this.config.enabled !== cfg.enabled) this.config = { ...this.config, enabled: cfg.enabled };
    this.savedConfig = JSON.stringify({ ...saved, enabled: cfg.enabled });
    this.newer = JSON.stringify(cfg) === this.savedConfig ? null : cfg;
  }

  /** Another window saved the settings; under a save here it is read after. */
  async follow(): Promise<void> {
    if (this.togglingEnabled || this.savingRetention) this.owed = true;
    else await this.load(false);
  }

  async load(forceInitial = false): Promise<void> {
    const seq = ++this.loadSeq;
    this.owed = false;
    const requestedHours = this.currentHours();
    if (forceInitial || !this.loadedOnce) this.loading = true;
    this.loadError = '';
    try {
      const [cfg, state] = await Promise.all([
        api.get<TelemetryConfig>('/telemetry/config'),
        api.get<TelemetryStatus>('/telemetry/status'),
      ]);
      if (seq !== this.loadSeq) return;
      // Retry requests the loading state, never permission to discard edits.
      this.adopt(cfg);
      this.status = state;
      if (state.collector_ready || !state.enabled) {
        const [data, items] = await Promise.all([
          api.get<TelemetryOverview>(`/telemetry/overview?hours=${requestedHours}`),
          api.get<TelemetrySuggestion[]>('/telemetry/suggestions'),
        ]);
        if (seq !== this.loadSeq) return;
        this.overview = data;
        this.operationHours = Math.min(data.hours, cfg.traces_days * 24);
        this.slowThresholdMs = cfg.slow_threshold_ms;
        this.suggestions = items;
      }
      this.loadedOnce = true;
    } catch (e) {
      if (seq === this.loadSeq) this.loadError = loadErrorText(e);
    } finally {
      if (seq === this.loadSeq) this.loading = false;
    }
  }

  mount(opts?: { getScope?: () => TelemetryScope; isActive?: PageActiveGetter }): () => void {
    if (opts?.getScope) this.scopeGetter = opts.getScope;
    if (!this.analyzing && !this.togglingEnabled && !this.savingRetention) {
      void this.load(false);
    }
    const poller = pollWhileVisible(
      () => {
        if (this.status?.enabled && !this.togglingEnabled && !this.savingRetention && !this.loading) {
          return this.load(false);
        }
      },
      { ms: 15_000, immediate: false },
    );
    const stopSync = opts?.isActive ? syncPollerWithPageActive(poller, opts.isActive) : null;
    return () => {
      stopSync?.();
      poller.stop();
    };
  }

  async toggleEnabled(nextEnabled: boolean): Promise<void> {
    if (!this.config || this.togglingEnabled || this.savingRetention) return;
    const prevEnabled = this.config.enabled;
    // Submit only the last saved config with `enabled` flipped so toggling
    // collection never silently commits unrelated unsaved draft edits.
    const base: TelemetryConfig = this.savedConfig
      ? (safeJsonParseObject<TelemetryConfig | null>(this.savedConfig, null) ?? this.config)
      : this.config;
    this.config = { ...this.config, enabled: nextEnabled };
    this.togglingEnabled = true;
    this.loadSeq++; // a read begun before would flip the switch back
    this.loading = false;
    this.setError('');
    this.setMessage('');
    try {
      const next = await api.put<TelemetryConfig>('/telemetry/config', {
        ...base,
        enabled: nextEnabled,
      });
      this.savedConfig = JSON.stringify(next);
      // Preserve any unrelated draft fields (e.g. retention edits) in `config`
      // while applying the server-confirmed `enabled` state.
      this.config = this.config ? { ...this.config, enabled: next.enabled } : next;
      telemetrySettingsChanged();
      this.setMessage(
        next.enabled
          ? 'Collection enabled. The local collector starts automatically.'
          : 'Collection stopped. Retained history expires on its schedule.',
      );
      await this.load(false);
    } catch (e) {
      if (this.config) this.config = { ...this.config, enabled: prevEnabled };
      this.setError(loadErrorText(e));
    } finally {
      this.togglingEnabled = false;
      if (this.owed) void this.load(false);
    }
  }

  async save(): Promise<void> {
    if (!this.config || this.savingRetention || this.togglingEnabled) return;
    this.savingRetention = true;
    this.setError('');
    this.setMessage('');
    try {
      const next = await api.put<TelemetryConfig>('/telemetry/config', { ...this.config });
      this.config = next;
      this.savedConfig = JSON.stringify(next);
      this.newer = null;
      telemetrySettingsChanged();
      this.setMessage(
        next.enabled
          ? 'Settings saved. The local collector starts automatically.'
          : 'Collection stopped. Retained history expires on its schedule.',
      );
      await this.load(false);
    } catch (e) {
      this.setError(loadErrorText(e));
    } finally {
      this.savingRetention = false;
      if (this.owed) void this.load(false);
    }
  }

  async analyze(): Promise<void> {
    if (this.analyzing) return;
    this.analyzing = true;
    this.setError('');
    try {
      const found = await api.post<TelemetrySuggestion[]>('/telemetry/analyze');
      this.suggestions = found;
      const openCount = found.filter((s) => !s.dismissed).length;
      announce(
        openCount > 0
          ? `Analysis complete: ${plural(openCount, 'performance suggestion')}.`
          : 'Analysis complete: no open performance suggestions.',
      );
      await this.load(false);
    } catch (e) {
      this.setError(loadErrorText(e));
    } finally {
      this.analyzing = false;
    }
  }

  async dismiss(id: string): Promise<void> {
    if (this.clearing) return;
    this.clearing = true;
    this.dismissingId = id;
    try {
      await api.post(`/telemetry/suggestions/${encodeURIComponent(id)}/dismiss`);
      this.suggestions = this.suggestions.map((s) => (s.id === id ? { ...s, dismissed: true } : s));
    } catch (e) {
      this.setError(loadErrorText(e));
    } finally {
      this.clearing = false;
      this.dismissingId = null;
    }
  }

  async openTrace(id: string): Promise<void> {
    const seq = ++this.detailSeq;
    this.traceId = id;
    this.trace = [];
    this.traceBusy = true;
    this.traceError = '';
    try {
      const spans = await api.get<TelemetrySpan[]>(`/telemetry/traces/${encodeURIComponent(id)}`);
      if (seq === this.detailSeq) this.trace = spans;
    } catch (e) {
      if (seq === this.detailSeq) this.traceError = loadErrorText(e);
    } finally {
      if (seq === this.detailSeq) this.traceBusy = false;
    }
  }

  closeTrace(): void {
    this.detailSeq++;
    this.traceId = null;
    this.trace = null;
    this.traceBusy = false;
    this.traceError = '';
  }

  async viewLatestProfile(): Promise<void> {
    try {
      const next = await api.get<TelemetryProfile | null>('/telemetry/profile');
      this.profile = next;
      this.setMessage(next ? '' : 'No retained native profile yet.');
    } catch (e) {
      this.setError(loadErrorText(e));
    }
  }

  async capture(): Promise<void> {
    if (this.capturing) return;
    this.capturing = true;
    this.setError('');
    try {
      this.profile = await api.post<TelemetryProfile>('/telemetry/profile');
    } catch (e) {
      this.setError(loadErrorText(e));
    } finally {
      this.capturing = false;
    }
  }

  resetForTests(): void {
    this.loadSeq++;
    this.detailSeq++;
    this.scopeGetter = null;
    this.config = null;
    this.savedConfig = '';
    this.newer = null;
    this.owed = false;
    this.status = null;
    this.overview = null;
    this.operationHours = 0;
    this.slowThresholdMs = 0;
    this.operationModule = '';
    this.slowOnly = false;
    this.suggestions = [];
    this.loading = true;
    this.loadedOnce = false;
    this.togglingEnabled = false;
    this.savingRetention = false;
    this.clearing = false;
    this.dismissingId = null;
    this.analyzing = false;
    this.capturing = false;
    this.error = '';
    this.loadError = '';
    this.message = '';
    this.trace = null;
    this.traceBusy = false;
    this.traceError = '';
    this.traceId = null;
    this.profile = null;
    this.hours = 24;
    this.operationPage = 0;
  }
}

export const ottoTelemetry = new OttoTelemetryStore();
