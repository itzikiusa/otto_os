// A snip annotated or deleted in another window while its editor is open here.
// The `snip` cue names no snip, so the saved image is compared with the one this
// editor knows (the annotated copy is revalidated, not downloaded again).
// Without annotations here the editor takes the saved image, with no loading
// state; with them nothing on the canvas moves and a notice says so.
import { ApiError } from '../../lib/api/client';
import { confirmer } from '../../lib/confirm.svelte';
import { sameImage, snipApi } from '../../lib/snip';
import { toastError } from '../../lib/toastError';

export interface SnipFollowHost {
  id: string;
  /** The editor shows its image (not loading, failed, deleted or closed). */
  showing(): boolean;
  /** No annotation, undo step, text or drag of this window. */
  untouched(): boolean;
  /** Resolves once a save of this window is no longer on the wire. */
  settled(): Promise<void>;
  /** Put this image on the canvas in place of the image and its annotations. */
  show(image: HTMLImageElement, url: string): void;
  gone(): void;
}

export class SnipFollow {
  /** 'changed' / 'gone' elsewhere, while this window's annotations stay. */
  elsewhere = $state<'changed' | 'gone' | null>(null);
  /** The image last loaded or saved here. */
  private known: Blob | null = null;

  constructor(private readonly host: SnipFollowHost) {}

  /** This window loaded or saved `image`: it is the saved version now. */
  is(image: Blob): void {
    this.known = image;
    this.elsewhere = null;
  }

  /** Some snip was saved or deleted in another window. */
  async follow(): Promise<void> {
    if (!this.host.showing()) return;
    await this.host.settled();
    const before = this.known;
    let saved: Blob;
    try {
      saved = await snipApi.saved(this.host.id);
    } catch (e) {
      if (!(e instanceof ApiError) || e.status !== 404 || !this.host.showing()) return;
      if (this.host.untouched()) this.host.gone();
      else this.elsewhere = 'gone';
      return;
    }
    if (await sameImage(before, saved)) return;
    // Loaded or saved here meanwhile: this answer is the older one.
    if (!this.host.showing() || this.known !== before) return;
    if (this.host.untouched()) await this.show(saved, false);
    else this.elsewhere = 'changed';
  }

  /** The person chose the saved version over the annotations made here. */
  async take(): Promise<void> {
    if (!(await confirmer.ask('The annotations you added in this window will be removed.', { title: 'Show the saved version?', confirmLabel: 'Show saved version' }))) return;
    await this.host.settled();
    try {
      await this.show(await snipApi.saved(this.host.id), true);
    } catch (e) {
      toastError('Couldn’t load the saved version', e);
    }
  }

  private async show(saved: Blob, chosen: boolean): Promise<void> {
    const url = URL.createObjectURL(saved), image = new Image();
    image.src = url;
    try {
      await image.decode();
    } catch (e) {
      URL.revokeObjectURL(url);
      if (chosen) throw e;
      return;
    }
    // An annotation begun while it decoded is kept.
    const kept = !chosen && !this.host.untouched();
    if (kept || !this.host.showing()) {
      URL.revokeObjectURL(url);
      if (kept) this.elsewhere = 'changed';
      return;
    }
    this.is(saved);
    this.host.show(image, url);
  }
}
