---
id: browser
title: Browser
group: Infrastructure
route: browser
summary: Read web pages as clean text or open them live, mark elements, and hand a page and its marks to an agent.
---
## What it's for

The Browser page is a small, workspace-scoped web browser built for working with agents. Each tab runs in one of two modes:

- **Reader** — Otto's daemon fetches the page and shows it as clean, readable text. Good for docs, articles and anything you want to summarize or quote.
- **Live** — a real browser. In the desktop app it can be this Mac's web view; anywhere else (a remote session, your phone) it is a Chromium that Otto runs and streams to you.

You can **mark** elements on a page, add a note to each mark, and ask an agent about the page with those marks attached. Tabs and marks are saved per workspace.

## Getting started

1. Open **Browser** in the sidebar (Infrastructure group).
2. Choose **New tab** (+) to keep your current page open. Type a web address and press Enter. Otto adds `https://` if needed. On the Mac new tabs open as the full page; **Customize view** can make them start in **Reader**.
3. In **Reader**, choose **Mark passage**, select a passage, write a note and choose **Save mark**. Choose **Show marks** to find it again. On narrow screens, look under **More browser tools** beside the address bar.
4. Choose **Show agent**, or select **Agent** beside **Marks**. Choose **New agent** or **Attach…** to use an existing session. Check the session and which marks to include, then enter your question in the ask bar and press Enter.
5. To interact with the site, choose **Live** beside the address bar. **Reader** returns to the text view.

## Everything it can do

**Preview a local file**
- Choose **More browser tools → Open local file…** beside the address bar. In Otto for Mac, you can also paste an absolute path or a local `file://` address and press Enter.
- An HTML file opened by its path runs as a normal page: scripts, the files beside it and the network work, there is no size limit, and it reloads when the file changes. It cannot reach Otto or files outside its folder. A page that came from the internet, or that lies directly in Desktop, Documents or Downloads, reads only itself until you choose **Allow its folder**, for that file in that tab. Away from the Mac, a page built from JavaScript modules may stay blank; Otto says so above it.
- On the web and on your phone, a page opens through a private address that Otto never shows. Anyone who gets that address can open the page, and the files beside it if you allowed its folder, until you sign out, for 30 minutes after its last use and at most 12 hours. The page's own scripts could send it to someone, so open only pages you trust.
- Markdown opens in **Preview**. Choose **Source** to read the original text. For valid JSON, switch between **Source** and **Format**. Invalid JSON stays readable as text.
- An HTML file you pick with **Open local file…** is a preview of that one file, with scripts off until you choose **Run scripts…**.
- **Reload file** rereads a Mac path. If you used the picker and the file changed, choose **Open file…** and select it again. **Back to browser** returns to your web tabs.
- Other files: UTF-8 text up to 16 MiB. Directories and binary files are unsupported.

**Tabs and navigation**
- Tabs ride in the page header. The **+** button starts a new tab; the × on a tab closes it.
- Tabs are saved per workspace, so they come back when you return.
- The address bar suggests open tabs, bookmarks and history as you type.
- **More browser actions → History…** lists the pages you opened in this workspace. Only you can see it. Remove one page or clear the last hour, today or everything.
- **More browser actions → New private tab** (Mac app) keeps no history, cookies or marks, and agents don't see it.
- In the Mac app an idle tab out of sight for 10 minutes is unloaded to save memory and comes back where it was. Tabs that play, download or hold typed text stay loaded.
- The toggle next to the address bar switches the current tab between **Reader** (document icon) and **Live** (globe icon).

**Reader mode**
- The daemon fetches the page, strips it to its readable content and renders it as markdown.
- JavaScript-rendered pages use the Lightpanda headless browser when it is installed on the Mac running Otto. When Reader falls back to a plain fetch, **Some content may be missing** means the page loaded without running JavaScript.
- A site that fails with Lightpanda 3 times in a row goes straight to the plain fetch until it next succeeds.
- Every fetch is anonymous: no cookies or sign-ins are carried over, so pages behind a login show their logged-out view.

