<script lang="ts">
  // Post-run outcomes & workflows card (OT-17.07, OT-17.17, OT-17.18, OT-17.19, OT-17.24):
  // - Changed-test restart offer preserving exact run parameters
  // - Per-test rerun commands generated from structured test results
  // - Compound run child-termination summary after stop
  // - Benchmark distribution diff across toolchain versions
  // - Capture failing scratch run as an isolated, secret-redacted test fixture
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import {
    buildPerTestRerunCommands,
    captureFailingScratchFixture,
    compareBenchmarkDistributions,
    planChangedTestRestart,
    summarizeCompoundStop,
    type BenchmarkSamplesInput,
    type CompoundChildOutcome,
    type FailingScratchRunInput,
    type RunConfigLike,
    type TestCaseResultLike,
  } from '../ideRunDebugEnv';

  interface Props {
    runConfig: RunConfigLike;
    testResults?: readonly TestCaseResultLike[];
    changedFiles?: readonly string[];
    compoundChildren?: readonly CompoundChildOutcome[];
    baselineBenchmarks?: readonly BenchmarkSamplesInput[];
    candidateBenchmarks?: readonly BenchmarkSamplesInput[];
    failingScratch?: FailingScratchRunInput | null;
    onrestartchanged?: (nextConfig: RunConfigLike) => void;
    onreruntest?: (nextConfig: RunConfigLike) => void;
    onexportfixture?: (path: string, testSource: string, manifestJson: string) => void;
  }

  let {
    runConfig,
    testResults = [],
    changedFiles = [],
    compoundChildren = [],
    baselineBenchmarks = [],
    candidateBenchmarks = [],
    failingScratch = null,
    onrestartchanged,
    onreruntest,
    onexportfixture,
  }: Props = $props();

  const restartOffer = $derived(
    planChangedTestRestart(runConfig, testResults, changedFiles),
  );

  const perTestCommands = $derived(
    buildPerTestRerunCommands(runConfig, testResults),
  );

  const compoundReport = $derived(
    compoundChildren.length > 0
      ? summarizeCompoundStop(runConfig.id, runConfig.name, compoundChildren)
      : null,
  );

  const benchmarkDiffs = $derived(
    baselineBenchmarks.length > 0 && candidateBenchmarks.length > 0
      ? compareBenchmarkDistributions(baselineBenchmarks, candidateBenchmarks)
      : [],
  );

  const scratchFixture = $derived(
    failingScratch ? captureFailingScratchFixture(failingScratch) : null,
  );

  function fmtNs(ns: number): string {
    if (ns >= 1_000_000) return `${(ns / 1_000_000).toFixed(2)} ms`;
    if (ns >= 1_000) return `${(ns / 1_000).toFixed(2)} µs`;
    return `${ns.toFixed(0)} ns`;
  }
</script>

