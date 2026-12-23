// Reactive store for the open Jenkins build view (items 1, 2, 15, 19):
// - Initial load fetches header + stages + JUnit counts only (no 200-suite stall).
// - Running-build polling fetches ONLY lightweight status + stages.
// - Tests failures, artefacts, and change sets load lazily on tab open with
//   independent targeted retry that preserves the build, tab, and log position.
import { ApiError } from '../../../lib/api/client';
import { loadErrorText } from '../../../lib/loadError';
import type { JenkinsBuildViewExt, JenkinsStage } from '../../../lib/api/types';
import { jenkinsExtApi } from './jenkinsExtApi';
import { landingStage } from './jenkinsModel';
import { setJenkinsViewState, type JenkinsBuildTab } from './jenkinsViewState';

function findStage(list: JenkinsStage[], id: string): JenkinsStage | null {
  for (const s of list) {
    if (s.id === id) return s;
    const c = findStage(s.children, id);
    if (c) return c;
  }
  return null;
}

export class JenkinsBuildStore {
  private revision = 0;
  private detailsRevision = 0;
  private activeTab: JenkinsBuildTab | null = null;

  private resetDetails(): void {
    this.detailsRevision++;
    this.testsLoading = this.testsLoadingMore = this.extrasLoading = this.stagesRetrying = false;
    this.extrasError = '';
  }

  number = $state<number | null>(null);
  view = $state.raw<JenkinsBuildViewExt | null>(null);
  viewError = $state('');
  /** Jenkins no longer has the build (404): the console falls back to the newest. */
  missing = $state(false);
  stage = $state<JenkinsStage | null>(null);
  stagesRetrying = $state(false);
  testsLoading = $state(false);
  testsLoadingMore = $state(false);
  extrasLoading = $state(false);
  extrasError = $state('');
  missed = $state(0);
  /** Live reads in a row that found nothing new (the console polls less often). */
  quiet = $state(0);
  missedError = $state('');
  /** The header shown is the daemon's saved copy; Jenkins' answer is on its way. */
  refreshing = $state(0);
  pendingStageId: string | null | undefined = undefined;

  resetAll(tabStageId?: string | null | undefined): void {
    this.revision++;
    this.number = null;
    this.view = null;
    this.viewError = '';
    this.missing = false;
    this.stage = null;
    this.resetDetails();
    this.activeTab = null;
    this.missed = 0;
    this.quiet = 0;
    this.missedError = '';
    this.pendingStageId = tabStageId;
  }

  prepareOpen(ctrlId: string, job: string | null, n: number | null, restoring: boolean): void {
    this.revision++;
    this.number = n;
    this.view = null;
    this.viewError = '';
    this.missing = false;
    this.resetDetails();
    this.activeTab = null;
    this.missed = 0;
    this.quiet = 0;
    this.stage = null;
    if (!restoring) {
      this.pendingStageId = undefined;
      setJenkinsViewState(ctrlId, { job, number: n, stageId: undefined });
    }
  }

  /** Paint a build seen before at once (page memory). */
  show(ctrlId: string, job: string, v: JenkinsBuildViewExt, restoring: boolean): void {
    this.prepareOpen(ctrlId, job, v.detail.number, restoring);
    this.view = v;
    this.applyStagesUpdate(v, true, false);
  }

  private applyStagesUpdate(v: JenkinsBuildViewExt, land: boolean, finished: boolean): void {
    if (this.pendingStageId !== undefined) {
      const targetStageId = this.pendingStageId;
      this.pendingStageId = undefined;
      if (targetStageId === null) {
        this.stage = null;
      } else {
        this.stage =
          findStage(v.stages.stages, targetStageId) ??
          (land && !v.detail.building && v.stages.source === 'graph_view' ? landingStage(v.stages.stages) : null);
      }
    } else if ((land || (finished && !this.stage)) && !v.detail.building && v.stages.source === 'graph_view') {
      this.stage = landingStage(v.stages.stages);
    } else if (this.stage) {
      this.stage = findStage(v.stages.stages, this.stage.id) ?? this.stage;
    }
  }

  ensureTabData(
    tab: JenkinsBuildTab,
    ctrlId: string,
    job: string,
    isCurrent: () => boolean,
  ): void {
    this.activeTab = tab;
    if (!this.view || this.number === null) return;
    if (
      tab === 'tests' &&
      this.view.tests &&
      this.view.tests.failed > 0 &&
      this.view.tests.failures_loaded === false &&
      !this.testsLoading
    ) {
      void this.loadTestsPage(ctrlId, job, this.number, 0, false, isCurrent);
    } else if (
      (tab === 'artefacts' || tab === 'changes') &&
      this.view.detail.extras_loaded === false &&
      !this.extrasLoading &&
      !this.extrasError
    ) {
      void this.loadExtras(ctrlId, job, this.number, isCurrent);
    }
  }

  async loadBuild(
    ctrlId: string,
    job: string,
    n: number,
    tab: JenkinsBuildTab,
    land: boolean,
    isCurrent: () => boolean,
    onFinished: () => void,
  ): Promise<void> {
    const rev = ++this.revision;
    const apply = (v: JenkinsBuildViewExt, land: boolean): void => {
      // A saved header may still say running after the live poll ended.
      if (rev !== this.revision || (this.view && !this.view.detail.building && v.detail.building)) return;
      const finished = !!this.view?.detail.building && !v.detail.building;
      this.resetDetails();
      this.view = v;
      this.viewError = '';
      this.missed = 0;
      setJenkinsViewState(ctrlId, { job, number: v.detail.number });
      this.applyStagesUpdate(v, land, finished);
      this.ensureTabData(this.activeTab ?? tab, ctrlId, job, isCurrent);
      if (finished) onFinished();
    };
    // A saved copy paints at once; Jenkins' answer swaps in place (the stage
    // and tab stay), then the live poll goes on as before.
    const follow = (fresh: Promise<JenkinsBuildViewExt>): void => {
      this.refreshing++;
      fresh.then((v) => { if (isCurrent()) apply(v, false); }, () => {}).finally(() => this.refreshing--);
    };
    try {
      const v = await jenkinsExtApi.buildHeader(ctrlId, job, n, undefined, follow);
      if (rev !== this.revision || !isCurrent()) return;
      apply(v, land);
    } catch (e) {
      if (rev !== this.revision || !isCurrent()) return;
      if (this.view) {
        this.missedError = loadErrorText(e);
        this.missed++;
      } else {
        this.viewError = loadErrorText(e);
        this.missing = e instanceof ApiError && e.status === 404;
      }
    }
  }

