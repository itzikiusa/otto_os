# Working in Otto

Start with the conversation, file or change a person opened. Keep the next action close to it. See the [component and accessibility guidelines](docs/design/guidelines/README.md) for implementation rules.

## The desktop workspace

One navigator gives access to every permitted module. Each page has one toolbar. Threads and Agents can fold the navigator while their own lists are visible. A file link belongs to one inspector. An arriving answer, a selected child and a new Git status should leave the reader's column in place. Prefer a small label with the reason work is waiting. Keep actions on the object they affect.

Settings → Appearance → Workspace layout and the command palette both change the current workspace in place. The setting belongs to the device. Atlas preserves the existing navigation preference. Other layouts remember their expanded navigator independently. Change the layout without resetting a custom accent, theme, editor or panel width.

- **Atlas, Signal and Index** prioritize a visible list of destinations, with different widths and label density.
- **Horizon, Relay and Studio** put destinations above the document. Overflow stays available in More.
- **Paper** uses text navigation and a serif reading column. Source and terminal text keep their own fonts.
- **Grid** groups tools in two columns. **Focus** puts search first. **Prism** separates the document from translucent navigation.

[Compare the actual pages](docs/reviews/otto-redesign-20261212/gallery.html) in both appearance schemes. These examples use disposable data. Select any layout in Otto to see it with your own theme.

## Smaller windows and assistive input

Keep the same phone drawer and tablet controls for every layout. Put the composer and picker within the visible browser area. Restore the opening control on dismissal and keep code left-to-right when the surrounding paragraph reads right-to-left. Preserve the visible line across a resize. Activity alone should never steal focus.

## Source and verification

The registry lives in [workspaceLooks.ts](ui/src/lib/workspaceLooks.ts). Colors and spacing use [shared tokens](ui/src/lib/tokens.css). Keep content opaque. Honor reduced motion and transparency. Run the [contrast checks](ui/unit/workspaceLooks.test.ts) and [layout scenarios](ui/e2e/desktop-workspace-looks.spec.ts) for each addition. Set `OTTO_LOOK_SHOTS` to a temporary directory for the isolated desktop Chromium scenario to capture new examples. Encode local examples as 1200 × 750 WebP at quality 88 in `ui/public/looks/`. The app loads only the selected example.
