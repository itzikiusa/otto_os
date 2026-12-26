// Sign-ins (docs/contracts/api.md "Sign-ins"; crates/otto-signin/src/types.rs).
// Otto signs in to a service behind Cloudflare Access and Entra ID by itself;
// the person only answers the second factor. Nothing here carries a password,
// a code or a cookie.
import type { Id } from './core';

export type SigninState = 'signed_out' | 'signing_in' | 'waiting_2fa' | 'needs_you' | 'signed_in' | 'failed';

/** What can use a sign-in. */
export type SigninConsumerKind = 'jenkins' | 'argocd' | 'k8s' | 'api_env';

export type SigninNeedsYou =
  | 'bot_check' | 'consent' | 'more_info' | 'choose_method' | 'passkey' | 'new_password'
  | 'choose_provider' | 'host_not_allowed' | 'unsafe_form' | 'unknown_page' | 'stuck';
export type SigninFailure =
  | 'wrong_password' | 'account_locked' | 'password_asked_again' | 'username_refused'
  | 'twofa_denied' | 'twofa_expired' | 'no_access' | 'blocked' | 'timed_out' | 'page_closed'
  | 'browser_unavailable' | 'unreachable' | 'credential_missing';
export type SigninSignedOut = 'expired' | 'renewal_needs_you' | 'signed_out_by_you' | 'changed' | 'credential_missing';
export type SigninReason = SigninNeedsYou | SigninFailure | SigninSignedOut;

export interface SigninTwoFactor {
  /** `push`: approve on the phone. `number`: approve it with `number`.
   *  `code`: type a code from the app or a message. */
  kind: 'push' | 'number' | 'code';
  number?: string;
  /** The last code was not accepted. */
  refused: boolean;
}

export interface SigninUse {
  kind: SigninConsumerKind;
  id: string;
  name: string;
}

export interface Signin {
  id: Id;
  name: string;
  url: string;
  /** The Site Credential; null when it is gone. */
  credential: { id: Id; workspace_id: Id; domain: string; username: string } | null;
  /** The exact hosts where the password may be typed. */
  hosts: string[];
  /** The button to press when the gate offers several ways to sign in. */
  provider: string | null;
  state: SigninState;
  two_factor: SigninTwoFactor | null;
  reason: SigninReason | null;
  /** The sentence for `reason`. */
  message: string | null;
  /** The host the page stopped on; while `waiting_2fa`, the one that asks. */
  at_host: string | null;
  /** The identity provider's own code (`AADSTS…`). */
  error_code: string | null;
  /** The names to choose `provider` from (`choose_provider`). */
  options: string[];
  /** The open page, for the live view. */
  page_id: string | null;
  renewing: boolean;
  last_success_at: string | null;
  expires_at: string | null;
  used_by: SigninUse[];
  created_at: string;
  updated_at: string;
}

export interface CreateSigninReq {
  name: string;
  url: string;
  credential_id: Id;
  hosts: string[];
  provider?: string;
}

/** `provider: ''` clears it. */
export type UpdateSigninReq = Partial<CreateSigninReq>;

export interface SigninBindingOptions {
  /** Kubernetes: the API server is published as TCP. */
  tcp: boolean;
}

/** Which sign-in a connection uses. Someone else's shows its name and state only. */
export interface SigninBinding {
  kind: SigninConsumerKind;
  consumer_id: string;
  signin_id: Id;
  signin_name: string;
  state: SigninState;
  yours: boolean;
  options: SigninBindingOptions;
}
