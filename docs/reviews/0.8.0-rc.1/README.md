# Otto 0.8.0-rc.1 review

This candidate brings together the changes tracked in the [product backlog](../../reports/2026-12-14-otto-product-and-security-backlog.md). That document records the original plan and acceptance criteria. The [delivery record](../../reports/2026-12-14-otto-delivery.md) describes earlier local checks. Neither document establishes that a signed update has reached an installed Mac.

## Desktop evidence

The local production preview passed 41 cases in each of Chromium and WebKit in both light and dark themes, with no retries or skips. Tests used isolated accounts, mock services and a disposable daemon. The screenshots show synthetic data. The connection example pairs WebKit in light mode with Chromium in dark mode. The captures precede the final import cleanup.

| Workflow | Light | Dark |
| --- | --- | --- |
| Resize Settings and navigate back | [Light](resized-phone-light.png) | [Dark](resized-phone-dark.png) |
| Preview a local JSON file on a narrow screen | [Light](br1-json-a11y-phone-light.png) | [Dark](br1-json-a11y-phone-dark.png) |
| Distinguish connections with matching names | [Light](db-narrow-light.png) | [Dark](db-narrow-dark.png) |
| Review a pending database edit | [Light](db-edit-staged-light.png) | [Dark](db-edit-staged-dark.png) |
| Reopen a failed MCP reconnect attempt | [Light](mcp-reopened-retry-light.png) | [Dark](mcp-reopened-retry-dark.png) |

## Limits and follow-up

- Recheck native window close and explicit Quit with an unsaved edit. Verify idle clients after sleep and restart, including a client that needs manual refresh.
- Verify the signed upgrade on an installed Mac and a second installation. Record build identity, preserved user state, rollback and a continuous local session timeline. The [lifecycle checklist](../../testing/local-update-lifecycle.md) separates simulator evidence from installed behavior.
- Saved reports and offline CI output have different coverage from a fresh job. Coverage, freshness, custom detection and independent comparisons have outstanding gaps. No vendor ranking or complete assessment is claimed.
- Verify actual issue and pull request destinations before using live integrations. The local checks used fixtures.
- After distribution, compare equivalent observation windows with the [release outcomes template](../../testing/release-outcomes-template.md).