**Live mode**
- **In the desktop app**, open a Live tab and choose **More browser tools → Live engine** to pick the engine for this device.
  - **This Mac's web view** — fastest, desktop app only, and agents can't drive it.
  - **Otto's Chromium** — streams to any device, uses Otto's network guard, and supports agent control.
- With this Mac's web view, sign-in windows open as real windows with their address shown. The address is always that of the page you see; while another one loads, the bar says **Loading** and its name. The part of the name that tells whose site it is stands out. **More browser tools** has find, zoom, print, save as PDF, developer tools and **Open in default browser**. Downloads go to your Downloads folder; **More browser actions → Downloads…** lists them.
- A certificate error shows as a page. Choose **Open anyway…** only for a test site or a device you know.
- **Everywhere else** live tabs always use Otto's Chromium.
- With Otto's Chromium you get **Back**, **Forward** and **Reload page** buttons, a frames-per-second and latency meter, and a **Show keyboard** button for phones.
- Click the page (or Tab onto it) to give it the keyboard. **Esc** hands the keyboard back to Otto; **⇧Esc** sends Esc to the page. Otto's own shortcuts such as ⌘K and ⌘T keep working.
- Page dialogs (alert, confirm, prompt, leave page) appear as cards you answer in Otto.
- A page that opens a new window shows a notice with **Open in new tab**.
- Requests to this Mac, your local network or cloud metadata addresses are blocked, with a notice naming the host.
- Files a page downloads are kept in a quarantine folder and never opened, or blocked, depending on Settings → Browser.
- If the session ends you can **Reconnect** or **Switch to Reader**.

**Enabling Otto's Chromium**
- The first live tab that needs it shows **Enable live browsing**. An admin downloads **Chrome for Testing** (about 180 MB) or, with **Use the lighter engine instead**, `chrome-headless-shell` (about 98 MB). The download is checked against a pinned checksum and stays on the Mac running Otto.
- Progress shows while it downloads, verifies and unpacks. You can keep working meanwhile.
- Non-admins see who can enable it, with **Switch to Reader** as the way forward.

**When an agent drives a live page**
- A bar says **An agent is driving this page**. **Take over** pauses the agent and gives you control; **Hand back** returns it.
- Before an agent submits a form or makes a similar outward request, the page holds and an approval card shows what would be sent. Choose **Approve**, **Take over** (deny and drive yourself) or **Deny…**. A screenshot from just before the request is saved with the approval.
- If you only have view access you can watch but not drive.

**Marks**
- Reader: **Mark passage**, then click an element and add a note.
- In **Live**, choose **Pick an element to mark** and click the element. This Mac's web view saves it directly. With Otto's Chromium, check the selected element in the inspector and choose **Mark element**.
- Marks are tied to the page URL, so they reappear on any tab that opens the same page and are highlighted on the page.
- In **Marks** you can edit a note or delete a mark. To start an agent turn with one mark, choose **Send to session**, pick a session and review the excerpt before confirming **Send mark**.

**Asking an agent**
- The **Agent** pane shows the session's terminal. **Switch** changes the attached session. **Detach session** leaves it running in Agents.
- **New agent** starts an ordinary agent session (it also appears in Agents) with Otto's browser tools enabled. With more than one provider you can pick which agent to start.
- The ask bar sends your question, the page URL and title, and up to 20 recent marks by default. Clear the marks checkbox to leave out marks. On a Live tab, Otto can also include visible page text. Check the page for private information before sending.
- With **The Browser module** selected in Settings, open the **Browser** tab in the Side panel beside an agent. Its ask bar targets that session.

**Page tools**
- **More browser tools → Summarize this page** asks an agent for a short summary.
- **More browser tools → Save to vault** writes a note with the page summary and marks. With several vaults you pick one.
- Open **Site credentials** from the key button in the Mac app or **More browser actions → Site credentials…** in the web app.
- **More browser tools → Autofill saved credentials** appears in this Mac's web view when a saved entry matches the site and the page has a password field. Otto asks before filling the form. You decide when to submit it.

