# Threads composer and queue

## P0 · Keep drafts and follow-ups intact

- [x] Reproduced typing before initial draft recovery being marked saved with zero writes. The regression now observes one write against the recovered revision, then a clean sync retaining the local text, attachments and explicit default effort. It exercises both an absent and a saved remote draft.
- [x] Edit and Undo recover model, effort, access and Plan overrides from the daemon, including explicit defaults. The previous response omitted these and depended on a local cache that disappeared on reconnect. Older daemons can still use the current window's cache. Provider changes start fresh and cannot be queued.
- [x] Failed steering keeps queued attachments and settings available for Edit. Successful delivery releases them. Undo leaves later messages in place and offers Move to draft when a requeue fails. A stale response or toast cannot move a prompt into a new account.
- [x] The local queue cache has one budget across threads, 64 entries and 24 MiB of base64 characters. The regression adds two 13 MiB entries, checks the older upload was released and restores it from the daemon. Draft submission snapshots copy flat records without encoding an entire upload into JSON on the keypress. Acknowledgement compares upload fields directly.

## P1 · Delivery, keyboard and international input

- [x] New devices prefer Steer when the provider advertises it. Queue remains a saved preference and the alternate action on supporting providers. Unsupported agents quietly queue on ordinary sends. An explicit attempt to steer reports the fallback. Sending from idle retains queue delivery in case another device starts a turn first.
- [x] Queue previews show full text, the current wait reason or a delivery error. A phone folds multiple rows and an expanded list scrolls within a height limit. Checked the last of 20 rows at 390 × 660 with a long mixed-language message. The browser test exposed a stale selection on Edit in composer, fixed by capturing the requested row before closing its preview.
- [x] Cursor ownership follows the connection, person, workspace, pane and thread. Caret movement skips history parsing until a real history step. Typing, selection or a modifier key leaves normal text navigation in control.
- [x] Both new and existing thread composers expose a searchable emoji picker through +. The shortcode menu tracks its active option, clamps to the visual viewport and defers to IME composition. Tests cover Escape, Shift+Tab, Enter, mixed Hebrew and Arabic, skin tones, flags, family sequences, variation selectors, literal unknown names, URLs, inline code and nested fences. URL query and fragment shortcodes previously changed in rendered prose.

## Evidence and limits

| Check | Result |
| --- | --- |
| 15 focused Node unit files including `i3ThreadsAgentsTermGit`, `runtimeDraftPersistence`, `threadsTaskStop`, `runtimeComposerOwnership`, `runtimeComposerSend`, `emoji` and `textDirection` | 142 passed, no failures or skips |
| All 8 `desktop-composer-emoji` cases plus the two queue cases from `desktop-threads-groups` | 10 passed on Chromium, 10 passed on WebKit |
| Streamed reply split partway through a joined emoji, two RTL paragraphs, an English paragraph with Arabic, and a code block | Both engines retained source order through Copy, kept English and code LTR and rendered the other paragraphs RTL. The clipboard was mocked. |
| Send snapshot helper with a 4 MiB synthetic base64 string, Node 26.10.0, one warmup then ten iterations | Previous JSON round trip took 3.10 ms median and 3.59 ms worst. The new snapshot took under 0.01 ms per iteration. These timings isolate the helper and exclude Svelte proxies, rendering and the network. |

Browser evidence uses Vite with mock data, a fresh Playwright context and one worker. The phone case runs at phone width. Physical devices, a native IME, real provider logins and live daemons were outside this check. The integration run owns the Rust wire regression `unqueue_preserves_explicit_defaults_and_turn_settings_on_the_wire`, fake-agent delivery and full UI gates.
