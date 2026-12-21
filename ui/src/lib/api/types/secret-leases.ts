// Private cards and scoped credentials. No submitted value is part of a card.
export interface PrivateSecretRequest {
  request_id: string;
  session_id: string;
  workspace_id?: string;
  prompt: string;
  name?: string | null;
  purpose?: string | null;
  /** Events from older hosts omit delivery. Confirm against the pending card. */
  delivery?: 'handle' | 'value';
  delivery_mode?: 'handle' | 'value';
}

export type VerifyOwnApiTokenResult =
  | {
      status: 'provided';
      delivery: 'handle';
      handle: `otto-secret://${string}`;
      outcome: 'valid' | 'invalid';
      expires_in_secs: 0;
      max_uses: 1;
    }
  | { status: 'declined' | 'no_answer' };

export interface SecretLeaseHistoryEntry {
  handle: `otto-secret://${string}` | null;
  outcome: 'issued' | 'redeemed' | 'redeemed_and_expired' | 'expired' | 'revoked' | 'declined' | 'no_answer';
}
