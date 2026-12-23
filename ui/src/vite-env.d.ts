/// <reference types="vite/client" />

// Build-time env vars the UI reads via `import.meta.env`. Vite only exposes
// `VITE_*`-prefixed vars to the client bundle.
interface ImportMetaEnv {
  /** `'1'` → serve the in-memory mock API instead of talking to ottod. */
  readonly VITE_OTTO_MOCK?: string;
  /**
   * Base URL the Help page streams the tour film (MP4 + poster + captions)
   * from (no trailing slash). Defaults to the rolling `walkthroughs` GitHub
   * release of itzikiusa/otto_os; point it at a mirror/CDN for air-gapped or
   * self-hosted builds. `VITE_WALKTHROUGHS_V2_BASE` wins when both are set.
   */
  readonly VITE_WALKTHROUGHS_BASE?: string;
  readonly VITE_WALKTHROUGHS_V2_BASE?: string;
}

interface ImportMeta {
  readonly env: ImportMetaEnv;
}

/** Every Help guide's frontmatter + "Keyboard shortcuts" table, by path
 *  (vite.config.ts `helpGuideIndex`; modules/help/sectionsIndex.ts). */
declare module 'virtual:help-guide-index' {
  const index: Record<string, string>;
  export default index;
}

/** The Otto (daemon) version this bundle was built for, and its build id
 *  (short git sha or build time) — vite.config.ts `ottoBuildInfo`. */
declare const __OTTO_UI_VERSION__: string;
declare const __OTTO_UI_BUILD__: string;
