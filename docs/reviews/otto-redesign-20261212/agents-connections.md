# Agents and Connections · December 12

## P0 · Session status

- [x] A permission dialog could open and close while the terminal stayed idle. The daemon now samples the visible controls, sends the two changes independently of the process status and exposes the current prompt on refresh. Selecting a pane acknowledges its notice while an unanswered prompt stays visible.
- [x] Ordinary prose, a busy footer, a login success or a reminder that the agent was idle could raise a false alert. Foreground agent sessions now use a common check across terminal monitoring and notification hooks. The screen check looks for confirmation controls or a selected choice among multiple options. Permission and question notifications still request attention.
- [x] A delayed list response, a terminal reattachment or a restored notice could overwrite newer activity. The UI reconciles in-flight socket changes across startup, the current workspace and other workspaces. It clears resolved alerts and distinguishes reconnecting from working. A running embedded thread takes precedence over its slower list update.
- [x] A failed History request could trigger repeated reads while the section stayed open. Retry now resumes the request explicitly.
- [x] Query commands could stay active after switching to Structure. The toolbar now releases the editor that published its actions. The regression test reproduces the stale Run command on the previous implementation.

## P1 · Navigation and controls

- [x] The session menu in the desktop fixture went from 23 choices to nine. Find, rename and copy stay at the top. Sharing, attachments, settings, details and session management each have one submenu. The terminal and chat switch remains available in compact panes. The inbox filter is under **Show and sort sessions → Only what needs you**.
- [x] New terminal panes could steal focus from the command field when splitting. The focused pane now respects active input and dialogs.
- [x] A long folder path squeezed the phone thread status down to “I…”. Below 520 px the folder action moves into the menu. Phone tests check that the status and a short title both fit.
- [x] A single connection lost its tab, forcing separate controls for the same operations. One tab and multiple tabs now share the same position, menu and close action. Close and More have 24 px desktop and 44 px touch targets. Closing the last connection returns to the list, including when Connections is beside Agents.
- [x] Checked cross-workspace navigation. A regular click opens the chat as an Agents pane. Command-click or **Open in Threads** takes it to Threads. The browser suite protects both destinations.

## Evidence

The scoped runs passed 205 UI unit tests and 48 distinct browser cases across desktop Chromium, desktop WebKit, iPhone WebKit and Android Chromium. Repeated runs are counted once per project. The browser fixtures use isolated workspaces, fake providers and mocked database responses.

The Agents → Git → Agents revisit made zero measured requests. The scale fixture passed in Chromium and WebKit with 2,000 background rows, 300 archived rows and 200 status events. Ordinary status changes now skip the persistent attention history read, merge, sort and write when no alert needs resolving. Chromium recorded no long task at or above 50 ms during the socket burst.

| View | Captures |
| --- | --- |
| Session menu | [Light](agents-menu-light.png) · [Dark](agents-menu-dark.png) |
| Embedded chat | [Phone](agents-phone.png) |
| Connections | [Light](connections-light.png) · [Dark](connections-dark.png) · [Two open](connections-two.png) |

Live provider variants, physical phones, native macOS window management, SSH hosts and production databases remain outside these runs. Terminal prompts are inferred from visible controls. A provider that changes its prompt layout or language may need additional recognition rules. The shared Rust verification covers daemon tests separately.
