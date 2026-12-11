// The open build's input steps (approvals), shared by the build page (banner,
// the log's card, the dialog) and the console's header ("Review approval…").
// Read once when the build shows paused or the status lists it
// (`status.waiting_input`), and again after an answer — no polling of its own.
import type { JenkinsAnsweredInput, JenkinsBuildViewExt, JenkinsController, JenkinsInputStep, JenkinsPendingInputs } from '../../../../lib/api/types';
import type { GroupEntry } from '../jobGroups';
import { inputApi } from './inputApi';

export interface InputsAt {
  ctrl: JenkinsController;
  job: string | null;
  view: JenkinsBuildViewExt | null;
  waiting: readonly GroupEntry[];
}

/** "Approved by …" / "Aborted by …" from the log's input block, else none. */
export function answeredText(d: Record<string, unknown>): string | undefined {
  if (d.outcome !== 'approved' && d.outcome !== 'aborted') return undefined;
  return `${d.outcome === 'approved' ? 'Approved' : 'Aborted'}${d.by ? ` by ${String(d.by)}` : ''}`;
}

export class BuildInputs {
  pending = $state.raw<JenkinsInputStep[]>([]);
  /** The steps the build has answered (who, when), read once per build and
   *  again when it finishes or after an answer. */
  done = $state.raw<JenkinsAnsweredInput[]>([]);
  /** The step the dialog is open on. */
  open = $state<string | null>(null);
  private rev = $state(0);
  /** `ctrl\njob\nnumber\npaused stages` of a build that waits, else '' (a string, so a live poll that changes nothing reads nothing; the
   *  paused stages are in it so a build that moves on to its next input step reads that one). */
  private readonly key = $derived.by(() => {
    const { ctrl, job, view, waiting } = this.at();
    const n = view?.detail.number;
    const paused = (view?.stages.stages ?? []).flatMap((s) => [s, ...s.children]).filter((s) => s.status === 'paused').map((s) => s.id);
    const waits = !!view?.detail.building && (paused.length > 0 || waiting.some((w) => w.job === job && w.number === n));
    return waits && job && n !== undefined ? `${ctrl.id}\n${job}\n${n}\n${paused.join(',')}` : '';
  });

  private readonly doneKey = $derived.by(() => {
    const { ctrl, job, view } = this.at();
    return job && view ? `${ctrl.id}\n${job}\n${view.detail.number}\n${view.detail.building}` : '';
  });

  constructor(
    private readonly at: () => InputsAt,
    private readonly onanswer: () => void,
  ) {
    $effect(() => {
      const key = this.doneKey;
      void this.rev;
      this.done = [];
      if (!key) return;
      const [id, job, n] = key.split('\n');
      let live = true;
      const set = (a: JenkinsAnsweredInput[]): void => { if (live) this.done = a; };
      inputApi.answered(id, job, Number(n), (fresh) => void fresh.then(set, () => {})).then(set, () => {});
      return () => { live = false; };
    });
    $effect(() => {
      const key = this.key;
      void this.rev;
      if (!key) {
        this.pending = [];
        return;
      }
      const [id, job, n] = key.split('\n');
      let live = true;
      // The card may paint the daemon's saved copy, then Jenkins' answer; the
      // dialog reads Jenkins itself and the answer is checked live by the daemon.
      const set = (p: JenkinsPendingInputs): void => { if (live) this.pending = p.inputs; };
      inputApi.pending(id, job, Number(n), (fresh) => void fresh.then(set, () => {})).then(set, () => { if (live) this.pending = []; });
      return () => { live = false; };
    });
  }

  ctrl(): JenkinsController {
    return this.at().ctrl;
  }

  /** Open the dialog on a step (default the first waiting one). */
  review(id?: string): void {
    this.open = id ?? this.pending[0]?.id ?? null;
  }

  /** An answer reached Jenkins: read the steps again. */
  answered(): void {
    this.rev++;
    this.onanswer();
  }
}
