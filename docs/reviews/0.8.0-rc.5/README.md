# Otto 0.8.0-rc.5 interaction review

The [application review](../2026-12-15-otto-application-review.md) describes what worked well and where everyday tasks took too many steps. Download the [interactive study](../../design/interaction-review.html) and open it locally to try ten alternatives each for Connections, Query and Workflows. The first design in each group is the one implemented here.

## Desktop

These screenshots use synthetic connections, workflow runs and pairing details in an isolated Playwright workspace. The failure in the workflow example is intentional.

| Task | Light | Dark |
| --- | --- | --- |
| **Quick open** · Filter by name, host, environment or engine. Open a result directly or inspect it with the info button. | ![Connections in light mode](connections-light.png) | ![Connections in dark mode](connections-dark.png) |
| **Query desk** · Check the target, run a query and resize the results. Use Record to inspect one row. | ![Query and results in light mode](query-1400-light.png) | ![Query and results in dark mode](query-1400-dark.png) |
| **Action inbox** · Inspect a failure and retry from the selected step while keeping the queue in view. | ![Workflow retry in light mode](inbox-light.png) | ![Workflow retry in dark mode](inbox-dark.png) |
| **Remote computers** · Choose a Mac by Tailscale IP with DNS disabled. Verify the port and fingerprint on the destination Mac. | ![Direct IP setup in light mode](tailscale-light.png) | ![Direct IP setup in dark mode](tailscale-dark.png) |

## Phone

Tap a target to open it. After running a query, use Editor to return to the draft. Tap a workflow run to open its details and use Back to return to the queue.

| Connections | Query | Workflows |
| --- | --- | --- |
| ![Small phone connection list](conn-list-320.png) | ![Phone results](query-390-light.png) | ![Phone run queue](inbox-phone-light.png) |
| ![Dark connection list](conn-list-390.png) | ![Dark phone results](query-390-dark.png) | ![Dark phone run queue](inbox-phone-dark.png) |
