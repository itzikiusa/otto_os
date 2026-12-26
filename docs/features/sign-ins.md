# Sign-ins

Otto signs in to services behind **Cloudflare Access** with a **Microsoft
(Entra ID, formerly Azure AD)** account by itself. It opens the page, picks the
identity provider, fills in the user name and the password and answers "Stay
signed in?". You only do the second factor. The session then serves your
Jenkins, Argo CD, Kubernetes and API client connections, and Otto renews it in
the background while that needs nobody.

Code: `crates/otto-signin` (routes, engine, page recognition),
`crates/otto-browser/src/live/signin.rs` (the private browser page),
`crates/otto-core/src/signin.rs` (what a connection sees), glue in
`crates/otto-server/src/signins.rs`. API: `docs/contracts/api.md` "Sign-ins".

## Setup

You need the Browser permission (Edit) and Otto's own Chromium
(**Settings ▸ Browser**; see [Browser](./browser.md#remote-live-view-daemon-chromium)).
It works with the Otto window closed.

1. **Settings ▸ Sign-ins → Add sign-in.** Enter a name and the `https` address of
   the service.
2. Choose the account: a Site Credential you already have, or **New account…**
   with a user name and password. The password goes to the macOS Keychain and
   agents cannot use it unless you allow that in Browser.
3. Check the **hosts that may get the password**, then tick the box. For Entra ID
   it is `login.microsoftonline.com`. A company with its own sign-in page (AD FS)
   needs that host too. Cloudflare's host never belongs here.
4. If the Cloudflare page offers several ways to sign in, name the button Otto
   should press, or leave it empty: Otto asks when it cannot tell.
5. **Save and sign in**, then confirm the second factor on your phone.
6. Choose the sign-in in the connection:

| Connection | Where | Note |
|---|---|---|
| Jenkins, Argo CD | the connection's form | its address must be the sign-in's own |
| Kubernetes | Add / Edit cluster | tick **Published as TCP** when the cluster is published for `cloudflared access tcp` |
| API client | the environment's editor | used only when you press Send yourself |

## The second factor

| What the page asks | What you see |
|---|---|
| Approve on the phone | "Approve the request on your phone" |
| Number matching | the number, large, to enter on the phone |
| A code | a box; Otto types the code into the page once and keeps no copy |

The card and the notification name the host that asks. Only a host you ticked can
ask: the same request from another page reads "Needs you" and gives no number.
Approve only what you started.

It shows in Settings ▸ Sign-ins, in the window that opened from a connection,
and as a notification. All of it works on a [paired phone](./phone-access.md):
read, sign in, cancel, enter the code, open the page. Adding and editing stay on
the computer.

## States

| State | Meaning |
|---|---|
| Signed out | No session. The row says why: it ended, it could not be renewed without you, you signed out, the sign-in changed, or you may no longer use its account. |
| Signing in… | Otto is at work. |
| Waiting for you | The second factor. |
| Needs you | Something only a person may do. **Open the page** shows the real page; from then on Otto only watches. |
| Signed in | With the time the session ends, when the service says it. |
| Failed | With the reason, and the identity provider's own code (`AADSTS…`) when it gave one. |

## What Otto never does

- **It types the password on the hosts you ticked and nowhere else**: only in the
  page itself (never in a frame of another site), only over https, only when the
  host is exactly one of yours, and only when the form sends it to one of them.
- **It types the password once.** When it is refused, Otto stops, so that your
  account is not locked. The same password goes out again only when you confirm it,
  also when you cancelled before the page answered, and also from another sign-in
  with the same account. Two sign-ins never use one account at the same time.
- **It never answers, skips or repeats a second factor.** Renewal in the background
  asks the provider for a silent answer and leaves the page before anything could
  send a prompt to your phone. If it cannot be silent, you get a notification.
- **It never works around a check.** A CAPTCHA, a bot check, a consent page, a
  passkey or a page Otto does not know is yours: "Needs you".
- **It does not hand the session out.** The cookies are in the Keychain. They go to
  the exact host over https, never along a redirect to another host, and never to
  agents, logs, API answers, the audit log or a state export.

A sign-in is private to the person who added it; an administrator cannot see it
either. A **shared connection** is another matter: everyone who may use that
Jenkins, Argo CD or cluster goes through your session. The form says so. It lasts
as long as you may use the account yourself: when your role is taken away or the
Site Credential is deleted, the session ends for everyone at the next request, and
within about a minute when nothing asks.

When you sign out or delete the sign-in, or change its address or its account, what
is still open in a cluster behind it closes too: k9s over TCP, an `exec`, a
port-forward, a log that is followed. A renewal closes nothing.

## Renewal and "Signed out"

Otto renews a session about ten minutes before it ends if a connection used it, and
once when the service refuses it. If that fails, the connection reads
**Signed out of "name"** with a **Sign in** button, right where the error shows.
After you signed in, a page reads again by itself. The API client does not resend a
request on its own: press Send again.

Otto repeats a request only when Cloudflare Access refused it, because then it never
reached the service. A service without Cloudflare ends its own session: Otto
recognises that by a 401 or a redirect to its login page, offers **Sign in**, and
leaves the request at one. In the API client the answer stays on screen. For
Kubernetes only the redirect counts; a 401 there is about the cluster's own token.

## Kubernetes behind Cloudflare Access

kubectl cannot send the session itself. Otto gives it a kubeconfig of its own
(readable only by you) that leads to a relay on this Mac. Another program on the
Mac cannot use the relay: it needs a random secret that changes with every start.

- **An https API** (the default): the relay adds the session to each request.
- **Published as TCP**: the relay carries kubectl's own encrypted connection, as
  `cloudflared access tcp` does. `cloudflared` is not needed and not used: with an
  ended session it would open a browser sign-in you did not ask for, and it keeps
  its token in a file. A cluster that knows you by a client certificate needs this
  mode.

Both check the certificate of the published address with the Mac's own trust
settings, like Otto's other connections. An inspection certificate of your company
(Cloudflare Gateway, WARP) is accepted once the Mac trusts it. The certificate
authority in your kubeconfig keeps its place: with TCP, kubectl checks the API server
with it inside the tunnel.

## Limits

- One address per sign-in, https only. Two services need two sign-ins; they can
  share the account.
- Made for Cloudflare Access with Entra ID. Another provider works only as far as
  Otto knows its pages; otherwise you finish it with **Open the page**.
- Without Cloudflare Otto cannot renew when the service refuses the session; it only
  asks you to sign in. In the first five minutes after you signed in, a 401 is shown
  as the service said it: then the reason is usually a wrong API token.
- Page recognition follows the providers' current pages (rules in
  `crates/otto-signin/src/page/rules.json`). A changed page reads "Otto does not
  know this page", never a guess.
- Otto's Chromium is not a managed device and has no passkeys. A policy that asks
  for either blocks the sign-in.
- API client: not for agents, automation runs, streams, requests through SSH or a
  cluster, or with TLS verification off.
- Taking a cluster off its sign-in does not close what is already open there. TCP
  connections (k9s) close at Otto's next call to that cluster; an `exec`, a
  port-forward or a followed log over https goes on until it ends. **Sign out** closes
  all of it at once.

## Troubleshooting

| What you see | Fix |
|---|---|
| "The sign-in moved to a host you have not allowed" | Read the host. If it is your company's sign-in page, choose **Allow this host…**. If not, cancel. |
| "The password was refused" | **Update password…**, then sign in again. |
| "Try the same password again?" | Otto typed it last time and could not see that it worked. Confirm only if you know that it is right. |
| "… is signing in with the same account" | Finish or cancel the other sign-in first. |
| "Otto could not read the session … from the Keychain" | Unlock the Keychain, then try again. You are still signed in. |
| "… could not be renewed now" | The address, Otto's browser or the Keychain did not answer. You are still signed in; Otto tries again at the next use, after a pause of 15 seconds. |
| "The sign-in to … was not saved" | Unlock the Keychain, then sign in again. |
| "the certificate of … was refused" on a cluster | The Mac does not trust it. If your company inspects web traffic, add its root certificate to the Keychain, set it to **Always Trust** and try again. |
| "Your organization blocked this sign-in" | A policy, often "managed devices only". Ask your administrator with the `AADSTS` code. |
| "You are signed in, but this account has no access" | Cloudflare Access does not let this account in. |
| "Otto's browser could not start" | Settings ▸ Browser: download or repair Chrome. |
| Signed out again and again | The service ends sessions fast, or refuses silent renewal. Sign in when asked. |
| "Choose a sign-in…" on a Jenkins or Argo CD test | The service is behind Cloudflare Access and the connection has no sign-in yet. |
