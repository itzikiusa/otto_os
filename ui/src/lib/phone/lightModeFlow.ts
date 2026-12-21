// Light-mode & desktop-handoff navigation flows (OT-36.15, 16, 17, 18, 27).
// Plain-Node importable so every state transition and reconnect case is unit-tested.

import type { MachineIdentity, RemoteActionGuard } from '../remoteComputer.ts';

export const LIGHT_MODE_MODULES = ['threads', 'workflows', 'connections', 'git', 'api', 'usage'] as const;
const LIGHT_SET = new Set<string>(LIGHT_MODE_MODULES);
const LIGHT_EXTRA = new Set<string>(['settings', 'walkthroughs']);

const MODULE_TITLES: Record<string, string> = {
  agents: 'Agents & Terminals',
  ide: 'IDE',
  kubernetes: 'Kubernetes',
  aws: 'AWS',
  jenkins: 'Jenkins',
  containers: 'Containers',
  browser: 'Browser',
  canvas: 'Canvas',
  'design-hall': 'Design Hall',
  vault: 'Vault',
  database: 'Connections',
  brokers: 'Connections',
  threads: 'Threads',
  workflows: 'Workflows',
  connections: 'Connections',
  git: 'Git',
  api: 'API Client',
  usage: 'Usage',
};

