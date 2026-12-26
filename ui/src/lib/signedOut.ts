// The one sentence that says a sign-in has ended. Apart from signinModel.ts:
// every error on screen is checked for it, the rest of sign-ins loads when used.

/** The sign-in an error is about. Two sign-ins may have one name, so the sentence
 *  carries the end of the id as well. */
export interface SignedOut {
  name: string;
  ref: string;
}

const SIGNED_OUT = /Signed out of “(.+?)” \(([0-9A-Za-z-]{1,6})\)\. Sign in again to continue\./;

/** Every module reports a session the service no longer accepts with this one
 *  sentence (`signed_out`, otto-core signin.rs), sometimes inside a tool's own
 *  output. */
export function signedOut(text: string | null | undefined): SignedOut | null {
  const m = SIGNED_OUT.exec(text ?? '');
  return m && { name: m[1], ref: m[2] };
}

/** The error as a person reads it: without the id. */
export function plainError(text: string): string {
  return text.replace(SIGNED_OUT, 'Signed out of “$1”. Sign in again to continue.');
}
