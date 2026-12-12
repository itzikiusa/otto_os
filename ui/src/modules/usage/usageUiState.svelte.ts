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
  selectedDailyKey = $state('');
  configOpen = $state(false);
  budgetsOpen = $state(false);
  systemOpen = $state(false);
  telemetryDirty = $state(false);
  telemetryHours = $state(24);
  onDiscardTelemetry: (() => void) | null = null;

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
    this.configOpen = false;
    this.budgetsOpen = false;
    this.systemOpen = false;
    this.telemetryDirty = false;
    this.telemetryHours = 24;
    this.onDiscardTelemetry = null;
  }
}

export const usageUi = new UsageUiState();
