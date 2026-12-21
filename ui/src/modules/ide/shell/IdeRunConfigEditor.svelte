<script module lang="ts">
  import { ide, type IdeRunConfig } from '../ideStore.svelte';
  import { draftDefaultsForTab, targetFieldCopy, visibleRunConfigFields, type RunConfigField } from './ideRunConfigForm';

  export interface ConfigDraft {
    id: string;
    name: string;
    runner: string;
    target_path: string;
    command: string;
    test_filter: string;
    buildFlagsText: string;
    argsText: string;
    cwd: string;
    env_file: string;
    sdk_path: string;
    inherit_shell_env: boolean;
    before_launch: string;
    maven_profiles: string[];
    spring_profiles: string[];
    skip_tests: boolean;
    offline: boolean;
    autoDetected: boolean;
    overrides: { rowId: string; key: string; value: string }[];
  }

  export const RUNNER_OPTIONS: readonly { value: string; label: string; short: string; eco: string }[] = [
    { value: 'go_test', label: 'Go · go test', short: 'go test', eco: 'go' },
    { value: 'go_run', label: 'Go · go run', short: 'go run', eco: 'go' },
    { value: 'go_build', label: 'Go · go build', short: 'go build', eco: 'go' },
    { value: 'java_junit', label: 'Java · JUnit', short: 'JUnit', eco: 'java' },
    { value: 'java_main', label: 'Java · Java Main', short: 'Java', eco: 'java' },
    { value: 'maven', label: 'Java · Maven', short: 'Maven', eco: 'java' },
    { value: 'gradle', label: 'Java · Gradle', short: 'Gradle', eco: 'java' },
    { value: 'cargo_test', label: 'Rust · cargo test', short: 'cargo test', eco: 'rust' },
    { value: 'cargo_run', label: 'Rust · cargo run', short: 'cargo run', eco: 'rust' },
    { value: 'zig_build', label: 'Zig · zig build', short: 'zig build', eco: 'zig' },
    { value: 'zig_run', label: 'Zig · zig run', short: 'zig run', eco: 'zig' },
    { value: 'zig_test', label: 'Zig · zig test', short: 'zig test', eco: 'zig' },
    { value: 'cmake', label: 'C/C++ · CMake', short: 'CMake', eco: 'cpp' },
    { value: 'ctest', label: 'C/C++ · CTest', short: 'CTest', eco: 'cpp' },
    { value: 'cpp_run', label: 'C/C++ · Binary / File', short: 'C/C++', eco: 'cpp' },
    { value: 'make', label: 'C/C++ · Make', short: 'Make', eco: 'cpp' },
    { value: 'meson', label: 'C/C++ · Meson', short: 'Meson', eco: 'cpp' },
    { value: 'unreal', label: 'Unreal Engine · UBT / Editor', short: 'Unreal', eco: 'cpp' },
    { value: 'dotnet_build', label: '.NET · dotnet build', short: 'dotnet build', eco: 'dotnet' },
    { value: 'dotnet_run', label: '.NET · dotnet run', short: 'dotnet run', eco: 'dotnet' },
    { value: 'dotnet_test', label: '.NET · dotnet test', short: 'dotnet test', eco: 'dotnet' },
    { value: 'unity_attach', label: 'Unity · Attach Editor', short: 'Unity', eco: 'dotnet' },
    { value: 'xcode', label: 'Apple · Xcode / Simulator', short: 'Xcode', eco: 'swift' },
    { value: 'node', label: 'JS/TS · Node file', short: 'Node', eco: 'node' },
    { value: 'npm', label: 'JS/TS · npm script', short: 'npm', eco: 'node' },
    { value: 'vitest', label: 'JS/TS · Vitest', short: 'Vitest', eco: 'node' },
    { value: 'jest', label: 'JS/TS · Jest', short: 'Jest', eco: 'node' },
    { value: 'playwright', label: 'Web · Playwright E2E', short: 'Playwright', eco: 'node' },
    { value: 'karma', label: 'Angular / Karma Test', short: 'Karma', eco: 'node' },
    { value: 'pytest', label: 'Python · pytest', short: 'pytest', eco: 'python' },
    { value: 'python', label: 'Python · Python file', short: 'Python', eco: 'python' },
    { value: 'shell', label: 'Shell · Script (.sh / .zsh)', short: 'sh', eco: 'shell' },
    { value: 'custom', label: 'Shell · Custom command', short: 'Shell', eco: 'shell' },
  ];

  /** A new configuration starts from the active tab: its runner, name and file. */
  export function emptyConfigDraft(tab: Parameters<typeof draftDefaultsForTab>[0] = ide.activeTab): ConfigDraft {
    const start = draftDefaultsForTab(tab);
    return {
      id: '', name: start.name, runner: start.runner, target_path: start.target_path, command: '',
      test_filter: '', buildFlagsText: '', argsText: '', cwd: '', env_file: '',
      sdk_path: '', inherit_shell_env: true, before_launch: '',
      maven_profiles: [], spring_profiles: [], skip_tests: false, offline: false,
      autoDetected: false, overrides: [],
    };
  }
