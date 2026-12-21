# Private secret requests and host checks

A bound thread calls `otto.request_secret` via governed MCP. Only the thread owner's own sign-in can answer the private card at `POST /secret-requests/{request_id}`. Decline with `{"decline":true}` or provide a nonempty `value` in the request body. Never put credentials in the prompt, tool arguments or chat.

`GET /secret-requests` returns pending `items` with `request_id`, `session_id`, `workspace_id`, `prompt`, optional `name`, `purpose` and `delivery`. Use structured delivery from the matching request and session. A prompt can contain agent-authored text. With no purpose and no handle mode the legacy agent receives the value directly and may retain it. A nonempty purpose requires handle delivery. The agent receives an opaque reference and never receives the supplied bytes in this mode. A handle does not authorize a generic lookup, an arbitrary host action or a destination.

## Check a personal Otto API token

Use `{"prompt":"Check my token","purpose":"otto.verify_own_api_token","delivery":"handle"}`. The host supplies its own card text, verifies the bound thread owner and workspace access before and after approval, and immediately consumes the newly issued reference once. No input handle is accepted for redemption. The check compares the digest locally against the owner's unexpired, unrevoked, unbound API tokens for an enabled account. It never signs in, changes usage statistics, grants access or contacts a provider.

The result is `{"status":"provided","delivery":"handle","handle":"otto-secret://<id>","outcome":"valid","expires_in_secs":0,"max_uses":1}`. The only other completed outcome is `invalid`, including a different owner's token or a session credential. Decline and timeout return `{"status":"declined"}` or `{"status":"no_answer"}`. There is no reusable handle in any result.

## Owner history

`GET /runtime-sessions/{id}/secret-leases` returns an array for the signed-in owner with current workspace access. Their JSON `GET /runtime-sessions/{id}/export` includes the same array as `secret_leases`. Each row contains only a `handle` (null if none was issued) and a lease `outcome`. Outcomes are `issued`, `redeemed`, `redeemed_and_expired`, `expired`, `revoked`, `declined` or `no_answer`. A completed local check is recorded as `redeemed_and_expired` regardless of token validity. History is bounded and process-local. Restarting the daemon discards leases and their history.
