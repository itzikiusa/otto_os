<script lang="ts">
  // Compact structured OpenAPI viewer (v2/v3, json or yaml source) — info
  // header, servers, and operations grouped by tag with expandable details:
  // parameters, request body, responses, and a depth-bounded schema tree with
  // $ref resolution. Deliberately dependency-free (no swagger-ui) so it stays
  // light and matches the app's look.

  import { untrack } from 'svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import {
    OPENAPI_METHODS,
    derefOpenApiSchema,
    hasExpandableSchemaChildren,
    openApiBodySchemas,
    openApiExample,
    openApiParams,
    openApiResponses,
    openApiTypeLabel,
    pruneOpenOps,
    type OpenApiInfo,
    type OpenApiOpEntry,
    type OpenApiOperation,
    type OpenApiPathItem,
    type OpenApiSchema,
    type OpenApiSpec,
  } from './openApiHelpers';

  let { spec }: { spec: OpenApiSpec } = $props();

  // Operation bodies (parameter tables, request/response schema trees up to 5
  // deep) are built only for the operations the user has OPENED. A 300–500
  // operation spec used to build and style every body inside its collapsed
  // `<details>` up front — 20k–100k+ nodes (r3-03-04).
  let openOps = $state(new Set<string>());
  function toggleOp(key: string, e: Event): void {
    const open = (e.currentTarget as HTMLDetailsElement).open;
    if (open === openOps.has(key)) return;
    const next = new Set(openOps);
    if (open) next.add(key);
    else next.delete(key);
    openOps = next;
  }

  const info = $derived<OpenApiInfo>(spec.info ?? {});
  const servers = $derived.by(() => {
    if (Array.isArray(spec.servers)) return spec.servers.map((s) => String(s?.url ?? ''));
    if (spec.host) return [`${spec.schemes?.[0] ?? 'https'}://${spec.host}${spec.basePath ?? ''}`];
    return [];
  });

  /** tag → operations (spec order preserved; untagged land in 'default'). */
  const groups = $derived.by(() => {
    const out = new Map<string, OpenApiOpEntry[]>();
    const paths = spec.paths ?? {};
    for (const [p, item] of Object.entries(paths)) {
      if (!item || typeof item !== 'object') continue;
      for (const m of OPENAPI_METHODS) {
        const rawOp = (item as OpenApiPathItem)[m];
        if (!rawOp || typeof rawOp !== 'object') continue;
        const op = rawOp as OpenApiOperation;
        const tag = Array.isArray(op.tags) && op.tags.length ? String(op.tags[0]) : 'default';
        if (!out.has(tag)) out.set(tag, []);
        out.get(tag)!.push({
          method: m,
          path: p,
          summary: String(op.summary ?? op.operationId ?? ''),
          deprecated: !!op.deprecated,
          op,
          item: item as OpenApiPathItem,
        });
      }
    }
    return out;
  });

  const deref = (s: OpenApiSchema | null | undefined, seen: Set<string>) => derefOpenApiSchema(spec, s, seen);
  const typeLabel = openApiTypeLabel;
  const bodySchemas = (op: OpenApiOperation) => openApiBodySchemas(spec, op);
  const responses = openApiResponses;
  const params = (op: OpenApiOperation, pathItem: OpenApiPathItem | undefined) => openApiParams(spec, op, pathItem);
  const example = (op: OpenApiOperation) => openApiExample(spec, op);

  $effect(() => {
    const currentGroups = groups;
    const pruned = untrack(() => pruneOpenOps(openOps, currentGroups));
    if (pruned) openOps = pruned;
  });
</script>

