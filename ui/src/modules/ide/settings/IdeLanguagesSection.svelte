<script lang="ts">
  // Languages & Frameworks sections (`Go`, `Java`, `Node/TS`, `Python`, `Rust`,
  // `Shell`, `JSON & Schemas`, `CSV Formats`) modeled on GoLand & IntelliJ IDEA.
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import Switch from '../../../lib/components/Switch.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { ide, type IdeDetectedSdk, type IdeInstalledSdk } from '../ideStore.svelte';
  import { ideSettings } from './ideSettingsStore.svelte';

  const FolderPickerLazy = lazyComponent(() => import('../../../lib/components/FolderPicker.svelte'));

  interface Props { section: string; onnavigate: (id: string) => void }
  let { section, onnavigate }: Props = $props();

  let pickerEco = $state<string | null>(null);
  let creatingVenv = $state(false);

  const goEco = $derived(ide.toolchains.find((e) => e.ecosystem === 'go') ?? null);
  const javaEco = $derived(ide.toolchains.find((e) => e.ecosystem === 'java') ?? null);
  const kotlinEco = $derived(ide.toolchains.find((e) => e.ecosystem === 'kotlin') ?? null);
  const nodeEco = $derived(ide.toolchains.find((e) => e.ecosystem === 'node') ?? null);
  const pyEco = $derived(ide.toolchains.find((e) => e.ecosystem === 'python') ?? null);
  const rustEco = $derived(ide.toolchains.find((e) => e.ecosystem === 'rust') ?? null);
  const zigEco = $derived(ide.toolchains.find((e) => e.ecosystem === 'zig') ?? null);
  const cppEco = $derived(ide.toolchains.find((e) => e.ecosystem === 'cpp') ?? null);
  const dotnetEco = $derived(ide.toolchains.find((e) => e.ecosystem === 'dotnet') ?? null);
  const goDetected = $derived(ide.detectedSdks.filter((d) => d.ecosystem === 'go'));
  const zigDetected = $derived(ide.detectedSdks.filter((d) => d.ecosystem === 'zig'));
  const cppDetected = $derived(ide.detectedSdks.filter((d) => d.ecosystem === 'cpp'));
  const dotnetDetected = $derived(ide.detectedSdks.filter((d) => d.ecosystem === 'dotnet'));
  const javaDetected = $derived(ide.detectedSdks.filter((d) => d.ecosystem === 'java'));
  const kotlinDetected = $derived(ide.detectedSdks.filter((d) => d.ecosystem === 'kotlin'));
  const gopathVal = $derived(ide.shellEnv?.vars?.GOPATH || ide.effectiveEnv?.GOPATH || '~/go');
  const goprivateVal = $derived(ide.shellEnv?.vars?.GOPRIVATE || ide.effectiveEnv?.GOPRIVATE || '');
  const isBroken = (s: IdeInstalledSdk): boolean => s.broken === true || s.valid === false;
  const selectedJavaSdkObj = $derived((javaEco?.installed ?? []).find((s) => s.path === ideSettings.envDraft.java_home) ?? null);

  function openGoPlusMenu(e: MouseEvent): void {
    ctxMenu.show(e, [
      { label: 'Local…', icon: 'folder', action: () => (pickerEco = 'go') },
      { label: 'Download…', icon: 'download', action: () => onnavigate('project.sdks') },
    ]);
  }

  function openZigPlusMenu(e: MouseEvent): void {
    ctxMenu.show(e, [
      { label: 'Local…', icon: 'folder', action: () => (pickerEco = 'zig') },
      { label: 'Download…', icon: 'download', action: () => onnavigate('project.sdks') },
    ]);
  }

  function openCppPlusMenu(e: MouseEvent): void {
    const llvm = cppEco?.downloadable[0];
    const items: MenuItem[] = [{ label: 'Add local toolchain…', icon: 'folder', action: () => (pickerEco = 'cpp') }];
    if (llvm) {
      items.push({
        label: `Download LLVM ${llvm.version}…`,
        icon: 'download',
        action: () => void import('../store/ideLlvmInstall').then((m) => m.downloadLlvm(llvm, (p) => ideSettings.patchEnv({ cpp_toolchain: p }))),
      });
    }
    ctxMenu.show(e, items);
  }

  function openKotlinPlusMenu(e: MouseEvent): void {
    ctxMenu.show(e, [
      { label: 'Local KOTLIN_HOME…', icon: 'folder', action: () => (pickerEco = 'kotlin') },
      { label: 'Download Kotlin…', icon: 'download', action: () => onnavigate('project.sdks') },
    ]);
  }

  function openDotnetPlusMenu(e: MouseEvent): void {
    ctxMenu.show(e, [
      { label: 'Local…', icon: 'folder', action: () => (pickerEco = 'dotnet') },
      { label: 'Download…', icon: 'download', action: () => onnavigate('project.sdks') },
    ]);
  }

  async function selectDetected(det: IdeDetectedSdk): Promise<void> {
    const p = det.home_path || det.path || '';
    if (!p) return;
    const reg = await ide.addLocalToolchain(det.ecosystem, p);
    const chosen = reg?.path || p;
    if (det.ecosystem === 'java') ideSettings.patchEnv({ java_home: chosen });
    else if (det.ecosystem === 'kotlin') ideSettings.patchEnv({ kotlin_home: chosen });
    else if (det.ecosystem === 'go') ideSettings.patchEnv({ go_root: chosen });
    else if (det.ecosystem === 'zig') ideSettings.patchEnv({ zig_home: chosen });
    else if (det.ecosystem === 'cpp') ideSettings.patchEnv({ cpp_toolchain: chosen });
    else if (det.ecosystem === 'dotnet') ideSettings.patchEnv({ dotnet_root: chosen });
    toasts.success(`Registered ${det.label || `${det.ecosystem.toUpperCase()} ${det.version}`}`);
  }

  function openJavaSdkMenu(e: MouseEvent): void {
    const anchor = e.currentTarget instanceof HTMLElement ? e.currentTarget : null;
    const items: MenuItem[] = [
      {
        label: '<No SDK>',
        danger: true,
        checked: !ideSettings.envDraft.java_home,
        action: () => ideSettings.patchEnv({ java_home: '' }),
      },
    ];
    if ((javaEco?.installed.length ?? 0) > 0) {
      items.push({ separator: true }, { label: 'Configured SDKs', disabled: true });
      for (const sdk of javaEco?.installed ?? []) {
        const broken = isBroken(sdk);
        items.push({
          label: `JDK ${sdk.version}${broken ? ' [Invalid]' : ''}`,
          hint: sdk.path,
          danger: broken,
          checked: ideSettings.envDraft.java_home === sdk.path,
          action: () => ideSettings.patchEnv({ java_home: sdk.path }),
        });
      }
    }
    items.push(
      { separator: true },
      { label: 'Download JDK…', icon: 'download', action: () => onnavigate('project.sdks') },
      { label: 'Add JDK from disk…', icon: 'folder', action: () => (pickerEco = 'java') },
      { separator: true },
      { label: 'Detected SDKs', disabled: true },
    );
    if (javaDetected.length === 0) {
      items.push({ label: 'No unmanaged host JDKs detected', disabled: true });
    } else {
      for (const det of javaDetected) {
        const detPath = det.home_path || det.path;
        items.push({
          label: det.label || `${det.source || 'OpenJDK'} ${det.version}`,
          hint: detPath,
          action: () => void selectDetected(det),
        });
      }
    }
    ctxMenu.showAt(anchor, items, { align: 'start' });
  }

  async function handlePickedSdk(picked: string): Promise<void> {
    const eco = pickerEco;
    pickerEco = null;
    if (!picked || !eco) return;
    const reg = await ide.addLocalToolchain(eco, picked);
    const val = reg?.path || picked;
    if (eco === 'go') ideSettings.patchEnv({ go_root: val });
    else if (eco === 'java') ideSettings.patchEnv({ java_home: val });
    else if (eco === 'kotlin') ideSettings.patchEnv({ kotlin_home: val });
    else if (eco === 'node') ideSettings.patchEnv({ node_home: val });
    else if (eco === 'zig') ideSettings.patchEnv({ zig_home: val });
    else if (eco === 'cpp') ideSettings.patchEnv({ cpp_toolchain: val });
    else if (eco === 'dotnet') ideSettings.patchEnv({ dotnet_root: val });
    else if (eco === 'python') ideSettings.patchEnv({ python_interpreter: val });
  }

  async function handleCreateVenv(): Promise<void> {
    creatingVenv = true;
    try {
      const res = await ide.createPythonVenv('.venv');
      if (res?.interpreter_path) ideSettings.patchEnv({ python_interpreter: res.interpreter_path });
    } finally { creatingVenv = false; }
  }
