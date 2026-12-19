# Built-in page plugins

Otto ships trusted page plugins with the app. The [page registry](../../ui/src/plugins/builtins.ts)
owns each plugin's routes, loaders, navigation and optional activation. The same
registration supplies the sidebar, phone navigation, ⌘K, pane identity and the
shell's lazy page cache. The daemon uses only static ids derived from it.

For a separately installed process with its own UI and host API grants, use
[custom plugins](AUTHORING.md). Runtime plugins appear under `plugin/<slug>`
through the supervised process and iframe. They cannot add JavaScript loaders
or command definitions to the built-in registry.

For access checks use `auth.can(feature, 'view')` for a built-in and
`auth.canPlugin(slug, 'view')` for an installed plugin. The latter reads
`plugin_capabilities` from the [capabilities endpoint](../contracts/api.md).
An installed plugin called `git` can have a different audience from the
built-in Git module. A legacy daemon only supplied one flat capabilities map
and could not distinguish those grants in its UI response.

## Add a page

1. Put the Svelte page under `ui/src/modules/<id>/`. Use the shared page
   header, body and [design guidelines](../design/guidelines/README.md).
2. Add one entry to `SIDEBAR_MODULES` in
   [builtins.ts](../../ui/src/plugins/builtins.ts). Choose a stable lowercase
   id, a unique existing icon and an existing group. Keep all feature code
   inside literal dynamic imports. Reading the registry must be safe in Node
   and must never allocate a service, read preferences or mount a component.
3. Set `feature` for a single required view grant or `featureAny` for
   alternatives. Omit both only when the page is intentionally visible to
   every authenticated user. Enforce access again on the server. A UI
   preference cannot grant a role or authorize a request.

For example, Product uses the following fields, with its search keywords
omitted here.

```ts
{
  id: 'product',
  icon: 'note',
  label: 'Product',
  group: 'build',
  feature: 'product',
  optional: {
    defaultEnabled: false,
    description: 'Open saved stories, analyses and learnings. Turning this off leaves saved work and automations intact.',
  },
  telemetry: true, commandOpen: true, commandPane: true,
  keepAlive: true,
  load: () => import('../modules/product/ProductPage.svelte'),
}
```

### Routes and activation

- Use `home` when the preferred landing route differs from the stable id.
  For example, Design Hall lands on `design/create`. Declare old prefixes in
  `renamedFrom` so saved links like `product/design/a/42` retain their path and
  query when rewritten to `design/a/42`.
- Declare sibling route ids under `routes`. A sibling inherits the plugin's
  activation and navigation. Use `ownPane` for a distinct pane and
  `ownAccess` only for a page that handles its own access checks. Each route
  has its own explicit telemetry and command opt-ins.
- Use `keepAlive` for a page that should stay mounted in the bounded cache.
  Set `noPrefetch` when opening requires a document id or slug.
- Add `optional` only after checking deep links, actions outside the page,
  drafts, pending edits and background jobs. Users control activation under
  **Settings → Appearance → Built-in plugins on this device**. A disabled page
  stays out of navigation, prefetch and agent navigation. A saved link can
  offer activation to an authorized user. Another window editing that page
  applies a disable after leaving it. Device preferences leave saved data and
  server-side jobs intact.

## Ownership and isolation

Consult the [switches and their scopes](../features/plugins.md#what-each-switch-controls)
before choosing how a feature is hosted.

- For built-ins, the shell's
  [activation store](../../ui/src/lib/stores/builtinPlugins.svelte.ts)
  owns `otto.builtin.<id>` in local storage. The
  [page loader](../../ui/src/shell/pages.svelte.ts) checks that preference.
  This is a presentation boundary. Bundled modules share the webview and
  can remain in its module cache. The daemon never receives the preference.
  HTTP, WebSocket and MCP authorization remain host responsibilities.
- For custom processes, [PluginManager](../../crates/otto-server/src/plugins.rs)
  owns the daemon-wide enabled flag, live port and per-spawn token. Disable
  serializes lifecycle changes, records the disabled state, removes the live
  route, waits for the child to exit and evicts cached asset metadata. New
  asset requests require an enabled record. New host API calls require a valid
  token and an enabled record. Existing documents can retain data already
  loaded. Design long-running jobs with explicit cancellation and recovery.
  A process boundary does not sandbox a trusted executable's OS permissions.
- [IDE extensions](../../crates/otto-ide/src/plugins.rs) have a separate
  registry and activation file. An `ide` contribution discovered in
  `~/otto-plugins/*/otto-plugin.json` defaults to enabled unless its IDE
  setting says otherwise. A managed pack discovered under
  `<data_dir>/ide-plugins` without an activation record defaults to disabled.
  Test both toggles when packaging these capabilities together.

For Product, the [router composition](../../crates/otto-server/src/modules.rs)
still mounts story and media APIs. The [route policy](../../crates/otto-server/src/policy.rs)
uses Product grants for `/product/tts/*` and Design grants for
`/design/3d/*`. Provider administration is separate from normal use.
Changing navigation must never rewrite a role or implicitly promote a user.

## Review each integration

| Opt-in | Effect |
| --- | --- |
| `telemetry` | Permits the static page id in opt-in UI measurements. Runtime slugs, document ids and query strings stay excluded. |
| `commandOpen` | Allows the governed UI open command to navigate to a page the current user can access. |
| `commandPane` | Recognizes a module id when validating the existing [command catalog](../contracts/ui-commands.json). Adding tools still requires a catalog entry, handler and risk review. |

All three default to off. After editing a registration, run the following
from the repository root.

```sh
node ui/scripts/sync-builtin-pages.mjs --write
node ui/scripts/sync-builtin-pages.mjs
cargo test -p otto-mcp -p otto-telemetry
```

Review changes to the generated [MCP pane and feature ids](../../crates/otto-mcp/src/outward/ui_pages.rs)
and [telemetry ids](../../crates/otto-telemetry/src/ui_components.rs). Check
them in with the registry. This keeps Cargo builds independent of Node. A
Rust test verifies that the registry's feature names exist in the daemon.
The [UI tests](../../ui/unit/builtinPlugins.test.ts) also pin the approved
sets independently. Update those expectations intentionally when changing
exposure. Add the id and any distinct landing route to `PAGES` in
[e2e/helpers.ts](../../ui/e2e/helpers.ts).

```sh
cd ui
npm run check
npm run test:unit
npm run build
node scripts/bundle-budget.mjs
npm run test:e2e -- --project=desktop-browser desktop-builtin-plugins.spec.ts
```

Test optional pages both ways, including a restricted role, a saved link,
pop-outs and another window with unsaved edits. Use a fresh test workspace.

## Remaining work for independently packaged features

Built-in registration currently covers pages and their approved identifiers.
Otto still owns app startup, settings, command handlers, event subscriptions
and long-running services. Rust routers are composed in
[otto-server](../../crates/otto-server/src/modules.rs) and services are started
by [daemon boot](../../crates/otto-server/src/boot/). Product's story services
therefore continue to support saved work, automations and integrations.

Before extracting a feature into a separately versioned package, isolate its
host dependencies behind a narrow API. Give its settings, commands, jobs and
event subscriptions an explicit owner and a way to stop and resume safely.
Define compatibility checks for host versions and persistent data. Verify
upgrade, rollback, a missing package and reconnect with existing work. Keep
RBAC, credentials, outward-action confirmation and migration ownership on the
host throughout that transition.
