// Audience-first routing preview (OT-36.26), re-exported from `remoteComputer.ts`.

import type { PhoneAccessStatus } from './api/types';

export type RemoteAudience = 'phone' | 'mac' | 'guest';

export const REMOTE_AUDIENCES: readonly RemoteAudience[] = ['phone', 'mac', 'guest'];

export interface AudienceEnv {
  status?: Pick<PhoneAccessStatus, 'installed' | 'logged_in' | 'magic_dns' | 'serving' | 'other_serves' | 'error'> | null;
  hasNetworkListener?: boolean;
  shareBaseUrl?: string | null;
  hasVerifiedEmailSender?: boolean;
  isPairedPhone?: boolean;
}

export interface AudienceRoutePreview {
  audience: RemoteAudience;
  label: string;
  badgeLabel: string;
  badgeTone: 'ok' | 'accent' | 'info';
  summary: string;
  destinationSection: 'phone-access' | 'remote-computers' | 'sharing';
  destinationLabel: string;
  scope: string;
  /** Strictly false for guest share links — a guest path never implies full workspace access. */
  fullWorkspaceAccess: boolean;
  expiry: string;
  revocationPath: string;
  transport: string;
  reachability: {
    tone: 'ok' | 'warn' | 'info';
    status: string;
    guidance: string;
  };
  conflicts: string[];
}