<section class="roc-root" aria-label="Run outcomes and actions" data-testid="ide-run-outcomes-card">
  {#if restartOffer}
    <div class="roc-card roc-accent" data-testid="ide-changed-test-restart">
      <div class="roc-head">
        <div class="roc-head-left">
          <Icon name="refresh" size={14} />
          <span class="roc-title">Changed tests detected</span>
          <Badge tone="info" label={`${restartOffer.matchedTestNames.length || restartOffer.changedFiles.length} affected`} />
        </div>
        {#if onrestartchanged}
          <button
            type="button"
            class="btn small primary"
            onclick={() => onrestartchanged(restartOffer.restartConfig)}
            data-testid="ide-restart-changed-btn"
          >
            <Icon name="play" size={12} /><span>Restart with same params</span>
          </button>
        {/if}
      </div>
      <p class="roc-copy">{restartOffer.summary}</p>
    </div>
  {/if}

  {#if compoundReport}
    <div class="roc-card" data-testid="ide-compound-stop-report">
      <div class="roc-head">
        <div class="roc-head-left">
          <Icon name="square" size={14} />
          <span class="roc-title">Compound stop — {compoundReport.compoundConfigName}</span>
          <Badge
            tone={compoundReport.allStopped ? 'ok' : 'bad'}
            label={compoundReport.allStopped ? 'All children stopped' : `${compoundReport.stragglerCount} still running`}
          />
        </div>
      </div>
      <p class="roc-copy">{compoundReport.summary}</p>
      <div class="roc-list">
        {#each compoundReport.children as child (child.configId)}
          <div class="roc-row">
            <span class="roc-name mono" dir="ltr">{child.configName}</span>
            <span class="roc-dim mono" dir="ltr">{child.pid ? `PID ${child.pid}` : 'no PID'}</span>
            <Badge
              tone={child.status === 'still_running' ? 'bad' : child.status === 'force_killed' ? 'warn' : 'ok'}
              variant="outline"
              label={child.status.replace(/_/g, ' ')}
            />
          </div>
        {/each}
      </div>
    </div>
  {/if}

  {#if perTestCommands.length > 0}
    <div class="roc-card" data-testid="ide-per-test-reruns">
      <div class="roc-head">
        <div class="roc-head-left">
          <Icon name="terminal" size={14} />
          <span class="roc-title">Per-test rerun commands</span>
        </div>
      </div>
      <div class="roc-list">
        {#each perTestCommands as cmd (cmd.rowKey)}
          <div class="roc-row">
            <span class="roc-name mono" dir="ltr" title={cmd.file ? `${cmd.file}${cmd.suite ? `::${cmd.suite}` : ''}::${cmd.testName}` : cmd.testName}>
              {cmd.suite ? `${cmd.suite}::${cmd.testName}` : cmd.testName}
            </span>
            <code class="roc-cmd mono" dir="ltr">{cmd.commandLine}</code>
            <div class="roc-acts">
              <button
                type="button"
                class="icon-btn"
                aria-label={`Copy rerun command for ${cmd.testName}`}
                title={`Copy rerun command for ${cmd.testName}`}
                onclick={() => void copyWithToast(cmd.commandLine, 'rerun command')}
              >
                <Icon name="copy" size={12} />
              </button>
              {#if onreruntest}
                <button
                  type="button"
                  class="icon-btn"
                  aria-label={`Run ${cmd.testName}`}
                  title={`Run ${cmd.testName}`}
                  onclick={() => onreruntest(cmd.runConfig)}
                >
                  <Icon name="play" size={12} />
                </button>
              {/if}
            </div>
          </div>
        {/each}
      </div>
    </div>
  {/if}

  {#if benchmarkDiffs.length > 0}
    <div class="roc-card" data-testid="ide-benchmark-diff">
      <div class="roc-head">
        <div class="roc-head-left">
          <Icon name="chart" size={14} />
          <span class="roc-title">Benchmark distributions across toolchains</span>
        </div>
      </div>
      <div class="roc-list">
        {#each benchmarkDiffs as b (b.benchmarkName)}
          <div class="roc-row">
            <span class="roc-name mono" dir="ltr">{b.benchmarkName}</span>
            <span class="roc-dim mono" dir="ltr">
              {b.baselineToolchain}: {fmtNs(b.baseline.medianNs)} → {b.candidateToolchain}: {fmtNs(b.candidate.medianNs)} ({b.medianDeltaPct >= 0 ? '+' : ''}{b.medianDeltaPct.toFixed(1)}%)
            </span>
            <Badge
              tone={b.verdict === 'improved' ? 'ok' : b.verdict === 'regressed' ? 'bad' : 'neutral'}
              label={b.verdict.replace(/_/g, ' ')}
            />
          </div>
        {/each}
      </div>
    </div>
  {/if}

  {#if scratchFixture}
    <div class="roc-card" data-testid="ide-scratch-fixture-card">
      <div class="roc-head">
        <div class="roc-head-left">
          <Icon name="flask" size={14} />
          <span class="roc-title">Capture failing scratch as isolated fixture</span>
          <Badge tone="bad" variant="outline" label={`exit ${scratchFixture.reproducesExitCode}`} />
          {#if scratchFixture.redactedEnvKeys.length > 0}
            <Badge tone="warn" variant="outline" label={`${scratchFixture.redactedEnvKeys.length} secret stripped`} />
          {/if}
        </div>
        {#if onexportfixture}
          <button
            type="button"
            class="btn small"
            onclick={() => onexportfixture(scratchFixture.suggestedTestPath, scratchFixture.testSource, scratchFixture.manifestJson)}
            data-testid="ide-export-scratch-fixture"
          >
            <Icon name="file" size={12} /><span>Save {scratchFixture.suggestedTestPath}</span>
          </button>
        {/if}
      </div>
      <pre class="roc-code mono" dir="ltr">{scratchFixture.testSource}</pre>
    </div>
  {/if}
</section>

<style>
  .roc-root { display: flex; flex-direction: column; gap: 10px; }
  .roc-card { display: flex; flex-direction: column; gap: 8px; padding: 10px 12px; border-radius: var(--radius-m); border: 1px solid var(--border); background: var(--surface-2); }
  .roc-accent { border-color: var(--accent-line); background: var(--accent-faint); }
  .roc-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; flex-wrap: wrap; }
  .roc-head-left { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
  .roc-title { font-size: var(--fs-s); font-weight: 600; color: var(--text); }
  .roc-copy { margin: 0; font-size: var(--fs-xs); color: var(--text-dim); }
  .roc-list { display: flex; flex-direction: column; gap: 4px; }
  .roc-row { display: grid; grid-template-columns: minmax(120px, 0.8fr) minmax(140px, 1.4fr) auto; align-items: center; gap: 8px; padding: 4px 6px; border-radius: var(--radius-s); background: var(--surface); }
  .roc-name { font-size: var(--fs-xs); color: var(--text); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .roc-cmd { font-size: var(--fs-xs); color: var(--accent-text); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .roc-dim { font-size: var(--fs-xs); color: var(--text-dim); }
  .roc-acts { display: flex; align-items: center; gap: 4px; }
  .roc-code { margin: 0; padding: 8px; border-radius: var(--radius-s); background: var(--surface); font-size: var(--fs-xs); overflow-x: auto; }
</style>
