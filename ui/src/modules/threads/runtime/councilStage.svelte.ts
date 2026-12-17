// Seats belong to the new-thread stage. Reading an existing thread only
// needs the actions in councilStore, never the picker or its draft state.
import { api } from '../../../lib/api/client';
import type { CouncilResp, CreateCouncilReq, RuntimeProviderOrSlug, RuntimeSession } from '../../../lib/api/types';
import { formatEffortShort, formatModelLabel } from '../../../lib/providerModels';
import { harnessLabel } from '../../../lib/providers';
import { router } from '../../../lib/router.svelte';
import { auth } from '../../../lib/stores/auth.svelte';
import { providerAccounts } from '../../../lib/stores/providerAccounts.svelte';
import { toasts } from '../../../lib/toast.svelte';
import { threads } from '../threadsStore.svelte';
import { COUNCIL_MAX_SEATS, COUNCIL_MIN_SEATS, councilChipLabel, toggleSeat, type CouncilSeat } from './council';
import { isRuntimeProvider, runtimeThreads } from './runtimeThreads.svelte';

class CouncilStore {
  /** "Ask several" is on in the new-thread stage. */
  on = $state(false);
  /** The seats picked there (2–10 to send). */
  seats = $state.raw<CouncilSeat[]>([]);
  /** ⌘ / Shift was held on the last click in the model picker. */
  private multi = false;
  /** The stage's pick when the picker opened (a ⌘-click adds to it). */
  private base: CouncilSeat | null = null;

  /** Enough seats to send as a council. */
  get ready(): boolean {
    return this.on && this.seats.length >= COUNCIL_MIN_SEATS;
  }

  /** Turn "Ask several" on (seeded with the stage's pick) or off. */
  toggle(current: CouncilSeat): void {
    this.on = !this.on;
    this.seats = this.on && isRuntimeProvider(current.provider, auth.meta) ? [current] : [];
  }

  /** While the model picker is open, remember whether ⌘ / Shift is held on
   *  each click (the picker reports only the model). Returns the cleanup. */
  watchModifiers(current: CouncilSeat): () => void {
    this.base = current;
    const note = (e: PointerEvent | KeyboardEvent): void => {
      this.multi = e.metaKey || e.shiftKey;
    };
    window.addEventListener('pointerdown', note, true);
    window.addEventListener('keydown', note, true);
    return () => {
      window.removeEventListener('pointerdown', note, true);
      window.removeEventListener('keydown', note, true);
      this.multi = false;
    };
  }

  /** A model picked in the stage: with "Ask several" on (or ⌘ / Shift held)
   *  it is added to the seats, or taken out when already there. */
  pick(seat: CouncilSeat): void {
    if (!isRuntimeProvider(seat.provider, auth.meta)) return;
    if (!this.on) {
      if (!this.multi) return;
      this.on = true;
      this.seats = this.base && isRuntimeProvider(this.base.provider, auth.meta) ? [this.base] : [];
    }
    this.seats = toggleSeat(this.seats, seat);
  }

  repeatLast(): void {
    const last = this.seats.at(-1);
    if (last && !this.full) this.seats = [...this.seats, { ...last }];
  }

  remove(i: number): void {
    this.seats = this.seats.filter((_, j) => j !== i);
  }

  get full(): boolean {
    return this.seats.length >= COUNCIL_MAX_SEATS;
  }

  /** Start the council (all seats or none); returns its seats, seat 1 first.
   *  `panes` opens them side by side in Threads; `background` (⌘↵, the IDE)
   *  leaves the view as it is and toasts "Started N threads" with Show. */
  async start(
    workspaceId: string,
    req: Pick<CreateCouncilReq, 'prompt' | 'images' | 'usage_surface'> & { title: string; cwd: string | null },
    open: 'panes' | 'background',
    submittedSeats: readonly CouncilSeat[] = this.seats,
    mayOpen: () => boolean = () => true,
  ): Promise<RuntimeSession[]> {
    const body: CreateCouncilReq = {
      prompt: req.prompt,
      ...(req.usage_surface ? { usage_surface: req.usage_surface } : {}),
      title: req.title,
      ...(req.cwd ? { cwd: req.cwd } : {}),
      seats: submittedSeats.map((s) => ({
        provider: s.provider as RuntimeProviderOrSlug,
        ...(s.accountId ? { account_id: s.accountId } : {}),
        ...(s.model ? { model: s.model } : {}),
        ...(s.effort ? { effort: s.effort } : {}),
      })),
      ...(req.images?.length ? { images: req.images } : {}),
    };
    const resp = await api.post<CouncilResp>(`/workspaces/${encodeURIComponent(workspaceId)}/runtime-sessions/council`, body);
    for (const s of resp.seats) runtimeThreads.put(s);
    if (this.seats === submittedSeats) {
      this.on = false;
      this.seats = [];
    }
    const ids = resp.seats.map((x) => x.id);
    if (open === 'panes' && mayOpen()) threads.openGroup(ids);
    else toasts.push('success', `Started ${ids.length} threads`, undefined, 8000, { action: { label: 'Show', run: () => this.showInThreads(ids) } });
    return resp.seats;
  }

  /** Show seats `ids` side by side in Threads, from anywhere (the IDE). */
  showInThreads(ids: readonly string[]): void {
    threads.openGroup(ids);
    if (ids[0]) router.go(`threads/${ids[0]}`);
  }
}

export const council = new CouncilStore();

/** How the stage names a seat: "Opus · High" / "Codex". */
export function seatLabel(seat: CouncilSeat, meta: Parameters<typeof formatModelLabel>[2]): string {
  const model = seat.model ? formatModelLabel(seat.provider, seat.model, meta) : harnessLabel(seat.provider);
  const account = seat.accountId
    ? providerAccounts().find((a) => a.id === seat.accountId && a.provider === seat.provider)?.label ?? 'Saved account'
    : null;
  return [model, seat.effort && formatEffortShort(seat.effort), account].filter(Boolean).join(' · ');
}

/** The agent chip while "Ask several" is on: "Opus, Sol, +1". */
export function councilAgentLabel(meta: Parameters<typeof formatModelLabel>[2]): string {
  return council.seats.length ? councilChipLabel(council.seats.map((s) => seatLabel(s, meta))) : 'Pick 2–10 agents';
}
