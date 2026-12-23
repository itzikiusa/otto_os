// The panel beside the chat is open when its route says so
// (`#/personal-agents/<id>/<tab>`), else as it was left: beside the chat by
// default, as a sheet only when asked. Closing it leaves the route first, so a
// form with unsaved text can still say no.
import { DetailOpen } from '../../lib/components/side/detailOpen.svelte';

export class AgentPanelOpen extends DetailOpen {
  readonly #routed: () => boolean;
  readonly #leave: () => Promise<boolean>;

  constructor(key: string, routed: () => boolean, leave: () => Promise<boolean>) {
    super(key);
    this.#routed = routed;
    this.#leave = leave;
  }

  override get open(): boolean {
    return this.#routed() || super.open;
  }
  override set(open: boolean): void {
    if (open || !this.#routed()) {
      super.set(open);
      return;
    }
    void this.#leave().then((left) => { if (left) super.set(false); });
  }
}