export function routeModuleOf(route: string): string {
  const clean = route.trim().replace(/^#?\/?/, '').split('?')[0] ?? '';
  return clean.split('/')[0] ?? '';
}

export function isRouteInLightMode(route: string): boolean {
  const mod = routeModuleOf(route);
  if (!mod) return false;
  if (mod === 'database' || mod === 'brokers') return true;
  return LIGHT_SET.has(mod) || LIGHT_EXTRA.has(mod);
}

// ---- OT-36.16: Explain a missing light-mode destination with full-mode link

export interface MissingLightDestination {
  missing: boolean;
  moduleId: string;
  moduleTitle: string;
  route: string;
  workspaceId: string | null;
  explanation: string;
  fullModeDeepLink: string;
  servedDeepLink: string | null;
}

export function explainMissingLightDestination(
  rawRoute: string,
  workspaceId: string | null = null,
  servedUrl: string | null = null,
): MissingLightDestination {
  const cleanRoute = rawRoute.trim().replace(/^#?\/?/, '').split('?')[0] ?? '';
  const moduleId = routeModuleOf(cleanRoute);
  const moduleTitle = MODULE_TITLES[moduleId] ?? (moduleId ? moduleId[0].toUpperCase() + moduleId.slice(1) : 'This view');
  const missing = Boolean(moduleId) && !isRouteInLightMode(cleanRoute);
  const qs = workspaceId ? `?ws=${encodeURIComponent(workspaceId)}&mode=full` : '?mode=full';
  const fullModeDeepLink = `#/${cleanRoute}${qs}`;
  const servedDeepLink = servedUrl ? `${servedUrl.replace(/\/+$/, '')}/${fullModeDeepLink}` : null;
  return {
    missing,
    moduleId,
    moduleTitle,
    route: cleanRoute,
    workspaceId,
    explanation: missing
      ? `${moduleTitle} isn’t in the light version (which keeps Threads, Workflows, Connections, Git, API, and Usage). Open it temporarily in full mode, switch to the full app, or open the same spot on your Mac.`
      : `${moduleTitle} is available in the light version.`,
    fullModeDeepLink,
    servedDeepLink,
  };
}

// ---- OT-36.15, 17, 27: Workspace-preserving mode switch + temporary full visit + exact light return

export interface LightOriginScreen {
  route: string;
  workspaceId: string | null;
  scrollTop: number;
  anchorId: string | null;
}

export interface MobileModeNavigationState {
  lightChosen: boolean;
  workspaceId: string | null;
  currentRoute: string;
  scrollTop: number;
  anchorId: string | null;
  temporaryModule: string | null;
  temporaryRoute: string | null;
  returnOrigin: LightOriginScreen | null;
}

export interface MobileModeFlowController {
  readonly state: MobileModeNavigationState;
  readonly isLightEffective: boolean;
  selectWorkspace(workspaceId: string): MobileModeNavigationState;
  switchMode(lightOn: boolean): MobileModeNavigationState;
  enterTemporaryFullVisit(targetRoute: string): { entered: boolean; state: MobileModeNavigationState };
  navigate(nextRoute: string, scrollTop?: number, anchorId?: string | null): MobileModeNavigationState;
  returnToLightOrigin(): { returned: boolean; state: MobileModeNavigationState };
  onReconnect(sameMachine: boolean): MobileModeNavigationState;
}

export function createMobileModeFlowController(initial: {
  lightChosen: boolean;
  workspaceId: string | null;
  currentRoute: string;
  scrollTop?: number;
  anchorId?: string | null;
}): MobileModeFlowController {
  let state: MobileModeNavigationState = {
    lightChosen: initial.lightChosen,
    workspaceId: initial.workspaceId,
    currentRoute: initial.currentRoute.replace(/^#?\/?/, ''),
    scrollTop: initial.scrollTop ?? 0,
    anchorId: initial.anchorId ?? null,
    temporaryModule: null,
    temporaryRoute: null,
    returnOrigin: null,
  };

  return {
    get state() {
      return { ...state, returnOrigin: state.returnOrigin ? { ...state.returnOrigin } : null };
    },
    get isLightEffective(): boolean {
      if (!state.lightChosen) return false;
      if (!state.temporaryModule) return true;
      return routeModuleOf(state.currentRoute) !== state.temporaryModule;
    },

    selectWorkspace(workspaceId: string): MobileModeNavigationState {
      state = { ...state, workspaceId };
      return this.state;
    },

    // OT-36.15: switching light <-> full NEVER drops or resets workspaceId.
    switchMode(lightOn: boolean): MobileModeNavigationState {
      const nextRoute = lightOn && !isRouteInLightMode(state.currentRoute) ? 'threads' : state.currentRoute;
      state = {
        ...state,
        lightChosen: lightOn,
        currentRoute: nextRoute,
        temporaryModule: null,
        temporaryRoute: null,
        returnOrigin: null,
      };
      return this.state;
    },

    // OT-36.17 & OT-36.27: allow a temporary full-mode visit to ONE hidden module
    // (such as a terminal link `agents/<id>`) while capturing exact light origin screen.
    enterTemporaryFullVisit(targetRoute: string): { entered: boolean; state: MobileModeNavigationState } {
      const clean = targetRoute.trim().replace(/^#?\/?/, '').split('?')[0] ?? '';
      const mod = routeModuleOf(clean);
      if (!clean || !mod || isRouteInLightMode(clean)) {
        return { entered: false, state: this.state };
      }
      const origin: LightOriginScreen = state.returnOrigin ?? {
        route: state.currentRoute,
        workspaceId: state.workspaceId,
        scrollTop: state.scrollTop,
        anchorId: state.anchorId,
      };
      state = {
        ...state,
        currentRoute: clean,
        temporaryModule: mod,
        temporaryRoute: clean,
        returnOrigin: origin,
      };
      return { entered: true, state: this.state };
    },

    // Moving outside the single temporarily unlocked module automatically restores light mode.
    navigate(nextRoute: string, scrollTop = 0, anchorId: string | null = null): MobileModeNavigationState {
      const clean = nextRoute.trim().replace(/^#?\/?/, '').split('?')[0] ?? '';
      const nextMod = routeModuleOf(clean);
      const stillInTemp = Boolean(state.temporaryModule && nextMod === state.temporaryModule);
      state = {
        ...state,
        currentRoute: clean,
        scrollTop,
        anchorId,
        temporaryModule: stillInTemp ? state.temporaryModule : null,
        temporaryRoute: stillInTemp ? clean : null,
        returnOrigin: stillInTemp ? state.returnOrigin : null,
      };
      return this.state;
    },

    // OT-36.27: return from terminal link to the EXACT same light-mode screen, workspace, and scroll position.
    returnToLightOrigin(): { returned: boolean; state: MobileModeNavigationState } {
      if (!state.returnOrigin) return { returned: false, state: this.state };
      const origin = state.returnOrigin;
      state = {
        ...state,
        lightChosen: true,
        currentRoute: origin.route,
        workspaceId: origin.workspaceId ?? state.workspaceId,
        scrollTop: origin.scrollTop,
        anchorId: origin.anchorId,
        temporaryModule: null,
        temporaryRoute: null,
        returnOrigin: null,
      };
      return { returned: true, state: this.state };
    },

    // Reconnect preserves workspace, temporary visit, and return origin safely.
    onReconnect(_sameMachine: boolean): MobileModeNavigationState {
      return this.state;
    },
  };
}

// ---- OT-36.18: Open desktop-only investigations on paired Mac at same location

export interface DesktopInvestigationTarget {
  machine: MachineIdentity;
  workspaceId: string;
  route: string;
  filePath?: string | null;
  line?: number | null;
  anchor?: string | null;
  idempotencyKey: string;
}

export interface DesktopOpenDispatchResult {
  dispatched: boolean;
  idempotentReplay: boolean;
  desktopUrl: string;
  headers: Record<string, string>;
  blockedReason: string | null;
}

export function buildDesktopLocationUrl(target: DesktopInvestigationTarget): string {
  const cleanRoute = target.route.trim().replace(/^#?\/?/, '').split('?')[0] ?? '';
  const params = new URLSearchParams({ ws: target.workspaceId });
  if (target.filePath?.trim()) params.set('file', target.filePath.trim());
  if (typeof target.line === 'number' && Number.isFinite(target.line) && target.line > 0) {
    params.set('line', String(Math.floor(target.line)));
  }
  if (target.anchor?.trim()) params.set('anchor', target.anchor.trim());
  return `${target.machine.origin.replace(/\/+$/, '')}/#/${cleanRoute}?${params.toString()}`;
}

export interface DesktopOpenDispatcher {
  openOnMac(
    target: DesktopInvestigationTarget,
    send: (req: {
      url: string;
      headers: Record<string, string>;
      signal: AbortSignal;
      body: Record<string, unknown>;
    }) => Promise<void>,
  ): Promise<DesktopOpenDispatchResult>;
}

/** Dispatch "Open on Mac" via RemoteActionGuard with strict idempotency across reconnects (OT-36.18). */
export function createDesktopOpenDispatcher(guard: RemoteActionGuard): DesktopOpenDispatcher {
  const completed = new Map<string, DesktopOpenDispatchResult>();
  return {
    async openOnMac(target, send): Promise<DesktopOpenDispatchResult> {
      const prior = completed.get(target.idempotencyKey);
      if (prior) return { ...prior, idempotentReplay: true };
      const desktopUrl = buildDesktopLocationUrl(target);
      try {
        let usedHeaders: Record<string, string> = {};
        await guard.dispatch(
          {
            id: `open-mac:${target.idempotencyKey}`,
            kind: 'api',
            target: target.machine,
            payload: { route: target.route, workspaceId: target.workspaceId, filePath: target.filePath ?? null, line: target.line ?? null },
          },
          async ({ signal, headers }) => {
            usedHeaders = headers;
            await send({
              url: '/api/v1/phone/open-on-mac',
              headers,
              signal,
              body: {
                machine_id: target.machine.machineId,
                workspace_id: target.workspaceId,
                route: target.route,
                file_path: target.filePath ?? undefined,
                line: target.line ?? undefined,
                anchor: target.anchor ?? undefined,
                idempotency_key: target.idempotencyKey,
              },
            });
          },
        );
        const receipt: DesktopOpenDispatchResult = {
          dispatched: true,
          idempotentReplay: false,
          desktopUrl,
          headers: usedHeaders,
          blockedReason: null,
        };
        completed.set(target.idempotencyKey, receipt);
        return receipt;
      } catch (e) {
        const msg = e instanceof Error ? e.message : 'Connection interrupted while opening on Mac.';
        return {
          dispatched: false,
          idempotentReplay: false,
          desktopUrl,
          headers: {},
          blockedReason: msg,
        };
      }
    },
  };
}
