// What the person asked the sign-in dialogs for. Apart from the sign-ins
// themselves (signins.svelte.ts): the shell watches this from the start, and
// loads the dialogs when something is asked.
import type { Signin } from '../api/types';

export interface SigninSheetRequest {
  id: string;
  /** Start signing in as the sheet opens. */
  start: boolean;
  /** Open on the page itself. */
  page: boolean;
  /** What to do again once the person is in (the read that found them out). */
  onsignedin?: () => void;
}

/** The add / edit form, over whatever page asked for it. */
export interface SigninFormRequest {
  /** The sign-in to change; null adds one. */
  id: string | null;
  /** A new one's address, from the connection that needs it. */
  url?: string;
  /** Put the cursor there. */
  focus?: 'password';
  onsaved?: (s: Signin) => void;
}

class SigninRequests {
  sheet: SigninSheetRequest | null = $state.raw(null);
  form: SigninFormRequest | null = $state.raw(null);
}

export const signinRequests = new SigninRequests();
