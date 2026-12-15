# Git history and file review

Screenshots use a temporary repository with uncommitted work and two similar branch names. The light captures use Chromium. The dark captures use WebKit.

| View | Light | Dark |
| --- | --- | --- |
| History opens at the checked-out commit. The graph, Changes and both worktree names remain visible. | ![Light history](first-light.png) | ![Dark history](first-dark.png) |
| Selecting a file keeps the graph in place. The path filter and previous and next buttons stay above the diff. | ![Light file view](file-light.png) | ![Dark file view](file-dark.png) |
| On a phone, the graph opens before any detail sheet. The active branch wraps above search. | ![Light mobile](phone-light.png) | ![Dark mobile](phone-dark.png) |

The browser scenario in `ui/e2e/desktop-git-pane-width.spec.ts` also checks that the default landing does not request a patch and that picking a branch for inspection leaves the checkout unchanged.
