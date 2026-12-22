<script lang="ts">
  import { untrack } from 'svelte';
  import { api } from '../../lib/api/client';
  import { loadErrorText } from '../../lib/loadError';
  import { radioKey } from '../../lib/radioKey';
  import { toastError } from '../../lib/toastError';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import PathField from '../../lib/components/PathField.svelte';
  import { brokers } from '../../lib/stores/brokers.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { connectionSettingsKey, isTopmostModalSheet } from './clusterFormHelpers';
  import type {
    BrokerCluster,
    Environment,
    SaslMechanism,
    SecurityProtocol,
    SshTunnelConfig,
    TestClusterResp,
    UpsertClusterReq,
  } from '../../lib/api/types';

  interface Props {
    cluster?: BrokerCluster | null;
    onclose: () => void;
  }
  let { cluster = null, onclose }: Props = $props();

  const COLOR_SWATCHES = [
    { value: '', label: 'Default' },
    { value: 'var(--accent)', label: 'Accent' },
    { value: 'var(--cat-1)', label: 'Blue' },
    { value: 'var(--cat-2)', label: 'Violet' },
    { value: 'var(--cat-3)', label: 'Teal' },
    { value: 'var(--cat-4)', label: 'Amber' },
    { value: 'var(--cat-5)', label: 'Coral' },
    { value: 'var(--cat-6)', label: 'Magenta' },
    { value: 'var(--success)', label: 'Green' },
    { value: 'var(--danger)', label: 'Red' },
  ] as const;

  // The modal is remounted per open, so a one-time snapshot of the prop seeds
  // the form (untrack keeps these out of the reactive graph).
  const init = untrack(() => cluster);
  const editing = init !== null;

  let name = $state(init?.name ?? '');
  // Edited one broker per line; stored (and compared) as Kafka's comma list.
  const brokerList = (text: string): string => text.split(/[\s,]+/).filter(Boolean).join(',');
  let bootstrap = $state(brokerList(init?.bootstrap_servers ?? '').replaceAll(',', '\n'));
  let security = $state<SecurityProtocol>(init?.security_protocol ?? 'plaintext');
  let mechanism = $state<SaslMechanism>(init?.sasl_mechanism ?? 'plain');
  let saslUser = $state(init?.sasl_username ?? '');
  let saslPass = $state('');
  let showSaslPass = $state(false);
  let tlsSkip = $state(init?.tls_skip_verify ?? false);
  let srUrl = $state(init?.schema_registry_url ?? '');
  let srUser = $state(init?.schema_registry_username ?? '');
  let srPass = $state('');
  let showSrPass = $state(false);
  let metricsUrl = $state(init?.metrics_url ?? '');
  let environment = $state<Environment>(init?.environment ?? 'dev');
  let readOnly = $state(init?.read_only ?? false);
  let color = $state(init?.color ?? '');
  let saving = $state(false);
  let testing = $state(false);
  let formEl = $state<HTMLDivElement | null>(null);
  let testResult = $state.raw<{ ok: boolean; latency_ms?: number; message: string; snapshot: string } | null>(null);
  // Inline validation: shown under the field after the first Save attempt.
  let submitted = $state(false);
  const nameErr = $derived(submitted && !name.trim() ? 'Give the cluster a name.' : null);
  const bootstrapErr = $derived(
    submitted && !brokerList(bootstrap) ? 'Enter at least one broker, e.g. broker1:9092.' : null,
  );

  // SSH tunnel (bastion) — for private clusters like AWS MSK in a VPC.
  let tunnelOpen = $state(!!init?.ssh);
  let tunHost = $state(init?.ssh?.host ?? '');
  let tunPort = $state(init?.ssh?.port != null ? String(init.ssh.port) : '');
  let tunUser = $state(init?.ssh?.user ?? '');
  let tunIdentity = $state(init?.ssh?.identity_file ?? '');
  const tunHostErr = $derived(
    submitted && tunnelOpen && !tunHost.trim() ? 'Enter the bastion host, or turn the SSH tunnel off.' : null,
  );

  const usesSasl = $derived(security === 'sasl_plaintext' || security === 'sasl_ssl');
  const usesTls = $derived(security === 'ssl' || security === 'sasl_ssl');
  const hasCustomColor = $derived(
    !!color && !COLOR_SWATCHES.some((s) => s.value === color),
  );
  const savedConnKey = init
    ? connectionSettingsKey({
        bootstrap: brokerList(init.bootstrap_servers ?? ''),
        security: init.security_protocol ?? 'plaintext',
        mechanism: init.sasl_mechanism ?? 'plain',
        saslUser: init.sasl_username ?? '',
        saslPass: '',
        tlsSkip: init.tls_skip_verify ?? false,
        srUrl: init.schema_registry_url ?? '',
        srUser: init.schema_registry_username ?? '',
        srPass: '',
        metricsUrl: init.metrics_url ?? '',
        tunnelOpen: !!init.ssh,
        tunHost: init.ssh?.host ?? '',
        tunPort: init.ssh?.port != null ? String(init.ssh.port) : '',
        tunUser: init.ssh?.user ?? '',
        tunIdentity: init.ssh?.identity_file ?? '',
      })
    : '';
  const currentConnKey = $derived(
    connectionSettingsKey({
      bootstrap: brokerList(bootstrap),
      security,
      mechanism,
      saslUser,
      saslPass,
      tlsSkip,
      srUrl,
      srUser,
      srPass,
      metricsUrl,
      tunnelOpen,
      tunHost,
      tunPort,
      tunUser,
      tunIdentity,
    }),
  );
  const draftDivergesFromSaved = $derived(editing && currentConnKey !== savedConnKey);
  const activeTestResult = $derived(
    testResult && testResult.snapshot === currentConnKey ? testResult : null,
  );

  async function testSaved() {
    if (!editing || !cluster || testing || draftDivergesFromSaved) return;
    const testedKey = currentConnKey;
    testing = true;
    testResult = null;
    try {
      const r = await api.post<TestClusterResp>(`/brokers/clusters/${encodeURIComponent(cluster.id)}/test`, {});
      testResult = { ok: r.ok, latency_ms: r.latency_ms, message: r.message, snapshot: testedKey };
    } catch (e) {
      testResult = { ok: false, message: loadErrorText(e), snapshot: testedKey };
    } finally {
      testing = false;
    }
  }

  function onFormKeydown(e: KeyboardEvent) {
    if (e.defaultPrevented || e.repeat || e.isComposing || e.keyCode === 229) return;
    if (saving) return;
    if ((e.metaKey || e.ctrlKey) && !e.altKey && e.key === 'Enter') {
      if (!isTopmostModalSheet(formEl)) return;
      e.preventDefault();
      void save();
    }
  }

  async function save() {
    if (saving) return;
    submitted = true;
    // ssh: omit on create (keep) when off; send null on edit to clear. Only the
    // host is required — a blank user falls back server-side to ~/.ssh/config
    // or $USER, exactly like the connections form.
    if (!name.trim() || !brokerList(bootstrap) || (tunnelOpen && !tunHost.trim())) return;
    let ssh: SshTunnelConfig | null | undefined;
    if (tunnelOpen && tunHost.trim()) {
      ssh = {
        host: tunHost.trim(),
        port: tunPort.trim() ? Number(tunPort) : undefined,
        ...(tunUser.trim() ? { user: tunUser.trim() } : {}),
        identity_file: tunIdentity.trim() || null,
      };
    } else if (editing) {
      ssh = null;
    } else {
      ssh = undefined;
    }
    const req: UpsertClusterReq = {
      name: name.trim(),
      bootstrap_servers: brokerList(bootstrap),
      security_protocol: security,
      sasl_mechanism: usesSasl ? mechanism : null,
      sasl_username: usesSasl ? saslUser.trim() || null : null,
      sasl_password: saslPass ? saslPass : undefined,
      tls_skip_verify: tlsSkip,
      schema_registry_url: srUrl.trim() || null,
      schema_registry_username: srUser.trim() || null,
      schema_registry_password: srPass ? srPass : undefined,
      metrics_url: metricsUrl.trim() || null,
      color: color.trim() || null,
      ssh,
      environment,
      read_only: readOnly,
    };
    saving = true;
    try {
      if (editing && cluster) await brokers.update(cluster.id, req);
      else await brokers.create(req);
      toasts.success(editing ? 'Cluster updated' : 'Cluster added');
      onclose();
    } catch (e) {
      toastError('Couldn’t save the cluster', e);
    } finally {
      saving = false;
    }
  }
