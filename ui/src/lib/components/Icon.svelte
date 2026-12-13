<script lang="ts" module>
  // Minimal inline icon set (1.5px stroke, 16px viewBox) so we ship zero
  // icon dependencies. Add names as needed — `IconName` is derived from this
  // map, so svelte-check rejects a name that isn't here (an unknown name used
  // to render silently as a dot).
  const paths = {
    people: 'M6 7a2 2 0 1 0 0-4 2 2 0 0 0 0 4ZM2 13v-1a4 4 0 0 1 8 0v1M11 3a2 2 0 0 1 0 4m1 2a3 3 0 0 1 2 3v1',
    // modules
    home: 'M2.5 8.2 8 3l5.5 5.2M4 7.2V13h8V7.2M6.5 13V9.5h3V13',
    terminal: 'M2.5 3.5h11a1 1 0 0 1 1 1v7a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1v-7a1 1 0 0 1 1-1Zm2 3 2 1.7-2 1.8M8.5 10.5h3',
    // Threads (module): overlapping conversation bubbles — multi-session textual workspace
    threads: 'M2.8 2.5h7.2a1 1 0 0 1 1 1v4.2a1 1 0 0 1-1 1H6.2L3.8 10.8V8.7H2.8a1 1 0 0 1-1-1V3.5a1 1 0 0 1 1-1ZM11 6h2.2a1 1 0 0 1 1 1v4.2a1 1 0 0 1-1 1h-1v2.1L9.8 12.2H7.2a1 1 0 0 1-1-1V9.8',
    shapes: 'M2.5 3a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v4a1 1 0 0 1-1 1h-4a1 1 0 0 1-1-1ZM11 8.5a3 3 0 1 1 0 6 3 3 0 0 1 0-6Z',
    chart: 'M2.5 2.5v10a1 1 0 0 0 1 1h10M5 11V8m3 3V5m3 6V7.5',
    gauge: 'M8 13.5a5.5 5.5 0 1 1 5.5-5.5M8 8l2.5-2M3.4 8.4l.5.2m8.2-.2-.5.2M5.2 5.2l.4.4',
    plug: 'M5.5 2v3M10.5 2v3M4 5h8v2.5a4 4 0 0 1-4 4 4 4 0 0 1-4-4V5ZM8 11.5V14',
    branch: 'M4.5 3.5a1.5 1.5 0 1 0 0 .01M4.5 12.5a1.5 1.5 0 1 0 0 .01M11.5 3.5a1.5 1.5 0 1 0 0 .01M4.5 5v6M11.5 5v1.5a3 3 0 0 1-3 3h-1',
    gear: 'M8 5.5A2.5 2.5 0 1 1 8 10.5 2.5 2.5 0 0 1 8 5.5Zm-5.5 2.5h1m9 0h1M8 2.5v1m0 9v1M4.1 4.1l.7.7m6.4 6.4.7.7m0-7.8-.7.7M4.8 11.2l-.7.7',
    // sidebar modules that used to share a glyph (Vault, Browser, Scheduled Tasks, MCP)
    book: 'M8 4.3C6.8 3.4 5 3 2.5 3v9.2c2.5 0 4.3.4 5.5 1.3 1.2-.9 3-1.3 5.5-1.3V3C11 3 9.2 3.4 8 4.3Zm0 0v9.2',
    compass: 'M8 2.5a5.5 5.5 0 1 1 0 11 5.5 5.5 0 0 1 0-11Zm2.4 3.1L9.1 9.1 5.6 10.4l1.3-3.5 3.5-1.3Z',
    calendar: 'M3.5 3.5h9a1 1 0 0 1 1 1v8a1 1 0 0 1-1 1h-9a1 1 0 0 1-1-1v-8a1 1 0 0 1 1-1Zm-1 3h11M5.5 2v2.5M10.5 2v2.5M5.5 9.3h.01M8 9.3h.01m2.5 0h.01',
    server: 'M3.5 2.5h9a1 1 0 0 1 1 1V6a1 1 0 0 1-1 1h-9a1 1 0 0 1-1-1V3.5a1 1 0 0 1 1-1Zm0 6.5h9a1 1 0 0 1 1 1v2.5a1 1 0 0 1-1 1h-9a1 1 0 0 1-1-1V10a1 1 0 0 1 1-1Zm1.8-4.25h.01m-.01 6.5h.01',
    // Design Hall (module): a diamond inside a diamond — a design, set in its hall
    designHall: 'M8 1.8 14.2 8 8 14.2 1.8 8 8 1.8Zm0 3.4L10.8 8 8 10.8 5.2 8 8 5.2Z',
    // Workbench (module): a page with a code bracket pair — scratch scripts
    workbench: 'M3.5 2.5h6l3 3v8h-9v-11Zm6 0v3h3M6.5 8 5 9.5 6.5 11M9.5 8 11 9.5 9.5 11',
    // IDE (module): window with project rail + </> code glyph
    ide: 'M2 3.5a1 1 0 0 1 1-1h10a1 1 0 0 1 1 1v9a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1v-9Zm3.2-1v11M8.2 6.5 6.7 8l1.5 1.5M11.3 6.5 12.8 8l-1.5 1.5',
    // Debugger controls: bug, step over, step into, step out
    bug: 'M6 5.5a2 2 0 1 1 4 0M5 6h6v3.5a3 3 0 0 1-6 0V6Zm-2.5 1.5H5m6 0h2.5M2 9.5h3m6 0h3M3 12l2.2-1m7.8 1-2.2-1M5.2 3.2l1.1 1.1m4.5-1.1L9.7 4.3',
    stepOver: 'M3 9.5a5 5 0 0 1 10 0M10.5 7.5 13 9.8l.5-3.2M8 12a1 1 0 1 1 0 .01',
    stepInto: 'M8 2.5v7M5.2 6.8 8 9.6l2.8-2.8M4.5 13h7',
    stepOut: 'M8 10.5v-8M5.2 5.2 8 2.4l2.8 2.8M4.5 13h7',
    // Design Hall studios + learning (in-page glyphs, not sidebar modules)
    frame: 'M5.5 2.5v11M10.5 2.5v11M2.5 5.5h11M2.5 10.5h11',
    layout: 'M3 2.5h10a.5.5 0 0 1 .5.5v10a.5.5 0 0 1-.5.5H3a.5.5 0 0 1-.5-.5V3a.5.5 0 0 1 .5-.5Zm-.5 3.5h11M7 6v7.5',
    palette: 'M8 2.5a5.5 5.5 0 1 0 0 11c.9 0 1.3-.6 1.1-1.3-.3-.9.2-1.7 1.2-1.7h1.2a2 2 0 0 0 2-2A5.8 5.8 0 0 0 8 2.5Zm-3 5.2h.01M6.2 5h.01M9.3 4.6h.01M11.3 6.6h.01',
    // museum front — Spatial Hall
    gallery: 'M2 6 8 2.5 14 6M2.5 6h11M3 13.5h10M4 7.5V12M6.7 7.5V12M9.3 7.5V12M12 7.5V12',
    // light bulb — "What Otto learned"
    bulb: 'M6 12.5h4M6.6 14h2.8M8 2a4 4 0 0 0-2.5 7.1c.4.4.7.9.7 1.4v.5h3.6v-.5c0-.5.3-1 .7-1.4A4 4 0 0 0 8 2Z',
    // four-point spark — a prompt / generation
    sparkle: 'M7 2l1.2 3.3L11.5 6.5 8.2 7.7 7 11 5.8 7.7 2.5 6.5l3.3-1.2L7 2Zm5 7.5.5 1.5 1.5.5-1.5.5-.5 1.5-.5-1.5-1.5-.5 1.5-.5.5-1.5Z',
    // three dots — a "More actions" menu (ringed dots so they read at 12–14px)
    more: 'M3.2 8a.8.8 0 1 0 1.6 0 .8.8 0 1 0-1.6 0m4 0a.8.8 0 1 0 1.6 0 .8.8 0 1 0-1.6 0m4 0a.8.8 0 1 0 1.6 0 .8.8 0 1 0-1.6 0',
    // funnel — filter rows / a filter row under a grid header
    filter: 'M2.5 3.5h11L9.2 8.6v4.4l-2.4-1.3V8.6L2.5 3.5Z',
    // indented lines — Format / beautify a query
    format: 'M2.5 4h11M5 7h8.5M5 10h6M2.5 13h11',
    // sigma — aggregate (GROUP BY / COUNT / SUM) in the query builder
    sigma: 'M12 3.5H4.5L8.6 8l-4.1 4.5H12',
    // two side-by-side panes — Compare
    columns: 'M2.5 3h4.5v10H2.5V3Zm6.5 0h4.5v10H9V3Z',
    // Diff toolbar (PR Code tab): unified rows, soft-wrap, expand/collapse all, tests.
    unified: 'M3 3h10a1 1 0 0 1 1 1v8a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1Zm-1 5h12',
    wrap: 'M2.5 4h11M2.5 8h9a2 2 0 0 1 0 4H8.5m1.5-1.5L8.5 12 10 13.5M2.5 12h3',
    unfold: 'M8 6.5V2M5.5 4.5 8 2l2.5 2.5M8 9.5V14M5.5 11.5 8 14l2.5-2.5M3 8h10',
    fold: 'M8 2v4.5M5.5 4 8 6.5 10.5 4M8 14V9.5M5.5 12 8 9.5l2.5 2.5M3 8h10',
    flask: 'M6.2 2.5h3.6M6.8 2.5v4L3.2 12.4a.8.8 0 0 0 .7 1.1h8.2a.8.8 0 0 0 .7-1.1L9.2 6.5v-4M4.8 10h6.4',
    // two opposed arrows — swap the side-by-side panes
    swap: 'M2.5 5.5h10M10 3l2.5 2.5L10 8M13.5 10.5h-10M6 8l-2.5 2.5L6 13',
    // stored procedure — a runnable block (rounded card + play glyph)
    procedure: 'M3.5 3h9a1 1 0 0 1 1 1v8a1 1 0 0 1-1 1h-9a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1Zm2.3 2.7 3.4 2.3-3.4 2.3V5.7Z',
    // stored function — curly braces { } denoting a callable routine
    function: 'M6.3 2.8c-1.2 0-1.6.6-1.6 1.8 0 1.3.1 1.9-1.2 2.2v.4c1.3.3 1.2.9 1.2 2.2 0 1.2.4 1.8 1.6 1.8M9.7 2.8c1.2 0 1.6.6 1.6 1.8 0 1.3-.1 1.9 1.2 2.2v.4c-1.3.3-1.2.9-1.2 2.2 0 1.2-.4 1.8-1.6 1.8',
    // ui chrome
    sidebar: 'M3 3h10a1 1 0 0 1 1 1v8a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1Zm3 0v10',
    panel: 'M3 3h10a1 1 0 0 1 1 1v8a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1Zm7 0v10',
    panelOpen: 'M3 3h10a1 1 0 0 1 1 1v8a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1Zm6 0v10m1-10v10m1-10v10m1-10v10',
    plus: 'M8 3.5v9M3.5 8h9',
    smile: 'M8 1.5a6.5 6.5 0 1 1 0 13 6.5 6.5 0 1 1 0-13ZM5.6 6.4h.01M10.4 6.4h.01M5.5 9.5a3 3 0 0 0 5 0',
    minus: 'M3.5 8h9',
    x: 'M4 4l8 8M12 4l-8 8',
    copy: 'M6 6h6.5a1 1 0 0 1 1 1v6.5a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1Zm-1.5 4.5H4a1 1 0 0 1-1-1V3a1 1 0 0 1 1-1h6.5a1 1 0 0 1 1 1v.5',
    search: 'M7 2.5a4.5 4.5 0 1 1 0 9 4.5 4.5 0 0 1 0-9Zm3.4 7.9 3.1 3.1',
    chevronDown: 'M4 6l4 4 4-4',
    chevronUp: 'M4 10l4-4 4 4',
    chevronLeft: 'M10 4l-4 4 4 4',
    chevronRight: 'M6 4l4 4-4 4',
    dot: 'M8 6.5a1.5 1.5 0 1 1 0 3 1.5 1.5 0 0 1 0-3Z',
    check: 'M3 8.5l3.2 3L13 4.5',
    user: 'M8 2.5a3 3 0 1 1 0 6 3 3 0 0 1 0-6Zm-5.5 11a5.5 5.5 0 0 1 11 0',
    userCheck: 'M6.5 2.5a2.8 2.8 0 1 1 0 5.6 2.8 2.8 0 0 1 0-5.6ZM1.5 13.5a5 5 0 0 1 9.2-2.7M10.5 11.6l1.5 1.5 2.7-3',
    folder: 'M2 4.5a1 1 0 0 1 1-1h3.3l1.4 1.5H13a1 1 0 0 1 1 1v5.5a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1v-7Z',
    file: 'M4 2.5h5l3 3v8H4v-11Zm5 0v3h3',
    note: 'M3.5 2.5h9v9l-2 2h-7v-11Zm7 11v-2h2',
    play: 'M5 3.5l7 4.5-7 4.5v-9Z',
    pause: 'M5.5 3.5v9M10.5 3.5v9',
    refresh: 'M13 8a5 5 0 1 1-1.5-3.6M13 2.5V5h-2.5',
    trash: 'M3 4.5h10m-8.5 0V3a1 1 0 0 1 1-1h3a1 1 0 0 1 1 1v1.5m1.8 0-.6 8a1 1 0 0 1-1 .9H6.3a1 1 0 0 1-1-.9l-.6-8',
    edit: 'M9.5 3.5l3 3-6.5 6.5-3.4.4.4-3.4 6.5-6.5ZM8.5 4.5l3 3',
    zap: 'M8.8 2 4 9h3.2L7.2 14 12 7H8.8L8.8 2Z',
    globe: 'M8 2.5a5.5 5.5 0 1 1 0 11 5.5 5.5 0 0 1 0-11Zm-5.5 5.5h11M8 2.5c-1.8 1.6-2.6 3.5-2.6 5.5S6.2 12 8 13.5c1.8-1.5 2.6-3.5 2.6-5.5S9.8 4.1 8 2.5Z',
    arrowUp: 'M8 13V3m-4 4 4-4 4 4',
    arrowDown: 'M8 3v10m-4-4 4 4 4-4',
    commit: 'M8 5.5a2.5 2.5 0 1 1 0 5 2.5 2.5 0 0 1 0-5ZM1.5 8h4M10.5 8h4',
    merge: 'M4.5 3.5a1.5 1.5 0 1 0 0 .01M4.5 12.5a1.5 1.5 0 1 0 0 .01M11.5 12.5a1.5 1.5 0 1 0 0 .01M4.5 5v6m0-5.5c0 3 2.5 5.5 5.5 5.5',
    comment: 'M2.5 3.5h11v7h-6l-3 2.5v-2.5h-2v-7Z',
    split: 'M3 3h10a1 1 0 0 1 1 1v8a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1Zm5 0v10',
    eye: 'M1.5 8s2.5-4.5 6.5-4.5S14.5 8 14.5 8 12 12.5 8 12.5 1.5 8 1.5 8Zm6.5-1.8a1.8 1.8 0 1 1 0 3.6 1.8 1.8 0 0 1 0-3.6Z',
    eyeOff: 'M2.5 3 13.5 13M6.2 6.3a1.8 1.8 0 0 0 2.5 2.5M4.6 4.8C2.9 5.9 1.5 8 1.5 8s2.5 4.5 6.5 4.5c1 0 1.9-.2 2.7-.6m1.9-1.4C13.7 9.4 14.5 8 14.5 8S12 3.5 8 3.5c-.5 0-1 .1-1.5.2',
    grip: 'M6 4h.01M10 4h.01M6 8h.01M10 8h.01M6 12h.01M10 12h.01',
    key: 'M9.5 2.5a4 4 0 1 1-3.4 6.1L2 12.7V14h2.5v-1.5H6V11l1.4-1.4A4 4 0 0 1 9.5 2.5Zm1 3a.8.8 0 1 0 0 .01',
    db: 'M8 2c3 0 5 .9 5 2s-2 2-5 2-5-.9-5-2 2-2 5-2Zm-5 2v8c0 1.1 2 2 5 2s5-.9 5-2V4M3 8c0 1.1 2 2 5 2s5-.9 5-2',
    box: 'M8 2 14 5v6l-6 3-6-3V5l6-3Zm-6 3 6 3 6-3M8 8v6',
    // cloud (AWS console)
    cloud: 'M5 12.5h6.5a2.5 2.5 0 0 0 .3-5 3.5 3.5 0 0 0-6.7-.8A3 3 0 0 0 5 12.5Z',
    // ship's wheel (Kubernetes console)
    helm: 'M8 5a3 3 0 1 1 0 6 3 3 0 0 1 0-6Zm0-3v3m0 6v3M2 8h3m6 0h3M3.8 3.8l2.1 2.1m4.2 4.2 2.1 2.1m0-8.4-2.1 2.1m-4.2 4.2-2.1 2.1',
    // three stages on a line (Jenkins console)
    pipeline: 'M3 6.5a1.5 1.5 0 1 1 0 3 1.5 1.5 0 0 1 0-3Zm5 0a1.5 1.5 0 1 1 0 3 1.5 1.5 0 0 1 0-3Zm5 0a1.5 1.5 0 1 1 0 3 1.5 1.5 0 0 1 0-3ZM4.5 8h2m3 0h2',
    // shipping container (Containers console)
    containers: 'M2 4.5a1 1 0 0 1 1-1h10a1 1 0 0 1 1 1v7a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1v-7Zm3.3-1v9m2.7-9v9m2.7-9v9',
    clock: 'M8 2.5a5.5 5.5 0 1 1 0 11 5.5 5.5 0 0 1 0-11ZM8 5v3.2l2.2 1.3',
    // ⌘ — four corner loops around a centre square
    command:
      'M6 6V4.5A1.5 1.5 0 1 0 4.5 6H6Zm0 0h4M6 6v4m4-4V4.5A1.5 1.5 0 1 1 11.5 6H10Zm0 0v4m0 0h1.5a1.5 1.5 0 1 1-1.5 1.5V10Zm0 0H6m0 0v1.5A1.5 1.5 0 1 1 4.5 10H6Z',
    pr: 'M4.5 3.5a1.5 1.5 0 1 0 0 .01M4.5 12.5a1.5 1.5 0 1 0 0 .01M11.5 12.5a1.5 1.5 0 1 0 0 .01M4.5 5v6M11.5 11V6.5L9 4m2.5 0H9m2.5 0v2.5',
    grid: 'M2.5 2.5h4v4h-4v-4Zm7 0h4v4h-4v-4Zm-7 7h4v4h-4v-4Zm7 0h4v4h-4v-4Z',
    square: 'M3 3h10a.5.5 0 0 1 .5.5v9a.5.5 0 0 1-.5.5H3a.5.5 0 0 1-.5-.5v-9A.5.5 0 0 1 3 3Z',
    archive: 'M2 3.5h12v2.5H2V3.5Zm1 2.5v6.5a.5.5 0 0 0 .5.5h9a.5.5 0 0 0 .5-.5V6M6.5 8.5h3',
    maximize: 'M6 2.5H2.5V6M10 2.5h3.5V6M6 13.5H2.5V10M10 13.5h3.5V10',
    minimize: 'M2.5 6H6V2.5M13.5 6H10V2.5M2.5 10H6v3.5M13.5 10H10v3.5',
    info: 'M8 2.5a5.5 5.5 0 1 1 0 11 5.5 5.5 0 0 1 0-11ZM8 7.5v4M8 5.5v.5',
    // Help: a question mark in the same 5.5 circle as info.
    help: 'M8 2.5a5.5 5.5 0 1 1 0 11 5.5 5.5 0 0 1 0-11ZM6.4 6.6a1.6 1.6 0 1 1 2.4 1.4c-.5.3-.8.7-.8 1.2v.3M8 11v.5',
    // Sliders (customize): two rails, each with a short knob.
    sliders: 'M2.5 5h11M2.5 11h11M10 3.5v3M6 9.5v3',
    // triangle + "!" — warnings, cautions, failed-but-recoverable states
    warning: 'M8 2.3 14.2 13.2H1.8L8 2.3ZM8 6.6v3M8 11.3v.1',
    link: 'M6.5 9.5a3.5 3.5 0 0 0 4.95 0l1.5-1.5a3.5 3.5 0 0 0-4.95-4.95l-.88.88M9.5 6.5a3.5 3.5 0 0 0-4.95 0l-1.5 1.5a3.5 3.5 0 0 0 4.95 4.95l.88-.88',
    external: 'M10.5 3.5h2v2M12.5 3.5 7 9M8 4H4a1 1 0 0 0-1 1v7a1 1 0 0 0 1 1h7a1 1 0 0 0 1-1V8',
    ticket: 'M2 5.5a1 1 0 0 1 1-1h10a1 1 0 0 1 1 1v1.6a1.5 1.5 0 0 0 0 2.8V11.5a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1V9.9a1.5 1.5 0 0 0 0-2.8V5.5ZM9.5 5.5v5',
    slack: 'M5.5 9.5a1.5 1.5 0 0 1-1.5 1.5 1.5 1.5 0 0 1-1.5-1.5V8H5.5v1.5ZM6.5 9.5V5a1.5 1.5 0 0 1 3 0v4.5a1.5 1.5 0 0 1-3 0ZM6.5 6.5a1.5 1.5 0 0 1 1.5-1.5 1.5 1.5 0 0 1 1.5 1.5H8V6.5ZM6.5 7.5H11a1.5 1.5 0 0 1 0 3h-4.5V7.5ZM9.5 6.5a1.5 1.5 0 0 1 1.5-1.5 1.5 1.5 0 0 1 1.5 1.5 1.5 1.5 0 0 1-1.5 1.5H9.5V6.5ZM8 10.5v4.5a1.5 1.5 0 0 1-3 0 1.5 1.5 0 0 1 1.5-1.5H8ZM9.5 11H11a1.5 1.5 0 0 1 1.5 1.5 1.5 1.5 0 0 1-1.5 1.5 1.5 1.5 0 0 1-1.5-1.5v-1.5Z',
    bell: 'M8 2a4.5 4.5 0 0 1 4.5 4.5c0 2.5.8 3.5 1.5 4.5H2c.7-1 1.5-2 1.5-4.5A4.5 4.5 0 0 1 8 2ZM6.5 11a1.5 1.5 0 0 0 3 0',
    send: 'M2.5 8l11-5-5 11-1.5-4.5L2.5 8Zm4 1.5 5.5-6.5',
    mail: 'M2.5 4h11a.5.5 0 0 1 .5.5v7a.5.5 0 0 1-.5.5h-11a.5.5 0 0 1-.5-.5v-7a.5.5 0 0 1 .5-.5Zm-.3.6L8 9l5.8-4.4',
    tag: 'M2.5 2.5h5.3l5.7 5.7-5.5 5.5L2.5 8V2.5Zm2.8 2.5a.8.8 0 1 0 0 1.6.8.8 0 0 0 0-1.6Z',
    // Folder with a mini branch fork — a branch checked out in a linked worktree.
    worktree: 'M2 4.5a1 1 0 0 1 1-1h3.3l1.4 1.5H13a1 1 0 0 1 1 1v5.5a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1v-7ZM6.2 7.3v3.4M6.2 8.6c0 1 .9 1.6 1.9 1.6h1.7',
    stash: 'M2.5 4.5h11v3h-11v-3Zm1 3v4h9v-4M5 4.5V3a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v1.5',
    gitPull: 'M8 1.75v8.5m-3.5-3.5L8 10.25l3.5-3.5M2.25 10v2.5c0 .7.55 1.25 1.25 1.25h9c.7 0 1.25-.55 1.25-1.25V10',
    gitPush: 'M8 10.25v-8.5m-3.5 3.5L8 1.75l3.5 3.5M2.25 10v2.5c0 .7.55 1.25 1.25 1.25h9c.7 0 1.25-.55 1.25-1.25V10',
    gitStash: 'M8 1.5v6M5.5 5 8 7.5 10.5 5M4.25 5.5h-1l-1.5 4v3a1 1 0 0 0 1 1h10.5a1 1 0 0 0 1-1v-3l-1.5-4h-1M2 9.5h3.5l1 1.5h3l1-1.5H14',
    gitPop: 'M8 7.5v-6M5.5 4 8 1.5 10.5 4M4.25 5.5h-1l-1.5 4v3a1 1 0 0 0 1 1h10.5a1 1 0 0 0 1-1v-3l-1.5-4h-1M2 9.5h3.5l1 1.5h3l1-1.5H14',
    fetch: 'M8 2.5v8M5 8l3 3 3-3M13 11.5v1.5a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1v-1.5',
    // save/export to a file (CSV, JSON…)
    download: 'M8 2.5v7.5M4.8 7 8 10.2 11.2 7M3 13h10',
    share: 'M11.5 2.5a2 2 0 1 1 0 4 2 2 0 0 1 0-4ZM4.5 6a2 2 0 1 1 0 4 2 2 0 0 1 0-4Zm7 4a2 2 0 1 1 0 4 2 2 0 0 1 0-4Zm-7-1.5 7-3M4.5 8l7 3',
    pin: 'M9 2.5 13.5 7l-2 .5-3.5-3.5L9 2.5ZM6 4l6 6M4 8l4 4-3.5 1.5L3 12l1.5-3.5ZM8 12l-6 2',
    // five-point star — Favorites (sidebar section + add/remove toggles; a
    // "favorited" state fills it via CSS `fill: currentColor` on the path)
    star: 'M8 2.4 9.5 6.24l4.1.24-3.17 2.61 1.04 3.98L8 10.85l-3.47 2.22 1.04-3.98L2.4 6.48l4.1-.24L8 2.4Z',
    radar: 'M8 2.5a5.5 5.5 0 1 1 0 11 5.5 5.5 0 0 1 0-11Zm0 2.6a2.9 2.9 0 1 0 2.9 2.9M8 8l3.4-2.1M8 8h.01',
    image: 'M2.5 3.5h11a1 1 0 0 1 1 1v7a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1v-7a1 1 0 0 1 1-1Zm2.2 2.7a1 1 0 1 1 0 .01M3.5 11.5l3.2-3.4 2 2 2-2.3 3.3 3.7',
    layers: 'M8 2.5 14 5.5 8 8.5 2 5.5 8 2.5Zm-6 5.5 6 3 6-3M2 10.8l6 3 6-3',
    shield: 'M8 2l5 2v4c0 3-2.2 5-5 6-2.8-1-5-3-5-6V4l5-2Zm-2 6 1.5 1.5L10.5 6.5',
    shieldOff: 'M5.2 3.1 8 2l5 2v4c0 1-.2 1.9-.6 2.7m-1.4 1.8c-.8.7-1.8 1.2-3 1.5-2.8-1-5-3-5-6V5M2 2l12 12',
    lock: 'M4.5 7.5h7a1 1 0 0 1 1 1v4a1 1 0 0 1-1 1h-7a1 1 0 0 1-1-1v-4a1 1 0 0 1 1-1Zm1 0V5a2.5 2.5 0 0 1 5 0v2.5M8 10v1.5',
    unlock: 'M4.5 7.5h7a1 1 0 0 1 1 1v4a1 1 0 0 1-1 1h-7a1 1 0 0 1-1-1v-4a1 1 0 0 1 1-1Zm1 0V5a2.5 2.5 0 0 1 4.9-.7M8 10v1.5',
    // Phone access / Continue on phone: a handset with its home bar.
    phone: 'M5.5 1.5h5a1 1 0 0 1 1 1v11a1 1 0 0 1-1 1h-5a1 1 0 0 1-1-1v-11a1 1 0 0 1 1-1ZM7 12.5h2',
    // Live-tab element picker toggle (browser module).
    target: 'M8 1v2.2M8 12.8V15M1 8h2.2M12.8 8H15M8 4.8a3.2 3.2 0 1 1 0 6.4 3.2 3.2 0 0 1 0-6.4ZM8 7.3a.7.7 0 1 1 0 1.4.7.7 0 0 1 0-1.4Z',
    // Live-tab "click to interact" pointer (browser panel).
    cursor: 'M3.5 2.5 12.5 7.3 8.5 8.5 6.7 12.5 3.5 2.5ZM8.5 8.5l3.6 3.6',
    // Assistant (module): a speech bubble holding a spark — the one front door
    // you talk to (distinct from `sparkle`, the in-page "generate" verb).
    assistant: 'M3 2.8h10a1 1 0 0 1 1 1v6.4a1 1 0 0 1-1 1H7.2L4.5 13.5v-2.3H3a1 1 0 0 1-1-1V3.8a1 1 0 0 1 1-1Zm5 1.9.6 1.6 1.6.6-1.6.6L8 9.1l-.6-1.6-1.6-.6 1.6-.6L8 4.7Z',
    // Microphone — push-to-talk / dictation.
    mic: 'M8 2a2 2 0 0 1 2 2v3.5a2 2 0 0 1-4 0V4a2 2 0 0 1 2-2ZM4.2 7.4a3.8 3.8 0 0 0 7.6 0M8 11.2V14m-2 0h4',
    // Curved back-arrow — undo a just-made change (a remembered memory).
    undo: 'M5.2 3.8 2.5 6.5l2.7 2.7M2.5 6.5h7a3.5 3.5 0 0 1 0 7H7',
    // Raised hand — an approval or a question waiting on you.
    hand: 'M5.5 8V3.8a1 1 0 0 1 2 0V7.5m0-4.7a1 1 0 0 1 2 0v4.7m0-3.7a1 1 0 0 1 2 0V9a4.5 4.5 0 0 1-4.5 4.5H7a3.5 3.5 0 0 1-2.9-1.6L2.6 9.6a1 1 0 0 1 1.6-1.2L5.5 10',
    // Door + outward arrow — Sign out.
    logout: 'M6.5 13.5h-3a1 1 0 0 1-1-1v-9a1 1 0 0 1 1-1h3M10.5 5l3 3-3 3M13.5 8H6',
    // Stop — end a running thing (a solid-cornered square, smaller than `square`).
    stop: 'M5.2 4.5h5.6a.7.7 0 0 1 .7.7v5.6a.7.7 0 0 1-.7.7H5.2a.7.7 0 0 1-.7-.7V5.2a.7.7 0 0 1 .7-.7Z',
    // Annotation tools (Snip editor, Canvas): shape / stroke / label / step.
    rectangle: 'M3 4h10a.5.5 0 0 1 .5.5v7a.5.5 0 0 1-.5.5H3a.5.5 0 0 1-.5-.5v-7A.5.5 0 0 1 3 4Z',
    ellipse: 'M8 3.5c3 0 5.5 2 5.5 4.5S11 12.5 8 12.5 2.5 10.5 2.5 8 5 3.5 8 3.5Z',
    arrow: 'M3 13 12.5 3.5M7 3.5h5.5V9',
    line: 'M3 13 13 3',
    marker: 'M2.5 13.5h11M5 11l5.5-7.5 2.3 1.7L7.3 12.7H5Z',
    text: 'M3.5 3.5h9M8 3.5v9M6 12.5h4',
    // Editor | Split | Preview (IDE preview control): source lines; lines beside a pane
    editorLines: 'M2.5 3.5h11M2.5 6.5h11M2.5 9.5h11M2.5 12.5h7',
    editorSplit: 'M1.5 3.5h5M1.5 6.5h5M1.5 9.5h5M1.5 12.5h3.5M9.5 2.5h4a1 1 0 0 1 1 1v9a1 1 0 0 1-1 1h-4a1 1 0 0 1-1-1v-9a1 1 0 0 1 1-1Z',
    // Markdown formatting row (IDE): lists, checklist, quote, inline code.
    listBullet: 'M3 4h.01M3 8h.01M3 12h.01M6 4h7.5M6 8h7.5M6 12h7.5',
    listNumbered: 'M2.5 2.8 3.4 2.3v3.2M2.6 9.4a.9.9 0 1 1 1.4.8l-1.4 1.6h1.6M6.5 4h7M6.5 8h7M6.5 12h7',
    listCheck: 'M2.5 2.8h3v3h-3Zm0 7.4h3v3h-3Zm.7 1.6.8.7 1.2-1.4M7.5 4.3h6M7.5 11.7h6',
    quote: 'M3 3.5v9M6 5h7.5M6 8h7.5M6 11h5',
    code: 'M5.5 4.5 2 8l3.5 3.5M10.5 4.5 14 8l-3.5 3.5',
    step: 'M8 2.5a5.5 5.5 0 1 1 0 11 5.5 5.5 0 0 1 0-11ZM7 6.3 8.4 5.3v5.4',
    // Speaker with sound waves — TTS / Voice Studio & audio playback.
    volume: 'M2.5 6h2.6L8.5 3.2v9.6L5.1 10H2.5V6Zm8.2-.4a3.5 3.5 0 0 1 0 4.8m2-6.8a6 6 0 0 1 0 8.8',
  } satisfies Record<string, string>;

  export type IconName = keyof typeof paths;
  /** Every defined icon name (pickers, tests). */
  export const ICON_NAMES = Object.keys(paths) as IconName[];
  /** Narrow an untyped string (persisted data, API payloads) to an IconName. */
  export function isIconName(v: string): v is IconName {
    return Object.hasOwn(paths, v);
  }
  /** An icon name from untyped data, or `fallback` when it isn't one of ours. */
  export function asIcon(v: string | null | undefined, fallback: IconName = 'dot'): IconName {
    return v && isIconName(v) ? v : fallback;
  }
  /** Glyphs that point along the reading direction: they mirror under
   *  `[dir='rtl']` (accessibility.md §6). Pass `noflip` where the glyph must
   *  stay physical, e.g. a disclosure chevron its wrapper rotates on open. */
  export const DIRECTIONAL: ReadonlySet<IconName> = new Set<IconName>([
    'chevronLeft',
    'chevronRight',
    'arrow',
    'send',
    'undo',
    'logout',
  ]);
</script>

<script lang="ts">
  interface Props {
    name: IconName;
    size?: number;
    /** Keep a directional glyph unmirrored in RTL (see DIRECTIONAL). */
    noflip?: boolean;
  }
  let { name, size = 16, noflip = false }: Props = $props();
</script>

<svg
  width={size}
  height={size}
  viewBox="0 0 16 16"
  fill="none"
  stroke="currentColor"
  stroke-width="1.4"
  stroke-linecap="round"
  stroke-linejoin="round"
  aria-hidden="true"
  class:flip={DIRECTIONAL.has(name) && !noflip}
>
  <path d={paths[name] ?? paths.dot} />
</svg>

<style>
  /* An icon is never squashed by a flex parent (e.g. a padded icon button). */
  svg {
    flex-shrink: 0;
  }
  /* The ONE place directional icons mirror in RTL — don't add per-module
     `[dir='rtl'] … scaleX(-1)` overrides on an Icon, or it flips twice. */
  :global([dir='rtl']) svg.flip {
    transform: scaleX(-1);
  }
  /* …except inside an LTR-pinned island (code, paths, terminals). */
  :global([dir='rtl'] [dir='ltr']) svg.flip {
    transform: none;
  }
</style>
