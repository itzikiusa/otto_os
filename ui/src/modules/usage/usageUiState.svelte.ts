import type { Measured } from './usageView.ts';

export type UsageSubView = 'overview' | 'report' | 'otto';
/** The "Where it went" switch. */
export type WhereView = 'provider' | 'model' | 'feature' | 'session' | 'work';

export interface SessionFilters {
  feature: string;
  query: string;
  provider: string;
  account: string;
  coverage: 'all' | 'measured' | 'unmetered';
}
export const defaultSessionFilters = (): SessionFilters => ({
  feature: 'all', query: '', provider: '', account: '', coverage: 'all',
});

class UsageUiState {
  view = $state<UsageSubView>('overview');
  where = $state<WhereView>('provider');
  /** Active provider filter in "Where it went › Model" (lifted so Export matches). */
  modelProvider = $state<string>('all');
  /** The one chart: tokens first, optional API price estimates. */
  chartMetric = $state<'cost' | 'tokens'>('tokens');
  /** The day the table shows ('' = the whole window). */
  selectedDailyKey = $state('');
  /** Whether token amounts count cache reads. */
  cacheReads = $state(true);
  configOpen = $state(false);
  budgetsOpen = $state(false);
  unattendedOpen = $state(false);
  /** System load: unfolded in Diagnostics, or its own sheet from ⋯. */
  systemOpen = $state(false);
  systemSheet = $state(false);
  telemetryDirty = $state(false);
  telemetryHours = $state(24);
  onDiscardTelemetry: (() => void) | null = null;

  /** The amount a row, bar or total shows: the estimate, or its tokens. Cache
   *  reads are most of a long session's traffic, so one switch leaves them out
   *  of every amount, bar and share at once. */
  amount(item: Measured): number {
    if (this.chartMetric === 'cost') return item.cost_usd;
    return this.cacheReads ? item.total_tokens : Math.max(0, item.total_tokens - item.cache_read_tokens);
  }

  discardTelemetry(): void {
    this.onDiscardTelemetry?.();
    this.telemetryDirty = false;
  }

  resetForTests(): void {
    this.view = 'overview';
    this.where = 'provider';
    this.modelProvider = 'all';
    this.chartMetric = 'tokens';
    this.selectedDailyKey = '';
    this.cacheReads = true;
    this.configOpen = false;
    this.budgetsOpen = false;
    this.unattendedOpen = false;
    this.systemOpen = this.systemSheet = false;
    this.telemetryDirty = false;
    this.telemetryHours = 24;
    this.onDiscardTelemetry = null;
  }
}

export const usageUi = new UsageUiState();
