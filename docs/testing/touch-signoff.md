# Touch and keyboard sign-off

Run the emulation checks from `ui/` with an isolated test slot and the usual fake providers.
The scripts use fixture data, including a disposable local Git repository.

```sh
npx playwright test pull-refresh-mobile.spec.ts keyboard-signoff-mobile.spec.ts \
  touch-transport-mobile.spec.ts desktop-pointer-destinations.spec.ts \
  --project=iphone-se --project=iphone-portrait --project=ipad-portrait \
  --project=android-phone --project=desktop-browser
```

The Playwright report includes JSON attachments with the revision, UI changes digest,
viewport dimensions, keyboard state and the actual hit at the center and four inset
corners of each checked action. The toolbar probe scrolls overflowing tab strips
and restores their position. The keyboard checks use an emulated visual viewport.
The standalone and hardware keyboard cases also use emulation.

## Physical device pass

Record the exact build, device, OS, browser or installed app mode and input method.
Use a test workspace and a disposable conversation. Repeat the same checks on an
iPhone in Safari with browser bars expanded and collapsed, the installed Home
Screen app, iPad split view and iPad with a hardware keyboard.

1. Enter a draft in a Codex thread. Show the keyboard and rotate in both directions.
   Check that the draft stays intact and Send remains visible and operable.
2. Open the model picker, focus search and scroll to the last advertised effort.
   Try each available effort. Check that the selected value persists on close.
3. Send the draft once. Confirm one matching message in the fixture conversation.
   Show a pending test approval, focus the composer and verify every decision
   is reachable. Decline the test request.
4. Pull the list past the release prompt, then release. Confirm one refresh with
   no navigation. Repeat mid-list, in a long draft and inside a transcript.
   These interactions should only scroll their own content.

For each step capture a screenshot and record the visible viewport while the
controls are in use. Safari Web Inspector can read the current values.

```js
({
  layout: [innerWidth, innerHeight],
  visible: [visualViewport.width, visualViewport.height],
  offsetTop: visualViewport.offsetTop,
  scale: visualViewport.scale,
  keyboard: document.documentElement.dataset.kb === 'open',
  standalone: matchMedia('(display-mode: standalone)').matches
})
```

Record a blocked step with the dependency, recovery action and observed fallback
result. Only mark the original task complete after verifying its intended result.
Keep missing physical coverage explicit in the release evidence.
