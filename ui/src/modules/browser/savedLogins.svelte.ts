// The workspace's saved site logins, for the live tab's key icon.
import { listCredentials } from '../../lib/api/browser';
import type { BrowserCredential } from '../../lib/api/types';

export class SavedLogins {
  rows: BrowserCredential[] = $state.raw([]);
  private workspace: string | null = null;
  private seq = 0;

  /** Read them again; a failed read keeps what this workspace had. */
  async read(workspace: string | null): Promise<void> {
    const my = ++this.seq;
    if (workspace !== this.workspace) this.rows = []; // never a previous workspace's accounts
    this.workspace = workspace;
    if (!workspace) return;
    const rows = await listCredentials(workspace).catch(() => null);
    if (rows && my === this.seq) this.rows = rows;
  }
}