</script>

{#if section === 'lang.go'}
  <div class="lg-sec" data-testid="ide-settings-lang-go">
    <div class="lg-card">
      <div class="lg-head-row">
        <span class="lg-title">GOROOT</span>
        {#if goEco?.lsp_status || goEco?.lsp}
          {@const ok = Boolean(goEco.lsp_status?.available ?? goEco.lsp?.installed)}
          <Badge tone={ok ? 'ok' : 'neutral'} variant="outline" label={ok ? 'gopls active' : 'gopls missing'} />
        {/if}
        {#if goEco?.dap_status || goEco?.dap}
          {@const ok = Boolean(goEco.dap_status?.available ?? goEco.dap?.installed)}
          <Badge tone={ok ? 'ok' : 'neutral'} variant="outline" label={ok ? 'dlv active' : 'dlv missing'} />
        {/if}
      </div>

      <div class="goroot-bar">
        <select
          class="input goroot-sel"
          aria-label="GOROOT toolchain"
          value={ideSettings.envDraft.go_root}
          onchange={(e) => ideSettings.patchEnv({ go_root: (e.currentTarget as HTMLSelectElement).value })}
          data-testid="ide-goroot-select"
        >
          <option value="">&lt;Auto-detect from PATH&gt;</option>
          {#each goEco?.installed ?? [] as sdk (sdk.path)}
            <option value={sdk.path}>Go {sdk.version} ({sdk.path}){isBroken(sdk) ? ' [Invalid]' : ''}</option>
          {/each}
          {#each goDetected as det (`det:${det.home_path || det.path}`)}
            <option value={det.home_path || det.path}>{det.label || `Detected Go ${det.version}`} ({det.home_path || det.path})</option>
          {/each}
        </select>
        <button type="button" class="icon-btn goroot-plus" aria-label="Add or download GOROOT" title="Add Local GOROOT or Download Go SDK" onclick={openGoPlusMenu} data-testid="ide-goroot-add-btn">
          <Icon name="plus" size={14} />
        </button>
      </div>

      <div class="lg-kv-grid">
        <div class="lg-kv"><span class="lg-kv-k">GOPATH</span><code class="lg-kv-v" dir="ltr">{gopathVal}</code></div>
        <div class="lg-kv"><span class="lg-kv-k">GOPRIVATE</span><code class="lg-kv-v" dir="ltr">{goprivateVal || '(not set — reload in Shell Environment)'}</code></div>
      </div>
    </div>
  </div>

{:else if section === 'lang.java'}
  <div class="lg-sec" data-testid="ide-settings-lang-java">
    <div class="lg-card">
      <div class="lg-head-row">
        <span class="lg-title">JDK &amp; Classpath</span>
        {#if javaEco?.lsp_status || javaEco?.lsp}
          {@const ok = Boolean(javaEco.lsp_status?.available ?? javaEco.lsp?.installed)}
          <Badge tone={ok ? 'ok' : 'neutral'} variant="outline" label={ok ? 'jdtls active' : 'jdtls missing'} />
        {/if}
      </div>

      <div class="lg-field">
        <span class="lg-lbl" id="java-sdk-lbl">SDK:</span>
        <button
          type="button"
          class="jdk-trigger"
          class:is-broken={Boolean(selectedJavaSdkObj && isBroken(selectedJavaSdkObj))}
          aria-labelledby="java-sdk-lbl"
          aria-haspopup="menu"
          onclick={openJavaSdkMenu}
          data-testid="ide-java-sdk-picker"
        >
          {#if ideSettings.envDraft.java_home}
            <span dir="ltr">
              {selectedJavaSdkObj ? `JDK ${selectedJavaSdkObj.version}` : 'Custom JDK'} ({ideSettings.envDraft.java_home})
              {#if selectedJavaSdkObj && isBroken(selectedJavaSdkObj)}[Invalid JDK path]{/if}
            </span>
          {:else}
            <span class="jdk-none">&lt;No SDK&gt;</span>
          {/if}
          <Icon name="chevronDown" size={12} />
        </button>
      </div>

      <p class="lg-sub">
        Multi-repo Maven (<code>pom.xml</code>) &amp; Gradle (<code>build.gradle</code>) build pipes share local <code>~/.m2</code> snapshots across attached workspace modules and attach JDWP over an ephemeral loopback port.
      </p>
    </div>
  </div>

{:else if section === 'lang.kotlin'}
  <div class="lg-sec" data-testid="ide-settings-lang-kotlin">
    <div class="lg-card">
      <div class="lg-head-row">
        <span class="lg-title">Kotlin SDK (kotlinc / kotlin-language-server / JDWP)</span>
        {#if kotlinEco?.lsp_status || kotlinEco?.lsp}
          {@const lsp = kotlinEco.lsp_status ?? kotlinEco.lsp!}
          {@const ok = Boolean(lsp.available ?? lsp.installed)}
          <Badge tone={ok ? 'ok' : 'neutral'} variant="outline" label={ok ? 'kotlin-language-server ✓' : 'kotlin-language-server missing'} />
        {/if}
        {#if kotlinEco?.dap_status || kotlinEco?.dap}
          {@const dap = kotlinEco.dap_status ?? kotlinEco.dap!}
          {@const ok = Boolean(dap.available ?? dap.installed)}
          <Badge tone={ok ? 'ok' : 'neutral'} variant="outline" label={ok ? `${dap.name} ✓` : 'JDWP missing'} />
        {/if}
      </div>
      <div class="goroot-bar">
        <select
          class="input goroot-sel"
          aria-label="Kotlin SDK (KOTLIN_HOME)"
          value={ideSettings.envDraft.kotlin_home}
          onchange={(e) => ideSettings.patchEnv({ kotlin_home: (e.currentTarget as HTMLSelectElement).value })}
          data-testid="ide-kotlinhome-select"
        >
          <option value="">&lt;Auto-detect from PATH / Gradle / Maven&gt;</option>
          {#each kotlinEco?.installed ?? [] as sdk (sdk.path)}
            <option value={sdk.path}>Kotlin {sdk.version} ({sdk.path}){isBroken(sdk) ? ' [Invalid]' : ''}</option>
          {/each}
          {#each kotlinDetected as det (`det:${det.home_path || det.path}`)}
            <option value={det.home_path || det.path}>{det.label || `Detected Kotlin ${det.version}`} ({det.home_path || det.path})</option>
          {/each}
        </select>
        <button type="button" class="icon-btn goroot-plus" aria-label="Add or download Kotlin SDK" title="Add local KOTLIN_HOME or download Kotlin Compiler" onclick={openKotlinPlusMenu} data-testid="ide-kotlinhome-add-btn">
          <Icon name="plus" size={14} />
        </button>
      </div>
      <p class="lg-sub">
        Supports Gradle Kotlin DSL (<code>build.gradle.kts</code>), Version Catalogs (<code>gradle/libs.versions.toml</code>), Maven mixed Java/Kotlin modules, JUnit 5 &amp; Kotest gutter runs, <code>ktfmt</code>/<code>ktlint</code> formatting, and JVM JDWP debugging.
      </p>
    </div>
  </div>

{:else if section === 'lang.node'}
  <div class="lg-sec" data-testid="ide-settings-lang-node">
    <div class="lg-card">
      <span class="lg-title">Node.js Runtime &amp; TypeScript Language Server</span>
      <div class="goroot-bar">
        <select class="input goroot-sel" aria-label="Node runtime" value={ideSettings.envDraft.node_home} onchange={(e) => ideSettings.patchEnv({ node_home: (e.currentTarget as HTMLSelectElement).value })}>
          <option value="">&lt;System Node from PATH&gt;</option>
          {#each nodeEco?.installed ?? [] as sdk (sdk.path)}<option value={sdk.path}>Node {sdk.version} ({sdk.path})</option>{/each}
        </select>
        <button type="button" class="btn small ghost" onclick={() => (pickerEco = 'node')}>Browse…</button>
      </div>
    </div>
  </div>

{:else if section === 'lang.python'}
  <div class="lg-sec" data-testid="ide-settings-lang-python">
    <div class="lg-card">
      <div class="lg-head-row">
        <span class="lg-title">Python Interpreter (.venv / conda / uv / pyenv)</span>
        {#each ide.accelerators as acc (`${acc.kind}:${acc.name}`)}
          <Badge tone={acc.available ? 'ok' : 'neutral'} variant="outline" label={acc.memory_mb ? `${acc.name} (${Math.round(acc.memory_mb / 1024)} GB)` : acc.name} />
        {/each}
      </div>
      <div class="goroot-bar">
        <select class="input goroot-sel" aria-label="Python interpreter" value={ideSettings.envDraft.python_interpreter} onchange={(e) => ideSettings.patchEnv({ python_interpreter: (e.currentTarget as HTMLSelectElement).value })}>
          <option value="">&lt;Auto-detect .venv, conda, uv or python3&gt;</option>
          {#each ide.pythonVenvs as v (v.interpreter_path || v.path)}<option value={v.interpreter_path || v.path}>{v.name || `${v.kind} Python ${v.version}`} ({v.interpreter_path || v.path})</option>{/each}
          {#each pyEco?.installed ?? [] as sdk (sdk.path)}<option value={sdk.path}>Python {sdk.version} ({sdk.path})</option>{/each}
        </select>
        <button type="button" class="btn small ghost" onclick={() => (pickerEco = 'python')}>Browse…</button>
        <button type="button" class="btn small" disabled={creatingVenv || !ide.hasTarget} onclick={() => void handleCreateVenv()}>{creatingVenv ? 'Creating…' : 'Create .venv'}</button>
      </div>
      <p class="lg-sub">
        Jupyter notebooks (<code>.ipynb</code>) run directly on your selected venv, conda, uv, Poetry or system Python interpreter with persistent kernel state, inline plots/tables, Variables view and cell debugging. Training scripts (<code>train.py</code>, <code>finetune.py</code>) and TensorBoard run configurations are discovered automatically.
      </p>
    </div>
  </div>

{:else if section === 'lang.rust'}
  <div class="lg-sec" data-testid="ide-settings-lang-rust">
    <div class="lg-card">
      <div class="lg-head-row">
        <span class="lg-title">Rust Toolchain (rustup / rust-analyzer / codelldb)</span>
        {#if rustEco?.lsp_status || rustEco?.lsp}
          {@const ok = Boolean(rustEco.lsp_status?.available ?? rustEco.lsp?.installed)}
          <Badge tone={ok ? 'ok' : 'neutral'} variant="outline" label={ok ? 'rust-analyzer ✓' : 'rust-analyzer missing'} />
        {/if}
        {#if rustEco?.dap_status || rustEco?.dap}
          {@const dap = rustEco.dap_status ?? rustEco.dap!}
          {@const ok = Boolean(dap.available ?? dap.installed)}
          <Badge tone={ok ? 'ok' : 'neutral'} variant="outline" label={ok ? `${dap.name} ✓` : 'lldb missing'} />
        {/if}
      </div>
      <div class="lg-field">
        <label class="lg-lbl" for="lg-rust-tc">Active toolchain channel:</label>
        <select id="lg-rust-tc" class="input" value={ideSettings.envDraft.rust_toolchain} onchange={(e) => ideSettings.patchEnv({ rust_toolchain: (e.currentTarget as HTMLSelectElement).value })}>
          <option value="">Default rustup toolchain (stable)</option>
          {#each rustEco?.installed ?? [] as sdk (sdk.path)}<option value={sdk.version}>{sdk.version} ({sdk.path})</option>{/each}
        </select>
      </div>
      <div class="lg-switch-row">
        <Switch checked={ideSettings.draft.rustClippyCheck} label="Check with Clippy on save" onchange={(v) => (ideSettings.draft.rustClippyCheck = v)} />
        <span class="lg-sub">rust-analyzer runs <code>cargo clippy</code> instead of <code>cargo check</code>; its lints show in Problems</span>
      </div>
    </div>
  </div>

{:else if section === 'lang.zig'}
  <div class="lg-sec" data-testid="ide-settings-lang-zig">
    <div class="lg-card">
      <div class="lg-head-row">
        <span class="lg-title">Zig SDK (zig / zls / codelldb)</span>
        {#if zigEco?.lsp_status || zigEco?.lsp}
          {@const lsp = zigEco.lsp_status ?? zigEco.lsp!}
          {@const ok = Boolean(lsp.available ?? lsp.installed)}
          <Badge tone={ok ? 'ok' : 'neutral'} variant="outline" label={ok ? 'zls ✓' : 'zls missing'} />
        {/if}
        {#if zigEco?.dap_status || zigEco?.dap}
          {@const dap = zigEco.dap_status ?? zigEco.dap!}
          {@const ok = Boolean(dap.available ?? dap.installed)}
          <Badge tone={ok ? 'ok' : 'neutral'} variant="outline" label={ok ? `${dap.name} ✓` : 'lldb missing'} />
        {/if}
      </div>
      <div class="goroot-bar">
        <select
          class="input goroot-sel"
          aria-label="Zig SDK"
          value={ideSettings.envDraft.zig_home}
          onchange={(e) => ideSettings.patchEnv({ zig_home: (e.currentTarget as HTMLSelectElement).value })}
          data-testid="ide-zighome-select"
        >
          <option value="">&lt;Auto-detect from PATH&gt;</option>
          {#each zigEco?.installed ?? [] as sdk (sdk.path)}
            <option value={sdk.path}>Zig {sdk.version} ({sdk.path}){isBroken(sdk) ? ' [Invalid]' : ''}</option>
          {/each}
          {#each zigDetected as det (`det:${det.home_path || det.path}`)}
            <option value={det.home_path || det.path}>{det.label || `Detected Zig ${det.version}`} ({det.home_path || det.path})</option>
          {/each}
        </select>
        <button type="button" class="icon-btn goroot-plus" aria-label="Add or download Zig SDK" title="Add local Zig SDK or download official Zig release" onclick={openZigPlusMenu} data-testid="ide-zighome-add-btn">
          <Icon name="plus" size={14} />
        </button>
      </div>
      <p class="lg-sub">
        Supports <code>build.zig</code> steps, <code>build.zig.zon</code> dependencies, <code>zig fmt</code>, <code>zig ast-check</code> diagnostics, <code>zls</code>, and native LLDB debugging with Zig slice/string/optional/error-union pretty-printers.
      </p>
    </div>
  </div>

{:else if section === 'lang.cpp'}
  <div class="lg-sec" data-testid="ide-settings-lang-cpp">
    <div class="lg-card">
      <div class="lg-head-row">
        <span class="lg-title">C / C++ &amp; Unreal Engine (clangd / CMake / Meson / LLDB)</span>
        {#if cppEco?.lsp_status || cppEco?.lsp}
          {@const lsp = cppEco.lsp_status ?? cppEco.lsp!}
          {@const ok = Boolean(lsp.available ?? lsp.installed)}
          <Badge tone={ok ? 'ok' : 'neutral'} variant="outline" label={ok ? 'clangd ✓' : 'clangd missing'} />
        {/if}
        {#if cppEco?.dap_status || cppEco?.dap}
          {@const dap = cppEco.dap_status ?? cppEco.dap!}
          {@const ok = Boolean(dap.available ?? dap.installed)}
          <Badge tone={ok ? 'ok' : 'neutral'} variant="outline" label={ok ? `${dap.name} ✓` : 'lldb missing'} />
        {/if}
      </div>
      <div class="goroot-bar">
        <select
          class="input goroot-sel"
          aria-label="C / C++ toolchain"
          value={ideSettings.envDraft.cpp_toolchain}
          onchange={(e) => ideSettings.patchEnv({ cpp_toolchain: (e.currentTarget as HTMLSelectElement).value })}
          data-testid="ide-cpptoolchain-select"
        >
          <option value="">&lt;Auto-detect clang / gcc from PATH&gt;</option>
          {#each cppEco?.installed ?? [] as sdk (sdk.path)}
            <option value={sdk.path}>{sdk.source === 'otto' ? `LLVM ${sdk.version} (Otto)` : `C/C++ ${sdk.version} (${sdk.path})`}{isBroken(sdk) ? ' [Invalid]' : ''}</option>
          {/each}
          {#each cppDetected as det (`det:${det.home_path || det.path}`)}
            <option value={det.home_path || det.path}>{det.label || `Detected C/C++ ${det.version}`} ({det.home_path || det.path})</option>
          {/each}
        </select>
        <button type="button" class="icon-btn goroot-plus" aria-label="Add local C/C++ toolchain" title="Register a local Clang/GCC/LLVM toolchain from disk" onclick={openCppPlusMenu} data-testid="ide-cpptoolchain-add-btn">
          <Icon name="plus" size={14} />
        </button>
      </div>
      <p class="lg-sub">
        Install Clang/GCC/LLVM via your system package manager (Xcode CLT, Homebrew, apt, dnf) and select or register it above. Supports <code>compile_commands.json</code>, CMake (Presets &amp; CTest), Make, Meson, GoogleTest/Catch2 gutter runs, Unreal <code>.uproject</code>/<code>.uplugin</code>, header/source switch (<code>⌥O</code>), and LLDB debugging with STL &amp; Unreal pretty-printers, PID attach, and core dumps.
      </p>
    </div>
  </div>

{:else if section === 'lang.dotnet'}
  <div class="lg-sec" data-testid="ide-settings-lang-dotnet">
    <div class="lg-card">
      <div class="lg-head-row">
        <span class="lg-title">.NET SDK (dotnet / csharp-ls / netcoredbg)</span>
        {#if dotnetEco?.lsp_status || dotnetEco?.lsp}
          {@const lsp = dotnetEco.lsp_status ?? dotnetEco.lsp!}
          {@const ok = Boolean(lsp.available ?? lsp.installed)}
          <Badge tone={ok ? 'ok' : 'neutral'} variant="outline" label={ok ? `${lsp.name} ✓` : 'csharp-ls missing'} />
        {/if}
        {#if dotnetEco?.dap_status || dotnetEco?.dap}
          {@const dap = dotnetEco.dap_status ?? dotnetEco.dap!}
          {@const ok = Boolean(dap.available ?? dap.installed)}
          <Badge tone={ok ? 'ok' : 'neutral'} variant="outline" label={ok ? `${dap.name} ✓` : 'netcoredbg missing'} />
        {/if}
      </div>
      <div class="goroot-bar">
        <select
          class="input goroot-sel"
          aria-label=".NET SDK"
          value={ideSettings.envDraft.dotnet_root}
          onchange={(e) => ideSettings.patchEnv({ dotnet_root: (e.currentTarget as HTMLSelectElement).value })}
          data-testid="ide-dotnetroot-select"
        >
          <option value="">&lt;Auto-detect from PATH&gt;</option>
          {#each dotnetEco?.installed ?? [] as sdk (sdk.path)}
            <option value={sdk.path}>.NET {sdk.version} ({sdk.path}){isBroken(sdk) ? ' [Invalid]' : ''}</option>
          {/each}
          {#each dotnetDetected as det (`det:${det.home_path || det.path}`)}
            <option value={det.home_path || det.path}>{det.label || `Detected .NET ${det.version}`} ({det.home_path || det.path})</option>
          {/each}
        </select>
        <button type="button" class="icon-btn goroot-plus" aria-label="Add or download .NET SDK" title="Add local .NET SDK or download official .NET release" onclick={openDotnetPlusMenu} data-testid="ide-dotnetroot-add-btn">
          <Icon name="plus" size={14} />
        </button>
      </div>
      <p class="lg-sub">
        Supports <code>.sln</code> / <code>.slnx</code> / <code>.csproj</code> / <code>.fsproj</code>, NuGet <code>PackageReference</code> + <code>Directory.Packages.props</code>, xUnit / NUnit / MSTest gutter run &amp; debug, Unity &amp; Unreal C# projects, <code>csharp-ls</code> / OmniSharp / <code>fsautocomplete</code>, and <code>netcoredbg</code>.
      </p>
    </div>
  </div>

{:else}
  <div class="lg-sec">
    <div class="lg-card">
      <div class="lg-field">
        <label class="lg-lbl" for="lg-csv-delim">Default CSV / TSV delimiter:</label>
        <select id="lg-csv-delim" class="input" bind:value={ideSettings.draft.csvDelimiter}>
          <option value="auto">Auto-detect (, / tab / ;)</option><option value=",">Comma (,)</option><option value={'\t'}>Tab (TSV)</option><option value=";">Semicolon (;)</option>
        </select>
      </div>
      <div class="lg-switch-row">
        <Switch checked={ideSettings.draft.csvFirstRowHeader} label="First row is header" onchange={(v) => (ideSettings.draft.csvFirstRowHeader = v)} />
        <span class="lg-sub">Treat first row as sticky table header</span>
      </div>
      <div class="lg-switch-row">
        <Switch checked={ideSettings.draft.csvRainbowColumns} label="Highlight CSV columns" onchange={(v) => (ideSettings.draft.csvRainbowColumns = v)} />
        <span class="lg-sub">Align and tint columns in Text &amp; Table views</span>
      </div>
    </div>
  </div>
{/if}

{#if pickerEco}
  <LazyMount
    lazy={FolderPickerLazy}
    what="SDK folder picker"
    quiet
    props={{ title: `Select ${pickerEco.toUpperCase()} SDK directory`, start: ide.target.kind === 'local' ? ide.target.root : '', onpick: (p: string) => void handlePickedSdk(p), onclose: () => (pickerEco = null) }}
    onerror={() => (pickerEco = null)}
  />
{/if}

<style>
  .lg-sec { display: flex; flex-direction: column; gap: 14px; }
  .lg-card { border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface); padding: 12px; display: flex; flex-direction: column; gap: 10px; }
  .lg-head-row { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .lg-title { font-size: var(--fs-s); font-weight: 600; color: var(--text); }
  .lg-lbl { font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); }
  .lg-sub { margin: 0; font-size: var(--fs-xs); color: var(--text-dim); line-height: 1.5; }
  .lg-field { display: flex; flex-direction: column; gap: 4px; }
  .lg-switch-row { display: flex; align-items: center; gap: 10px; }
  .goroot-bar { display: flex; align-items: center; gap: 6px; }
  .goroot-sel { flex: 1; min-inline-size: 0; font-family: var(--font-mono); font-size: var(--fs-xs); }
  .goroot-plus { border: 1px solid var(--control-border); border-radius: var(--radius-s); background: var(--surface-2); }
  .lg-kv-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(200px, 1fr)); gap: 8px; }
  .lg-kv { padding: 6px 8px; border-radius: var(--radius-s); background: var(--surface-2); border: 1px solid var(--border); display: flex; flex-direction: column; gap: 2px; }
  .lg-kv-k { font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); }
  .lg-kv-v { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text); word-break: break-all; }
  .jdk-trigger { display: flex; align-items: center; justify-content: space-between; gap: 8px; inline-size: 100%; padding-block: 6px; padding-inline: 10px; border: 1px solid var(--control-border); border-radius: var(--radius-s); background: var(--surface-2); color: var(--text); font-family: var(--font-mono); font-size: var(--fs-xs); cursor: pointer; text-align: start; }
  .jdk-trigger.is-broken, .jdk-none { color: var(--danger); }
</style>
