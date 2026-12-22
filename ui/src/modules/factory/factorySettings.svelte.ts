// The workspace's Factory settings and the limits in force, one copy for the
// Settings page and the New work item form. Another window's save arrives as
// `resource_changed` (kind `factory_settings`) and is re-read.
import * as factoryApi from '../../lib/api/factory';
import type { FactorySettings, FactorySettingsResp } from '../../lib/api/types';
import { latestOnly } from '../../lib/latest';
import { loadErrorText } from '../../lib/loadError';
import { syncResource } from '../../lib/resourceSync';

class FactorySettingsStore {
  /** The workspace `resp` belongs to. */
  wid = $state<string | null>(null);
  resp = $state.raw<FactorySettingsResp | null>(null);
  loading = $state(false);
  error = $state<string | null>(null);
  private loads = latestOnly();

  /** The settings of `wid`, or null until they loaded. */
  of(wid: string | null): FactorySettingsResp | null {
    return wid && this.wid === wid ? this.resp : null;
  }

  async load(wid: string): Promise<boolean> {
    if (this.wid !== wid) {
      this.wid = wid;
      this.resp = null;
      this.error = null;
    }
    const t = this.loads.begin();
    this.loading = true;
    try {
      const r = await factoryApi.getFactorySettings(wid, t.signal);
      if (t.current) {
        this.resp = r;
        this.error = null;
      }
      return true;
    } catch (e) {
      if (t.current) this.error = loadErrorText(e);
      return !t.current;
    } finally {
      if (t.current) this.loading = false;
    }
  }

  async save(wid: string, settings: FactorySettings): Promise<void> {
    const r = await factoryApi.putFactorySettings(wid, settings);
    if (this.wid !== wid) return;
    // A read that started before this save would put the old values back.
    this.loads.cancel();
    this.loading = false;
    this.resp = r;
  }

  /** Search `folder` for repositories too: Settings' own list, saved at once. */
  async addRoot(wid: string, folder: string): Promise<void> {
    if (!this.of(wid)) await this.load(wid);
    const s = this.of(wid)?.settings;
    if (!s) throw new Error(this.error ?? 'The Factory settings are not loaded.');
    if (!s.scan_roots.includes(folder)) await this.save(wid, { ...s, scan_roots: [...s.scan_roots, folder] });
  }
}

export const factorySettings = new FactorySettingsStore();
if (typeof window !== 'undefined') {
  syncResource({ kinds: ['factory_settings'], ignoreOwn: true, refetch: () => { if (factorySettings.wid && factorySettings.resp) void factorySettings.load(factorySettings.wid); } });
}
