// Window-scoped UI state for Home's lazy WorkTimeline (X1/X2).
// Preserves open state, filters, progressive page size, focused event and
// timezone across Home <-> Source View navigation in this window, and clears
// immediately on workspace or user switch so zero state crosses workspaces.

import { defaultTimezone, isValidTimezone } from '../briefing/prefs';
import { defaultTimelineFilter, type TimelineFilter } from './model';

export const TIMELINE_PAGE_SIZE = 10;

class TimelineViewState {
  returning = false;
  filter = $state<TimelineFilter>(defaultTimelineFilter());
  visibleCount = $state(TIMELINE_PAGE_SIZE);
  focusedEventId = $state('');
  scrollTop = $state(0);
  timezone = $state(defaultTimezone());

  private scopeKey = '';

  syncScope(user: string, workspace: string): void {
    const key = JSON.stringify([user, workspace]);
    if (this.scopeKey === key) return;
    this.scopeKey = key;
    this.returning = false;
    this.timezone = defaultTimezone();
    this.filter = defaultTimelineFilter();
    this.visibleCount = TIMELINE_PAGE_SIZE;
    this.focusedEventId = '';
    this.scrollTop = 0;
  }

  resetFilters(): void {
    this.filter = defaultTimelineFilter();
    this.visibleCount = TIMELINE_PAGE_SIZE;
  }

  setTimezone(tz: string): boolean {
    if (!isValidTimezone(tz)) return false;
    this.timezone = tz;
    return true;
  }

  loadMore(): void {
    this.visibleCount += TIMELINE_PAGE_SIZE;
  }
}

export const timelineState = new TimelineViewState();
