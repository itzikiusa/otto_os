// This document opens outside Otto. Use browser system colors, including
// high contrast, with no dependency on the app stylesheet or network.
export const reportStyle = `
:root {
  color-scheme: light dark;
  --line: color-mix(in srgb, CanvasText 16%, Canvas);
  --soft: color-mix(in srgb, CanvasText 4%, Canvas);
  --dim: color-mix(in srgb, CanvasText 70%, Canvas);
  --ink: light-dark(rgb(32 82 165), rgb(142 190 255));
  --green: light-dark(rgb(13 107 78), rgb(105 226 186));
  --amber: light-dark(rgb(152 70 6), rgb(255 187 94));
}
* {box-sizing:border-box}
body {font:15px/1.5 system-ui; color:CanvasText; background:Canvas; max-inline-size:1230px; padding:24px clamp(16px,4vw,52px) 72px; margin:auto; overflow-wrap:anywhere; font-variant-numeric:tabular-nums}
h1,h2,h3,p,ol {margin:0; padding:0}
h1 {line-height:1.14; font-size:clamp(24px,3vw,38px); letter-spacing:-.025em}
h2 {font-size:22px; margin-block:0 8px}
h3 {font-size:15px}
small {font-size:13px; font-weight:450; color:var(--dim)}
p {white-space:pre-wrap; margin-block:8px; max-inline-size:88ch}
a {color:var(--ink); text-underline-offset:3px; text-decoration-thickness:1px}
a:hover {text-decoration:underline}
:focus-visible {outline:3px solid Highlight; outline-offset:3px}
[id] {scroll-margin-top:20px}
:target:not(header) {box-shadow:-3px 0 var(--ink); background:var(--soft)}
.mast,.title {display:flex; flex-wrap:wrap; gap:6px 14px; align-items:center}
.mast {color:var(--dim); padding-bottom:16px; border-bottom:1px solid var(--line); margin-bottom:24px}
.mast b {font-weight:750; font-size:20px; color:CanvasText; letter-spacing:-.04em}
.mast small {margin-left:auto}
header p {color:var(--dim); font-size:17px}
.chip {display:inline-flex; width:fit-content; align-items:center; font-size:13px; color:var(--dim); background:var(--soft); padding:2px 10px; border-radius:14px; font-weight:550}
.chip.good {color:var(--green)}
.chip.warning {color:var(--amber)}
.chip.current {color:var(--ink)}
.chip:is(.good,.warning,.current) {background:color-mix(in srgb,currentColor 10%,Canvas)}
.shell {display:grid; grid-template-columns:180px minmax(0,1fr); gap:clamp(20px,4vw,56px); margin-top:28px}
nav {align-self:start; position:sticky; top:20px; max-height:calc(100dvh - 40px); overflow:auto}
nav a {display:flex; align-items:center; gap:8px; justify-content:space-between; color:CanvasText; text-decoration:none; padding:8px; font-weight:520; border-radius:6px}
nav a:hover {background:var(--soft); text-decoration:none}
nav small {border-radius:8px; background:var(--soft); padding:0 6px}
.stats {display:grid; grid-template-columns:repeat(4,minmax(0,1fr)); gap:16px; padding-block:14px; border-block:1px solid var(--line)}
.stats strong {display:block; font-size:26px; font-weight:620}
.stats span {color:var(--dim); font-size:17px; font-weight:500}
progress {display:block; inline-size:100%; block-size:6px; margin-top:4px; accent-color:var(--ink)}
.path {list-style:none; display:flex; flex-wrap:wrap; margin-block:24px; row-gap:12px}
.path li {position:relative; flex:1 0 110px; min-inline-size:0; text-align:center}
.path a {display:block; margin-inline:4px; color:CanvasText; text-decoration:none; font-size:13px; font-weight:600}
.path a:hover {text-decoration:underline}
.path small,article small {display:block; margin-top:2px}
.path li::before {content:''; position:absolute; inset:14px 0 auto; border-top:2px solid var(--line); z-index:-1}
.path li:first-child::before {left:50%}
.path li:last-child::before {right:50%}
.path span {display:grid; place-items:center; width:30px; height:30px; border:2px solid var(--line); border-radius:50%; margin:0 auto 6px; background:Canvas}
.path .good span {color:var(--green); border-color:currentColor}
.path .current span {color:var(--ink); border-color:currentColor}
.path .warning span {color:var(--amber); border-color:currentColor}
.goals,.alerts {padding:14px 16px; background:var(--soft); border-inline-start:3px solid var(--ink); margin-top:16px; display:grid; gap:6px}
.goals .chip {margin-inline-end:8px}
.alerts {border-color:var(--amber)}
.alerts h3 {color:var(--amber)}
.board {display:grid; grid-template-columns:repeat(3,minmax(0,1fr)); gap:12px; margin:20px auto 12px}
article {border:1px solid var(--line); border-radius:10px; padding:14px; font-size:14px}
article div {margin-block:8px; padding-top:8px; border-top:1px solid var(--line)}
article div a {color:CanvasText; text-decoration:none}
article h3 {display:flex; justify-content:space-between; gap:8px}
.time,.top {font-size:13px; color:var(--dim)}
section {margin-top:32px; padding:8px}
details {border-bottom:1px solid var(--line)}
summary {display:flex; align-items:baseline; justify-content:space-between; gap:12px; cursor:pointer; font-weight:530; padding:12px 4px}
summary:hover {background:var(--soft)}
summary::before {content:'+'; color:var(--dim); font-size:18px}
details[open]>summary::before {content:'−'}
summary span:first-child {flex:1; min-width:0}
summary .chip {max-width:45%}
details>div {margin:0 0 16px 26px; padding-inline-start:12px; border-inline-start:2px solid var(--line)}
details a {display:block; padding-block:4px}
.top {display:inline-block; margin-top:14px}
label {display:inline-flex; align-items:center; gap:6px; min-height:36px; margin-bottom:8px; cursor:pointer}
section:has(#open-only:checked) .resolved:not(:target) {display:none}
section:has(#confirmed-only:checked) .other {display:none}
#Summary h3 {margin-block:16px 8px; font-size:17px}
#Summary pre {white-space:pre-wrap; background:var(--soft); padding:12px; border-radius:8px}
#Workers summary {display:grid; grid-template-columns:12px minmax(0,1fr) minmax(0,30%); align-items:center}
#Workers .chip {max-width:100%; justify-self:end}
.span {display:block; position:relative; margin-top:6px; height:6px; background:var(--line); overflow:hidden; border-radius:4px}
.span i {position:absolute; inset-block:0; min-width:1px; border-radius:4px; background:var(--ink)}
@media (forced-colors:active) { .span i {border:solid 3px Highlight} }
@media(max-width:830px) {
  .shell {display:block}
  nav {position:static; display:flex; flex-wrap:wrap; margin-bottom:20px; max-height:none}
  nav a {font-size:14px}
}
@media(max-width:620px) {
  .mast small {flex-basis:100%}
  .board {grid-template-columns:minmax(0,1fr)}
  .stats {grid-template-columns:repeat(2,minmax(0,1fr))}
  summary {gap:8px}
  summary .chip {max-width:40%}
  .path li {flex-basis:33.333%}
  .path li:nth-child(3n)::before {right:50%}
  .path li:nth-child(3n+1)::before {left:50%}
}
@media print {
  .shell {display:block}
  nav,.top,label {display:none}
  article,details {break-inside:avoid}
  details::details-content {content-visibility:visible}
}
`;