</script>

<svelte:window onkeydown={onFormKeydown} />

<!-- On a phone the shared Modal's grid backdrop sizes its track to this width,
     so a desktop-sized 540 would overflow the viewport (and clip the footer
     buttons). Pass a phone-safe width there; the Modal still caps it via its own
     max-width. Desktop is unchanged at 540. -->
<Modal title={editing ? 'Edit cluster' : 'Add Kafka cluster'} width={viewport.isPhone ? 320 : 540} dismissable={!saving} {onclose}>
  <div class="form" bind:this={formEl}>
    <label class="field">
      <span>Name</span>
      <input dir="auto" bind:value={name} placeholder="prod-kafka" aria-invalid={nameErr ? 'true' : undefined} />
      {#if nameErr}<span class="field-err">{nameErr}</span>{/if}
    </label>
    <label class="field">
      <span>Bootstrap servers</span>
      <textarea class="grow" style:--min-rows={3} dir="ltr" spellcheck="false" bind:value={bootstrap} placeholder={'broker1:9092\nbroker2:9092'} aria-invalid={bootstrapErr ? 'true' : undefined}></textarea>
      <span class="note">host:port, one per line or separated by commas. Two or three are enough: the rest are discovered.</span>
      {#if bootstrapErr}<span class="field-err">{bootstrapErr}</span>{/if}
    </label>

    <div class="cf-row">
      <label class="field">
        <span>Security</span>
        <select bind:value={security}>
          <option value="plaintext">PLAINTEXT</option>
          <option value="ssl">SSL</option>
          <option value="sasl_plaintext">SASL_PLAINTEXT</option>
          <option value="sasl_ssl">SASL_SSL</option>
        </select>
      </label>
      {#if usesSasl}
        <label class="field">
          <span>SASL mechanism</span>
          <select bind:value={mechanism}>
            <option value="plain">PLAIN</option>
            <option value="scram_sha_256">SCRAM-SHA-256</option>
            <option value="scram_sha_512">SCRAM-SHA-512</option>
          </select>
        </label>
      {/if}
    </div>

    {#if usesSasl}
      <div class="cf-row">
        <label class="field">
          <span>SASL username</span>
          <input dir="auto" bind:value={saslUser} autocomplete="off" />
        </label>
        <label class="field">
          <span>SASL password</span>
          <div class="pass-wrap">
            <input
              type={showSaslPass ? 'text' : 'password'}
              bind:value={saslPass}
              autocomplete="new-password"
              placeholder={cluster?.has_sasl_password ? '•••••• (unchanged)' : ''}
            />
            <button
              type="button"
              class="icon-btn pass-eye"
              onclick={() => (showSaslPass = !showSaslPass)}
              aria-label={showSaslPass ? 'Hide SASL password' : 'Show SASL password'}
              title={showSaslPass ? 'Hide password' : 'Show password'}
            >
              <Icon name={showSaslPass ? 'eyeOff' : 'eye'} size={13} />
            </button>
          </div>
        </label>
      </div>
    {/if}
    {#if usesTls}
      <label class="check">
        <input type="checkbox" bind:checked={tlsSkip} />
        <span>Skip TLS certificate verification (self-signed brokers)</span>
      </label>
    {/if}

    <label class="field">
      <span>Schema registry URL <em>(optional — enables Avro decode)</em></span>
      <input dir="ltr" bind:value={srUrl} placeholder="http://schema-registry:8081" />
    </label>
    {#if srUrl.trim()}
      <div class="cf-row">
        <label class="field">
          <span>Registry username</span>
          <input dir="auto" bind:value={srUser} autocomplete="off" />
        </label>
        <label class="field">
          <span>Registry password</span>
          <div class="pass-wrap">
            <input
              type={showSrPass ? 'text' : 'password'}
              bind:value={srPass}
              autocomplete="new-password"
              placeholder={cluster?.has_sr_password ? '•••••• (unchanged)' : ''}
            />
            <button
              type="button"
              class="icon-btn pass-eye"
              onclick={() => (showSrPass = !showSrPass)}
              aria-label={showSrPass ? 'Hide registry password' : 'Show registry password'}
              title={showSrPass ? 'Hide password' : 'Show password'}
            >
              <Icon name={showSrPass ? 'eyeOff' : 'eye'} size={13} />
            </button>
          </div>
        </label>
      </div>
    {/if}

    <label class="field">
      <span>Metrics URL <em>(optional — Prometheus, e.g. Redpanda :9644/public_metrics)</em></span>
      <input dir="ltr" bind:value={metricsUrl} placeholder="http://broker:9644/public_metrics" />
    </label>

    <label class="check">
      <input type="checkbox" bind:checked={tunnelOpen} />
      <span>SSH tunnel <em>(reach a private cluster — e.g. AWS MSK — through a bastion)</em></span>
    </label>
    {#if tunnelOpen}
      <div class="ssh-section">
        <div class="cf-row">
          <label class="field" style="flex: 1;">
            <span>Tunnel host</span>
            <input dir="ltr" bind:value={tunHost} placeholder="bastion.example.com" spellcheck="false" aria-invalid={tunHostErr ? 'true' : undefined} />
            {#if tunHostErr}<span class="field-err">{tunHostErr}</span>{/if}
          </label>
          <label class="field" style="flex: 0 0 90px;">
            <span>Port</span>
            <input type="number" min="1" max="65535" bind:value={() => tunPort, (v) => (tunPort = String(v ?? ''))} placeholder="22" title="Default 22" />
          </label>
        </div>
        <label class="field">
          <span>Tunnel user <em>(optional)</em></span>
          <input dir="auto" bind:value={tunUser} placeholder="default (~/.ssh/config or $USER)" spellcheck="false" />
        </label>
        <label class="field">
          <span>Identity file <em>(optional — defaults to ssh-agent)</em></span>
          <PathField files start="~/.ssh/" bind:value={tunIdentity}>
            <input dir="ltr" bind:value={tunIdentity} placeholder="~/.ssh/id_rsa" spellcheck="false" />
          </PathField>
        </label>
      </div>
    {/if}

    <div class="cf-row">
      <label class="field">
        <span>Environment</span>
        <select bind:value={environment}>
          <option value="dev">Dev</option>
          <option value="staging">Staging</option>
          <option value="prod">Production</option>
        </select>
      </label>
      <div class="field">
        <span id="cf-color-lbl">Accent color</span>
        <div class="swatches" role="radiogroup" aria-labelledby="cf-color-lbl">
          {#each COLOR_SWATCHES as sw (sw.value)}
            <button
              type="button"
              role="radio"
              aria-checked={color === sw.value}
              tabindex={color === sw.value ? 0 : -1}
              class="swatch"
              class:selected={color === sw.value}
              class:is-none={sw.value === ''}
              style={sw.value ? `--sw: ${sw.value}` : undefined}
              onclick={() => (color = sw.value)}
              onkeydown={radioKey}
              aria-label={sw.label}
              title={sw.label}
            >
              {#if color === sw.value}<Icon name="check" size={12} />{/if}
            </button>
          {/each}
          {#if hasCustomColor}
            <button
              type="button"
              role="radio"
              aria-checked="true"
              tabindex="0"
              class="swatch selected"
              style="--sw: {color}"
              onclick={() => {}}
              onkeydown={radioKey}
              aria-label="Current custom color"
              title="Current custom color ({color})"
            >
              <Icon name="check" size={12} />
            </button>
          {/if}
        </div>
      </div>
    </div>
    <label class="check">
      <input type="checkbox" bind:checked={readOnly} />
      <span>Read-only <em>(no producing, replaying, deleting topics or changing topic config)</em></span>
    </label>
    {#if activeTestResult}
      <div class="test-status" class:ok={activeTestResult.ok} class:err={!activeTestResult.ok}>
        <Badge label="Saved settings" />
        {#if activeTestResult.ok && activeTestResult.latency_ms != null}
          <Badge tone="ok" label={`${activeTestResult.latency_ms} ms`} />
        {/if}
        <span>{activeTestResult.message}</span>
      </div>
    {:else if draftDivergesFromSaved}
      <p class="test-hint">Connection settings modified — save changes before running Test (Test checks saved settings).</p>
    {/if}
  </div>

  {#snippet footer()}
    <button
      type="button"
      class="btn test-btn"
      onclick={testSaved}
      disabled={!editing || testing || saving || draftDivergesFromSaved}
      title={!editing
        ? 'Save the cluster first to test the connection'
        : draftDivergesFromSaved
          ? 'Save changes first — Test probes saved settings'
          : 'Test saved cluster connection'}
    >
      {testing ? 'Testing…' : 'Test saved'}
    </button>
    <span class="foot-spacer"></span>
    <button type="button" class="btn" onclick={onclose}>Cancel</button>
    <button type="button" class="btn primary" onclick={save} disabled={saving} title="Save (⌘↵)">
      {saving ? 'Saving…' : editing ? 'Save' : 'Add cluster'}
    </button>
  {/snippet}
</Modal>

<style>
  .form {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .cf-row {
    display: flex;
    gap: 12px;
  }
  .cf-row .field {
    flex: 1;
  }
  .field {
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .field span {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .field .field-err {
    font-size: var(--fs-xs);
    color: var(--danger);
  }
  .field span em {
    font-style: normal;
    opacity: 0.7;
  }
  .field textarea {
    font-family: var(--font-mono);
  }
  .field .note {
    font-size: var(--fs-xs);
  }
  .field input,
  .field select,
  .field textarea {
    padding: 6px 8px;
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text);
    font-size: var(--fs-m);
  }
  /* WebKit drops a native select's padding: only `height` lines it up. */
  .field select {
    height: 32px;
  }
  .pass-wrap {
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .pass-wrap input {
    flex: 1;
    min-width: 0;
  }
  .pass-eye {
    flex: none;
  }
  .swatches {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    align-items: center;
    padding: 4px 0;
  }
  .swatch {
    width: 22px;
    height: 22px;
    border-radius: 50%;
    border: 1px solid var(--border);
    background: var(--sw, var(--surface-2));
    color: var(--accent-contrast);
    display: inline-flex;
    align-items: center;
    justify-content: center;
    cursor: pointer;
    padding: 0;
  }
  .swatch.is-none {
    color: var(--text-dim);
    border-style: dashed;
  }
  .swatch.selected {
    box-shadow: 0 0 0 2px var(--bg), 0 0 0 4px var(--accent);
  }
  .test-status {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 10px;
    border-radius: var(--radius-s);
    font-size: var(--fs-xs);
  }
  .test-status.ok {
    background: var(--success-soft);
    color: var(--success);
  }
  .test-status.err {
    background: var(--danger-soft);
    color: var(--danger);
  }
  .test-hint {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .foot-spacer {
    flex: 1;
  }
  .check {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .check span em {
    font-style: normal;
    opacity: 0.7;
  }
  .ssh-section {
    display: flex;
    flex-direction: column;
    gap: 12px;
    margin-top: 2px;
    padding: 12px;
    border-radius: var(--radius-m);
    border: 1px solid var(--accent-line);
    background: var(--accent-faint);
  }

  @media (max-width: 640px) {
    /* Stack side-by-side fields and bump text so the form is comfortable on a
       phone (the Modal card itself already caps to the viewport width). */
    .cf-row {
      flex-direction: column;
      align-items: stretch;
      gap: 12px;
    }
    /* Tunnel host/port were forced to fixed flex bases inline — reset them. */
    .ssh-section .cf-row .field {
      flex: 1 1 auto !important;
    }
    .field span {
      font-size: var(--fs-m);
    }
    .field {
      align-items: stretch;
    }
    .field input,
    .field select,
    .field textarea {
      width: 100%;
      box-sizing: border-box;
      font-size: 16px; /* ui-guards: allow — ≥16px prevents iOS Safari zoom-on-focus */
      padding: 10px 10px;
    }
    .field select {
      height: 42px;
    }
    .check {
      font-size: var(--fs-m);
      align-items: flex-start;
    }
  }
</style>