</script>

<script lang="ts">
  import { announceShown } from '../../../lib/announce.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import Icon from '../../../lib/components/Icon.svelte';
  import ListPane from '../../../lib/components/side/ListPane.svelte';
  import SideRow from '../../../lib/components/side/SideRow.svelte';
  import SideSection from '../../../lib/components/side/SideSection.svelte';
  import PathField from '../../../lib/components/PathField.svelte';
  import Switch from '../../../lib/components/Switch.svelte';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { plural } from '../../../lib/plural';
  import { splitArgs } from '../../../lib/shellArgs';
  import { toasts } from '../../../lib/toast.svelte';
  import { parseDotenvBlock } from './IdeShellEnvCard.svelte';
  import IdeRunConfigCompare from '../run/IdeRunConfigCompare.svelte';
  import {
    collectPortOccupantsFromSessions,
    extractDebugPortFromArgs,
    type RunConfigLike,
  } from '../ideRunDebugEnv';

  interface Props {
    cfgDraft: ConfigDraft;
    isNewDraft: boolean;
    dotenvPath: string;
    cfgValidationError: string;
    onselect: (cfg: IdeRunConfig) => void;
    onnew: () => void;
    onduplicate: () => void;
    onopentoolchains: () => void;
  }

  let {
    cfgDraft = $bindable(),
    isNewDraft,
    dotenvPath,
    cfgValidationError,
    onselect,
    onnew,
    onduplicate,
    onopentoolchains,
  }: Props = $props();

  const SENSITIVE_KEY_RE = /secret|token|pass|key|auth|pwd|cred/i;

  let cfgPasteOpen = $state(false);
  let cfgPasteRaw = $state('');
  let revealedOverrides = $state<Record<string, boolean>>({});
  // null = follow the draft (open when an advanced field has a value); a click pins it.
  let advancedPinned = $state<boolean | null>(null);
  let advancedFor = $state('');
  let compareConfigId = $state('');

  const draftArgs = $derived(splitArgs(cfgDraft.argsText));
  const draftBuildFlags = $derived(splitArgs(cfgDraft.buildFlagsText));
  const draftEnvOverrides = $derived.by(() => {
    const map: Record<string, string> = {};
    for (const o of cfgDraft.overrides) {
      const k = o.key.trim();
      if (k) map[k] = o.value;
    }
    return map;
  });

  const primaryCompareConfig = $derived<RunConfigLike>({
    id: cfgDraft.id || 'draft',
    name: cfgDraft.name || 'Current configuration',
    runner: cfgDraft.runner,
    command: cfgDraft.command || null,
    args: draftArgs,
    build_flags: draftBuildFlags,
    cwd: cfgDraft.cwd || null,
    env_overrides: draftEnvOverrides,
    env_file: cfgDraft.env_file || null,
    inherit_shell_env: cfgDraft.inherit_shell_env,
    sdk_path: cfgDraft.sdk_path || null,
    before_launch: cfgDraft.before_launch || null,
    target_path: cfgDraft.target_path || null,
    test_filter: cfgDraft.test_filter || null,
    maven_profiles: cfgDraft.maven_profiles,
    spring_profiles: cfgDraft.spring_profiles,
    skip_tests: cfgDraft.skip_tests,
    offline: cfgDraft.offline,
  });

  const comparableConfigs = $derived(
    ide.runConfigs.filter((c) => c.id !== cfgDraft.id),
  );

  const secondaryCompareConfig = $derived<RunConfigLike | null>(
    comparableConfigs.find((c) => c.id === compareConfigId) ?? null,
  );

  const draftLaunchPort = $derived(extractDebugPortFromArgs(draftArgs));
  const livePortOccupants = $derived(collectPortOccupantsFromSessions(ide.debugSessions));

  function reassignDraftPort(nextPort: number): void {
    const curPort = draftLaunchPort;
    if (curPort != null) {
      cfgDraft.argsText = cfgDraft.argsText.replace(new RegExp(`(:|=|\\s)${curPort}\\b`), `$1${nextPort}`);
    } else {
      cfgDraft.argsText = `${cfgDraft.argsText.trim()} --port ${nextPort}`.trim();
    }
    toasts.info(`Switched debug port to ${nextPort}`);
  }

  const savedConfigs = $derived(ide.runConfigs.filter((c) => !c.auto_detected));
  const detectedConfigs = $derived(ide.runConfigs.filter((c) => c.auto_detected));
  const cfgRunnerEco = $derived(RUNNER_OPTIONS.find((r) => r.value === cfgDraft.runner)?.eco ?? 'go');

  const cfgSdkOptions = $derived.by(() => {
    const found = ide.toolchains.find((t) => t.ecosystem === cfgRunnerEco);
    return (found?.installed ?? []).map((sdk) => ({
      label: `${sdk.version} (${sdk.source})`,
      value: cfgRunnerEco === 'rust' ? sdk.version : sdk.path,
    }));
  });

  const fields = $derived(visibleRunConfigFields(cfgDraft.runner, cfgDraft));
  const targetCopy = $derived(targetFieldCopy(cfgDraft.runner));
  // "Advanced" opens by itself when something in it is set (also when a runner
  // switch moves a value there) and stays open while it is edited or cleared.
  $effect(() => {
    const key = `${cfgDraft.id}|${isNewDraft}`;
    const auto = fields.advancedOpen;
    if (key !== advancedFor) { advancedFor = key; advancedPinned = auto ? true : null; return; }
    if (auto && advancedPinned === null) advancedPinned = true;
  });
  const advancedOpen = $derived(advancedPinned ?? fields.advancedOpen);

  function runnerShortLabel(runner: string): string {
    return RUNNER_OPTIONS.find((r) => r.value === runner)?.short ?? runner;
  }

  function addOverrideRow(): void {
    cfgDraft.overrides = [
      ...cfgDraft.overrides,
      { rowId: `ov-${Date.now()}-${cfgDraft.overrides.length}`, key: '', value: '' },
    ];
  }

  function removeOverrideRow(rowId: string): void {
    cfgDraft.overrides = cfgDraft.overrides.filter((r) => r.rowId !== rowId);
  }

  function duplicateOverrideRow(idx: number): void {
    const src = cfgDraft.overrides[idx];
    if (!src) return;
    const copy = { rowId: `ov-dup-${Date.now()}-${idx}`, key: `${src.key}_COPY`, value: src.value };
    cfgDraft.overrides = [...cfgDraft.overrides.slice(0, idx + 1), copy, ...cfgDraft.overrides.slice(idx + 1)];
  }

  function moveOverrideRow(idx: number, delta: -1 | 1): void {
    const next = idx + delta;
    if (next < 0 || next >= cfgDraft.overrides.length) return;
    const list = [...cfgDraft.overrides];
    [list[idx], list[next]] = [list[next], list[idx]];
    cfgDraft.overrides = list;
  }

  function copyOverridesAsDotenv(): void {
    const text = cfgDraft.overrides
      .filter((o) => o.key.trim())
      .map((o) => `${o.key.trim()}=${/\s/.test(o.value) ? JSON.stringify(o.value) : o.value}`)
      .join('\n');
    if (text) void copyWithToast(text, '.env overrides');
  }

  function openOverrideMenu(e: MouseEvent, idx: number, rowId: string): void {
    ctxMenu.showAt(
      e.currentTarget as HTMLElement,
      [
        { label: 'Duplicate row', icon: 'copy', action: () => duplicateOverrideRow(idx) },
        { label: 'Move up', icon: 'arrowUp', disabled: idx === 0, action: () => moveOverrideRow(idx, -1) },
        { label: 'Move down', icon: 'arrowDown', disabled: idx === cfgDraft.overrides.length - 1, action: () => moveOverrideRow(idx, 1) },
        { separator: true },
        { label: 'Delete row', icon: 'trash', action: () => removeOverrideRow(rowId) },
      ],
      { align: 'end' },
    );
  }

  function applyCfgPastedEnv(): void {
    const items = parseDotenvBlock(cfgPasteRaw);
    if (items.length === 0) return;
    const map = new Map(cfgDraft.overrides.map((r) => [r.key.trim(), r]));
    for (let i = 0; i < items.length; i++) {
      const { key, value } = items[i];
      const existing = map.get(key);
      if (existing) existing.value = value;
      else map.set(key, { rowId: `ov-paste-${Date.now()}-${i}`, key, value });
    }
    cfgDraft.overrides = Array.from(map.values());
    cfgPasteRaw = '';
    cfgPasteOpen = false;
    toasts.success(`Imported ${plural(items.length, 'override')}`);
  }