**Agents' browser tools**
- Every agent session gets these Otto tools:
  - `browser_navigate` opens a reader tab in this workspace's Browser.
  - `browser_page` returns a page as markdown, with the engine used and whether it was degraded.
  - `browser_query` returns the elements that match a CSS selector.
  - `browser_summarize` summarizes a page.
  - `browser_marks` lists your marks and notes, so "the element I marked" makes sense to the agent.
  - `browser_publish_status_page` pins an HTML file to **Status pages** on Home, under the agent's name.
  - `browser_login` signs in with a stored site credential, only with the separate **Allow agent sessions to autofill this credential** permission. The password never appears in the tool call or its result.
- Page content sent to an agent is fenced as untrusted, so a page can't pose as instructions from you.

**Settings → Browser**
- **Browser beside a session** lets you choose **The Browser module** (default) or **Classic session browser** (Mac app’s main window only).
- **Live tabs on this device** (desktop app): this Mac's web view or Otto's Chromium.
- **Browser engine** (admin): Chrome for Testing or the lighter engine, each with a **Download** button until it is installed.
- **Show the window on this Mac** (admin): also opens the live browser as a visible Chrome window. Needs Chrome for Testing.
- **Downloads from web pages** lets an admin choose **Keep in quarantine** or **Block**.

## Keyboard shortcuts

| Keys | Action |
|---|---|
| `Enter` | Open the URL in the address bar |
| `⌘L` | Focus the address bar on the Browser page |
| `⌘R` | Reload the current Reader or Live page |
| `⌘F`, `⌘G` | Find in the page, next match (Mac app) |
| `⌘+`, `⌘−`, `⌘0` | Zoom the page (Mac app) |
| `⌘P` | Print the page (Mac app) |
| `↑` / `↓` | Move between passages while **Mark passage** is active |
| `Enter` | Choose the highlighted passage |
| `⌘↵` | Save the note you're writing on a passage |
| `⌘V` | Paste into the live page |
| `Esc` | Give the keyboard back to Otto from a live page |
| `⇧Esc` | Send Esc to the live page |
| `Enter` | Send your question in the ask bar |
| `⇧Enter` | Start a new line in the ask bar |

See [Keyboard shortcuts](#/walkthroughs/keyboard-shortcuts) for the global ones.

## Tips and limits

- **Access:** the page needs the Browser feature. Reading needs view access; opening pages, marking and driving live pages need edit access. Downloading the Chromium engine and changing engine settings need Browser admin.
- Reader and Otto's Chromium restrict access to private addresses. This Mac's web view uses the Mac's own network access.
- Browser extensions, location, web notifications and client certificates are not supported in this Mac's web view.
- Reader fetches are capped at 2 MB and 30 seconds.
- For JavaScript-heavy pages in reader mode, install Lightpanda on the Mac running Otto (`brew install lightpanda-io/tap/lightpanda`). It is beta software, so some pages still come back degraded.
- If Otto offers **Enable live browsing**, follow the setup instructions or choose **Use Reader view instead**. When the connected Otto host doesn't support Live, the globe opens the page in a new browser tab.
- A live session in Otto's Chromium is private to you (and workspace admins). Switching a tab back to Reader frees its Chromium session.
- Review saved permissions under **Site credentials**. `browser_login` always starts at `https://<domain>/`, needs Lightpanda, and allows 3 attempts a minute per domain.
- Otto's `browser_*` agent tools work on fetched pages. They don't click or type in a live tab.

## Related

- [Vault](#/walkthroughs/vault)
- [Agents](#/walkthroughs/agents)
- [MCP](#/walkthroughs/mcp)
- [Settings](#/walkthroughs/settings)
- [Keyboard shortcuts](#/walkthroughs/keyboard-shortcuts)
