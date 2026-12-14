# Local update and interruption lifecycle

A window can close while a helper keeps running. A helper can answer a ping while its catalog is unavailable. To diagnose an interruption, identify **which process exited, which connection ended and which client read fresh data**. Record those as separate events.

These observations come from isolated macOS runs on 14 December 2026. The desktop stand-in was an offscreen AppKit test window. The daemon and MCP helpers were local processes. Helpers read synthetic catalogs over loopback. Each row identifies its own experiment. No single trial followed a signed update from start to finish.

## Expected lifecycle for an isolated installation

These are the expectations to check for [M1](../reports/2026-12-14-otto-product-and-security-backlog.md#task-m1). The following sections identify which parts have supporting observations.

| Interruption | Expected process boundary | Independent checks |
| --- | --- | --- |
| Close a non-last window | The view closes. The desktop, daemon and independently owned helpers should remain. | Check the remaining window, session ID and child, both bridge streams and a fresh client read. |
| Last window close or app-only restart | The desktop requests exit. A relaunch should have a new desktop process. | Compare daemon and session identities before declaring either restarted. Check external clients and their helpers individually. |
| Daemon restart | The old daemon exits and a new one opens the same state. Old daemon sockets end. | A surviving bridge should keep its client pipes and refresh the catalog. Check session adoption separately. |
| Helper exit | The affected bridge ends. Its old pipes cannot be reused. | Require a new helper and successful client read. Check the sibling separately. |
| Stalled transport or sleeping host | A missed deadline alone warrants no process-exit conclusion. | Compare both endpoints after service returns or the host wakes. A remote host may have stayed available throughout a local interruption. |
| Signed replacement or rollback | The updater should quit the old app and open the selected build. | Verify the active daemon build, session and client processes, each bridge image and both streams. Recheck the remote host independently. |

## Observed interruptions

| Interruption and evidence | What stopped or changed | What continued and how recovery was checked |
| --- | --- | --- |
| Close the test window · M1-207, three runs | The window sent one close notification and released its health socket. Its process waited for a separate quit command. | The controller read health on its original connection 55–80 ms after close acknowledgment. The daemon PID and startup marker, helper PID and both helper pipes stayed the same. |
| Quit and reopen the window client · M1-207 | The first client exited zero with output EOF. A second process opened a new window and read health on a new connection. | The controller still used its original health connection. The daemon and helper kept their identities. The fixture controlled quit and relaunch separately. |
| Hold a catalog response · M1-207 | A profile read exceeded the 350 ms observation deadline. The test server held the response for 410–476 ms. | Health succeeded during the hold. The original list request completed with the same request ID 3–4 ms after release. No client retry or process replacement occurred. |
| Stop and restart the daemon · M1-207 | After SIGTERM the daemon exited zero, released its lock and removed its marker. The controller saw EOF on its health socket. The replacement had a different PID and marker on the same port and database file. | The second window process remained alive. The original helper answered ping during downtime. On the same pipes the scripted client saw a change notice and verified the new list 1.797–3.156 s after replacement health. The window itself made no post-restart read. |
| Reopen stored state · M1-196, three runs | An isolated daemon exited and a second instance started with the same temporary data directory. | The client read the same single workspace ID, name, path and creation time without recreating it. No running terminal or agent was involved. |
| Restart with two attached helpers · M4-201, five runs | Four trials interrupted a profile read with a simulated 503. One left both helpers idle. Every trial replaced the real daemon and verified the original scratch workspace. | All ten helper instances retained their pipes. Each sent one notice. Scripted owners verified the changed name and description 0.738–3.182 s after daemon health, including the idle case. |
| Return 503 or close a catalog listener · M6-195, three runs | The affected helper initially served cached data. After cache expiry it returned an empty list while ping still succeeded. No daemon marker changed. | Both helper processes stayed alive. The independent peer made a fresh read. After service returned the affected client received a notice and verified changed tools over the same pipes. |
| Close helper input or terminate one helper · M6-195 | Input closure ended the helper cleanly. SIGTERM ended it by signal. Both produced stdout EOF and closed input. | The sibling still read its separate catalog. The owner explicitly started and initialized a new helper. Its first fresh list arrived 29–47 ms after launch. |
| Replace the executable and switch back · M4-191, one run | Two distinct builds both reported 0.7.25. A temporary launch path changed twice. The fixture separately changed the catalog and boot marker. | Both live helpers kept their original process and pipes at each swap. Older helpers made no idle read for 30.405 s and refreshed on request. Candidate helpers issued notices after the simulated rollback marker. Four deliberate exits required four owner launches. |

Times are local elapsed observations, including fixture work. Deliberate holds and cache waits are part of the experiment. A notice establishes that the helper asked for a refresh. Only the subsequent client read establishes what that client received.

### One continuous timeline

M1-207 trial one used a scripted owner and an independent AppKit process. Its only host was local. There was no agent session, per-session bridge or remote machine in this trial. The helper belonged to the scripted owner.

| Elapsed ms | Window client and daemon | Helper, streams and owner |
| ---: | --- | --- |
| 4,888–4,954 | The first window closed. Health succeeded before the client process exited. | The owner read the original list on unchanged pipes. |
| 5,028–5,624 | The first client exited. A second opened a window. The same daemon served both. | The helper retained its original pipes. |
| 10,829–11,309 | The fixture held a profile response while daemon health succeeded. | The list missed the deadline and then completed under the original request ID. |
| 11,571–11,607 | The daemon received SIGTERM and exited. The owner saw health EOF. The second window process survived. | Ping succeeded on the existing helper before the replacement daemon launched. |
| 12,314–14,111 | The replacement passed health at 12,314 ms. | The helper sent a notice at 14,109 ms. The owner verified generation two at 14,111 ms. |

## What the owning client saw after helper exit

| Client and evidence | Before recovery | Verified recovery |
| --- | --- | --- |
| Codex 0.177.4 app-server · M3-171, three idle threads | Status reported failure alongside the previous tool. In the delayed run, no replacement appeared during six seconds after reload acknowledgment. | Explicit reload followed by a status request on the same thread produced a new helper, connected status and the changed two-tool catalog. |
| Standalone Codex CLI 0.177.4 · M3-207, three idle conversations | After SIGTERM, `/mcp verbose` showed **failed** with two current tools. A short-lived reader had already exited. | Explicit `codex resume <id>` in the same disposable project restored the saved conversation ID. A new persistent helper appeared before the inventory request. Status showed **connected** with three current tools. |

Both client tests used zero turns and a fake catalog. Neither a cached count nor a fresh inventory from a short-lived reader establishes a persistent connection. For the terminal steps, see [Resume standalone Codex after a local helper exits](../features/remote-mcp.md#resume-standalone-codex-after-a-local-helper-exits). Check activity and the destination before repeating an interrupted action.

## Inferred behavior and missing evidence

| Event | Basis and remaining check |
| --- | --- |
| Close one Otto window, close the last one, quit or reopen Otto | **Source only.** [Window handling](../../apps/desktop/src-tauri/src/windows.rs) removes a closing window from the registry when another app window remains. Closing the last app window requests exit after a snapshot. [Event handling](../../apps/desktop/src-tauri/src/main.rs) can intercept a pane close. Actual Tauri window destruction, app exit, restored windows and daemon ownership remain unobserved here. |
| Signed update, failed update and rollback | **Unmeasured.** The [finisher tests](../../apps/desktop/src-tauri/src/updater/finish.rs) use test applications and a fake daemon. A signed run would need old and new app and daemon build identities, launchd handoff, version readiness, restored state and each client's first fresh result after both installation and rollback. |
| Host sleep and wake | **Unmeasured.** A delayed response or closed listener cannot establish sleep behavior. Capture the host sleep and wake events independently, then compare original process, pipe and connection identities, first healthy response and first verified client result. A second device needs its own timeline. |
| Active terminal, agent turn, pending approval or interrupted write | **Outside these runs.** [PTY persistence](../../crates/otto-sessions/tests/persist_restart.rs) and [runtime holder survival](../../crates/otto-agent-protocol/tests/runtime_holder_survival.rs) exercise manager or runtime replacement. Compare child identity, gap output, session and turn IDs, outstanding decisions and actual effects independently. These observations establish no replay or approval guarantee. |
| Other clients and hosts | **Unmeasured here.** Interactive Claude Code recovery, automatic reconnection over longer waits and direct LAN HTTP behavior need client-specific evidence. A local [startup marker](../../crates/ottod/src/mcp_tools/reconnect.rs) can prompt fresh reads on the configured loopback connection. It cannot report a different host's restart. |

## Recording another trial

The run labels above identify the original local verification records. [The repository helper fixture](../../scripts/test-mcp-restart.mjs) covers simulated catalog outages, idle markers, independent listeners and same-build replacement. Its listener restart alone supplies no daemon or desktop exit evidence.

For each actor record a local generation label, elapsed times, build identity, exit status, stream EOF and the first successful read of changed data. Separate window close from process exit and fresh launch from reattachment. Keep a second independent reader as a control. For session and view checks, see [Session identity](session-identity.md) and [View retention](view-retention.md).
