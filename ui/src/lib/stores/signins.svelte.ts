// The person's own sign-ins (docs/contracts/api.md "Sign-ins"): one list for
// Settings > Sign-ins, the pickers in the connection forms and the sheet any
// page opens with its "Sign in" button. Changes arrive as `resource_changed`
// kind `signin` (id only), so whoever shows one calls `followSignins()`.
import { ApiError } from '../api/client';
import { signinsApi } from '../api/signins';
import type { Signin } from '../api/types';
import { confirmer } from '../confirm.svelte';
import { loadErrorText } from '../loadError';
import { useResourceSync } from '../resourceSync.svelte';
import type { SignedOut } from '../signedOut';
import { isRunning } from '../signinModel';
import { toastError } from '../toastError';
import { signinRequests, type SigninSheetRequest } from './signinRequests.svelte';

class SigninStore {
  list: Signin[] = $state.raw([]);
  loaded = $state(false);
  loading = $state(false);
  error = $state('');
  /** 403: this window is not a person's own (an agent, a share, an impersonation). */
  refused = $state(false);
  /** Ids with a request under way. */
  busy: ReadonlySet<string> = $state.raw(new Set());
  private seq = 0;

  get(id: string | null | undefined): Signin | null {
    return this.list.find((s) => s.id === id) ?? null;
  }

  /** Read the list. A failed background read keeps what is shown. */
  async load(background = false): Promise<void> {
    const seq = ++this.seq;
    if (!background) this.loading = true;
    try {
      const list = await signinsApi.list();
      if (seq !== this.seq) return;
      this.list = list;
      this.loaded = true;
      this.error = '';
      this.refused = false;
    } catch (e) {
      if (seq !== this.seq) return;
      this.refused = e instanceof ApiError && e.status === 403;
      if (!background || !this.loaded) this.error = loadErrorText(e);
    } finally {
      if (seq === this.seq) this.loading = false;
    }
  }

  ensure(): Promise<void> {
    return this.loaded || this.loading ? Promise.resolve() : this.load();
  }

  /** One sign-in as the daemon just answered it; an older list read loses. */
  apply(s: Signin): void {
    this.seq++;
    this.loading = false;
    this.list = this.list.some((x) => x.id === s.id) ? this.list.map((x) => (x.id === s.id ? s : x)) : [...this.list, s];
  }

  drop(id: string): void {
    this.seq++;
    this.loading = false;
    this.list = this.list.filter((s) => s.id !== id);
    if (signinRequests.sheet?.id === id) signinRequests.sheet = null;
    if (signinRequests.form?.id === id) signinRequests.form = null;
  }

  add(url?: string, onsaved?: (s: Signin) => void): void {
    signinRequests.form = { id: null, url, onsaved };
  }

  edit(id: string, focus?: 'password'): void {
    signinRequests.form = { id, focus };
  }

  /** Run one action on a sign-in; its answer is the new state. */
  async act(id: string, title: string, run: () => Promise<Signin>): Promise<boolean> {
    if (this.busy.has(id)) return false;
    this.busy = new Set([...this.busy, id]);
    try {
      this.apply(await run());
      return true;
    } catch (e) {
      toastError(title, e);
      return false;
    } finally {
      this.busy = new Set([...this.busy].filter((x) => x !== id));
    }
  }

  /** Sign in. A password that brought nobody in last time is typed again only on
   *  the person's word. */
  async start(id: string): Promise<boolean> {
    let again = false;
    const ok = await this.act(id, 'Couldn’t sign in', async () => {
      try {
        return await signinsApi.start(id);
      } catch (e) {
        if (!(e instanceof ApiError) || e.code !== 'password_refused') throw e;
        again = true;
        return signinsApi.list().then((l) => l.find((s) => s.id === id) ?? Promise.reject(e));
      }
    });
    if (!ok || !again) return ok;
    const sure = await confirmer.ask(
      'Otto typed this password last time and the sign-in did not go on. If it is wrong, another try can lock the account. Update the password first unless you know it is right.',
      { title: 'Try the same password again?', confirmLabel: 'Try once more', danger: true },
    );
    return sure ? this.act(id, 'Couldn’t sign in', () => signinsApi.start(id, true)) : false;
  }

  cancel(id: string): Promise<boolean> {
    return this.act(id, 'Couldn’t cancel', () => signinsApi.cancel(id));
  }

  open(id: string, opts: Partial<Omit<SigninSheetRequest, 'id'>> = {}): void {
    signinRequests.sheet = { start: false, page: false, ...opts, id };
  }

  close(): void {
    signinRequests.sheet = null;
  }

  /** "Sign in" beside an error that names a sign-in. False when it isn't this
   *  person's: only its owner can sign in. A list that can't be read throws. */
  async openFor(out: SignedOut, onsignedin?: () => void): Promise<boolean> {
    await this.load(this.loaded);
    const s = this.list.find((x) => x.id.slice(-6) === out.ref);
    if (!s) {
      if (this.error) throw new Error(this.error);
      return false;
    }
    this.open(s.id, { start: !isRunning(s) && s.state !== 'needs_you', onsignedin });
    return true;
  }
}

export const signins = new SigninStore();

/** Keep the list current while the calling component is on screen. */
export function followSignins(): void {
  useResourceSync({ kinds: ['signin'], refetch: () => signins.load(true) });
}