export function audienceRoutePreview(audience: RemoteAudience, env: AudienceEnv = {}): AudienceRoutePreview {
  const st = env.status ?? null;
  const conflicts: string[] = [];

  if (audience === 'phone') {
    if (st?.error && /funnel/i.test(st.error)) {
      conflicts.push('Tailscale Funnel is enabled for Otto — turn Phone access off and on again to restrict reach to your private tailnet.');
    }
    if (st?.serving && !st.serving.https) {
      conflicts.push('Serving over plain HTTP inside WireGuard (HTTPS certificate unavailable). Traffic is encrypted by Tailscale, but passkeys require HTTPS.');
    }
    if (st?.other_serves) {
      conflicts.push('Other Tailscale serve entries exist on this Mac — Otto leaves them untouched and avoids their ports.');
    }

    const reachability = !st
      ? {
          tone: 'info' as const,
          status: 'Tailscale status not checked yet',
          guidance: 'Open Settings → Phone access to verify Tailscale and turn serving on for your private tailnet.',
        }
      : !st.installed
        ? {
            tone: 'warn' as const,
            status: 'Tailscale not installed',
            guidance: 'Install Tailscale on this Mac and your phone, sign in to the same tailnet, then turn Phone access on.',
          }
        : !st.logged_in
          ? {
              tone: 'warn' as const,
              status: 'Tailscale not signed in',
              guidance: 'Sign in to Tailscale on this Mac before turning on Phone access.',
            }
          : st.serving
            ? {
                tone: st.serving.https ? ('ok' as const) : ('info' as const),
                status: st.serving.https ? `Reachable over tailnet HTTPS (${st.serving.url})` : `Reachable over tailnet HTTP (${st.serving.url})`,
                guidance: 'Scan the Pair phone QR or use Continue on phone from any session or thread.',
              }
            : {
                tone: 'info' as const,
                status: 'Serving is off',
                guidance: 'Turn on Phone access in Settings → Phone access so only your tailnet devices can reach this Mac.',
              };

    return {
      audience: 'phone',
      label: 'My phone',
      badgeLabel: 'Personal device',
      badgeTone: 'ok',
      summary: 'Pair your own phone over Tailscale with a 6-digit confirmation code approved on this Mac.',
      destinationSection: 'phone-access',
      destinationLabel: 'Settings → Phone access',
      scope: 'Your account on this Mac (sessions, threads, approvals). Cannot list/mint credentials, administer Otto, or approve new phones.',
      fullWorkspaceAccess: true,
      expiry: 'Pairing QR expires in 2 minutes (single use). Paired device signs out after 30 days idle or 180 days total.',
      revocationPath: 'Settings → Phone access → Revoke (or Revoke all), or Unpair this phone on the phone itself.',
      transport: 'Tailscale Serve (private tailnet, WireGuard-encrypted — never Funnel)',
      reachability,
      conflicts,
    };
  }

  if (audience === 'mac') {
    if (st?.serving && !st.serving.https) {
      conflicts.push('This Mac is serving HTTP only. Another Mac needs Tailscale HTTPS Serve or a Direct IP with SHA-256 fingerprint verification.');
    }
    if (st && st.installed && st.logged_in && st.magic_dns === false) {
      conflicts.push('MagicDNS is off on this tailnet — use Direct IP (port 7701 + SHA-256 Daemon fingerprint) or enable MagicDNS.');
    }
    if (env.hasNetworkListener) {
      conflicts.push('The Direct IP network listener also accepts connections on active LAN interfaces — keep it enabled only on trusted networks.');
    }

    const reachability = st?.serving?.https
      ? {
          tone: 'ok' as const,
          status: `HTTPS Serve ready (${st.serving.url})`,
          guidance: 'Open Settings → Remote computers on the other Mac to connect over Tailscale Serve or verify a Direct IP SHA-256 fingerprint.',
        }
      : {
          tone: 'info' as const,
          status: 'Use Tailscale HTTPS Serve or Direct IP + SHA-256 pin',
          guidance: 'Each remote Mac opens in its own isolated window or browser tab and signs in separately — never sharing this Mac’s credentials.',
        };

    return {
      audience: 'mac',
      label: 'Another Mac',
      badgeLabel: 'Separate sign-in',
      badgeTone: 'accent',
      summary: 'Open another Mac’s Otto from desktop or browser with TLS certificate verification and optional isolated profile.',
      destinationSection: 'remote-computers',
      destinationLabel: 'Settings → Remote computers',
      scope: 'Separate remote Otto sign-in on that Mac. Keeps this Mac’s sessions, workspaces, drafts, and local credentials isolated.',
      fullWorkspaceAccess: true,
      expiry: 'Controlled by the remote Mac’s session expiry. Private windows end on close; remembered profiles persist until forgotten.',
      revocationPath: 'Settings → Remote computers → Remembered profile… → Forget profile (or Forget computer), plus sign out on the remote Mac.',
      transport: 'Tailscale Serve HTTPS (macOS trust) or Direct IP TLS pinned to SHA-256 Daemon fingerprint',
      reachability,
      conflicts,
    };
  }

  // audience === 'guest'
  if (env.isPairedPhone) {
    conflicts.push('Paired phones cannot mint or list guest share links — create or revoke guest links from Otto on your Mac.');
  }
  if (!env.shareBaseUrl) {
    conflicts.push(
      st?.serving
        ? 'Tailscale Serve reaches only your own tailnet. External guests need a Public link domain (such as a Cloudflare Tunnel) in Settings → Sharing.'
        : 'No Public link domain is configured in Settings → Sharing — guest links fall back to localhost and will not open off this Mac.',
    );
  }
  if (env.hasVerifiedEmailSender === false) {
    conflicts.push('Email-OTP gating requires a verified Gmail sender in Settings → Sharing; plain single-session links still work without it.');
  }

  const reachability = env.shareBaseUrl
    ? {
        tone: 'ok' as const,
        status: `Public link domain set (${env.shareBaseUrl})`,
        guidance: 'Open a session’s Share… action to mint a viewer or editor link for that single session only.',
      }
    : {
        tone: 'warn' as const,
        status: 'Public link domain needed for external guests',
        guidance: 'Configure a Public link domain (and optional verified Gmail sender for email-OTP) in Settings → Sharing.',
      };

  return {
    audience: 'guest',
    label: 'Guest share link',
    badgeLabel: 'Single session only',
    badgeTone: 'info',
    summary: 'Invite someone into one specific terminal session as viewer (read-only) or editor — never your workspaces or other sessions.',
    destinationSection: 'sharing',
    destinationLabel: 'Session → Share… · Settings → Sharing',
    scope: 'Exactly ONE session, capped at viewer (read-only) or editor (can type). No workspace browsing, no other sessions, no credentials, never admin/root.',
    fullWorkspaceAccess: false,
    expiry: 'Plain link: fixed 1–24 hours (never slides). Email-OTP link: 10-minute code and ≤12-hour verified session window.',
    revocationPath: 'Session → Share… → Revoke, or Settings → Sharing → Active links → Revoke / Revoke all (disconnects guests immediately).',
    transport: 'Scoped capability URL (#/s/<session>/<token>) with optional Gmail email-OTP gate',
    reachability,
    conflicts,
  };
}
