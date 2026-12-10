// The open build's input steps (approvals), shared by the build page (banner,
// the log's card, the dialog) and the console's header ("Review approval…").
// Read once when the build shows paused or the status lists it
// (`status.waiting_input`), and again after an answer — no polling of its own.
import type { JenkinsBuildViewExt, JenkinsController, JenkinsInputStep } from '../../../../lib/api/types';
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
  /** The step the dialog is open on. */
  open = $state<string | null>(null);
  private rev = $state(0);
  /** `ctrl\njob\nnumber` of a build that waits, else '' (a string, so a live poll that changes nothing reads nothing). */
  private readonly key = $derived.by(() => {
    const { ctrl, job, view, waiting } = this.at();
    const n = view?.detail.number;
    const waits = !!view?.detail.building && (view.stages.stages.some((s) => s.status === 'paused') || waiting.some((w) => w.job === job && w.number === n));
    return waits && job && n !== undefined ? `${ctrl.id}\n${job}\n${n}` : '';
  });

  constructor(
    private readonly at: () => InputsAt,
    private readonly onanswer: () => void,
  ) {
    $effect(() => {
      const key = this.key;
      void this.rev;
      if (!key) {
        this.pending = [];
        return;
      }
      const [id, job, n] = key.split('\n');
      let live = true;
      inputApi.pending(id, job, Number(n)).then(
        (p) => { if (live) this.pending = p.inputs; },
        () => { if (live) this.pending = []; },
      );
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
