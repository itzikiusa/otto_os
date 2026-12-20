import type { ScratchComment, ScratchPin } from '../../../lib/api/types';
import { api } from '../../../lib/api/client';
import { copyWithToast } from '../../../lib/clipboard';
import { loadErrorText } from '../../../lib/loadError';
import { type Poller, pollWhileVisible } from '../../../lib/poll';
import { base, leaf } from '../../../lib/scratches/mockupFiles';

export class ReviewNotes {
  notes = $state.raw<ScratchComment[]>([]);
  loading = $state(true);
  error = $state('');
  failure = $state('');
  busy = $state(false);
  draft = $state('');
  pin = $state.raw<ScratchPin | null>(null);
  count = $derived(this.notes.filter(n => !n.resolved).length);
  private version = 0;
  private poll?: Poller;

  constructor(readonly path: string) {}

  watch() {
    this.poll = pollWhileVisible(async signal => {
      const at = this.version;
      try {
        const notes = await api.get<ScratchComment[]>(base + '/comments?' + new URLSearchParams({ path: this.path }), signal);
        if (!signal.aborted && at === this.version) {
          this.notes = notes;
          this.error = '';
        }
      } catch (e) {
        if (!signal.aborted && at === this.version) this.error = loadErrorText(e);
        return false;
      } finally {
        if (!signal.aborted) this.loading = false;
      }
    }, { ms: 5000 });
    const focus = () => this.poll?.now({ ifIdle: true });
    window.addEventListener('focus', focus);
    return () => { this.poll?.stop(); window.removeEventListener('focus', focus); };
  }

  retry() { this.poll?.now(); }

  private async update(call: () => Promise<ScratchComment>): Promise<boolean> {
    if (this.busy) return false;
    this.busy = true;
    this.failure = '';
    try {
      const note = await call();
      this.version++;
      this.notes = this.notes.some(c => c.id === note.id)
        ? this.notes.map(c => c.id === note.id ? note : c) : [...this.notes, note];
      this.poll?.now();
      return true;
    } catch (e) {
      this.failure = loadErrorText(e);
      return false;
    } finally { this.busy = false; }
  }

  async add(entry: string, fragment: string) {
    const body = this.draft.trim();
    if (!body) return false;
    const saved = await this.update(() => api.post(base + '/comments', { path: this.path, body, entry, fragment, pin: this.pin }));
    if (saved) {
      this.draft = '';
      this.pin = null;
    }
    return saved;
  }

  toggle(note: ScratchComment) {
    return this.update(() => api.put(base + '/comments/' + encodeURIComponent(note.id), { resolved: !note.resolved }));
  }

  async copyOpen() {
    const lines = this.notes.filter(c => !c.resolved).map(c => {
      const page = (c.entry || leaf(c.path)) + (c.fragment ? '#' + c.fragment : '');
      const context = c.pin?.label ? ' · “' + c.pin.label + '”' : '';
      return `- ${page}${context} — ${c.body}`;
    });
    await copyWithToast([this.path, ...lines].join('\n'), 'open comments');
  }
}