  /** In the background: a build whose first read failed is read again, its
   *  error on screen until it answers. False when it failed again. */
  async retryFailed(ctrlId: string, job: string, tab: JenkinsBuildTab, isCurrent: () => boolean, onFinished: () => void): Promise<boolean> {
    if (!this.viewError || this.missing || this.number === null) return true;
    await this.loadBuild(ctrlId, job, this.number, tab, true, isCurrent, onFinished);
    return !this.viewError;
  }

  async loadLive(
    ctrlId: string,
    job: string,
    n: number,
    tab: JenkinsBuildTab,
    isCurrent: () => boolean,
    onFinished: () => void,
  ): Promise<void> {
    if (!this.view) return;
    const rev = ++this.revision;
    try {
      const live = await jenkinsExtApi.buildLive(ctrlId, job, n);
      if (rev !== this.revision || !isCurrent() || !this.view) return;
      const finished = !!this.view.detail.building && !live.detail.building;
      const same = live.detail.result === this.view.detail.result && JSON.stringify(live.stages) === JSON.stringify(this.view.stages);
      this.quiet = same ? this.quiet + 1 : 0;
      const merged: JenkinsBuildViewExt = {
        ...this.view,
        detail: {
          ...this.view.detail,
          result: live.detail.result,
          building: live.detail.building,
          timestamp: live.detail.timestamp,
          duration_ms: live.detail.duration_ms,
          estimated_duration_ms: live.detail.estimated_duration_ms,
          display_name: live.detail.display_name || this.view.detail.display_name,
        },
        stages: live.stages,
        stages_error: live.stages_error,
      };
      this.view = merged;
      this.missed = 0;
      this.applyStagesUpdate(merged, false, finished);
      if (finished) {
        this.resetDetails();
        void this.loadBuild(ctrlId, job, n, tab, false, isCurrent, () => {});
        onFinished();
      }
    } catch (e) {
      if (rev !== this.revision || !isCurrent()) return;
      this.missedError = loadErrorText(e);
      this.missed++;
    }
  }

  async retryStages(ctrlId: string, job: string, n: number, isCurrent: () => boolean): Promise<void> {
    if (!this.view || this.stagesRetrying) return;
    const rev = this.detailsRevision;
    const current = () => rev === this.detailsRevision && isCurrent();
    this.stagesRetrying = true;
    try {
      const r = await jenkinsExtApi.buildStages(ctrlId, job, n);
      if (!current() || !this.view) return;
      this.view = { ...this.view, stages: r.stages, stages_error: r.stages_error };
      if (!r.stages_error && !this.view.detail.building && r.stages.source === 'graph_view' && !this.stage) {
        this.stage = landingStage(r.stages.stages);
      }
    } catch (e) {
      if (current() && this.view) {
        this.view = { ...this.view, stages_error: loadErrorText(e) };
      }
    } finally {
      if (current()) this.stagesRetrying = false;
    }
  }

  async loadTestsPage(
    ctrlId: string,
    job: string,
    n: number,
    suiteOffset: number,
    append: boolean,
    isCurrent: () => boolean,
  ): Promise<void> {
    if (!this.view) return;
    const rev = this.detailsRevision;
    const current = () => rev === this.detailsRevision && isCurrent();
    if (append) this.testsLoadingMore = true;
    else this.testsLoading = true;
    try {
      const r = await jenkinsExtApi.buildTests(ctrlId, job, n, suiteOffset);
      if (!current() || !this.view) return;
      if (r.tests_error) {
        this.view = { ...this.view, tests_error: r.tests_error };
      } else if (append && this.view.tests && r.tests) {
        this.view = {
          ...this.view,
          tests_error: undefined,
          tests: { ...r.tests, failures: [...this.view.tests.failures, ...r.tests.failures], failures_loaded: true },
        };
      } else {
        this.view = { ...this.view, tests: r.tests ?? null, tests_error: undefined };
      }
    } catch (e) {
      if (current() && this.view) {
        this.view = { ...this.view, tests_error: loadErrorText(e) };
      }
    } finally {
      if (current()) {
        this.testsLoading = false;
        this.testsLoadingMore = false;
      }
    }
  }

  async loadExtras(ctrlId: string, job: string, n: number, isCurrent: () => boolean): Promise<void> {
    if (!this.view || this.extrasLoading) return;
    const rev = this.detailsRevision;
    const current = () => rev === this.detailsRevision && isCurrent();
    this.extrasLoading = true;
    this.extrasError = '';
    try {
      const r = await jenkinsExtApi.buildExtras(ctrlId, job, n);
      if (!current() || !this.view) return;
      this.view = {
        ...this.view,
        detail: { ...this.view.detail, changes: r.changes, artifacts: r.artifacts, extras_loaded: true },
      };
    } catch (e) {
      if (current()) this.extrasError = loadErrorText(e);
    } finally {
      if (current()) this.extrasLoading = false;
    }
  }
}