</script>

<div class="env-cfg-layout" role="tabpanel" id="ide-env-panel-configs" aria-labelledby="ide-env-tab-configs">
  <!-- The configurations are a list (the shared pane, rows and keyboard walk):
       New is its one action, Duplicate under its ⋯. -->
  <div class="env-cfg-rail">
    <ListPane
      name="Configurations"
      count={savedConfigs.length + detectedConfigs.length}
      primary={{ icon: 'plus', label: 'New configuration', onclick: onnew }}
      menu={cfgDraft.name ? () => [{ label: 'Duplicate Configuration', icon: 'copy', action: onduplicate }] : undefined}
    >
      {#if savedConfigs.length === 0 && detectedConfigs.length === 0}
        <p class="env-empty-note">No configurations yet — fill in the form to create your first one.</p>
      {:else}
        {#each savedConfigs as cfg (cfg.id)}
          <SideRow title={cfg.name} selected={!isNewDraft && cfgDraft.id === cfg.id} onclick={() => onselect(cfg)}>
            {#snippet trailing()}{runnerShortLabel(cfg.runner)}{/snippet}
          </SideRow>
        {/each}
        {#if detectedConfigs.length > 0}
          <SideSection title="Auto-detected" count={detectedConfigs.length}>
            {#each detectedConfigs as cfg (cfg.id)}
              <SideRow title={cfg.name} selected={ide.selectedConfigId === cfg.id && cfgDraft.autoDetected} onclick={() => onselect(cfg)}>
                {#snippet trailing()}{runnerShortLabel(cfg.runner)}{/snippet}
              </SideRow>
            {/each}
          </SideSection>
        {/if}
      {/if}
    </ListPane>
  </div>

  <div class="env-cfg-editor">
    <div class="env-sdk-grid">
      <div class="field">
        <label for="cfg-name">Configuration name</label>
        <input id="cfg-name" class="input" type="text" dir="auto" placeholder="e.g. Go package tests" bind:value={cfgDraft.name} />
      </div>
      <div class="field">
        <label for="cfg-runner">Runner</label>
        <select id="cfg-runner" class="input" bind:value={cfgDraft.runner} data-testid="ide-cfg-runner">
          {#each RUNNER_OPTIONS as opt (opt.value)}<option value={opt.value}>{opt.label}</option>{/each}
        </select>
      </div>
    </div>

    {#snippet fieldFor(f: RunConfigField)}
      {#if f === 'target'}
        <div class="field" data-testid="ide-cfg-field-target">
          <label for="cfg-target">{targetCopy.label}</label>
          <input id="cfg-target" class="input" type="text" dir="ltr" placeholder={targetCopy.placeholder} bind:value={cfgDraft.target_path} />
        </div>
      {:else if f === 'command'}
        <div class="field" data-testid="ide-cfg-field-command">
          <label for="cfg-cmd">Command</label>
          <input id="cfg-cmd" class="input" type="text" dir="ltr" placeholder="make integration-test" bind:value={cfgDraft.command} />
        </div>
      {:else if f === 'test_filter'}
        <div class="field" data-testid="ide-cfg-field-test_filter">
          <label for="cfg-filter">Test filter / pattern</label>
          <input id="cfg-filter" class="input" type="text" dir="ltr" placeholder="TestAdd or -k test_auth" bind:value={cfgDraft.test_filter} />
        </div>
      {:else if f === 'args'}
        <div class="field" data-testid="ide-cfg-field-args">
          <label for="cfg-args">Program arguments</label>
          <input id="cfg-args" class="input" type="text" dir="ltr" placeholder="--verbose --port 8080" bind:value={cfgDraft.argsText} />
        </div>
      {:else if f === 'cwd'}
        <div class="field" data-testid="ide-cfg-field-cwd">
          <label for="cfg-cwd">Working directory</label>
          <PathField bind:value={cfgDraft.cwd} start={ide.target.root} disabled={ide.target.kind === 'ssh'}>
            <input id="cfg-cwd" class="input" type="text" dir="ltr" placeholder={ide.target.root || 'Workspace root'} bind:value={cfgDraft.cwd} />
          </PathField>
        </div>
      {:else if f === 'build_flags'}
        <div class="field" data-testid="ide-cfg-field-build_flags">
          <label for="cfg-build-flags">Build / tool flags</label>
          <input id="cfg-build-flags" class="input" type="text" dir="ltr" placeholder="-race -v or --release" bind:value={cfgDraft.buildFlagsText} />
        </div>
      {:else if f === 'sdk'}
        <div class="field" data-testid="ide-cfg-field-sdk">
          <label for="cfg-sdk-path">SDK / toolchain override</label>
          <div class="env-inline-bar">
            <input id="cfg-sdk-path" class="input" type="text" dir="ltr" list="cfg-sdk-datalist" placeholder="Project default SDK" bind:value={cfgDraft.sdk_path} />
            <button type="button" class="btn small" title="Download or manage SDK versions" onclick={onopentoolchains} data-testid="ide-cfg-open-toolchains">
              <Icon name="download" size={12} />
              SDKs…
            </button>
          </div>
          <datalist id="cfg-sdk-datalist">
            {#each cfgSdkOptions as opt (opt.value)}<option value={opt.value}>{opt.label}</option>{/each}
          </datalist>
        </div>
      {:else if f === 'env_file'}
        <div class="field" data-testid="ide-cfg-field-env_file">
          <label for="cfg-env-file">.env file</label>
          <input id="cfg-env-file" class="input" type="text" dir="ltr" list="cfg-dotenv-datalist" placeholder={dotenvPath || '.env'} bind:value={cfgDraft.env_file} />
          <datalist id="cfg-dotenv-datalist">
            {#each ide.dotenvFiles as df (df)}<option value={df}>{df}</option>{/each}
          </datalist>
        </div>
      {:else if f === 'before_launch'}
        <div class="field" data-testid="ide-cfg-field-before_launch">
          <label for="cfg-before">Before launch command</label>
          <input id="cfg-before" class="input" type="text" dir="ltr" placeholder="go generate ./..." bind:value={cfgDraft.before_launch} />
        </div>
      {:else if f === 'inherit_shell_env'}
        <div class="env-shell-switch env-span" data-testid="ide-cfg-field-inherit_shell_env">
          <Switch
            checked={cfgDraft.inherit_shell_env}
            label="Inherit login shell environment (~/.zshrc, ~/.zshenv)"
            onchange={(next) => (cfgDraft.inherit_shell_env = next)}
          />
        </div>
      {/if}
    {/snippet}

    <div class="env-sdk-grid">
      {#each fields.primary as f (f)}{@render fieldFor(f)}{/each}
    </div>

    <div class="env-adv">
      <button
        type="button"
        class="env-adv-toggle"
        aria-expanded={advancedOpen}
        aria-controls="ide-cfg-advanced"
        onclick={() => (advancedPinned = !advancedOpen)}
        data-testid="ide-cfg-advanced-toggle"
      >
        <Icon name={advancedOpen ? 'chevronDown' : 'chevronRight'} size={12} noflip />
        Advanced
      </button>
      {#if advancedOpen}
        <div id="ide-cfg-advanced" class="env-sdk-grid" data-testid="ide-cfg-advanced">
          {#each fields.advanced as f (f)}{@render fieldFor(f)}{/each}
        </div>
      {/if}
    </div>

    <div class="env-ovr-box">
      <div class="env-rail-head">
        <span class="env-sec-title">Environment variables</span>
        <div class="env-vars-btns">
          {#if cfgDraft.overrides.some((o) => o.key.trim())}
            <button type="button" class="btn small ghost" onclick={copyOverridesAsDotenv} title="Copy overrides as KEY=VALUE .env block">
              <Icon name="copy" size={12} />
              Copy as .env
            </button>
          {/if}
          <button type="button" class="btn small ghost" aria-expanded={cfgPasteOpen} onclick={() => (cfgPasteOpen = !cfgPasteOpen)} data-testid="ide-cfg-paste-env-btn">
            <Icon name="file" size={12} />
            Paste .env…
          </button>
          <button type="button" class="btn small" onclick={addOverrideRow}>
            <Icon name="plus" size={12} />
            Add override
          </button>
        </div>
      </div>

      {#if cfgPasteOpen}
        <div class="env-paste-inline">
          <textarea
            class="input env-paste-ta"
            rows="3"
            dir="ltr"
            aria-label="Paste KEY=VALUE environment overrides"
            placeholder={'GO_DEBUGGING_PARAMS="--headless"\nENV=local'}
            bind:value={cfgPasteRaw}
          ></textarea>
          <div class="env-paste-actions">
            <button type="button" class="btn small ghost" onclick={() => { cfgPasteOpen = false; cfgPasteRaw = ''; }}>Cancel</button>
            <button type="button" class="btn small primary" disabled={!cfgPasteRaw.trim()} onclick={applyCfgPastedEnv}>Import</button>
          </div>
        </div>
      {/if}

      {#if cfgDraft.overrides.length > 0}
        <div class="env-var-list">
          {#each cfgDraft.overrides as ov, idx (ov.rowId)}
            {@const isSensitive = SENSITIVE_KEY_RE.test(ov.key)}
            {@const revealed = Boolean(revealedOverrides[ov.rowId])}
            <div class="env-ovr-row">
              <input class="input env-key-in" type="text" dir="ltr" aria-label="Override variable name" placeholder="KEY" bind:value={ov.key} />
              <input
                class="input env-val-in"
                type={isSensitive && !revealed ? 'password' : 'text'}
                dir="ltr"
                autocomplete="off"
                aria-label="Override value"
                placeholder="Value"
                bind:value={ov.value}
              />
              {#if isSensitive}
                <button
                  type="button"
                  class="icon-btn"
                  aria-label={revealed ? 'Hide sensitive value' : 'Reveal sensitive value'}
                  title={revealed ? 'Hide value' : 'Reveal value'}
                  onclick={() => (revealedOverrides = { ...revealedOverrides, [ov.rowId]: !revealed })}
                >
                  <Icon name={revealed ? 'eyeOff' : 'eye'} size={13} />
                </button>
              {/if}
              <button
                type="button"
                class="icon-btn"
                aria-label="Row actions for {ov.key || 'override'}"
                title="Duplicate, move, or delete row"
                aria-haspopup="menu"
                onclick={(e) => openOverrideMenu(e, idx, ov.rowId)}
              >
                <Icon name="more" size={13} />
              </button>
            </div>
          {/each}
        </div>
      {/if}
    </div>

    {#if cfgValidationError}
      <div class="env-err" use:announceShown={{ text: cfgValidationError, assertive: true }}>{cfgValidationError}</div>
    {/if}

    <div class="env-compare-wrap" data-testid="ide-cfg-diagnostics-wrap">
      {#if comparableConfigs.length > 0}
        <div class="env-compare-bar">
          <label for="cfg-compare-with" class="env-sec-title">Compare with configuration</label>
          <select
            id="cfg-compare-with"
            class="input env-compare-sel"
            bind:value={compareConfigId}
            data-testid="ide-cfg-compare-select"
          >
            <option value="">None (show inherited env &amp; pre-launch checks only)</option>
            {#each comparableConfigs as c (c.id)}
              <option value={c.id}>{c.name} ({runnerShortLabel(c.runner)})</option>
            {/each}
          </select>
        </div>
      {/if}
      <IdeRunConfigCompare
        primaryConfig={primaryCompareConfig}
        secondaryConfig={secondaryCompareConfig}
        projectEnvVars={ide.projectEnv?.env_vars ?? []}
        shellEnv={ide.shellEnv?.vars ?? {}}
        target={ide.target}
        launchPort={draftLaunchPort}
        portOccupants={livePortOccupants}
        onreassignport={reassignDraftPort}
      />
    </div>
  </div>
</div>

<style>
  .env-cfg-layout { display: grid; grid-template-columns: 230px minmax(0, 1fr); gap: 14px; padding-block-start: 4px; min-inline-size: 0; }
  /* The list pane in a card: its edge is the card's border. */
  .env-cfg-rail { display: flex; flex-direction: column; min-inline-size: 0; max-block-size: 440px; border-radius: var(--radius-m); border: 1px solid var(--border); overflow: hidden; }
  .env-cfg-rail :global(.side-list) { border-inline-end: 0; }
  .env-rail-head { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px; }
  .env-vars-btns { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; }
  .env-sec-title { margin: 0; font-size: var(--fs-s); font-weight: 600; color: var(--text); }
  .env-empty-note { margin: 0; padding: 8px; font-size: var(--fs-xs); color: var(--text-dim); }
  .env-cfg-editor { display: flex; flex-direction: column; gap: 6px; min-inline-size: 0; }
  .env-sdk-grid { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 10px; }
  .env-inline-bar { display: flex; align-items: center; gap: 8px; }
  .env-inline-bar input { flex: 1; min-inline-size: 0; }
  .env-shell-switch { display: flex; align-items: center; gap: 8px; padding-block: 4px; }
  .env-span { grid-column: 1 / -1; }
  .env-adv { display: flex; flex-direction: column; gap: 6px; }
  .env-adv-toggle {
    display: inline-flex; align-items: center; gap: 4px; align-self: flex-start; padding-block: 4px; padding-inline: 2px;
    border: 0; background: transparent; color: var(--text-dim); font-size: var(--fs-xs); font-weight: 600; cursor: pointer;
  }
  .env-adv-toggle:hover { color: var(--text); }
  .env-adv-toggle:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 2px; border-radius: var(--radius-s); }
  .env-ovr-box {
    display: flex; flex-direction: column; gap: 8px; padding: 12px;
    border-radius: var(--radius-m); background: var(--surface-2); border: 1px solid var(--border);
  }
  .env-paste-inline { display: flex; flex-direction: column; gap: 6px; }
  .env-paste-ta { font-family: var(--font-mono); font-size: var(--fs-xs); resize: vertical; }
  .env-paste-actions { display: flex; justify-content: flex-end; gap: 6px; }
  .env-var-list { display: flex; flex-direction: column; gap: 6px; }
  .env-ovr-row { display: flex; align-items: center; gap: 8px; min-inline-size: 0; }
  .env-key-in { flex: 0 1 180px; min-inline-size: 120px; font-family: var(--font-mono); }
  .env-val-in { flex: 1; min-inline-size: 0; }
  .env-err { font-size: var(--fs-xs); color: var(--danger); }
  .env-compare-wrap { display: flex; flex-direction: column; gap: 8px; margin-block-start: 6px; }
  .env-compare-bar { display: flex; align-items: center; justify-content: space-between; gap: 8px; flex-wrap: wrap; }
  .env-compare-sel { max-inline-size: 280px; font-size: var(--fs-xs); }

  @media (max-width: 640px) {
    /* minmax(0, …): a 1fr track's floor is its widest child, and the runner
       select's longest option pushed the form 28 px past a 320 px phone. */
    .env-sdk-grid, .env-cfg-layout { grid-template-columns: minmax(0, 1fr); }
    .env-cfg-editor :is(.field, select, input) { min-inline-size: 0; max-inline-size: 100%; }
    .env-ovr-row { flex-wrap: wrap; }
  }
</style>