{#snippet schemaTree(raw: OpenApiSchema | null | undefined, depth: number, seen: Set<string>)}
  {@const r = deref(raw, seen)}
  {#if r.schema && typeof r.schema === 'object' && depth <= 5}
    {@const props = r.schema.properties ?? {}}
    {@const required = new Set(Array.isArray(r.schema.required) ? r.schema.required : [])}
    {#if Object.keys(props).length > 0}
      <ul class="schema">
        {#each Object.entries(props) as [k, v] (k)}
          {@const child = deref(v, new Set(seen))}
          <li>
            <span class="pname" class:req={required.has(k)}>{k}</span>
            <span class="ptype">{typeLabel(v)}</span>
            {#if v?.description}<span class="pdesc">— {v.description}</span>{/if}
            {#if hasExpandableSchemaChildren(child.schema, v)}
              {@render schemaTree(v?.items ?? v, depth + 1, new Set(seen))}
            {/if}
          </li>
        {/each}
      </ul>
    {:else if r.schema.items}
      {@render schemaTree(r.schema.items, depth + 1, new Set(seen))}
    {:else if r.name}
      <span class="ptype">{r.name}</span>
    {/if}
  {:else if r.name}
    <span class="ptype">{r.name}</span>
  {/if}
{/snippet}

<div class="oas">
  <div class="head">
    <h2>{info.title ?? 'API'}</h2>
    <span class="ver">{spec.openapi ? `OpenAPI ${spec.openapi}` : `Swagger ${spec.swagger ?? ''}`}</span>
    {#if info.version}<span class="ver">v{info.version}</span>{/if}
  </div>
  {#if info.description}
    <p class="desc">{info.description}</p>
  {/if}
  {#if servers.length}
    <div class="servers">
      {#each servers as s, i (i)}<code>{s}</code>{/each}
    </div>
  {/if}

  {#if groups.size === 0}
    <!-- ux-design-6-09: a spec with no paths is said so, not a bare header. -->
    <EmptyState icon="file" title="No operations in this spec" body="It declares no paths, so there is nothing to browse. Its info and servers are shown above." />
  {/if}
  {#each [...groups.entries()] as [tag, ops] (tag)}
    <section>
      <h3>{tag}</h3>
      {#each ops as o (o.method + o.path)}
        {@const key = `${tag}\u0001${o.method} ${o.path}`}
        <details class="op" open={openOps.has(key)} ontoggle={(e) => toggleOp(key, e)}>
          <summary>
            <span class="method {o.method}">{o.method.toUpperCase()}</span>
            <code class="path" class:deprecated={o.deprecated}>{o.path}</code>
            <span class="sum">{o.summary}</span>
          </summary>
          {#if openOps.has(key)}
          {@const ps = params(o.op, o.item)}
          {@const ex = example(o.op)}
          <div class="op-body">
            {#if o.op.description}<p class="desc">{o.op.description}</p>{/if}

            {#if ps.length}
              <h4>Parameters</h4>
              <table>
                <thead><tr><th>name</th><th>in</th><th>type</th><th>req</th><th>description</th></tr></thead>
                <tbody>
                  {#each ps as p, i (i)}
                    <tr>
                      <td><code>{p.name}</code></td>
                      <td>{p.in}</td>
                      <td>{typeLabel(p.schema ?? p)}</td>
                      <td>{p.required ? 'Yes' : ''}</td>
                      <td
                        >{p.description ?? ''}{p.example !== undefined
                          ? `${p.description ? ' — ' : ''}e.g. ${p.example}`
                          : ''}</td
                      >
                    </tr>
                  {/each}
                </tbody>
              </table>
            {/if}

            {#each bodySchemas(o.op) as b (b.mime)}
              <h4>Request body <code class="mime">{b.mime}</code></h4>
              {@render schemaTree(b.schema, 0, new Set())}
            {/each}

            {#if ex}
              <h4>Example</h4>
              <pre class="ex">{ex}</pre>
            {/if}

            <h4>Responses</h4>
            {#each responses(o.op) as r (r.code)}
              <div class="resp">
                <span class="code" class:ok={r.code.startsWith('2')} class:bad={r.code.startsWith('4') || r.code.startsWith('5')}>{r.code}</span>
                <span class="rdesc">{r.desc}</span>
                {#if r.schema}{@render schemaTree(r.schema, 0, new Set())}{/if}
              </div>
            {/each}
          </div>
          {/if}
        </details>
      {/each}
    </section>
  {/each}
</div>

<style>
  .oas {
    padding: 18px 24px 60px;
    max-width: min(1240px, 96%);
    width: 100%;
    margin: 0 auto;
    font-size: var(--fs-m);
  }
  .head {
    display: flex;
    align-items: baseline;
    gap: 10px;
    flex-wrap: wrap;
  }
  .head h2 {
    margin: 0;
  }
  .ver {
    font-size: var(--fs-xs);
    color: var(--accent-text);
    border: 1px solid var(--accent);
    border-radius: var(--radius-s);
    padding: 1px 6px;
    white-space: nowrap;
  }
  .desc {
    color: var(--text-dim);
    line-height: 1.5;
    white-space: pre-wrap;
  }
  .servers {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
    margin: 8px 0 4px;
  }
  .servers code {
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 2px 8px;
    font-size: var(--fs-s);
  }
  section h3 {
    margin: 22px 0 8px;
    text-transform: capitalize;
    border-bottom: 1px solid var(--border);
    padding-bottom: 4px;
  }
  .op {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    margin: 6px 0;
    overflow: hidden;
  }
  .op:not([open]) {
    content-visibility: auto;
    contain-intrinsic-size: auto 38px;
  }
  .op summary {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 6px 10px;
    cursor: pointer;
    list-style: none;
  }
  .op summary::-webkit-details-marker {
    display: none;
  }
  .op summary:hover {
    background: var(--hover);
  }
  .method {
    font-size: var(--fs-xs);
    font-weight: 600;
    letter-spacing: .06em;
    border-radius: var(--radius-s);
    padding: 2px 6px;
    min-width: 46px;
    text-align: center;
    flex-shrink: 0;
  }
  .method.get { background: var(--info-soft); color: var(--info); }
  .method.post { background: var(--success-soft); color: var(--success); }
  .method.put { background: var(--warning-soft); color: var(--warning); }
  .method.patch { background: color-mix(in srgb, var(--cat-4) 16%, transparent); color: var(--cat-4); }
  .method.delete { background: var(--danger-soft); color: var(--danger); }
  .method.options, .method.head { background: var(--hover); color: var(--text-dim); }
  .path {
    font-size: var(--fs-s);
  }
  .path.deprecated {
    text-decoration: line-through;
    opacity: 0.6;
  }
  .sum {
    color: var(--text-dim);
    font-size: var(--fs-s);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .op-body {
    padding: 10px 14px 14px;
    border-top: 1px solid var(--border);
  }
  .op-body h4 {
    margin: 12px 0 6px;
    font-size: var(--fs-s);
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .mime {
    text-transform: none;
    letter-spacing: 0;
    font-size: var(--fs-xs);
    color: var(--accent-text);
  }
  table {
    border-collapse: collapse;
    font-size: var(--fs-s);
    width: 100%;
  }
  th, td {
    border: 1px solid var(--border);
    padding: 2px 8px;
    text-align: start;
  }
  th {
    color: var(--text-dim);
    font-weight: 600;
  }
  ul.schema {
    list-style: none;
    margin: 4px 0;
    padding-inline-start: 16px;
    border-inline-start: 1px solid var(--border);
  }
  ul.schema li {
    padding: 1px 0;
    font-size: var(--fs-s);
  }
  .pname {
    font-family: var(--font-mono);
  }
  .pname.req::after {
    content: '*';
    color: var(--danger);
  }
  .ptype {
    color: var(--accent-text);
    margin-inline-start: 8px;
    font-size: var(--fs-xs);
  }
  .pdesc {
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .ex {
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    padding: 10px 12px;
    font-size: var(--fs-xs);
    overflow-x: auto;
  }
  .resp {
    margin: 4px 0;
  }
  .resp .code {
    font-weight: 600;
    font-size: var(--fs-s);
    margin-inline-end: 8px;
  }
  .resp .code.ok { color: var(--success); }
  .resp .code.bad { color: var(--danger); }
  .rdesc {
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
</style>
