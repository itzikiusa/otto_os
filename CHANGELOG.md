# Changelog

What changed in each Otto release, newest first. A release candidate
(`X.Y.Z-rc.N`) has its own part under the version it leads to; the final
release's notes are the whole section. The release workflow reads its notes
from this file (`packaging/release-manifest.py notes`).

### What's new in 0.8.6

Otto 0.8.6 brings together everything from the release candidates since 0.8.5. This is the short version; each candidate's full notes follow. Candidates 6 and 7 were taken back in 0.8.6-rc.8, and 0.8.6-rc.19 was never published: its changes are in 0.8.6-rc.20.

- **Factory (new).** Hand over a request and follow it from plan to pull request. The plan finds the other repositories that have to change, checks run by Otto itself decide what passes, and every pull request is shown to you before it is opened. Make your own flows, set limits and models, and follow several items at once. Otto never merges or deploys.
- **Your other Mac, from here.** Control it from **Rooms** with mouse, keyboard and copied text, any display or a single app, encrypted and off by default. Or send a build or a test run to it and get back the files you name.
- **Otto signs in for you.** For services behind **Cloudflare Access** with a Microsoft (Azure) account, Otto fills in the name and password and you do only the second factor. Jenkins, Argo CD, Kubernetes and the API page use the session.
- **A full browser.** Sign-in windows, uploads, downloads, camera and microphone, find, print, private tabs, history and developer tools. Local HTML files run as real pages, and an agent can pin a status page to Home.
- **Redesigned pages.** Twelve pages and the sidebar put what you came for first. Home opens on what needs you, all connections share one list, Git actions are one click, and every sidebar page keeps its state when you switch.
- **Agent status you can rely on.** Working, Needs you and Idle follow what the agent and everything it started really do, in Claude, Codex, Antigravity, Grok and OpenCode. Open pages update by themselves, and what you are typing stays.
- **Threads.** See what the agent received in **Agent setup…**, review context before you send it, and follow the progress of subagents.
- **A bigger API page.** Build a collection from a repository's code, save presets for logins and headers, write scripts in six languages, send messages to SQS, Kafka, ActiveMQ and RabbitMQ, and send requests into a Kubernetes cluster.
- **Deeper, faster security scans.** Code scans follow a value across files and frameworks, dependency checks cover twelve ecosystems, weak alerts are set apart with the reason, and scans run in parallel.
- **Otto for Mac runs on Rune.** The new desktop host keeps your workspaces, sessions and update channel.
- **Lighter and safer.** Terminals use much less memory and processor time. Changing the address of a connection or provider asks for its secret again, and an agent can't send a stored secret to a host that nobody allowed.
- **Rooms, phone and remote.** A room starts in one step, shared screens go up to 1440p at 60 frames per second, a paired phone can reach Otto through a Cloudflare tunnel of your own, and a sign-in over Tailscale Serve can be remembered.

New since 0.8.6-rc.23:

- **Confluence pages work again.** Atlassian removed the interface that Otto used, so reading, creating and updating pages and their comments failed with "410 Gone". Otto now uses the current one, also for the list of spaces. Comments show the name of the author and the date they were written, also after an edit. A new page without a parent goes under the space's home page.

#### 0.8.6-rc.23

- **Sharper SAST, SCA, and secret scanning.** Static analysis across all ten languages now models Rust cross-file path confinement (`hex::encode` path builders, `super::`/`Self::` module paths, and 1-hop transitive wrappers), Rust `if`/`match` tail expressions and match-arm guard isolation, Java PBE static-salt/low-iteration and weak-cipher checks, and Bitbucket app passwords, while keeping `src/target/` source modules scanned, deduplicating co-located JS lockfiles, and demoting synthetic Trivy test-fixture secrets without silencing live cloud keys.
- **Every sidebar page keeps its state.** Switching between Browser, Agents, IDE, Rooms, AWS, Factory, MCP, Skills, Settings, Insights, and other sidebar views keeps each page mounted with its open file, filters, and state intact while pausing hidden-page pollers, native screen overlays, and terminal resize timers.
- **Local HTML previews no longer jump on refresh.** When an open HTML file updates on disk in Browser, Otto captures window, hash, and inner-container scroll positions and restores them before swapping in the refreshed frame, while debouncing single transient refresh errors so the layout stays steady.

#### 0.8.6-rc.22

- **Control your other Mac from Rooms.** Turn on **Let my other Macs control this one** there, click **Add a Mac…** here and compare six digits. After that, one click opens it, with mouse, keyboard and copied text, on the same network or over Tailscale from anywhere else. Both Macs need macOS 14 or later and this version of Otto. The pictures go straight from one Mac to the other, encrypted, and are made for 60 frames per second.
- **Any screen of the other Mac.** Every display is a tab from the start, and **+** opens one app alone. A display that is plugged in or removed shows at once. ⌃⌥← and ⌃⌥→ switch, and **Send…** has the shortcuts macOS keeps for itself, such as Lock Screen and Spotlight.
- **You decide who gets in.** It is off by default. Turning it on and allowing a Mac need Touch ID or the password there. You can limit it to certain apps. The menu bar shows who controls the Mac, with **Stop**: after that nobody gets in until someone at that Mac allows it. Your own mouse and keyboard always win, and a Mac that was unlocked from afar locks again afterwards.
- **Rooms start in one step.** **Start a room** needs no session any more. It opens the room with a view-only invitation ready to paste and says who can open it. **Check connection** tells you what works before anybody joins.
- **Sharper, smoother shared screens.** On a direct connection a shared screen now goes up to 1440p at 60 frames per second, instead of 1080p at 15. Screens are tabs, or two **Side by side**. Relayed connections keep the old limits.
- **The clipboard history names the right page.** macOS 27.3 moved the permission it needs to **System & App Protection Override**, and Otto now says so.

#### 0.8.6-rc.21

- **Deeper code security scans across all ten languages.** Otto now traces untrusted input across files and framework boundaries in JavaScript, TypeScript, Angular, SvelteKit, Python, Go, Java, C#, Rust, C, C++, and Zig, catching cross-file controller-to-service-to-database flows while keeping parameterized queries, allowlisted hosts, canonicalized paths, and cross-file Svelte HTML sanitizers quiet.
- **Broader dependency scanning across twelve ecosystems.** Dependency checks now cover Maven (including properties, dependency management, and test scope), Gradle, NuGet, Ruby, PHP, Bun, Python (`Pipfile.lock`, `pyproject.toml`, and ranged `requirements.txt`), and lockfile-less `package.json`, with full transitive upgrade paths, canonical advisory aliases, and production CVE matching even when tests are excluded.
- **Much faster SAST and SCA scans.** Scanners now run in parallel across roots and engines on full CPU cores, share one workspace file walk, prune unrelated generic and framework rules before starting Opengrep, and cache unchanged extra-scanner results (`gosec`, `govulncheck`, `gitleaks`, `cargo-audit`) locally — cutting cold scans up to 10× and repeat scans to milliseconds.
- **Cleaner GitHub security alerts.** Dependabot and CodeQL now exclude intentional API conformance and security test fixtures.
- **Export and import Kafka connections.** Otto JSON and CSV connection exports now include saved Kafka clusters (`kind: "kafka"`) alongside SSH and database profiles, and the Connections import flow imports them cleanly into the Message Brokers store. Password export/import respects the same `include_passwords` toggle for both SASL and Schema Registry credentials.

#### 0.8.6-rc.20

- **Otto signs in for you.** Add a service behind **Cloudflare Access** and a Microsoft (Azure) account in **Settings → Sign-ins**. Otto opens the page, picks the provider and fills in the name and password; you only do the second factor, on the Mac or on a paired phone. Jenkins, Argo CD, Kubernetes and the API page then use that session, and Otto renews it in the background while that needs nobody. The password goes only to the hosts you confirm, and a wrong one is never tried twice. It needs Otto's own Chromium (**Settings → Browser**).
- **The Browser is a full browser.** On the Mac a tab opens the whole page: sign-in windows, uploads, downloads with progress, camera and microphone, find, zoom, print, save as PDF, private tabs, history, suggestions in the address bar and developer tools. Browser extensions are not supported.
- **Local HTML files run as real pages.** Scripts run, the files beside them load, there is no size limit, and a page reloads when its file is written. A page that came from the internet, or one directly in Desktop, Documents or Downloads, reads only itself until you choose **Allow its folder**.
- **Status pages on Home.** An agent, or you, can pin an HTML file or a web address to the new **Status pages** box. The agent then only writes the file, and Home follows.
- **Run on another Mac.** Send a build or a test run from the IDE or **Settings → Remote computers** to another Mac with Otto, follow its output here and get back the files you name. No Tailscale is needed on the same network. A Mac runs work only after a person there allowed it and both sides confirmed the same code. Commands run in a sandbox; ignored files and `.env` are never sent. Swift packages and simulators don't work there yet.
- **Otto on your phone without Tailscale.** **Settings → Phone access** can use a Cloudflare tunnel of your own. It is off by default, and only paired phones get in.
- **Much less memory and processor use.** Every switch between sessions left a terminal's graphics in memory, terminals kept drawing behind other pages, and with **Right-to-left text in the terminal** on, every row was built again on each frame. In our tests, switching between six sessions peaked at 218 MB instead of 624 MB, and a hidden terminal with a working agent used 1.5% of a core instead of 28%.
- **Go debugging updates its own debugger.** When a project's Go is newer than Delve can debug, Otto builds the newest Delve for itself and starts the session, instead of stopping with **Update Delve**. The Delve you installed yourself stays as it is.

#### 0.8.6-rc.18

- **Factory works on several things at once.** Planning starts while the facts are still being looked up, and each answer reaches the agents that start after it. A finished repository is reviewed, fixed and checked while the others are still built, instead of after the whole build. A slow lookup, a long check or a request to change the plan holds up only what depends on it.
- **Reviewers judge the result, not the notes.** A builder and a reviewer now read the plan's notes as a proposal. A rule in them that gives a wrong result is a finding, and what a builder left open is answered point by point. A fact that comes after a review is held against the code that was already read.
- **Less work done twice.** The task list goes on in the planner's own conversation, one agent builds one repository, and a check that passed is not run again while its repository is unchanged. A pause or a restart goes on where each agent was, instead of beginning its turn again.
- **Mockups show the idea.** A mockup shows how a feature looks, behaves and feels, starting from the product as it is today. It is a small task of its own and does not hold up the code. When the screens are built too, it covers every state of them.
- **Build shows everything.** Every repository of the item is listed with its state, also work that is still in progress. Mockups open as pages, at desktop or phone width, and **Open in IDE** opens the folder with the work.
- **Verify is no longer red while Build works.** A project's packages are installed before the checks that need them, so a missing package is not charged to the builder. A task that is merged with a failing check says so.
- **HTML previews with scripts work in the app.** They stayed blank in mockups, Vault files, Design Hall and Insights. They now run in an isolated page that cannot reach Otto.
- **Otto no longer stops during a long check.** Watching a task's own check could end Otto's background service in the middle of a run.

#### 0.8.6-rc.17

- **Git actions are one click again.** The repositories have the top row. The row under it has the branch, the views and a button for each action: **Fetch**, **Pull** and **Push** with their counts, **New branch**, **Stash** and **Pop**. The arrow beside **Pull** has merge, rebase and fast-forward only. **More actions → Customize view** chooses which buttons stay.
- **Local changes open on the graph.** Choose the first row of History, such as **3 uncommitted files**, to see the files, their diffs and the commit card beside the graph. **Open in Changes** shows them full width, and the **Changes** tab is still there.
- **Working stays Working after Claude's `/resume`.** When you opened an earlier conversation inside a Claude session, Otto kept watching the first one, so the session read Idle while its agents worked. Otto now follows Claude to the conversation it is in, also for a Claude provider of your own.
- **A quick commit shows at once.** A commit made in the first seconds after opening a repository could be missing from History until the next refresh.
- **Tiles show one workspace.** **Tiles** in Agents hold the sessions of the current workspace, also when the list shows all of them. **Agents actions → Tiles from all workspaces** adds the others, and Otto remembers the choice.

#### 0.8.6-rc.16

- **Twelve pages and the sidebar redesigned.** Home, Agents, Threads, Personal agents, Workflows, Git, IDE, Vault, API, MCP, Connections and Usage put what you came for first and move the rest one click away. Everything they could do is still there, and old links still open the right place.
- **Home answers first.** A headline counts what needs you. Under it is one list with **Now**, **Catch up** and **Timeline**, and beside it what is working, what is next and which plan limit is closest to running out.
- **One list for every connection.** Databases, SSH and Kafka clusters are together in **Connections**, with what is open on top. The old Message Brokers page is part of it.
- **The IDE points to the exact change.** A closed folder names the changed file or counts them. Click the mark and the tree opens down to the file, at its first changed line, across every repository of the project.
- **Closing a session tab never stops the session.** The ×, ⌘W and Delete only close the tab, and ⌘⇧T brings it back. **End session** stops it.
- **Hebrew and Arabic in the terminal can be selected.** With **Right-to-left text in the terminal** on, the highlight covers the words under the pointer, the line stays in place, and links in such a line open. Lines without right-to-left text keep their columns.
- **File links that open.** In the terminal and in chat, a path an agent prints is now looked up in the folders the agent really works in, in repositories next to them and by the end of the path, so a bare `mod.rs:14` opens. When a name fits several files, Otto asks which one. The terminal marks a path only when it exists, and also marks folders, files without an ending, `src/{a,b}.rs`, "line 12", `file://` addresses, link labels and paths broken over two rows.
- **A collection from your repository.** **API → Add a repository…** reads the code and builds a collection with an OpenAPI document. It knows the common web frameworks of Go, Java, Kotlin, JavaScript, TypeScript, Python, C#, PHP, Ruby, Rust, C++, Swift, Dart and Zig, and libraries of your own that add routes. It can miss routes: the page says so, lists what needs a look, and lets an agent fill the gaps. **Update** shows what changed and keeps your edits.
- **Presets for logins, headers and scripts.** Save one once and use it in many requests or on a whole collection. The new login type **Signed token (JWT)** makes a fresh token before each send, with its key in the Keychain. Agents can make and apply presets over MCP, and never see the key.
- **Scripts in six languages.** JavaScript, Python, Shell, Go, Java and Rust. Go, Java and Rust are compiled when you save, so a send does not wait. They use the tools installed on your Mac and run without network access. A script that you didn't write asks before it runs for the first time.
- **Send messages from the API page.** SQS, Kafka, ActiveMQ and RabbitMQ, each with as many saved connections as you need.
- **Requests into a Kubernetes cluster.** **Send through → Kubernetes** opens a port-forward for the request. A change on a production cluster asks you to type the target's name first.
- **An agent can't redirect a secret.** A secret of an environment or a login goes only to hosts that a person allowed.
- **Fixes across the app.** Switching IDE projects with Git changes open no longer risks an error page. Tabs keep their place when you choose one and are easier to tap on a phone.

#### 0.8.6-rc.15

- **Pick one repository, the plan finds the others.** A Factory item starts in the repository you choose. A first look names the others that have to change, each with its reason, and each gets its own branch and folder. An agent, or you with **⋯ → Add a repository…**, can add one later, also while the item is paused. Every repository gets its own pull request with its own preview, and nothing is opened without your click. **Customize… → Behavior** turns this off.
- **The plan can change while the work goes on.** When an agent finds something missing, it asks for a task, a check or a repository, and the lead decides. Finished work stays. Whatever would push, publish, deploy or stop tests from counting still waits for you.
- **Facts before the plan.** Before anybody plans, Otto looks up what the plan depends on in the files, Git history, logs, production settings, databases and tickets, as far as you have access. Every fact carries its proof. What stays unknown is named as an open risk.
- **No time limits on work.** Queries, tools, checks and agents run as long as they need, in Factory, Threads, MCP and scheduled agents. The depth of an item now only says how long it should take; a run pauses only at a time or token budget you set. An item from an earlier version that has no budget of its own has no limit any more.
- **Something that hangs does not hold up the run.** When a command or agent shows no sign of life, the lead or you decide: keep waiting, look closer, try again or go on without it. A check that is given up reads **Not verified**, never passed. In an ordinary thread, a tool that prints nothing for 45 minutes is named once, with **Stop** beside it.
- **Runs cost less.** Agents that read the same code share one reading (Claude), a fix goes on in the conversation it began in, and Otto keeps the provider's cache only as long as it is needed. In our tests a task with review and fix cost about 38% less with Claude and a scan of a larger project about 57% less, at list prices and with the same planted defects found. With Codex the same scan used about a fifth fewer new tokens. Who reviews work never starts from the conversation that made it. Expect a scan to list more small findings than before.
- **Faster runs.** A task is reviewed as soon as it is done, findings are checked while other scanners still work, and only the rejected parts of a plan are written again.
- **Fewer questions in a hands-off run.** With **Let AI answer questions** on, Otto decides a permission request itself when the command only reads or stays in the task's own folder. Everything else still waits for you.
- **Your own account for a role.** Each role of an item can run on one of your named agent accounts. An account that is gone is refused; a run never changes to another login by itself.
- **What you type in Threads stays.** Text typed while the page is still loading is no longer lost, and the folder does not change under it.
- **Fixes.** The cost of a copied conversation is counted once. A stopped agent's database query also ends on the server. A long usage limit pauses a run with its work so far.

#### 0.8.6-rc.14

- **Code scans follow your data further.** IDE → Security follows a value through more functions, files and web frameworks, mainly in Go and JavaScript/TypeScript, and also in Java, C#, Python and C/C++. New checks find raw error text sent to visitors, stored secrets encrypted without a tamper check, certificate checks that are off by default, archives whose links can write outside their folder, and login cookies without their safety flags.
- **Fewer wrong alerts.** When something may already check the value, when the file is only a test, or when a rule is mostly wrong on real Go and JavaScript projects, the alert moves to **Low confidence** and says why. The report opens on **Actionable**; **All** shows everything. Expect some wrong alerts still, so read a finding before you act on it.
- **GitHub Actions advice once, not on every line.** An action from another owner that is used by tag is shown once per project.
- **More known vulnerabilities in dependencies.** Otto also matches lockfiles against its own offline list of CVE records, which is as old as your Otto version, and marks Go packages that your build does not contain as unreachable.
- **Faster scans.** Otto's own code checks are several times faster on large Java projects, and Opengrep uses more than one worker when your Mac has room.

#### 0.8.6-rc.13

- **Retrying a checkout step works.** In a workflow, **Check out PR / branch** now tries again when a repository could not be fetched or checked out, for example after a short network failure. Before, every retry skipped that repository and the run failed with "no repository to check out".

#### 0.8.6-rc.12

- **"Working" means working.** A session stays **Working** while its own turn runs or any agent it started is still at work, in Claude, Codex, Antigravity, Grok and OpenCode. Its notice comes once, when the last of them ends. After Esc it stops saying Working within a few seconds.
- **Otto sees when an agent needs you.** Permission dialogs, multiple choice questions and a plain question at the end of a reply now count as **Needs you** for all five, and the tooltip quotes the question. **Stop all** leaves an agent alone that only asked something.
- **Honest about what it can't know.** Grok, OpenCode and Antigravity don't always say when they finish, so their sessions read **Quiet**, not **Idle**.
- **Agents stay where they are.** Rows in the Agents list no longer jump when an agent starts, stops or asks. Each row shows its workspace when you view all of them, and the counts above the list filter it.
- **Pages update by themselves.** A change made in another window, by an agent, over the API or on disk shows up without a reload, across Git, IDE, Vault, API, MCP, Connections, databases, Kafka, Kubernetes, AWS, containers, Jenkins, Threads, Workflows, Factory, Product, Design Hall, Insights, Usage and Settings.
- **What you type is safe.** When something you are editing is saved elsewhere, your text stays and a notice says so. Before, a page could keep showing the old version or replace what you typed.
- **API requests are no longer overwritten.** Saving a request that changed in another window or by an agent asks whether to keep your version or load the newer one. Before, Save wrote the old text over it.
- **OpenAPI files in YAML.** The API page imports them as well as JSON.
- **Gemini is no longer listed as a provider.** It is a model, and Antigravity still runs it. A default that named Gemini moves on to the next provider.
- **Fixes across the app.** Remove a repository from its tab. The SQL, Devices and Macro panels in the IDE come back after a restart. Canceled workflow runs have their own filter. Threads says when a pin failed. Product's Questions tab opens again.
- **Plugins.** Team Performance 0.10.1 and DORA Metrics 0.2.1 follow changes made elsewhere. Update installed copies to get this.

#### 0.8.6-rc.11

- **Factory works with any repository.** Otto offers the repositories it finds in your home folder and in every workspace, and you can add more folders to search. Search by any words of the name, paste a path, or use **Browse…** to pick a folder. A folder outside Git works too, and the page says what that means: agents change its files directly, with no branch and no pull request.
- **Make your own flows.** **Factory → Flows → New flow** starts from a copy of any flow. Change its steps, models, limits, checks and skills, and give it a `/word` shortcut that works in Threads.
- **See and change how an item will run.** New work item shows the limits, the model for each role and the steps before you start. **Customize…** changes them for one item, and **Factory → Settings** holds the workspace defaults: a flow for each kind of work, depth, autonomy, base branch, and how many items and agents run at once.
- **Manage the queue.** Waiting items can run next, be put on hold or be started by hand. An item starts once even when Otto restarts, and cleaning up old runs in Storage no longer blocks the queue.
- **Know when a run needs you.** Otto sends a notice when a work item or a flow run needs you or fails. Factory shows a count in the sidebar, and Threads marks the run. An open work item stays up to date however you opened it.
- **What you approve is what runs.** The plan shows each task with its files and what has to pass, and Otto runs those checks itself, the full test suite included. No check is dropped after you approve the plan. A finding you accept as a known issue shows as one in the result and in the pull request, whose text is short: why, what changed, how it was tested and what is still open.
- **Small work finishes sooner.** **Quick** plans in one step, checks once, and writes a short summary. A command that already passed on the same files is not run again; one that failed always is.
- **See retries and the real cost.** A task that is built again says which attempt it is on and why. Costs use the prices of the model that answered, count cached tokens once, and count a continued agent session once; before, a run could show almost double.
- **A review does only what you asked.** Notes, the mildest findings, are shown to you and never fixed on their own. A fix is told which approved checks it must not break, and plans aim for a few checks you can read.
- **Always a next step.** Failures are explained in plain words. A failed item offers **Continue**, a stopped one **Start over**, and work that a restart interrupted carries on by itself when that is safe.
- **Only you answer for yourself.** An agent can no longer answer a run's questions, stop it, or open its pull request without your approval, or go past the limits of the workspace. When a provider is unavailable the queue waits and tries again, instead of failing every item.
- **Flows moved from Threads to Factory.** Factory is now the one place to start and follow them, earlier runs included. In Threads, type `/` to hand a draft to a flow.
- **Slack without asking, also as you.** **MCP → Tools → otto.slack_post_message → Details** has a switch for posts from the bot and one for posts from your own account. Both cover every channel and direct message. The labels now say which of the two still asks. File uploads always ask.
- **Workflow reviews count every ruled claim.** A review no longer ends with "review incomplete — not a verdict" when the summarizer wrote a rejected claim's ID in the text instead of its own field.
- **Room to read and type.** The globs box in **IDE → Security → Settings** and text boxes, lists and dialogs across the app show more. Text boxes grow as you type and can be resized. Long lists such as time zones, AWS regions, branches and tools can be searched. Pages fit at 120% zoom and on a phone.
- **Go debugging says what is wrong.** When Delve is too old for your Go version, Otto says so and offers **Update Delve**, instead of only "Failed to launch".
- **Fixes across the app.** Handing work to a goal or a scheduled task works again on pages you already opened. **Enable budget** in Usage can be clicked, the Jira comment box unlocks after you leave the page, ⌘B works in the code editor, and Insights says when a refresh failed. Links opened from Otto in a browser no longer tell the other site Otto's address.
- **Git, IDE and phone fixes.** An open conflict screen no longer closes when a branch moves in the background. The IDE notices a file an agent changed while you were editing it, shows local variables when debugging Rust, attaches to the Unity editor, and offers Build for CMake projects. On a phone, notices no longer cover a request that waits for your answer.
- **Updates are found among more releases.** Otto now checks the newest 30 releases, not 5, so an update is not missed when many were published close together.

#### 0.8.6-rc.10

- **Factory (new).** A new **Factory** page under Build takes a piece of work from request to pull request: spec, plan, build, verify, review and ship, with one Thread Flows run behind it on its own `factory/F-n` branch. The queue shows what needs you first. Each decision is one card that says what every choice does, checks say who ran them, and the pull request is always shown before it is opened. Otto never merges or deploys.
- **Thread Flows work on their own branch.** A flow that writes code now cuts its own branch in its own folder, so switching branches or committing in your checkout no longer stops it. Each task lands as a commit, a conflict between two tasks pauses the run and names the files, and **Apply to my checkout** brings the work over only when that is clean.
- **A stopped flow always leaves a result.** Every run that fails, pauses or is cancelled now says why it stopped, what Resume will do, the state of each task and where the work is. Stops Otto can recover from (a moved branch, a usage limit, a timed-out agent) pause the run instead of failing it. Runs have a depth (Quick, Standard or Deep) with time budgets per agent and per run; time spent waiting for you does not count.
- **See what each agent is doing.** Flows agents and workflow steps show a live line such as "Running cargo test" or "Editing src/store.rs", their last message, and "Quiet for 5m" when nothing has happened for a while. A quiet agent is nudged once and then marked stalled; nothing is stopped behind your back.
- **Workflow runs are easier to follow.** The run page has a Now strip with one row per running agent, **Follow live**, and one Needs-you stack where you answer a question or approve a step in place. You can message a running step. Pause names the steps it will restart, and a finished run opens on its result with one line per step. In the editor, step cards say what the step does, templates read in plain words, and the canvas can show a run's states.
- **Lists update on your other devices.** Creating, editing or deleting something on one device now refreshes the list on the others without a reload, for 29 kinds of list including Kubernetes clusters. A banner appears when a window and the daemon it talks to are different versions.
- **Replace a cluster's kubeconfig.** **Edit cluster** can now take a new kubeconfig for a pasted cluster, so a rotated credential no longer means deleting and re-creating it.
- **Pages no longer go blank.** IDE → Security → **Settings** opens again (it failed when two languages shared a verifier), and the same fault is fixed in Jenkins and GitHub Actions dialogs, the Argo CD diff, Jira links, debugger variables and the query builder. A page that still fails while drawing now shows an error with Reload instead of an empty pane.
- **Security fixes.** Mounting host folders into a container and setting up a local command-line 3D or voice provider are now root-only. Changing the address or TLS settings of a provider, connection or Kafka cluster asks for its password or key again instead of sending the stored one to the new address. Editing a Jenkins, Argo CD, Kafka or Security Review connection no longer replaces the stored secret before the save succeeds.
- **Fewer lost edits.** Editing an MCP server keeps the secrets you did not touch. Vault docs runs keep their drafts when Otto restarts and can be resumed. A failed IDE autosave shows "Not saved" with Retry. Review comments are posted on the commit that was reviewed, not on whatever was pushed since.
- **Git picks up saves sooner.** A `.gitignore` in a subfolder no longer hides a file of the same name at the top of the repository from Git's change watcher, which could delay a saved file showing up by a minute.
- **HTML previews.** A page that draws with scripts now says so and offers **Scripts On**, remembered per file. Dark mode no longer shows dark text on a dark background in previews.
- **Remote windows.** In a window connected to Otto on another Mac, downloads are saved to Downloads and links open in your browser.
- **Disk space.** Otto removes old daemon backup copies left by earlier versions, and **Settings → Storage** now also measures agent context folders, Otto's temporary folders and loose database copies.
- **Smaller fixes.** A Kafka "reset to timestamp" with no timestamp is refused instead of resetting to the earliest offset. Ad-hoc API requests are scrubbed of secrets in history. Quoted empty cells stay text in a CSV import. A git account's token expiry can be cleared. Deleting an image or volume is refused if the container engine changed after you confirmed. A Slack or Telegram listener that crashes restarts.

#### 0.8.6-rc.9

- **Editing shortcuts in agent conversations.** In Threads, Agents and the IDE agent panel, ⌘A in a conversation now selects that conversation instead of the whole window, so ⌘C copies only its messages. ⌘Z and ⇧⌘Z stay within what you typed since your last message: a sent message no longer comes back doubled, and undo no longer pulls focus out of the composer when the same conversation is open in two places.
- **Security Settings and API Routes open where you are.** In **IDE → Security**, choosing **Settings** or **API Routes** from the toolbar now brings the panel into view. Before, it opened out of sight at the top of the report when you had scrolled down the findings.

#### 0.8.6-rc.8

- **Revert `0.8.6-rc.6` and `0.8.6-rc.7` back to `0.8.6-rc.5`.** Restores the `0.8.6-rc.5` codebase after regressions in the `0.8.6-rc.6` batch (updater restart blocking, pre-start instruction-conflict launch blocking, and terminal split scroll behavior).

#### 0.8.6-rc.5

- **Follow a Flow in Threads.** Overview keeps active workers, upcoming tasks, decisions and blockers in view. Open Graph to see shared checks and the worker timeline. Choose Redirect to guide the run or pause and rethink the plan. Save the report as HTML for offline review.
- **Set a measurable performance goal.** Type `/perf` and choose **Use example** to try six workers, five discovery passes, 100 candidate findings and a 10× target. Independent work can continue while shared checks wait. The report separates initial leads, reviewed findings, verified fixes and measured speedup, and shows any shortfall.
- **Keep mockups together in Scratches.** Open **IDE → Scratches → Mockups** to preview an HTML page or a whole ZIP. Save a design folder as one file, browse linked pages in full view and pin comments. **Copy page link** returns to the same page from another browser signed in to the same Otto host.

#### 0.8.6-rc.4

- **Remember sign-in over Tailscale Serve.** In **Settings → Remote computers**, enter the other Mac’s Tailscale HTTPS name and choose **Open in Otto… → Remember sign-in and open**. On macOS 14 or later, Otto saves the address and reuses an isolated profile until you sign out or the remote session expires.
- **Keep a visit private.** Choose **Open privately** for a one-time session. For a saved computer, **Remembered profile…** lets you open privately or forget the sign-in while keeping the address.

#### 0.8.6-rc.3

- **Set MCP Code Mode once for all workspaces.** Under **MCP → Tools → Tool access**, turn on **Use Code Mode (v2) by default in all workspaces**. Otto remembers the choice after restart and applies it to new sessions in existing and future workspaces. Earlier workspace choices stay in place. Select **Use default** to have a workspace follow the shared setting again.
- **Connection snippets remember your choice.** They follow the shared default until you choose a different mode on this device. Existing connections, tool permissions and approval rules stay unchanged.

#### 0.8.6-rc.2

- **Otto for Mac now runs on Rune.** The new desktop host keeps your existing workspace data, browser interface, terminal tools, detachable panes, menu bar controls and update channel.
- **See what the agent received.** Open **Threads → ⋯ → View → Agent setup…** to compare the current session, previous requests and unsent changes. To omit Otto’s introduction to delegation tools on fresh conversations, turn off **Settings → Threads → Include subagent instructions**.
- **Review context before sending.** Attach an edited excerpt from a Git diff, Vault note or another conversation. Check what will carry over when switching providers and recover a failed resume without losing the draft.
- **More reliable provider settings and replies.** Threads keeps Plan, access, account and reasoning choices in sync with provider responses. Fixes include empty follow-up replies in Pi, lost custom instructions in Codex and late updates after reconnecting.
- **Design Hall opens on its own.** Product is hidden by default. You can reopen saved stories from **Settings → Appearance → Built-in plugins on this device**. Existing records and scheduled work are preserved.
- **More reliable plugin startup.** Team Performance and older plugin pages now report readiness correctly. Enabling a plugin during startup no longer starts it a second time.

#### 0.8.6-rc.1

- **Reliable Antigravity (`agy` ACP) subagent live progress and lifecycle tracking.** `agy` emits empty ACP stdout payloads for `invoke_subagent` and `manage_subagents` while writing real `conversationId`s, transcript URIs, active-subagent lists, and `<SYSTEM_MESSAGE>` reports to the parent transcript. Otto now correlates and links subagents from the parent transcript even during active prompted turns, tails up to 32 concurrent child transcripts with a 2 MiB line cap (fixing silently dropped >64 KiB `write_file`/`edit_file` steps), streams child reasoning, tool steps, and command exit codes without prematurely settling while a subagent waits on its own background commands/timers, unwraps `agy` 1.6+ `<SYSTEM_MESSAGE>` preambles cleanly, and authoritatively settles stopped, killed, failed, cancelled, or exited subagents so finished subagents never remain stuck in `Working`.
- **Clearer subagent progress monitoring in Threads.** Improved subagent rows in Thread Details into a clean two-line layout showing the full subagent title above live status, elapsed time, and step summary (instead of crushing titles in narrow panels), wired live streaming command output into the right-panel Subagent inspector pane, added direct Stop and Inspect controls on timeline subagent cards, and aligned sidebar/details progress summaries to show step counts and current actions rather than raw prompts.

### What's new in 0.8.5

- **Switch accounts mid-thread in Threads.** Active threads now render a dedicated clickable account chip beside the model selector (matching the new-thread composer) instead of folding `"Default login"` into the model button. Pick any Codex or Claude subscription login mid-thread — either on the same provider or when switching to another provider — and Otto hands off the thread history onto the new account (`POST /runtime-sessions/{id}/prompt` `account_id`, live `provider_session.updated` sync, and recoverable composer drafts).
- **Group custom providers as accounts under a parent provider.** In **Settings › Providers**, custom providers can now opt into **"Show as an account under `<Family>`"** (`as_account: true`), folding entries like `claude-work` into Claude Code's account menu across new and active threads instead of cluttering the top-level provider rail.
- **Faster macOS release builds.** Tuned `[profile.dist]` to selectively optimize CPU-hot runtime crates (`otto-pty`, `vt100`, SQLite, crypto, compression, JSON, regex, Tokio, Jenkins log parser, and Tree-sitter SAST) at `-O2`/`-O3` with `strip = "symbols"` while skipping unnecessary LLVM optimization passes on heavy HTTP/glue crates and external dependencies, significantly cutting cold Apple Silicon release build times with zero cache-poisoning trade-offs.

### What's new in 0.8.4

- **5-iteration full-application performance overhaul (2,655 verified improvements across Rust, SQLite, Tauri, and Svelte 5 UI).** Eliminated quadratic hotspots and hot-path allocations across all 57 workspace crates and 38 UI modules — including iterative dual-wildcard glob matching (31,850x speedup), 190 `LazyLock<Regex>` hoists (1,552x), UI `storyLinkModel` map indexing (1,139x), policy-isolated HTTP client pooling (359x–380x), streaming preview/label/compile-DB/transcript parsers (18x–142x), 114 targeted SQLite indexes (`0307`–`0310`) with 50 redundant B-trees removed to cut write amplification, 300+ `SELECT *` query prunings, boot-time query batching & parallelization, unified `Intl` & `RegExp` caches (35x), zero `.localeCompare()` sort comparators left, and 315 audited `$state.raw` UI collections.
- **5-iteration full-application reliability, safety, and correctness hardening (2,044 verified fixes).** Unified crash-safe, symlink-safe atomic persistence (`otto_core::fs_atomic` and desktop `fs_atomic`, preserving `0o600` modes from creation), bounded streaming HTTP body caps across Jira/Confluence/MCP/telemetry/updater, CLI `--` argument-injection and process-group teardown guards, UTF-8 char-boundary and integer-overflow/underflow safety, production mutex poison recovery, HTTP status & `public_message()` error hygiene, macOS `core.precomposeUnicode=true` path parity, zoom-safe floating-UI viewport clamping, IME composition guards across all Enter handlers, blob-URL leak elimination, and zero bare `JSON.parse()` calls remaining in `ui/src/`.
- **Major local-first Security Scanner upgrade (`otto-security` vs Snyk & top SAST/SCA/IaC tools).** Added 5 new Opengrep SAST rule packs (`typescript`, `nodejs`, `python`, `jwt`, `github-actions`), a native 19-rule secret scanner (`otto-secrets`), a native GitHub Actions CI/CD & composite-action scanner (`otto-gha`), a native 19-rule IaC scanner (`otto-iac` for Dockerfile, Kubernetes YAML, and Terraform HCL — 100% F1 in 4.24 ms), expanded polyglot AST SAST verification (`otto-verifier-10`: Prototype Pollution, ReDoS, JWT, Python SSTI/Deser/TLS, and Rust CMDi/SQLi/TLS/unsafe — 100% F1 in 15 ms), a native 6-ecosystem lockfile dependency-path DAG (`Cargo.lock`, `package-lock.json`, `pnpm-lock.yaml`, `yarn.lock`, `go.mod`/`go.sum`, `requirements.txt`/`poetry.lock`/`uv.lock`), polyglot call-graph reachability (TS/JS/Svelte/Python/Rust + nested-Go `govulncheck`), optional `osv-scanner`/`cargo-audit`/`grype` adapters, transitive CVE/GHSA/RUSTSEC union-find cross-scanner consensus, `.ottoignore` + native `.snyk` YAML policy-as-code with expiry reactivation, and SARIF v2.1.0 `suppressions`/`partialFingerprints`/`fixes` round-trip parity.

### What's new in 0.8.3

- **Accurate "Only Otto" usage attribution for Antigravity and Codex.** Subagent and swarm sessions opened from Antigravity inside Otto — as well as nested Codex (`codex exec` and interactive) sessions launched by Claude or shell sessions within Otto — are now linked durably to their parent Otto session and automatically re-attributed in Usage so "Only Otto" counts all Otto-initiated work.
- **Full-app performance hardening (3 additional full-app iterations across Rust, Tauri, and UI).** 172 verified improvements including 24 additive SQLite indexes across sessions, workflows, database changes, MCP approvals, media, design links, and GHA pins; batched capabilities, Kubernetes cluster access, MCP auto-approve, memory, and workflow ref lookups; shared HTTP clients, bounded response readers, and buffered streaming writers; non-blocking Tauri window persistence; and 60+ `$state.raw` UI payload migrations, hoisted `Intl` formatters, and hidden keep-alive poller gating.
- **Full-app reliability and security hardening (3 additional full-app iterations across Rust, Tauri, and UI).** 163 verified fixes covering skill-eval path and archive confinement, workflow database/broker permission checks, webhook token validation and brute-force rate limiting, TLS/redirect/body-cap enforcement on outbound clients, process-group cleanup on probe and scanner timeouts, `root_withheld` authorization enforcement, and Svelte async race, re-entrancy, and download revocation guards.

#### 0.8.3-rc.2

- **MCP Code Mode** lets new sessions discover tools on demand and combine calls in a bounded program. Enable it under MCP → Tools → Tool access. Classic mode remains the default, and existing sessions keep their original mode.
- **Find a tool by task** accepts everyday wording, abbreviations and typos. Separate alternatives with `|` to find several switches at once. You can locate disabled tools without changing access.
- **Permissions and UI control** stay with you. Choose individual REST operations and approve each request in Activity. Agents need your consent to control the window, and Stop ends that access for the session.

#### 0.8.3-rc.1

- **End-to-end performance overhaul (5 full iterations across Rust and UI):** 313 verified optimization groups (171 Rust + 142 UI) eliminating SQLite N+1 query loops with chunked batching and partial indexes, replacing quadratic $O(N^2)$ scans with $O(N)$ maps/heaps, introducing zero-allocation ASCII case-insensitive and streaming UTF-8 helpers, hoisting `Intl` formatters and `RegExp` caches, migrating immutable UI arrays to `$state.raw`, and tightening startup readiness so the UI waits cleanly for the daemon without premature error banners.
- **Broad reliability and correctness hardening (5 full iterations across Rust and UI):** 397 verified bug fixes (166 Rust + 231 UI) covering async race conditions and cross-workspace confirmation guards, stream reader cleanup, UTF-8 char-boundary slicing panics, poisoned mutex recovery, subprocess stdin/timeout/kill-on-drop hardening, saturating byte-budget arithmetic, non-finite float guards, and macOS `flock` ownership-lock release under concurrent child spawns.
- **IDE Security analyzer expanded to 1,288 generic frameworks across 10 language ecosystems:** Every supported language now includes more than 110 active, locally verified framework definitions (`otto-verifier-9`) exposed via `GET /ide/projects/{id}/security` and the IDE Security panel, achieving 100% F1 on the 285-case 9-language adversarial benchmark in 66 ms locally.

### What's new in 0.8.2

- **Git** can discard untracked folders from Changes and restore their files from Recovery. Ignored files and tracked edits stay in place. Undo no longer replays unrelated staged edits. Unchecking a file in Included stages the remaining selection correctly.
- **Threads, Agents and Terminal** preserve drafts and attachments across failed sends, keep approvals with the right session, and improve scrolling, keyboard input and reconnects.
- **IDE and workspace notes** protect edits during tab changes and recovery. Replace respects the selected folder and an empty file selection. Notes save the final keystroke before you leave.
- **API, Database Explorer and connections** keep late responses with their original requests and connections. CSV and TSV imports and exports handle empty values, quotes and line endings more reliably.
- **Workflows, scheduled tasks and CI** keep approvals, retries and edits tied to the intended task or build. Kubernetes checks controller ownership before sending requests to workload pods.
- **Product, Vault and Design Hall** preserve drafts across navigation and improve recovery after interrupted saves. Other fixes cover settings, notifications, usage reports and navigation on phones and tablets.

### What's new in 0.8.1

- **Git** counts new files and whole folders in the proposed commit, even when the list is filtered. The 2,000-file cutoff is gone. Large or unreadable files now trigger an incomplete-count message. Threads distinguishes a clean checkout from a change with no text lines.
- **Database Explorer and IDE** calculate column totals over the full filtered result. Exports respect the changed-row filter, and the editors guard against acting on hidden or stale selections. Find in Path handles compound extensions and recursive masks.
- **Home, Workflows and Scheduled Tasks** distinguish pending, active and paused work, report progress consistently and show upcoming runs beyond the first six.
- **AWS and Kubernetes** keep pagination available across empty pages, retries and reopened views. Fleet charts page through all series and refresh when the cluster changes.
- **Usage, API and Kafka** report plan resets, exported costs and payload sizes more accurately. Copying a large binary Kafka message preserves its bytes.
- **Vault, Product and Design Hall** distinguish an exact page of search results from a partial list. Trashed notes leave navigation history. Other fixes cover CI status, connection filters, storage estimates and container volume sizes.

#### 0.8.1-rc.2

- **Git** lets you preview a branch without switching, jump back to HEAD, filter changed files and see what a commit will include. Find draft pull requests or failing checks directly from the queue.
- **Workflows** makes it easier to find a workflow by name or step, investigate failed runs and return to the same place in a filtered list.
- **Usage** connects daily peaks to the models behind them. Search sessions, compare costs, keep an eye on plan limits and export the current breakdown.
- **API** lets you find requests by folder, method or URL, switch between open requests and inspect responses. Changing the active environment keeps unsaved edits with the original environment.
- **Startup and updates** open pages as soon as the new daemon is ready. Otto retries interrupted reads and keeps an open editor in place during a daemon restart.

#### 0.8.1-rc.1

- **Connections** now has a sortable library, separate Pinned and Recent views, exact environment filters and a searchable list of open sessions. Find unsaved drafts even when their profiles are filtered out.
- **Saved names stay first.** Destinations and SSH gateways appear separately. Inspect a profile without starting a database connection.
- **Closing the last database tab** keeps the close button in place, protects unsaved work and returns you to Connections.

### What's new in 0.8.0

- **Major end-to-end performance overhaul.** Faster across every core workflow:
  - **Connections & Database Explorer:** Zero-round-trip MySQL/Postgres capabilities and folder expansion, pre-tunnel schema caching, enforced lazy autocomplete, deferred table-metadata loading on `SELECT` (eliminating connection-pool timeout toasts), 1-RTT unprepared MySQL catalogs, shared SSH/SFTP control sockets, and batched query history, watch-target, and saved-query loading.
  - **Agents, Terminals & Startup:** Instant return and smooth resize with 8+ open agent terminals (enlarged terminal park, zero-IPC mirror shallow attach, coalesced `vt100` rewrap, and layout-preserving hidden slots), immediate post-launch agent connectivity without false-ready restarts or dropped first keystrokes, O(1) byte-offset live transcript tailing, zero-clone 31 Hz streaming overlays, native macOS process discovery without `ps`/`lsof` spawns, and an idle daemon cache janitor reclaiming 50–150+ MiB of inactive memory.
  - **Navigation, Git, Vault & Platform Services:** 12-module Keep-Alive with automatic hidden-poller suspension (`0` background SQL, `kubectl`, or transcript polls while hidden), non-blocking Bitbucket PR aggregation and stat-cached Git status/worktrees, 110 MB `otto.db` index migrations and targeted Vault link reconciliation, global single-flight Keychain caching, cached Jira/Confluence/Simulator/Voice/Insights lookups, and a `<30s` deterministic performance regression guard suite running locally and in CI.
- **Browser, API Client, MCP & Terminal links.** Open connected Mac and device files in isolated tabs, keep API request controls visible, add scoped MCP tool selection, and route terminal links once through the active pane.

#### 0.8.0-rc.5

- **Open connections in one click or tap.** Pinned and recent targets come first. Search by name, host, engine or environment, and use the info button to check a target before connecting.
- **Query desk.** Keep the connection and database in view, resize the results pane on desktop, and switch between editing and results on a phone. The single-record view is now called Record.
- **Workflows.** See runs that need attention first. Review approvals, retry failures and prepare reruns alongside the queue on wide screens. Tap a run for details on a phone.
- **Workflow permissions changed.** New workflow agent threads now default to Full access. They can edit files and run commands without asking. Choose Supervised or Auto-accept edits in the step settings to limit access. Existing threads keep their permissions.
- **Usage.** Otto detects more Antigravity sessions, including activity waiting in SQLite’s write-ahead log. Administrators can include sessions outside Otto. The overview holds its position while model and limit data loads.
- **Tailscale.** Choose a direct IP with DNS off, or check name resolution in Remote computers. Open a Serve HTTPS address privately using macOS certificate validation. Direct connections keep their fingerprint check and get a separate timeout for the sign-in page.
- **PR reviews.** Otto validates and finalizes the verifier’s output without requiring shell access. Retrying a review restores the PR revision recorded by Checkout.

#### 0.8.0-rc.4

- **Resume Bitbucket PR reviews.** Otto now recognizes Bitbucket’s 12-character commit IDs when checking out a PR, reading its discussion and posting review comments. A changed commit still blocks posting.

#### 0.8.0-rc.3

- **Review the current PR.** Otto keeps each review’s evidence separate, checks earlier decisions and reviews the full diff. Goals work without a message. Incomplete reviews identify the affected repository, withhold the score and skip automatic posting.
- **Edit workflow prompts through MCP.** Preview each change and approve it in Otto, or turn on Auto-approve for the workflow editing tool. Saving creates a version without starting a run.
- **Open paired computers sooner.** Otto can show the verified remote page while other resources load. Connection errors now tell you whether the certificate matched.

#### 0.8.0-rc.2

- **Cut static security false alarms across IDE languages and 180+ frameworks.** Otto now runs a deterministic, zero-AI Tree-sitter verification pass with opt-in method-level soundness and declarative catalogs covering 20+ web, ORM, database, template, and HTTP frameworks per language across Java, Python, JavaScript/TypeScript/Angular/Svelte, Go, Rust, C#, C/C++, and Zig. Editing, adding, or removing `.java`, `.properties`, or `.gitignore` files runs a full Opengrep scan so cross-file Java verification stays consistent.
- **Scan large npm projects without hitting report caps.** Raised the offline Trivy report file limit from 32 MiB to 256 MiB (while keeping Opengrep at 32 MiB) so large npm repositories with dev dependencies finish cleanly.
- **Improve dependency accuracy and multi-module coverage.** Vulnerability parsing now uses structured advisory IDs instead of prose descriptions, and `gosec` scans nested Go modules at higher confidence while honoring per-root excludes (`govulncheck` reachability remains scoped to top-level Go modules).

#### 0.8.0-rc.1

- **Work across computers.** Open a paired computer’s Sessions or Threads inside Otto, choose a remote workspace and start a session there. You can still use a separate window.
- **Find a connection and get back to work.** Search keeps your selection when you return. Double-click a database or schema to set the scope for queries.
- **Read and edit JSON stored as bytes.** View UTF-8 BLOBs as formatted JSON, source or hex. Review edits before applying them. Masked, truncated and read-only values stay protected.
- **Preview local files in Browser.** Open JSON, Markdown, HTML and source files, then switch to the original text.
- **Review Git changes more easily.** Inspect outgoing commits and large changes before pushing. New branches account for history already on the remote.
- **Keep saved reviews in context.** See report dates, filter findings and track dismissals or work already linked to a pull request. Coverage and reachability can still be incomplete. Check the underlying evidence before treating a report as complete.
- **Recover interrupted work.** See the last reported MCP connection state during a retry. Closing a window waits for the editor’s decision. Some idle clients still need a manual refresh.
- **Refresh Kubernetes access.** Update a saved kubeconfig or refresh an EKS context without recreating the connection.

### What's new in 0.7.25

- **Create an IDE project from any local project folder.** Choose **Use this folder** even for an empty directory. Scanning a parent now continues past the first 200 folders.
- **Copy the active LAN certificate.** In Settings → Daemon, choose Copy certificate to share the public certificate your Mac is serving. The private key stays on the host.
- **Connect Claude Code directly to Otto.** Expand Use Claude Code directly on the LAN to choose an address, copy the project configuration and see where to save the certificate. The launch command prompts for your personal MCP token and keeps it out of the project file.

### What's new in 0.7.24

- **Give Git repositories their own row.** Desktop tabs sit above the active repository’s views and actions. Switch branches, fetch, pull, push, create a branch, stash, pop or open changes from the toolbar. Customize which actions stay visible.
- **Preview a connection before opening it.** On desktop, click once to see details and double-click to connect. You can also use Open or press Enter. Pin frequently used connections to keep them at the top.
- **Fit more into Git and Connections.** Compact view is on by default. Turn it off in each page’s More actions menu for roomier rows. Otto remembers your choice on this device.
- **Open terminal URLs once.** When Otto handles a link, mouse-aware command-line apps no longer receive the same click and open a second browser tab.

### What's new in 0.7.23

- **See why a security finding needs attention.** In IDE → Security, expand a finding to see its original severity, supporting evidence and fixes by location. Follow reported call paths across mapped project folders. A complete Go symbol scan can lower priority by one level. Missing evidence leaves priority unchanged.
- **Pair another Mac with Otto.** Compare the certificate fingerprint once to trust that computer. Otto includes private LAN IPv4 addresses in its generated certificate at startup. If the certificate changes, verify it again.
- **Use remote Otto tools from Claude Code or Codex.** Open **Remote computers → MCP setup** to connect a workspace or copy a standalone configuration. The bridge verifies the remote certificate before sending a dedicated token. The remote Mac still controls tool access and approvals.

### What's new in 0.7.22

- **Open database tabs immediately.** Select Rows opens the editor and runs a plain `SELECT *` without waiting for table metadata. Clicking a table again reuses its preview. Add your own `ORDER BY` when you need a specific order across pages.
- **Copy INSERTs without NULLs.** Choose **INSERT without NULLs** in the row menu or beside **Copy as INSERT** to let database defaults apply. Each row keeps its own non-NULL values, including zeros and empty strings. The original action still includes every column. Both open a draft for review.

### What's new in 0.7.21

- **Find repositories faster in the IDE.** The primary project stays first. Attached folders sort by name in Files, the workspace picker, project settings, Run and Git. Numbers sort naturally, so `repo2` comes before `repo10`. Saved project paths and attachment order stay intact.
- **Share a file in Slack from an agent.** Enable `slack_upload_file` under **MCP → Channels** and connect a personal Slack token with `files:write`. An agent can request a file upload to a channel, DM or thread, with an optional comment. Choose a file inside the workspace up to 20 MiB.
- **Review each upload before it leaves Otto.** Check the file, Slack account and destination, then choose **Allow once**. Changing the file or recipient requires fresh approval. Rules for text messages do not authorize uploads.

### What's new in 0.7.20

- **Start workflows from Slack user-token posts.** Otto can recognize an explicitly allowed member even when Slack adds bot metadata to the message. Update the receiving Otto instance and give its Slack bot `users:read` so it can verify the sender.
- **Allow personal Slack posts in a channel.** In MCP, open the Slack tool and select **Check Slack approval rules → As you**. Check the channel, then choose **Allow this channel as you**. The rule covers future posts and replies from eligible sessions in that Otto workspace. Reactions need their own rule. Direct messages and read status changes still ask.
- **Keep approvals tied to the right account.** Otto verifies the Slack team and member again before sending. Replacing a token cannot transfer an approval to another account. Existing bot rules stay separate.

### What's new in 0.7.19

- **Move between phone and desktop.** The device typing in an Agents terminal controls its grid. The other device follows without resizing it. Pull down to refresh the Agents list, Threads inbox, Connections and Git changes.
- **Keep your place in Threads.** Read older messages while output arrives, change the reading layout, and open files at the linked line. Effort choices stay reachable on narrow screens.
- **See where your tokens went.** Usage leads with tokens and plan limits. Filter history by provider, named account or feature, and load older sessions beyond the first 1,000. Sessions with no reported counters have a separate label. Codex subagents with known parents, IDE sessions and Git drafts are easier to trace.
- **Keep the context for older work.** When recording is on, deleting a session keeps usage metadata. Settings in Usage let you hide past titles and stop saving new ones. A title can include part of your first message. Earlier deletions may lack these details.
- **Compare layouts.** In Settings → Appearance, compare desktop and phone previews, try a palette independently of the layout, and undo a change.
- **Check before acting.** Review plugin permissions and replacements before installing. Review the full Slack message, sender and destination from Home or MCP. Git and Connections keep drafts and destinations visible in compact layouts.
- **Return to work across Otto.** Vault restores the reading position in Split. Settings keeps actions reachable when you resize. Insights shows which reports are due in your time zone. Remote computers can have a name and always show the destination before you open a separate sign-in.

### What's new in 0.7.18

- **Threads keeps your place.** Opening a link, clicking the side panel button and pressing ⌘J use the same panel. Reopen it to return to the same file and scroll position. Workspace tools are available from the View menu.
- **Read earlier messages while an agent works.** Threads and Agents stop following new output when you scroll up. Loading older messages keeps the line you were reading in view. Approval cards can show the full request and working folder.
- **Open files where you work.** Agent terminal links keep the leading slash across colour changes. In the IDE, links from the agent open in the editor at the requested line and column. Drag the divider to give the conversation more room on wide screens.
- **Review changes on a phone.** In landscape you can read the diff and return to the file list with your commit draft intact. In pull requests, Commented only filters both the file list and the diffs.
- **See what needs attention.** Usage explains stale readings and offers a retry. CI/CD keeps working connections available when another connection fails. Agent status, narrow layouts and error messages are clearer across Otto.

### What's new in 0.7.17

- **Choose a workspace layout.** Settings → Appearance offers ten layouts with previews of Threads, Files, Git and Usage. You can also switch layouts from the command palette. Otto has a new, simpler icon.
- **Read and reply in Threads.** A file link opens directly in one inspector. The conversation keeps your place as messages arrive, images load or the keyboard opens. On phones the model and effort picker stays within the visible screen.
- **Follow the work.** See the goal, worker status and pending approvals in the parent conversation. Queued ACP messages advance after a turn finishes. Steer is the default where supported. Codex offers Persistent reasoning on models and accounts that support it.
- **Find older conversations.** Search beyond the latest 500 threads, return to your previous History position and read an archived conversation without restarting it. Long conversations open from indexed pages.
- **Usage refreshes automatically.** Each account shows when its limits were last observed. Older responses cannot overwrite newer readings. Missing or expired readings are labeled, and Diagnostics shows system and app resource usage.
- **Commit below the files.** A successful commit clears the submitted draft and preserves edits made while it was running. Connections keeps the same controls with one or several open tabs.
- **Approvals and remote access.** Agent status and approval cards follow live changes more reliably. Slack permissions distinguish bot actions from personal posts. Settings → Remote computers opens another Otto over HTTPS with its own sign-in.

### What's new in 0.7.16

- **CI/CD opens from Otto's saved copy.** Anything Otto has read from Jenkins before (the jobs tree, a job, a build, History) shows at once, also after Otto restarts, and is refreshed right behind it; a quiet "refreshing" note shows meanwhile. A finished build is read from Jenkins once and never again. Approve and Abort always act on Jenkins' live answer.
- **History.** The first open of a job is one request to Jenkins before the rows show (it was one per build). A job opened before shows from the saved rows, and only newer builds are asked for.
- **Environments.** The table, the Source card and Compare answer from the last read at once and refresh behind it; they waited about two seconds per git connection every time. A first read takes one git connection instead of two.
  - Fixed: in 0.7.15 the Source card's first read waited for the date of every branch and tag. The list now shows first and the dates fill in.
- **Settings ▸ Storage** lists the saved CI/CD answers (at most 256 MB and 14 days) and can clear them.

### What's new in 0.7.15

- **CI/CD ▸ Jenkins is much faster.**
  - A job, a build or a History list you have already opened shows at once and, while it is fresh, sends nothing. A finished build is never read from Jenkins twice.
  - The first click after an idle spell no longer pays again: the page's opening requests share one Keychain read, and connections to Jenkins are kept for five minutes.
  - A build waiting for input is no longer polled like a running one, and a hidden window polls nothing. A running build still updates every second.
  - Picking a job asks for its build at the same time, the History tab no longer re-reads its list on every build pick, and pinned jobs never wait for Jenkins.
- **Environments tab.**
  - A first read takes two git connections whatever the number of environments (it was one per version file on top of two), a re-read takes one, and Compare reads from the cache.
  - The tab opens on the last read and refreshes behind it.
  - Source repository: each branch and tag shows its time, and the list is newest first.
  - A **By** column: whose change each environment runs (the author of the source commit) and, where the build was approved, who approved it. Compare lists the commits between two environments also when they sit on branches the releases filter does not match.
  - Fixed: a version whose commit id is all digits showed the commit as the build number.
- **Approvals.**
  - Input steps with Extended Choice fields (checkboxes, multi-select, radio buttons, single select) are answered in Otto, with the step's own button caption. A shape Otto does not recognise still sends you to Jenkins.
  - The dialog names you by your Jenkins display name, and a build shows who approved or rejected each step.
- **Security Review.** A target's repository may be in any workspace you can open, or in a repository registered in one.

### What's new in 0.7.14

- **CI/CD — the Jenkins console, redesigned** (the page is now called CI/CD).
  - Jobs pane in groups: **Waiting for input**, Pinned, Recent and All jobs. Pins are saved per person, so a pinned job is pinned in every window and on the phone. The filter also finds jobs inside folders you have not opened.
  - **Structured build log.** Stages and typed blocks (shell, HTTP, loops, JSON, Docker, tests, stack traces, input steps and more). A failed build opens on its first error. Find, Filter (errors, warnings, stage, kind, text), Raw mode, timestamps and Follow. Logs of 100 MB and more are read through a daemon cache and are never held whole in the page. In the desktop app, Download saves straight to Downloads. A `file:line` opens in the IDE when the job's repository is an open project.
  - **Approvals.** A build paused on an input step shows a banner, a card in the log and a **Review approval…** action. The dialog shows what is being approved (version, branch and commit, stages passed) and the step's parameters. A production step asks for a typed confirmation. It works the same on the phone.
  - **History** tab (success rate, median duration, the stage that fails most, filter and search) and **Find builds** across jobs and controllers by version, commit, branch or person.
  - **Environments** tab: the version deployed to each environment, read from a deploy repository (branch template, path inside the repository, version key; per-job overrides). Compare two environments, see the source repository's release branches, and the live state from Argo CD.
- **Argo CD.** Connections by token; the application list with sync and health filters; the application page (resource tree with Argo Rollouts, history, diff, events, logs, manifest); and actions that confirm first: sync, refresh, roll back, and Rollout promote, abort, retry, restart, pause. A production connection asks for the application name. Phone layouts included.
- **GitHub Actions** joins the CI/CD page as a third provider. A connection uses one of your GitHub accounts (Settings ▸ Git accounts) and the repositories you pick.
  - Workflows pane in groups: **Waiting for approval**, Pinned, Recent and All. The run page shows the **jobs graph** (laid out by `needs`, matrix jobs grouped, live while the run is in progress), the attempt picker, and tabs for Log, Summary (annotations), Artefacts, Changes and History.
  - The log is the same structured view as Jenkins: job, steps and typed blocks, GitHub's groups folded, errors and warnings found for you. GitHub releases a job's log when that job ends, so a running job shows its steps live and its log appears by itself when it finishes.
  - Run workflow (with the workflow's declared inputs), Re-run (all, failed or one job), Cancel, and **Review approval…** for runs waiting on a protected environment. Each confirms first.
  - Agent tools: `gha_list_runs`, `gha_get_run`, `gha_run_outline` and `gha_action` (always asks for approval).
- **Agent tools (MCP).** `jenkins_get_job`, `jenkins_build` (with a dry run), `jenkins_build_action`, `jenkins_wait_build`, `jenkins_build_outline`, `ci_environments`, `argocd_list_apps`, `argocd_get_app` and `argocd_action`. A call that acts as you always files an approval card unless an auto-approve rule covers it, also for tokens with a write grant. Rules can be narrowed with **Only when** and show **Includes production**.
- **IDE.**
  - Several debug sessions in one window: a session switcher, breakpoints routed to the session of their own project folder, Stop all, and sessions that re-attach after a reload.
  - **Services** tab: every run configuration with its live state. Stop sends a graceful stop; a second press kills at once.
  - **Go Optimization**: escape analysis with editor marks, struct layout with an Apply reorder draft, and CPU and heap profiles (benchmark or a running service) with a flame graph.
  - Debug an npm script that runs `node <file>`.
- **Settings ▸ Storage.** What Otto keeps on this Mac, by category, with a preview before any clean-up and optional automatic clean-up (off by default). The embedded ClickHouse console log is capped.
- **The API client is app-wide.** Collections, environments and history show in every workspace; names that collide carry their workspace.
- **Fixes.**
  - Security Review set-up: a refused target shows its reason inline (it was a corner toast), the half-filled set-up survives a reload, and Launch no longer skips Confirm.
  - Usage ▸ Remaining: a named Codex login's limits refresh again (the live check now uses that login's Keychain sign-in). A used-up weekly limit with credits left says **now using credits**, and a stale row says why.

### What's new in 0.7.13

- **Security Review flow — authenticated testing of live targets** (`/security`).
  - Targets with a confirmed scope: the review tests only the hosts you add and confirm. Confirmation binds the resolved addresses for 30 days. Safe methods are the default and state-changing ones need an opt-in per target. Production targets are confirmed by typing the host name and get safe methods only, 1 req/s and no Nuclei/ZAP.
  - Login profiles: a login request or a static token, with a main account and a second one for cross-account checks. Secrets are kept in the macOS Keychain. **Test login** shows where the token came back, never its value. Otto sends every request itself and redacts credentials before an agent, the request log or a report sees them.
  - Otto's deterministic checks D3–D10 run first: reachability and TLS, authenticated header/cookie/CORS audit, unauthenticated vs authenticated and cross-account matrices, method tampering, token checks, and authenticated Nuclei and ZAP baseline (opt-in, never on production).
  - Strix-based pentest lanes (access control, authentication & session, injection, server-side & files, exposure, business logic): agents read the code and describe test cases, and Otto runs them in scope through `otto.security_run_cases`. A lane a provider declines is recorded in the report's Coverage and the run goes on, so the review does not depend on any one provider.
  - AI triage marks every finding **confirmed**, **questionable** or **dismissed**. Findings Otto proves itself stay confirmed unless an agent dismisses them with a reason.
  - Export the report as SARIF 2.1.0, Markdown or JSON. In the IDE, the Security page links to the project's reviews.
- **Thread Flows.**
  - Flows take image and PDF attachments, and every agent that starts a fresh thread sees them.
  - The checklist and long context go to agents as complete files, so a long checklist is no longer cut off at #113. The repository digest is shorter.
  - Each check shows its lifecycle state, updated live. The monitor shows task and step progress counts. A checklist group keeps its collapse state and is coloured by state.
- **Tooling.** `scripts/check.sh` formats each crate with that crate's edition.

### What's new in 0.7.12

- **Thread Flows — record, change, replay.** Refactors, ports and optimisations are now checked against what the code did before, not against an agent's word.
  - A **Record Behaviour** step runs before the Blueprint in `/refactor` and `/perf`: an agent writes replayable cases for the behaviour that must not change, and Otto records the original's exit codes and output.
  - Otto adds a standing **replay check** to the run. It passes only when every recorded case still matches after the change. The recording is locked: an edited answer or helper is refused, and the plan cannot drop the check.
  - `/perf` also gets a **speedup check**. The original and the change are timed alternately in the same session, and a result inside the noise band is reported as inconclusive instead of a win.
  - New **Port to Another Language** preset (`/port`): the cases recorded from the original are replayed against the port. Refactor and performance flows keep the programming language unless you ask otherwise.
  - The tool behind it is `ottod cases record | replay [--bench]`: language-neutral, usable by hand. When `rust-anything`, `go-anything` or `fast-anything` is installed and fits the target, the port flow uses it for function-level recording.

#### 0.7.12-rc.1

- **Thread Flows — goal loop with verification you can see.**
  - Blueprint step plans the work as a task list with checks. Each check has a kind, a priority, a verification-ladder rung and a group. Tasks are verified one by one before integration, then together.
  - Daemon-attested verdicts: observed commands (`OTTO_METRIC` metrics), API checks through Otto's API client on a daemon-assigned port (every request asserts, no redirects, flow-scoped cookies), and HTML/image evidence in a sandboxed preview.
  - Review rounds stop on a score rule with per-lens 0–10 scores. Multi-repo runs open one PR per repository, grouped by repo.
  - The root thread shows the whole story: the first prompt, the planning thread and every worker thread with its full history, and you can still write to any of them.
- **Connections — rustgrid / dbx-inspired overhaul (about 260 improvements from a 738-item audit).**
  - Visual query builder: a "SQL · Visual" switch with a table canvas, joins on foreign keys, filters, groups, sorts, keyboard control, saved visual queries and a phone list form. It never silently rewrites your SQL.
  - Navicat connections import (.ncx), with a preview first.
  - Grid and editing: server-side filter and sort with key tie-breakers, page jumps, size-clipped paging that resumes at the first unseen row, generated columns read-only, array/range/map values in Add row, Redis quoting, MySQL `NO_BACKSLASH_ESCAPES`.
  - Editor: per-tab plans, Messages lines that jump to their statement, continue-on-error for scripts, clearer timeouts naming the statements that already ran, smarter completion.
  - Import/export, schema tree, structure and diagram fixes; Workflows DB steps; agent/MCP database tools (new `db_schema_summary`).
- **Git — Rocket / rgitui-inspired overhaul (about 210 improvements from a 590-item audit).**
  - Safer engine: kept recovery refs for 30 days, discard backups in Recovery instead of your stash list, secret scan before push/commit, submodule push check, `pushRemote`/`pushDefault`, no auto-gc, one cap for read-only git calls, a person's push or pull stops a background fetch.
  - Merge, rebase and conflicts: an interactive rebase plan with Fixup and Drop, the three conflict sides from git's index, "Restore conflict markers", undo for the last commit.
  - Changes and staging: instant staging, a file filter, ⌥S stage the hunk you're reading, commit drafts kept for 14 days, a large-file warning.
  - Toolbar shortcuts (⌘⇧F fetch, ⌘⇧L pull, ⌘⇧P push, ⌥⌘S stash, ⌘⇧O switch branch). No existing shortcut changed.
  - Pull requests: the strategy is picked in the merge dialog, approvals pin the head commit you read, review-requested lists, clearer forge errors, Bitbucket and GitHub client fixes.
  - Diff, blame and stash views, worktrees, tests and a perf harness (`docs/testing/git-performance.md`).
- **Behaviour changes to know.**
  - Postgres cells show server text (arrays as `{1,2}`, timestamptz in the session time zone). Exclude filters keep NULLs. Empty CSV cells import as NULL.
  - The workflow `db_query` step is read-only. Existing writing steps migrate on load to a "Write SQL" step marked "migrated from db_query".
  - Tables opened from the tree sort by primary key on MySQL and Postgres. Query history keeps the newest 5000 rows per connection and user.
  - Git remote operations time out after 900 s (was 180 s). Push and commit refuse found secrets unless you confirm. Plugin installs over plain `http://` are refused.

### What's new in 0.7.11

- **Precision Studio UI overhaul & cross-page consistency.**
  - Upgraded **Native Dark**, **Warm Dark**, **Pro Dark**, and **Native Light** surfaces, hairline dividers, typography hierarchy, and accent-tinted active navigation across all 14 core modules while keeping full WCAG AA contrast and colored sidebar group icons.
  - Standardized every module onto a unified 46 px `PageHeader` with flush-left sidebar section headers, a labeled **Customize** toolbar menu (`pagePrefs`) for per-page pinned actions and default open view, flat hairline rows, and tabular numerals.
- **Threads — bulk delete, 1-click subagent folding, unified Flows & internal vs external delegation.**
  - Added multi-select bulk deletion across live and History threads (`SelectionBar`), reliable 1-click parent/subagent folding even while a child is focused, and unified Thread Flows as tagged threads without splitting active helpers from History.
  - Differentiated **internal subagents** (dashed vertical tree rail + `Subagent` pill opening the live transcript in the inspector) from **external delegated sessions** (solid rail + provider icon + `Codex` / `Session` pill), both 1-click drillable (or split side-by-side) from the sidebar and from the collapsible **Delegated work** strip inside the conversation with a `← Back` parent breadcrumb.
- **Git — History Commit Graph default & customizable pinned verbs.**
  - Opens directly onto the **History** Commit Graph view with **Pull**, **Push**, **Stash**, and **Pop** pinned by default, hairline commit rows with trailing monospace SHAs, and **Customize** to pin or reset additional actions such as Fetch.
- **Workflows, Agents, Connections, API Client, Vault, Usage, Browser, MCP & Settings polish.**
  - Preserved and polished live **Workflows** run status (`RunPage` and `RunsInbox`) with hairline step rows, live progress ring, and dot-grid editor canvas.
  - Compacted **Agents** inbox rows and 46 px split headers, added a desktop detail overview pane to **Connections**, defaulted wide **API Client** views to side-by-side request/response, and converted **Settings** toggles to trailing switches inside grouped hairline sections.
- **Kubernetes — Argo Rollouts `0/0 ScaledDown` deployment fix.**
  - Raised the cold Argo Rollouts enrichment budget from 3 s to 10 s with 120 s stale-while-revalidate fallback, warmed the Rollouts cache from direct Rollouts listings, retried stale negative CRD capability probes, stopped caching un-enriched `0/0 ScaledDown` Deployment pages, and added Rollout links and contradictory-badge suppression in the Resource Drawer.

### What's new in 0.7.10

- **Thread Flows — no default step time cap & continuous live-command heartbeats.**
  - Removed the hardcoded 10-minute (`600 s`) active-time kill from all 10 built-in Thread Flow presets (`budget_secs = 0`, unlimited by default) and automatically refreshed untouched factory built-ins on boot while preserving user overrides; resuming a run that failed from an active-time budget also clears its cap.
  - Kept actively running commands/subagents alive indefinitely without capping stall extensions at 2 (idle-silence nudges only trigger when nothing is running; a silent agent with no time limit is nudged once and never stopped).
  - Updated Flow Preset Editor / Steps UI to support `0` (no time limit).
- **Thread Flows — one live flow per thread & monorepo packages.**
  - *Single live flow per thread:* starting a flow, or resuming an older one, in a thread that already has a queued, running, waiting or paused flow is refused (409, naming the blocking run) so two flows can no longer interleave turns in one conversation.
  - *Monorepo package checkouts:* a flow can run in a package folder inside a larger repository; task paths are prefixed once, the context digest, diffs and task-list paths stay relative to the package, and the Build Gate attests `cd ..` to the repository root while rejecting a `cd` outside the checkout or one carrying `CDPATH`; flow workers of every CLI run with an empty `CDPATH`.
- **Chat issue/PR references only link when they are references.**
  - A bare `#1` / `#2` (a numbered list item or finding) stays plain text; `PR #265`, `issue #12`, `fixes #3` and `owner/repo#123` still become pull-request/issue chips.
- **Antigravity (`agy`) mid-turn steering in Threads.**
  - Enabled native mid-turn steering for `agy acp` threads by sending a steering `session/prompt` into the running turn and absorbing the superseded prompt response without ending the turn or retiring active tool calls — unlocking the **Steer** / **Queue** controls, `⌘↵` mid-turn steer shortcut, and **Send now** on queued messages for Antigravity threads.
- **Threads sidebar — Working threads stay at the top.**
  - Moved the **Working** section to the very top of the Threads list, above **Pinned** (a pinned thread that is working is lifted into **Working**), instead of dropping active threads into a bottom fold above **History**.
- **Threads sidebars — dive into provider-native subagents.**
  - Clicking any subagent row in the left Threads list or under **Subagents** in the right sidebar (including Claude `Agent`/`Task` subagents and Antigravity swarm members, not only delegated child threads) now opens its live **Subagent** detail tab showing the full task prompt, live activity steps, and result/error.
- **Readable Thread Flow JSON replies (live streaming & completed).**
  - Formatted structured Thread Flow JSON envelopes (`{"summary": "# ...\n\n...", ...}`) into clean Markdown both once finished and smoothly while streaming so Codex/Claude flow replies no longer render raw escaped `\n\n` JSON walls or jump during streaming.
- **Mobile New Thread & Flow launcher touch fixes.**
  - *Fix touch-target overlay intercepting every tap on phones:* kept `.nt-back` (`NewThreadStage.svelte`) and `.rp-cfg-btn` (`ReviewPanel.svelte`) positioned as `position: relative; inset: auto` instead of `position: static` on narrow viewports so `app.css`'s coarse-pointer `.btn.small::after` hit-target expansion stays bounded to the button instead of covering the entire New Thread stage and redirecting taps on **Run a flow** or the composer back to Threads.
  - *Fix `+` (New thread) on history-only phone lists:* tracked explicit `startNewThread()` requests via `draftRequestSeq` so tapping `+` on a phone workspace with only closed/history threads always opens the New Thread stage reliably (including on repeated visits after Back).
  - *Fix post-launch flow navigation guard:* matched Flow launches against the workspace-and-folder-qualified `draftKey` so home-folder (`~`) expansions and shared-folder workspace switches stay accurate.

### What's new in 0.7.9

- **Thread Flows — end-to-end reliability across all 10 presets.**
  - *Resilient LLM report parsing & self-healing retries:* accepted case-insensitive severity/status aliases (`high`/`critical`/`medium`/`low`, `Refuted`/`Verified`, `owned_paths`/`files`), handled `null` comparison/finding fields, added automatic single-turn JSON format repair for prose replies, and added self-healing validation retries for task lists, per-task reviews, and skeptic verifications without leaving poisoned checkpoints behind on **Continue**.
  - *Strict read-only planning & accurate Build Gate verification:* enforced explicit read-only instructions on planning/review steps (preventing premature edits during `Task List`), instructed Build Gate to test the current isolated working copy instead of re-reproducing bugs against `HEAD`, hardened Build Gate command attestation (unwrap clean `env`/shell `-c` wrappers, backslash-newlines, benign redirections, and canonicalized checkout-confined `cd ./<subdir> && <cmd>` while rejecting pipes, `;`, `||`, control builtins, and symlink escapes), reset dirty gate checkouts before every retry, truthfully reported read-only non-Git gate skips, and expanded the prior-summary budget to 24 KiB so large baseline tables are not cut off at 4 KiB.
  - *Ownership safety & recovery:* normalized leading `./` and trailing `/` in `owned_files`, enforced workspace-relative ownership for writable flows while allowing read-only external-repo scopes (`~/...`), and preserved finished worker checkouts on user-side integration conflicts while cleaning unowned-path violations cleanly on retry.
- **Mobile Threads & Flows UX overhaul.**
  - *Always-reachable composer & navigation:* fixed the phone `#/threads/new` push race so the New Thread composer never stays hidden behind the thread list, fixed flex top-clipping on short viewports, set 16 px font sizes on mobile text inputs to stop iOS Safari auto-zoom, right-aligned the wrapped Send button on narrow screens, fixed Back navigation on history-only lists, and prevented launching a flow on phones (portrait or landscape) from hijacking the screen with a full-screen Flow Monitor sheet.
  - *Readable Threads list & compact Flow banner:* stamped `flow_preset` metadata onto Flow threads and surfaced preset badges (`Performance Optimization`, `Bug Hunt & Fix`, etc.) plus `Flow step` badges in the sidebar, enabled 2-line wrapping titles and tinted status pills on phones, defaulted the Flow banner to collapsed on phones while keeping the 2-line error summary visible, and captured the target run ID before async Cancel confirmation dialogs.

### What's new in 0.7.8

- **Kubernetes — Argo Rollouts, Deployment pod discovery, Rancher URL prefixes & Monitoring without proxy/port-forward.**
  - *Argo Rollouts & Deployments pod visibility:* resolved pods for both standalone Deployments and Argo Rollout-managed workloads (including `workloadRef` and blue/green active + preview ReplicaSets) using strict controller-UID ownership (`Pod → ReplicaSet → Deployment/Rollout`), selector fallback via `status.selector` with active-only `rollouts-pod-template-hash` stripping, Rollout enrichment cache, and working **Show in Pods** label-selector filtering plus Rollout targets in Pod HTTP.
  - *Monitoring on RBAC-restricted clusters (`transport: "none"`):* clusters where `pods/proxy` and `pods/portforward` are forbidden now monitor workloads cleanly via the Kubernetes API + `metrics-server` without failing or entering port-forward retry loops, preserving saved probes across rollback-safe migration `0259` and surfacing partial per-namespace RBAC notes while keeping expired auth tokens retryable.
  - *Rancher path-prefixed kubeconfigs & drawer layout:* preserved kubeconfig server URL path prefixes (e.g. `/k8s/clusters/c-xxxxx`) across multi-file `KUBECONFIG` merges for `--raw` and proxy calls, fixed the Svelte 5 `effect_update_depth_exceeded` loop in `WorkloadPods` / `pollWhileVisible` when inspecting Deployment pods, prevented accidentally scaling Rollout-managed Deployments, and fixed flex height collapse in the drawer Pods, Logs, and Exec views.
  - *Readable Events & end-to-end crash diagnostics ("why crashed?"):* replaced the cramped 5-column drawer Events table with a full-width stacked timeline sorted Warnings-first with relative timestamps and copy buttons; surfaced `lastState.terminated` (reason, exit code, signal, message, exit-code hint), `waiting` reasons, per-container statuses, and unhealthy conditions directly in Pod Overview with 1-click **Previous logs** deep links from Pod Overview, Events, WorkloadPods, and Monitor Events/Workloads.
- **Global code-block syntax highlighting across all languages & themes.**
  - Highlighted JSON (including long summary lines), YAML, Markdown, HTML/Svelte, Dockerfile, Protobuf, Groovy/Jenkinsfile, Bash, PowerShell, SQL, and 16 on-demand extended grammars across Threads, Markdown, CodeView, FileViewer, and DiffViewers with contrast-verified tokens (≥ 4.5:1 across all themes), lazy grammar engine loading within bundle budgets, and bounded fallback performance.
- **Thread Flows — reliability, recovery, main Threads grouping & simplified starter UI.**
  - *Reliable execution & recovery:* gave non-security `Scan` planners and before/after `FinalSummary` steps isolated ephemeral Git worktrees with shell access (preserving subdirectory `cwd`), fixed false stalls in the watchdog (tool/command-aware activity checks, bounded extensions, 60 s nudge grace), and added full `Failed`-flow recovery (**Continue flow**, explicit **Use reply** from the root thread, **Skip step**, and **Discard** with worktree cleanup).
  - *Main Threads visibility & simpler starter:* kept main Flow threads in the main Threads list (instead of burying them under Helpers), replaced the crowded preset chip wall on New Thread with a single compact **Run a flow ▾** menu and progressive-disclosure **Options ▾** bar, and fixed Flow Monitor initial tab landing on open Questions.
  - *Startup & archive restore stability:* separated fast preset seeding from post-adoption stale-run recovery on daemon boot and fixed archive restores against seeded built-in flow presets without clobbering workspace overrides.

### What's new in 0.7.7

- **Thread Flows — native multi-agent orchestrator inside Threads.**
  - *10 built-in editable presets + custom presets & shortcuts:* Feature Implementation (`/feat`), Performance Optimization (`/perf`, with structured Before/After metric comparison), PR Review Read-Only (`/review`), Test Coverage & Verification (`/tests`), Bug Hunt & Fix (`/bugfix`), Refactor & Migration (`/refactor`), Security Audit & Hardening (`/security`), Multi-Lens Review & Fix Loop (`/fixloop`), Architecture & Docs (`/docs`), and Release Readiness (`/release`). Override any built-in preset per workspace (with one-click **Reset to default**), create custom presets, and bind `/slash` commands or keyboard chords (e.g. `⌥⇧F`) directly from the New Thread stage.
  - *Full end-to-end multi-agent pipeline with live controls:* multi-model planning and plan review, live task board, isolated parallel Git worktrees bounded by `max_parallel_agents` / `max_worktrees`, `new` (default) or `reuse` sessions, per-step skip and AI-delegation toggles (including delegating open questions to the AI conductor vs pausing for human input), required skills + skill evaluation evidence checks, per-task review/fix loops, build gates before review, multi-lens review with skeptic claim verification + fingerprint deduplication + work split, and configurable review-and-fix iterations always ending on a verified review.
  - *Structural token efficiency without downgrading default models:* keeps your flagship/configured models by default while cutting duplicate token burn through a single 8 KiB-capped shared Context Digest per run, disjoint `owned_files` slice briefs, build/test gates before review lenses, cross-round near-line/symbol finding deduplication, fresh **delta-only** re-reviews on round 2+, and live input/output/cached/saved token & budget-cap tracking.
  - *Zero-delay live Threads visualization:* WebSocket-driven (`thread_flow_updated`, with in-flight replay and zero polling/refresh) collapsible Flow Banner plus lazy-loaded Inspector **Flow Monitor** (`O`) with semantic-colored **Tasks**, **Questions**, **Findings & Live Agents**, and **Summary / Before-After / Health** views — adding only ~140 B gzip to `page:threads`.
  - *Built-in operational reliability:* fair async FIFO **shared heavy-command lock** whose wait time dynamically extends each agent's and step's active budget (`effective_budget = budget_secs + lock_wait_secs`), foreground-tool-aware stuck-process watchdog with nudge/escalation, non-blocking Disk/CPU/RAM safety monitor that pauses new dispatches before disk exhaustion or memory pressure, and boot recovery for interrupted runs.
  - *Outward MCP & contracts:* added 8 governed MCP tools (`otto_list_thread_flow_presets`, `otto_list_thread_flows`, `otto_get_thread_flow`, `otto_start_thread_flow`, `otto_control_thread_flow`, `otto_answer_flow_question`, `otto_update_flow_task`, `otto_report_flow_finding`), additive rollback-safe migrations (`0257`, `0258`), and the full [Thread Flows guide](docs/features/thread-flows.md).
- **IDE graduated from Beta.** Removed `(Beta)` from IDE navigation, page headers, walkthroughs, and labels.

### What's new in 0.7.6

- **Major daemon RAM & hot-path reductions (measured `--profile dist` vs `v0.7.5` on a real 991k-row live usage journal).**
  - *Usage journal streaming & SQLite-indexed native baselines:* replaced the full in-memory native ledger & serialized mirror with indexed SQLite lookups and transactional incremental delta commits (backward-compatible with `v0.7.5` journal rollback). On a cloned 991,029-row live journal, daemon RSS at 35 s dropped **550.6 → 133.7 MiB (-75.7%, 59.0 MiB macOS physical footprint)**, RSS after native commits dropped **1,045.1 → 138.3 MiB (-86.8% / -907 MiB)**, peak RSS dropped **1,045.1 → 339.5 MiB (-67.5%)**, tailer ready time fell **1.98 → 0.95 s (2.08×)**, and native delta commits fell **4,234 → 36.9 ms (115×)**.
  - *Cold tool-item expansion & fast update restarts:* primary-key SQLite lookups cut cold thread tool-item expansion **1.86 → 0.22 ms (8.26×)** on 300-item threads (and **14.0 → 0.88 ms / 8.48 MB → 676 KB** on the largest live thread). Added `ottod prewarm-exec` before `bootout` to absorb macOS AMFI first-exec validation outside downtime (eliminating the ~2 s fresh-inode stall during update restarts), deferred `PRAGMA quick_check`, parallelized 7-subsystem shutdown, and eliminated idle ClickHouse wakes on shutdown.
- **Usage limits clarity & live Codex polling.**
  - *Live Codex limits:* added live `codex app-server` `account/rateLimits/read` polling so Codex logins stay fresh while logged in and idle instead of flipping falsely to `Stale`.
  - *Partial vs. full limit breakdown:* grouped windows by model family (e.g. Antigravity's `Gemini Models` vs `Claude and GPT models`) so one exhausted bucket shows a warning partial banner naming what is blocked (with reset countdown) and what still has quota instead of a blanket red `Limit reached` / `100%`. The footer meter shows the tightest runnable window tagged `partial` and opens a full `At limit` / `Available` / `Older readings` breakdown across all logins.
- **UI ergonomics, terminal stability & P0 runtime fixes.**
  - *IDE Project Tree:* GoLand-compact `22 px` rows with left chevrons, inline `~/path`, indent guides, and collapsed-by-default roots/folders for new projects with persisted collapse state across page and project switches.
  - *Clean inspector toggle:* removed the permanent right icon rail globally in favor of a minimal top-right header toggle + tabbed inspector drawer with an aggregated live attention badge when closed.
  - *Agents sidebar:* added a persisted **Hide threads** toggle (which also skips loading the Threads runtime chunk and `/runtime-sessions` until turned back off).
  - *Split / Tiled terminal scrolling:* fixed WebKit diagonal wheel hijack on narrow panes, clipped scrollbars, scroll chaining, xterm 6 viewport desync on park/adopt, and window-blur drag lock.
  - *Critical runtime fixes:* fixed the Vault `rune_outside_svelte` crash on browser load, fixed three Svelte 5 `$state.raw` in-place mutations on `runtimeThreads.byId` (restoring live `resume-at`, pin, History, and seen sync), hardened `resume-at` daemon recovery/close/prompt-lock races, and gated cold-boot `activity/summary` fetches on non-empty workspaces.
- **Remote browser-in-browser, Personal Agents, Workflows & MCP `otto_close_session`.**
  - *Browser & remote live view:* unified Chromium resolution across `chrome`, `chrome-headless-shell`, and auto-detected system Chrome/Chromium/Edge/Brave (including unpinned platforms); enabled `localhost`/LAN dev servers by default with an Admin `allow_local` toggle while keeping metadata and daemon ports blocked; gated installs via `install_allowed` (preventing 403s on paired phones); added remote live page text extraction for Ask, per-viewer `clipboard` copy-out, adaptive frame pacing with hidden-tab pause, explicit-navigation cancellation of background initial navs, and decluttered toolbar overflow.
  - *Personal Agents & Scheduled Tasks:* wired `?include_details=true` single-request workspace hydration (eliminating 2N cold-open requests), bounded memory inspector RAM, enforced routine outward/Slack-as-me confirmation and owner/reset guards, fixed DST cadence preview, and bounded room feeds to 1,000 rows.
  - *Workflows & Goal Loops:* fixed cross-run chat `abort`/`skip`, editor-gated webhook secrets, pinned admission/triggers to workflow revision, serialized parallel approval gates, indexed chat/checkpoint queries, added SQLite-maintained loop active-time counters, preserved timed-out `verify_command` output, and trimmed `page:workflows` by 6 KB gzip.
  - *MCP `otto_close_session`:* added `otto_close_session` supporting both `mode: "archive"` (default) and `mode: "delete"` with full catalog, dispatch, routing, approval, and sibling-denial coverage.

### What's new in 0.7.5

- **Instant startup, instant post-restart operational readiness & RAM/CPU tightening.**
  - *Measured `0.7.4` → `0.7.5` load benchmark gains (optimized `dist` `ottod` + live `gopls` on `claude_ade`):* fresh-DB `boot_ms` **467.59 → 83.06 ms (5.63×)**, warm-DB restart to full `/health` + `/meta` operational readiness **~118 ms** (down from 10+ s post-restart lag), `git_history_p1` **13.42 → 0.30 ms (44.73×)**, `git_history_deep` **13.81 → 0.44 ms (31.39×)**, `git_overview_warm` **6.58 → 0.54 ms (12.19×)**, `git_overview_cold` **109.20 → 66.21 ms (1.65×)**, `lsp.initialize` **110.62 → 18.06 ms (6.13×)**, `vault_search` **2.82 → 0.60 ms (4.70×)**, `ide_tree_warm` **2.75 → 0.65 ms (4.23×)**, `lsp.cold_inlay` **425.46 → 102.57 ms (4.15×)**, `ide_file_bare_cold` **3.14 → 0.96 ms (3.27×)**, `ide_tree_subdirs_cold` **7.26 → 2.34 ms (3.10×)**, `ide_search_content` p95 **199.51 → 76.08 ms (2.62×)**, `vault_graph` **0.34 → 0.21 ms (1.62×)**, and `boot` RSS **81.0 → 77.7 MB**.
  - *Zero-delay boot & reconnect:* zero-write current-schema SQLite restarts, APFS `clonefile(2)` virgin DB template & snapshot swaps, 100-byte SQLite header validation, Desktop `/health` handshake before showing ready state, `otto:daemon-ready` event immediately waking `events.svelte.ts` (`reconnectNow()`, 250 ms initial backoff, prioritized active-screen resync with 350 ms background stagger) and `Terminal.svelte`, 60 ms cold `/meta` inline budgets, staggered post-listen warmups with zero eager ClickHouse wake on boot, tighter parked terminal scrollback (500 lines / 16 MiB) and 15 s hidden WebGL disposal, O(1) `policy_for` auth dispatch, filtered WS fanout, streaming gzip, single-flight bearer/phone auth, and coalesced `/mcp/approvals?status=pending` + lazy `FindInPage` boot budgets.
- **ClickHouse Usage reliability (`usage_rollup_daily`) & live Codex remaining-limit refreshes.**
  - Fixed Usage `500` (`Code: 241 MEMORY_LIMIT_EXCEEDED`) via adaptive 1–2 GiB ClickHouse caps, `primary_key_lazy_load=1`, and a pre-aggregated **`usage_rollup_daily`** table (`SummingMergeTree` with **6-month minimum retention** `max(retention_days, 180)` days, `ttl_only_drop_parts = 1`, persistent `rollup_state.json`, UTC canonical dates, historical data protection, `RwLock` concurrency safety, and zero `FINAL` on dashboards/budgets/reports) while keeping 5-minute idle auto-park.
  - Fixed Codex remaining limits getting stuck on stale percentages after Refresh via `?refresh=1` cache bypass and multi-rollout top-8 `(path, mtime, len)` + ancestor-directory mtime validation.
- **Forma (`wrong-nebula/forma`) fast, low-token 3D engine & dynamic 3D skill routing.**
  - Added out-of-process **Forma** integration (`forma` on PATH or always-up-to-date zero-install `npx -y forma-3d@latest` / `npx -y -p forma-3d@latest forma-3d-mcp`) with Otto's bundled `forma-3d` skill and **Local Forma (Fast · Low-Token)** recommended option in 3D Studio's Generate modal.
  - Wired dynamic engine-aware 3D skill routing (`otto_skills::three_d_skills_prompt_section`) in Product 3D Studio and Story 3D Design: all 28 `blender-*` skills and `forma-3d` stay staged on disk, while Forma and auto 3D turns avoid dumping the full `blender-core` prompt (~2.5k tokens saved per turn) unless Blender is explicitly requested.
- **Restored right-click context menus, strict per-page isolation & Threads UX upgrades.**
  - Restored right-click everywhere: full Terminal context menu (`Copy`, `Paste`, `Select all`, `Clear selection`, `Find`, link actions), global `Copy` menu on selected text, and working context/confirm dialogs on standalone `/s/...` Share routes.
  - Enforced strict per-page isolation: navigating between modules clears `window.getSelection()`, closes `FindInPage` highlights, and clears xterm selection + hidden textarea on `parkEngine()`/`adoptEngine()` so text selections never bleed across pages.
  - Threads & Agents upgrades: always-visible Threads sidebar on empty workspaces with `⌘B` toggle, workspace-scoped New Thread folder derivation honoring active `root_path`, prominent clickable folder switcher pill & bottom-row `Folder ▾` control, eliminated the `projection.ts` 32M-char WeakMap streaming memory leak (0 retained arrays), bounded parked projections (24 MiB cap), viewport-sized `ConversationView` mounting, atomic queue undo, and pre-enqueue coalescing `PersistSender`.
- **Three-iteration performance, memory & correctness sweep across every module.**
  - *IDE, Git, Vault, Connections/DB/Brokers, API Client & Workflows:* ready-only 24 MiB `TrigramIndex` with binary-probe-first & `CancelOnDrop`, multi-line search-replace preview, all-ref `log_fast` Git Graph parity & `statusGen` fencing, atomic no-clobber DB exports (`hard_link`), `Arc` DB metadata cache, single-flight `OnceCell` Vault graph JSON cache, bounded Kafka peek admission & lag cache expiry, 3-phase API secret swap + override, workspace-scoped API WS echo & reconnect history sync, chunked preview `too_large` accuracy + 4 MiB response LRU, SFTP waiter generation guards, atomic Workflow phone Cancel snapshot, and progressive `2s → 30s` workflow-handoff safety backoff.
  - *Desktop, Shell, Product/Design, Cloud/DevOps, MCP, Rooms & Browser:* fixed `ClipboardPanel` reactive depth crash and durable Clear/Disable flush, replaced PTY regex with bounded `RegexBuilder` off the WS loop, added native Tauri `SidePane` leave guards, unified Notifications `loadSettings` + `prefsLoaded`, capped Design Hall asset resolution to a 12 MiB inline preview budget (eliminating 1.46 GiB peak), fixed Product non-ASCII category slicing panic, preserved parked MCP stdio transports on `-32601` ping fallback, guarded Rooms ended-room races, fixed Docker Follow false gaps & `RunContainerModal` quote validation, captured Jenkins controllers across awaits, prevented AWS identical-secret rotation clears, fixed K8s `matchExpressions` comma splitting, scoped Browser reader annotations to `(ws, url)`, and added byte-capped LRU caches across K8s, AWS, Containers, and Jenkins.

### What's new in 0.7.4

- **Superseded-version auto-updater UX & lazy desktop WebViews.** When an update is already staged (e.g. `0.7.2`) and a newer release (`0.7.3`+) ships, Otto keeps checking in the background, performs a quick pre-restart check, and lets you choose **Download `<newer>` instead** (atomically swapping `staging.new` → `staging` so your existing staged bundle stays intact on network failure) or **Install `<staged>` now**. Hidden desktop windows (`otto-bar` & `otto-tray`) now construct lazily on first open instead of at app boot, cutting idle `tauri://localhost` WebView processes from 3 → 1.
- **Deep IDE, LSP (`gopls` inlay hints & semantic tokens) & backend performance overhaul (verified by `scripts/perf/otto-load-bench.mjs` against `v0.7.3`).**
  - *Measured `0.7.3` → `0.7.4` load benchmark gains (real `ottod` + live `gopls` on `claude_ade`):* `ide_tree_subdirs_cold` **29.20 → 4.64 ms (6.29×)**, `ide_tree_warm` **15.58 → 2.73 ms (5.71×)**, `ide_git_base_cold` **11.69 → 2.08 ms (5.62×)**, `concurrent_burst_16` **8.23 → 2.34 ms (3.52×)**, `ide_file_bare_cold` **4.12 → 1.38 ms (2.99×)**, `lsp.initialize` **69.76 → 23.85 ms (2.92×)**, `ide_tree_cold` **44.74 → 15.71 ms (2.85×)**, `ide_search_files_warm` **13.19 → 5.61 ms (2.35×)**, `lsp.cold_inlay` (`timeoutInSeconds:` 120 hints) **257.08 → 124.76 ms (2.06×)**, `lsp.warm_inlay` **0.46 → 0.29 ms (1.59×)**, `vault_graph` **0.39 → 0.25 ms (1.56×)**, `runtime_sessions_list` **0.26 → 0.19 ms (1.37×)**, boot RSS **87.9 → 80.2 MB**, and daemon thread count **53 → 33 (-38%)**.
  - *IDE & LSP cold path:* raised `gopls` idle grace (`450 ms → 60 s`) and GC/memory budget (`GOGC=150`, `GOMEMLIMIT=900MiB`, tighter `directoryFilters`), replaced per-call `/bin/ps` with native macOS `proc_pidinfo`, added zero-copy JSON-RPC `id` rewriting, buffered 64/128 KiB LSP stdio framing, in-process `.gitignore` + `.git/index` parsing, persistent `git cat-file --batch` worker pool (preserving corrupt-object 500 propagation), ASCII-byte fuzzy scoring, decoupled `inlayHint` from `codeLens` + viewport-first two-phase inlay & `semanticTokens/range` + `full/delta` + `$/cancelRequest`, flattened cold-open waterfall (`include=warm_lsp`), cached `build-tools/model`, hoisted JS gutter `package.json` lookup, batched Local History pruning, filtered noisy `fs_watch` build dirs (`target/`, `node_modules/`, `.git/`), and stat-first parallel security hashing.
- **Long-session terminal & chat redraw overhaul.**
  - *Terminal pipeline:* stopped `vendor/vt100` `Grid::rewrap` from right-padding all 4,000 scrollback rows on resize (~25 MB/resize saved), omitted redundant `\x1b[0m` / short `CSI n C` escapes, wrapped PTY snapshots in DEC Mode 2026 synchronized output (`\x1b[?2026h`…`\x1b[?2026l`), added adaptive 4 ms WS output burst coalescing, coalesced `WriteQueue` chunks per microtask, added a 30 s WebGL2 grace timer across brief `Cmd+Tab` switches, eliminated redundant theme atlas wipes on mount and 4,000-line scrollback resets on sidebar toggle, and debounced continuous drag resizes.
  - *Long chat/thread rendering:* passed `streaming={live}` to `TurnItem` `<Markdown>`, added `content-visibility: auto` on settled turns/timeline rows, switched `RuntimeThread` to `display: flow-root`, fixed `RuntimeHistoryBar` `rowCap` mount clobber, replaced `RuntimeMinimap` O(N) DOM scans with ResizeObserver-cached binary search, added ASCII/LTR fast-paths in `textDirection.ts`, and gated heavy `ToolStep` diff/JSON work behind `open`.
- **Core daemon, SQLite, ClickHouse, WebView RAM & transport infrastructure.**
  - *Rust & desktop infra:* SQLite `test_before_acquire(false)`, `statement_cache_capacity(512)`, `WRITE_CONNECTIONS=1`, right-sized reader/writer page caches (`-4096`/`-16384`) + `PRAGMA shrink_memory`, rollback-safe `0248_perf_indexes_v2.sql`, `TCP_NODELAY` on all listeners, capped Tokio worker/blocking pools, periodic macOS `malloc_zone_pressure_relief`, direct-loopback zero-compression, zero-copy `spa.rs` assets, shared revocation `watch` in `/ws/events`, ClickHouse desktop memory/thread caps (`512 MiB` ceiling, 8 MiB caches, 5-min idle auto-stop, `sessions/{id}/usage` generation cache & outbox skip), `otto-netguard` vetted-IP DNS cache, `otto-keychain` mtime cache, `otto-sandbox`/`otto-skills` `OnceLock` indexes, worktree-aware `git ls-files` in `repomap.rs`, `LogLevel=ERROR` SSH ControlMaster, desktop clipboard `Condvar` parking (eliminating ~115k idle AppKit wakeups/day), `supervisor.rs` `.stamp` fast check, and `tray.rs` cached glyph buffers.
  - *UI transport & WebView RAM:* in-flight GET coalescing with ref-counted `AbortSignal`, memoized `baseUrl`/`getToken`, direct `resp.json()`, 65 ms hover-intent + `pointerdown` nav prefetch, lazy `@fontsource/cousine`, `d2.ts` / `noteRenderAsync.ts` idle worker teardown, `MAX_WEBGL_TERMINALS=4` + `termPark` 32 MiB cap, DB 96 MiB grid cache cap, `RuntimeViews` 24 MiB cap, lazy-loaded `VaultMarkdownBar` + `NoteConflictModal` (`page:vault` cut by >200 KB to `84.6 KB` gzip), zero-reflow `dialogFocus`/`keys`/`rowMenu` delegation, scoped `window-unfocused` animation pausing, and GPU-composited progress/shimmer animations.
- **Verified terminal & chat file-path linkification (`POST /api/v1/fs/resolve`).** Fixed false-positive path links on slash-separated prose (`Icon.svelte/VirtualList/.../keys.ts`, `PRAGMA/WAL/statement-cache`, `EventBus/ws_events`, `router/pages`, ratios/dates/acronyms) via batched `POST /api/v1/fs/resolve`, `ENOTDIR` → `exists: false` handling, enclosing `.git` root & `a/`/`b/` git-diff prefix fallback, xterm cell style-boundary `/` splitting, intermediate file-extension rejection, verified-only terminal hover links, and settled-block auto-demotion of broken auto-detected chat links, plus full `:line-end` / `#L12-L34` / `(line,col)` and spaced-path support.
- **Left & Right Sidebars overhaul + deep UI/UX polish across all 7 favorites.**
  - *Sidebars:* macOS vibrancy on rail & right-panel chrome, live corner badges, per-tab width memory, snap-to-collapse, `Quick jump… ⌘K`, deterministic workspace color tiles, `FilesPanel` instant filter + Git status badges + right-click menu, redesigned `InfoPanel` macOS Inspector + Workspace Inspector, and `GitPanel` non-git empty state + branch switcher chip.
  - *7 Favorites (Agents, Threads, Git, Connections/DB/Brokers, Vault, IDE, Workflows):* hundreds of verified daily-driver upgrades — Terminal jump-to-bottom pill, multi-line paste guard, BEL pulse, Find `Aa`/`.*`/Clear; Threads pane zoom, resizable 4-up grid, `Only what needs you` filter, Council sync scroll; Git `pushTarget` remote/branch display, Reopen closed repo tab (`⌘⇧T`), conflict 1-click Ours/Theirs/Both, PR `Commented only` & unresolved-threads jump (preserving always-visible Pull/Push/Stash/Pop & tabbed repo view); Connections/DB/Brokers inline test errors, SFTP sort/go-to-folder, CellViewer epoch/UUID decode, column Pin/Auto-fit, Kafka live Pause/Resume & filtered tailing; Vault interactive reading checkboxes, conflict diff compare, drag-and-drop FileTree, Graph zoom HUD; IDE tab diagnostic dots, Structure Outline filter/sort, Debugger `My code` & inline Watch/Var edit, Security severity bar & bulk suppress; Workflows `List | Timeline` Gantt view, edge-midpoint `+` step insert, minimap, cron presets & variable insertion.
- **MCP `otto_update_pr` (`otto.update_pr`) tool.** Exposed `otto.update_pr` across the outward MCP catalog, router, and profiles so agents can update pull request titles and/or Markdown descriptions directly via MCP (approval-gated).

### What's new in 0.7.3

- **Compact, fully optimized macOS release builds (DMG & runtime speed).** Added a dedicated `[profile.dist]` release profile (`opt-level = "s"`, `codegen-units = 16`, `strip = "symbols"`, hot crates at `-O2`/`-O3`, thin LTO on `otto-desktop`) with macOS dead-stripping (`-Wl,-no_exported_symbols -Wl,-dead_strip`), switched `packaging/dmg.sh` to native macOS LZMA (`ULMO`) and `.app.tar.gz` to `GZIP=-9`, and excluded `.vite/*` build manifests from embedded UI assets — eliminating the 356 MB unstripped `__LINKEDIT` / `-O0` bloat from `v0.7.1-rc.6`–`v0.7.2`, cutting the DMG far below `v0.7.0`'s ~135 MB, and delivering native optimized Rust execution across the entire daemon.
- **IDE cold-start, file-tree, search, LSP & security architectural overhaul (non-cache-first).**
  - *Cold open & Security:* replaced 3 s `docker info` spawns in `zap.rs` with a <1 ms Unix-socket `/_ping` probe; added `?include_engines=false` and `?include_latest_detail=true` on `GET /ide/projects/{id}/security` (collapsing the 3-hop Security tab waterfall into 1 request and parallelizing engine checks + multi-root validation); decoupled saved active tab restore in `ideStore.svelte.ts` from both file-tree and `/ide/environments` (`?mode=fast`), preloading CodeMirror language grammars & IDE extensions in parallel with `GET /ide/fs/file?include=gutter,symbols` (0 ms initial delay).
  - *Cold file tree, search & navigation:* collapsed up to 201 per-folder `git check-ignore` spawns into 1 batched pipe per git repo root; parallelized workspace search and security route discovery with `ignore::WalkBuilder::build_parallel()` + SIMD/byte prefilters; hoisted `Regex::new` out of per-file navigation loops and skipped throwaway SHA-256 hashing via a parallel raw file reader; made `TargetManager` `readonly_roots` lazy with singleflight coalescing; scoped `git-base` rename checks to index-only diffs; and removed nested Tokio runtime creation in `@` completion.
  - *Cold LSP & toolchains:* targeted single-language `resolve_lang_with_ide` (no 21-server probe or `rust-analyzer --version` on non-Rust opens), deterministic managed toolchain bin layout (eliminating depth-5 recursive walks), direct `/ws/lsp` dial without 160 ms cold-attach sleep, suppressed `t=10 ms` fallback diagnostics while LSP connects, parallelized `.m2` JAR scanning and 14 ecosystem toolchain probes, replaced `JSON.stringify` tree diffing with O(N) field checks, and decoupled `IdeProjectTree` `visibleNodes` from tab switches.
- **Faster daemon cold boot & MCP startup.** Moved `augment_path()` past `ottod mcp-tools`/`mcp-server` early returns and replaced blocking `npm prefix -g` / `go env GOPATH` subprocesses with pure env/config resolution; deferred and filename-prefiltered `otelcol-contrib` orphan scans; spawned orphaned review `rerun_summarizer` and post-listen maintenance off the pre-listen path; and switched agent-runtime boot recovery to SQL-filtered `open_entities_for_recovery` + `upsert_raw_entities`.
- **SQLite, Context, Vault, Memory, Design Hall & Product speedups.** Enabled real SQLite PRAGMAs (`cache_size`, `mmap_size`, `temp_store`), zero-alloc `is_read_only_sql`, and rollback-safe `0247_perf_indexes.sql` (20+ missing indexes + denormalized `last_turn_status`/`last_error_class`); replaced global skill-provisioning mutex & full copies with per-bundle locks, `.otto-stamp` skipping, and APFS CoW `fs::copy`; parallelized `repomap.rs` with reusable `TreeCursor`/parsers; parallelized Vault note prep + batch file stats + zero-clone `ResolveIndex` overlay + O(N+D) `okf_indexes` + early-exit `BufReader` backlinks; batched Memory saves/links & concurrent `recall_brief`; shrank Design Hall `__render_graph__` lock scope + `LEFT JOIN` `ART_SELECT` + parallel bounded brand impact; and added single-query `story_counts` & set-based testcase bulk updates in Product.
- **Git, Worktrees, Diffs, PRs & Code Review.** Replaced per-file `git diff --no-index` spawns with in-process Rust untracked diff generation + capped SIMD `untracked_summary`; added shared in-process `git2` read-only plumbing (`plumbing.rs`) for worktree counts, stash listing, refs/base resolution, `cat-file`, `immutable_diff_key`, `MERGE_HEAD`/`BISECT_START`, and cached `core.hooksPath`; eliminated deep `FileDiff` cloning & double SHA-256 in `parse.rs`; spliced raw cached status bytes in `/overview`; scoped single-file discard/unstage; parallelized GitHub `get_pr` & added lightweight `get_pr_readiness`; and parallelized review delta/verdicts/repo discovery.
- **Sessions, PTY, Transcripts, Runtime Protocol & Rooms.** Switched PTY `RingBuffer` to O(1) zero-copy `VecDeque<Bytes>` with vectored `IoSlice` + reusable `BytesMut` holder I/O and pre-sized `vt100` scrollback formatting; replaced Codex double-pass DOM prescan with single-pass `memmem` + borrowed wire structs + `RwLock<LineIndex>` + hoisted `subagent_placements`; eliminated O(N²) streaming text cloning via `DriverEvent::TextDelta` + zero-clone `RawValue` envelopes, batched `persister`, secondary `Projection` indexes, and single-pass `HolderCheckpoint`; cut `/ws/term` attaches from 12 → ~3 SQLite queries; parallelized council/child/holder spawns; moved `PromptGuard` to `DashMap`; and brought `Bytes` + `coalesce_burst` to Session Rooms.
- **UI boot, rendering & bundle reductions.** Replaced static `Terminal.svelte` in `SessionView` with `LazyTerminal.svelte` (cutting `page:agents` **204 → 61 KB gz**), split `scene3d` & lazy-loaded Brokers/AWS Logs (`page:design` **129 → 87 KB**, `page:brokers` **65 → 17 KB**), removed global `:root:has(...)` full-document WebKit restyles, cached compiled `Marked` instances + single-pass `sanitizeHtml` + O(1) `hljs` alias map, dropped `JSON.stringify(turns)` on transcript WS deltas, switched `runtimeThreads`/`activity`/`resource-access` to `$state.raw`, eliminated eager per-namespace K8s RBAC loops, virtualized `ContainerLogsTab`, fixed `PageHeader` double-reflow & `Tabs` `onscroll` thrash, gated hidden API Docs/JSON formatting, removed per-row `MutationObserver`s in DB `VerticalView`, and offloaded Vault split-mode large-note previews to the Web Worker.
- **Database Explorer, AWS, K8s, Kafka, Jenkins, Containers, Usage & Schedulers.** Added short-TTL zeroized secret caches in DB Explorer & Jenkins; collapsed Postgres `native_grants` to 2 queries, merged MySQL double `information_schema` scans, and parallelized Mongo search; extended `otto-aws::native` SigV4 HTTP client to EKS, S3 (in-memory ranged preview), SQS, RDS & STS with parallel fan-out; routed K8s monitor & console nodes/detail through loopback `KubeProxy`; hoisted Kafka `batch_watermarks` per sweep with a 32-slot pool; added 2-wave parallel `controllers::test` & cached `StageSource` in Jenkins; added HTTP/1.1 keep-alive Unix socket pooling in Containers; checked `summary_cache` before `ch_read()` + zero-DOM `query_typed<T>` in Usage; and switched idle background schedulers to event-driven / `next_due_at` sleeps.

### What's new in 0.7.2

- **Accurate multi-repo static API route & OpenAPI discovery.** Rebuilt static route discovery (`routes_discovery.rs`) to exclude test files and test directories (`*_test.go`, `*.test.*`, `*.spec.*`, `*Test.java`, `#[cfg(test)]`, `tests/**`, `testdata/**`, `fixtures/**`), resolve file- and package-level `const`/`var` bindings, `const (...)` blocks, string concatenations (`base + "/suffix"`), and local route-registration helper functions calling `app.Add(method, path, ...)` (such as `fiber.MethodGet`/`http.MethodPost`), collapse `app.All(path, middleware)` into middleware metadata when concrete HTTP methods exist on the same path, and accurately detect auth middleware (`ExtractPlayerID`, `AddTokenFilterToRoute`, `AddCBOJwtFilterToRoute`, distinguishing `ExtractPlayerIDOptional`).
- **OWASP ZAP Baseline / Safe API & route-aware DAST.** Added non-destructive **OWASP ZAP** Baseline & Safe OpenAPI passive scanning (`zap-api-scan.py -S` using statically discovered OpenAPI 3.0.3 routes or `zap-baseline.py` via Docker `ghcr.io/zaproxy/zaproxy:stable` with automatic 24h image refreshes, plus local `zap.sh` passive Automation Framework fallback). Upgraded Otto's built-in passive HTTP & API auditor and Nuclei DAST to audit concrete discovered `GET`/`HEAD` routes (checking OWASP security headers on both HTML and JSON/API responses, CORS wildcard+credentials `CWE-942`, server/framework version banners `CWE-200`, and unauthenticated `200 OK` responses on auth-annotated routes `CWE-306`), and surfaced all 3 DAST engines directly in **IDE ▸ Security ▸ Settings ▸ HTTP Audit & DAST**.
- **Instant IDE tab switching & jump-free Threads list.** Added bounded 64-file LRU caches keyed per LSP client and synchronous Frame-0 `StateField.create()` hydration in `cm-ide-lsp-inlay.ts` and `cm-ide-lsp-semantic-tokens.ts` (and removed the hardcoded 140 ms mount sleep) so inlay pills (`interface{}`, `error`, type hints) and semantic token colors appear immediately without horizontal layout jump when switching tabs. Stabilized Threads sidebar project group ordering and added `overflow-anchor: none` + `scrollbar-gutter: stable` so adding or deleting a thread no longer causes list jumps.
- **OpenTelemetry performance fix for Bitbucket PR loads.** Enabled repo-scoped TTL caching on `Bitbucket::fetch_ci_status` inside `get_pr` (matching GitHub's behavior and honoring `?fresh=true` / mutation invalidation while keeping `get_pr_checks` live), eliminating hundreds of redundant remote HTTPS round-trips per session.
- **Minimal, fast CI on PRs & `main` (max 2 workers).** Capped nextest CI profile concurrency to 2 workers, switched `macos.yml` to `macos-15` running the minimal 5-crate Darwin scope on both PRs and `main` (eliminating 3,452-test / 30-minute macOS runs and `librdkafka` rebuilds on `main`), and narrowed `db-drivers.yml` on `main` to trigger only on DB/Kafka driver changes.
- **Security dependency updates & static-analysis hardening.** Upgraded `ws` to `8.23.0`, `cross-spawn` to `7.1.2`, and `cookie` to `0.18.3` across UI, video tooling, E2E tooling, and example plugin lockfiles (resolving all open Dependabot alerts), canonicalized C/C++ include-path arguments in `diagnostics_polyglot.rs`, and added a 4 KiB request-body size cap on `POST /ide/projects/{id}/security/dast/run`.
- **Embedded Blender 5.x workflow skills for Product 3D.** Embedded the full 28-skill `EL4CTEO/blender-skills` suite (`blender-core`, modeling, UVs, PBR materials, texturing, baking, Geometry Nodes, rigging, animation, lighting, rendering, export pipelines, asset QA, and helper scripts; MIT) into `otto-skills` under the `design` category (visible in **Skills Lab → Bundled**) and automatically staged (`skills/blender-*/` + `.claude/skills/blender-*/`) with `blender-core` routing inside Product's 3D Studio (`otto-design-assist`) and Story 3D Design (`mockup_assist`) turns.
- **Deep end-to-end performance & OpenTelemetry sweep (IDE, Security, Threads, Agents, Git, Connections/DB, Vault, Usage, Workflows, Daemon RAM/CPU).**
  - *OpenTelemetry pipeline:* populated `otto.operation` on error logs and static `otto.route` on UI navigation/render spans, classified 4xx/aborts properly (cutting ~95% spurious `operation.error` noise), eliminated ~46% noisy 0 ms spans (`ingest/claude`, sub-5 ms decode/queue, no-op sideband/ring polls), skipped redundant `otelcol-contrib` ClickHouse DDLs & 10 s flush dwell, scoped `self_times()` to slow candidate spans, capped raw `otel_metrics_gauge` TTL, and added `document.hasFocus()` gating on `ui.frame_delay` plus separate fast/slow Web Lock tiers in `api/client.ts`.
  - *Threads, Agents, FS Stat & Daemon RAM:* persisted 404/403 tombstones in `runtimeThreads`/`runtimeView` and lazy-opened settled `RuntimeChildCard`s (stopping the 16k 404 & 4.9k `ui.thread.open` storms), debounced terminal hover + added `?allow_missing=1` on `/fs/stat`, single-sorted `ThreadSidebar` + incremental `RuntimeThread` rendering, replaced `resolve_git_common_dir` subprocess with a pure-Rust walk, trimmed `EventRing` (8 → 1.5 MiB), PTY broadcast buffers, `vt100` scrollback shrink, and daemon cache ceilings (`api_response_cache`, `transcript_cache`, `diff_cache`, `dbviewer`).
  - *IDE & Security:* stopped read-only `record_snapshot()` from poisoning `TargetManager::local_resolve_cache`, cached desktop `sdk_paths` & `extra_local_bin_dirs`, added TTL + parallel multi-root route discovery caching (`security.routes`), stopped `scanDetailChanged` from re-fetching on ticking `elapsed_ms`, dropped FSEvents watchers outside the mutex, hoisted Go `go.mod`/`GOROOT` lookups outside per-import loops, kept IDE mounted across Security tab switches, and short-circuited clean `git-base` reads.
  - *Connections, SSH & Database Explorer:* fixed the 20 s double-timeout bug in `otto-ssh` and added ControlMaster SOCKS5 multiplexing (`-O forward -D`), stopped MySQL `conn.close_on_drop()` from destroying pooled connections on timed & `/db/mcp-query` queries, removed the unused full-schema `referential_constraints` join in MySQL `foreign_keys_of`, cached `objectDetail` client+server, fixed the `test_config` pool leak, and scoped `keepAlivePoller` to active tabs.
  - *Git, Usage, Vault & Workflows:* added `?light=true` + 5 s gen-gated cache for `/worktrees`, deepened `watch.rs` `.gitignore` loading + stopped zombie `statusById` refreshes & clean-repo diff polling, eliminated eager `push-target` HTTP 409s, moved `/usage/limits` RC-file/PATH probes off Tokio workers + mtime-validated Codex scans, removed duplicate `ch_read()` + `FINAL` `COUNT(*)` in `/usage/summary`, enabled `graph_local_indexed` for tags/ghosts + SQLite covering indexes + pre-serialized `Bytes` cache in Vault, and patched `WorkflowRunsStore` in place from `overview.now` + skipped redundant Slack Keychain lookups in `origin_names`.

### What's new in 0.7.1

- **Worktree deletion directly from the Git panel & sidebar.** Added a
  collapsible **Worktrees** section with one-click safe removal to the right-side
  **Git panel**, inline remove buttons on linked worktree rows in the Git
  sidebar, and **Remove worktree…** directly in the branch context menu for
  branches checked out in another worktree. Removing the currently open worktree
  now resolves the main checkout first so listing never fails with `ENOENT`, and
  automatically closes the removed worktree's tab and refreshes branch locks.
- **Disambiguated remote branch deletion (`refs/heads/<name>`).** Remote branch
  deletions (single and bulk) now pass `refs/heads/<name>` instead of an
  unqualified branch name so deleting a remote branch that shares its name with
  a tag (e.g. `release/HF-1`) succeeds without `dst refspec matches more than
  one` and leaves the tag untouched.
- **Live Threads sidebar updates on delete, close, and stop.** Added
  `session.closed` and `session.deleted` runtime events, fixed `loadAll()` to
  prune deleted threads, cleared stale `Working` states on `turn.terminal` and
  after stopping a thread/subagent family so the Threads sidebar reflects
  stopped, closed, and deleted threads immediately without manual refresh.
- **Hermetic IDE security active-schedule tests.** Disabled optional external
  scanner auto-downloads inside the stubbed `otto-ide` test fixture so
  `security_active::tests` never download `gitleaks` from GitHub during test
  runs.

#### 0.7.1-rc.11

- **Automatic security scanner downloads (`gosec`, `gitleaks`, `govulncheck`).**
  Otto now automatically downloads SHA-256-verified macOS releases of `gosec`
  (Go AST security linter) and `gitleaks` (deep secret & git-history scanner)
  and auto-installs `govulncheck` (Go call-graph reachability analyzer) into
  Otto's managed toolchains directory whenever a project is scanned — no manual
  `brew` or `go install` commands required. Installed versions are shown in the
  IDE Security header alongside Trivy, Opengrep, and Nuclei.
- **Multi-repo static API route & OpenAPI discovery.** Added an **API Routes**
  panel (`GET /ide/projects/{id}/security/routes`) that statically discovers
  HTTP endpoints across one or multiple project repositories (Go Fiber/Gin/Chi/
  Echo/`net/http`, Express/Fastify/Hono, Rust Axum/Actix, Java Spring/JAX-RS,
  and existing OpenAPI/Swagger specs), surfaces auth hints and clickable
  `file:line` jump links, and synthesizes a downloadable **OpenAPI 3.0.3 JSON**
  specification even when repositories have no `openapi.yaml`.
- **Security check category pills & Markdown/JSON report exports.** Added
  one-click category filter pills (**Source analysis**, **Dependencies**,
  **Secrets**, **Misconfiguration**, **DAST**, **Edge / WAF**) with live counts
  above the findings list so static source-analysis findings are never buried
  under dependency CVEs, fixed skipped-engine labels, and added consolidated
  **Markdown** and **JSON** scan report exports (`GET .../scans/{scan_id}/report`,
  alongside SARIF) with CWE summaries and discovered routes.
- **Fixed `Save limits` button in Settings ▸ Threads.** Resolved a Svelte 5
  numeric-input coercion bug that prevented the **Save limits** button under
  **Settings ▸ Threads ▸ Sub-threads & workflows** from enabling when editing
  concurrency limits.

#### 0.7.1-rc.10

- **Faster arm64 release pipeline.** Switched macOS release runners to
  `macos-15` to eliminate `macos-26` runner queue waits and tuned release
  dependency optimization levels for faster cold daemon builds.

#### 0.7.1-rc.9

- **Dynamic Threads & Workflows concurrency controls.** Added live settings under
  **Settings ▸ Threads ▸ Sub-threads & workflows** for max open sub-threads per
  group (`1–100`, default `20`, shared by interactive threads and workflow
  steps), max parallel workflow steps (`1–100`, default `4`), and max
  agent-to-agent messages (`0–10000`, default `200`, `0` = unlimited) that take
  effect without restarting the daemon.
- **Threads scroll preservation & Agents cross-workspace isolation.** Switching
  away from Threads to another sidebar page and returning now restores your
  exact scroll position or bottom-tail state instead of jumping to the top.
  Clicking a chat thread from another workspace in the Agents inbox now switches
  to that workspace first instead of leaking its pane into the active
  workspace's tabs or tiled grid.
- **Faster CI & parallel arm64 release builds.** Streamlined PR/`main` CI to
  critical compile/startup/boot checks (moving full regression suites to
  `ci-full.yml` and `e2e-nightly.yml`) and parallelized `ottod` and Tauri
  desktop shell builds in `release.yml`.

#### 0.7.1-rc.8

- **IDE cursor stability, File Tree sync control & Markdown code highlighting.**
  Eliminated sporadic editor cursor jumps to the start of a line or file by
  clearing consumed jump requests, cancelling stale reveal frames on user
  interaction, preventing import auto-folding on reconfigure, using minimal
  diffs on buffer reloads, and guarding async LSP completion edits. Added a
  GoLand-style crosshair **Select Opened File** button and a persisted
  **Always select opened file** toggle (off by default) so clicking file tabs
  no longer jumps the tree unless opted in. Fenced code blocks in Markdown
  editors (`go`, `rust`, `ts`, `yaml`, `bash`, `sql`, and 43 total languages)
  now render with full GFM and lazy syntax highlighting.
- **IDE Security overhaul: scrolling, whole-project scope, smart relevance, grouping & snippets.**
  Fixed the unscrollable findings list (`170+` findings now scroll smoothly),
  merged attached project folders into whole-project scans, added explicit scan
  scope selection and per-repo breakdowns, live scan progress with streaming
  findings, and Settings controls for **Include test files**, per-repo
  exclusions, and repository checkboxes. Added smart runtime-version mitigation
  (Go `go.mod`/toolchain/SDK, Node, Python, Rust, Java), multi-repo grouping
  (**Issue**, **Repository**, **CVE**, **CWE**, **Package**, **Flat**),
  multi-facet search & filtering, and expandable on-demand code snippets (with
  secret line masking and manifest line detection). Expanded Opengrep security
  packs (`p/default`, `p/owasp-top-ten`, `p/golang`), added auto-discovered
  `govulncheck` reachability (`unreachable`), `gosec`, and `gitleaks`, added a
  provider-generic read-only **Edge / WAF & Cloud Posture** audit (starting with
  Cloudflare, Keychain-only token storage, TLS/HSTS/DNS/WAF checks + 24h
  firewall anomaly analysis), and bundled the defensive **`security-audit`**
  skill with a 1-click **AI Audit** button.
- **App-wide navigation state preservation & Connections fuzzy search.**
  Switching away from IDE Security (or Settings, Help, API, Product,
  Database/Brokers, Containers, Jenkins, and Connections) and returning via the
  sidebar now restores your exact sub-view, tab, and filters (`#/ide/security`,
  `router.openModule`). Connections search now performs ranked fuzzy matching
  across separators, abbreviations, and fields (e.g. `ams prod` matches
  `ams - prod`).

#### 0.7.1-rc.7

- **Consistent URL & Params in API Client, plus Postman-class tab & folder actions.**
  Enabled query parameters now always show as `?key=value` in the URL bar (and
  typing or pasting query parameters in the URL bar syncs immediately into
  Params while preserving disabled rows). Request tabs gain **Close**, **Close
  others**, **Close to the right**, **Close all**, **Duplicate**, **Copy as
  cURL**, middle-click close, and tab shortcuts; saved requests can be renamed,
  duplicated, dragged, or moved between folders; WebSocket/SSE streams stay
  alive across tab switches; `{{var}}` chips are clickable; Horizontal/Vertical
  split is toggleable; response search works across all text formats with a
  1 MB pretty-print ceiling; and concurrent SSH SOCKS tunnels share a
  single-flight lease.
- **Connections & Database status accuracy and OTel performance fixes.**
  Green **Connected** (and connected-first sorting) now applies strictly to
  connections that are open right now, while closed recently-checked items show
  **Reachable** and `lastOpened` stamps persist across workbench opens. Opening
  a 2nd+ database behind the same SSH bastion now multiplexes over a private
  `ControlMaster`; automatic redundant `POST /db/test` probes on every open are
  gone (server version piggybacks on `GET /db/schema` with 0 extra RTTs); SQL
  autocomplete is bounded to 3 s so slow servers never stall typing; ClickHouse
  metadata skips the extra `map_arrays` RTT; Schema search hits preview rows
  consistently, offer inline **Search all schemas**, and per-node **Refresh**
  no longer collapses sibling schemas; and edited saved queries show a dirty
  dot with instant in-place `⌘S`.
- **Agents, Threads & Git consistency and responsiveness.**
  Closing (`×`) and Select-mode bulk actions now work on other-workspace
  sessions in Agents; global tab/split chords no longer leak out of Agents into
  Git or Threads; `TabBar` updates overflow on resize and Tiled zoom keeps
  panes mounted. Threads caches the last 10 projections + scroll positions for
  instant switching, coalesces mount fetches, adds bulk archive/close,
  keyboard chords, and persistent Inspector tabs. Git fixes `⌘F` commit search
  and jumping to commits older than 200, adds a branch/tag filter in
  `RefSidebar`, bulk repo tab close + tab shortcuts, preserves graph
  scroll/selection across switches, and eliminates `GitToolbar`'s synchronous
  `flushSync` reflow loop.
- **IDE (Beta), Vault & Workflows usability upgrades.**
  IDE adds cached fuzzy Quick Open (`⌘P`) with per-kind `All` quotas,
  persistent Find in Path (`⌘⇧F`) + **Open in Dock**, split-editor focus
  tracking + `jumpToLine`, tab cycling (`⌃Tab`), drag-to-reorder, and **Close
  to the right**. Vault adds Back/Forward history (`⌘[` / `⌘]`), tab menus &
  shortcuts, debounced recent-first `⌘O`, live debounced search with
  scroll-to-match, **Split Edit + Preview**, and clickable breadcrumbs / Reveal
  in Tree. Workflows adds an **Edge Inspector** to configure `yes`/`no`
  branches, Undo/Redo (`⌘Z` / `⌘⇧Z`), unified Save with Instructions, clickable
  validation errors, instant step switching with per-run caching, live
  `RunsInbox` filtering/pagination fixes, and an inline Run button on workflow
  rows.

#### 0.7.1-rc.6

- **Connections tabs close like the IDE.** Right-clicking any open database,
  Kafka, or SSH tab — or opening its **⋯** menu — now offers **Close**,
  **Close others**, **Close to the right**, and **Close all**; inner query
  tabs also add **Close** and **Close to the right**.
- **Connected sessions stay visible and come first.** The Connections page now
  shows an **Open sessions** strip at the top so you can see every active
  database, Kafka, or SSH session and jump straight to it (or close one,
  others, or all). Inside the list, connected items and groups with connected
  items sort to the top.
- **Faster connection opens over SSH bastions.** Clicking a connection opens
  it immediately instead of waiting behind restored background tabs; enforced
  connections now reuse their database pool across schema discovery, health
  checks, browsing, and queries; SSH tunnels wake immediately when forwarding
  binds with `IdentitiesOnly=yes` and `GSSAPIAuthentication=no`; and MySQL /
  PostgreSQL metadata queries use 1-RTT text queries and run folder lookups in
  parallel.
- **Agents sessions stay in place when you switch.** Switching between
  sessions or workspaces no longer hoists the active workspace to the top,
  reshuffles rows on status/unread changes, or flashes an empty loading state.

#### 0.7.1-rc.5

- **Plugin pages open again in the app.** A plugin's page (Team Performance)
  opened blank in the desktop app: its page refused to be shown inside Otto's
  window. Plugin pages now allow the app to frame them, and only
  the app.
- **The changelog has its own file.** Release notes moved from the README to
  [CHANGELOG.md](./CHANGELOG.md); the README describes the app and links here.

#### 0.7.1-rc.4

- **Git tabs stay put.** After you switch repositories or close one, the
  Git header's tabs settle at once instead of flickering between two layouts
  until you click a tab; the order never changes on its own.
- **The commit message is drafted only when you ask.** Nothing drafts on its
  own any more: press **Draft with agent** under the message field and an
  agent writes a draft from the included changes for you to edit. A draft you
  asked for keeps going while you look at another tab and lands when you come
  back; **Cancel**, closing the repository's tab or committing ends it.
- **Workflow runs say who started them.** A run started from Slack shows the
  person and the channel by name, such as "Dana Levi in #payments (Slack)",
  with **Open in Slack** — on the run's header and on every row of the Runs
  list. Names need the bot's read permissions; Settings → Channels says which,
  and without them the ids show as before. Telegram runs show the sender, and
  manual runs say who pressed Start.
- **Self-improvement respects its switch.** Learning from answered story
  questions and from approved test cases now runs only when the workspace's
  self-improvement switch is on, like every other self-improvement pass.

#### 0.7.1-rc.3

- **The IDE never opens a terminal by itself.** Not when you switch
  projects, open the Terminal tab, reload or come back to the IDE. Terminal
  shows "No open terminal" until you press **New terminal** or choose **Open
  in terminal** in the Project tree or an editor tab; that shell runs in the
  project showing, and it is there again when you come back to that project.
- **IDE terminals stay out of Agents.** IDE shells, those made by earlier
  builds included, are left out of Agents (its list, badge and counts) unless
  you right-click the terminal tab and choose **Show in Agents**. Terminals on
  SSH targets show as before for now.
- **Show all in long menus.** A long menu such as the workspace switcher ends
  its short list in **Show all N**, which opens the whole list in place;
  typing still narrows it.
- **A tab for every open repository.** The Git header keeps a tab for each
  open repository, the active one always among them, and puts only the ones
  that don't fit under **+N**, which lists them. A crowded header no longer
  swaps all its tabs for one switcher.

#### 0.7.1-rc.2

- **The sidebars have a new look.** The workspace switcher sits at the top of
  the Navigator, in place of the Workspaces section at the bottom. Under it,
  the **Now** block lists what needs you (MCP approvals, sessions and threads
  that ask) and counts what is running; each row jumps there, and the block
  stays away when nothing needs you and nothing runs. Icons are tinted by
  group, one selection pill marks where you are, search fields are quiet
  until you use them, rows lead with a status glyph, Detail panes use
  underline tabs, and pickers replace native selects in pane headers. The
  collapsed strip speaks the same language. Every module that uses the shared
  side blocks takes the new look; the behaviour, widths and shortcuts are as
  before.
- **Switching IDE projects no longer opens a shell.** The Terminal tab starts
  one shell for the project showing when you open it. Switching projects while
  it is open shows that project's shell if it has one, or "No open terminal"
  with **New terminal** — so no new session appears in Agents for every
  project you click. Shells that were already made stay where they are.
- **Restart to update.** The desktop app now checks for a new release every
  30 minutes (it was every 6 hours). With *Install updates automatically* on
  (Settings ▸ Updates, off by default) the update downloads in the
  background; once it is ready an **Update** button sits by your account in
  the sidebar footer and **Otto ▸ Restart to Update to** *version* appears in
  the menu. Both ask once when sessions are running, then restart into the new
  version. Check for Updates… shows a background download's progress instead
  of starting a second one.
- **A calmer More.** A module you open from the sidebar's **More** stays
  there, selected — nothing jumps into its group under the pointer. A deep
  link or ⌘K "Go to" opens More to show it.
- **Workspaces read as folders in Sessions.** In Agents' session list each
  workspace is a folder: a twisty that turns, its name in bold with a quiet
  count, and its sessions one level in under a guide line. → and ← open and
  fold it.
- **Jenkins is now CI.** The page is called **CI**, with Jenkins as its first
  provider: connections are listed by name with their provider, and the
  access feature is *CI* (a role saved with *Jenkins* access keeps it). Old
  `#/jenkins` links and saved pane widths carry over.

#### 0.7.1-rc.1

- **Refactorings and quick fixes from the language server.** ⌥⏎ lists the
  server's own actions under *Fixes*, *Refactor* and *Source*, and right-click
  ▸ **Refactor ▸** lists the refactorings it offers for the selection.
  Highlighting one loads its preview (a − / + diff). An edit to the open file
  is one ⌘Z step; an edit that touches several files, a closed file or a new
  file first shows every file it changes, and each file gets a Local History
  entry "Before <action>". ⌥⌘V / ⌥⌘C / ⌥⌘M / ⌥⌘N run the server's Extract
  variable / constant / method and Inline. Checked on gopls, rust-analyzer,
  jdtls and tsserver. Otto's own text-based Extract, Inline and Generate are
  gone for every language: where no server offers a refactoring, nothing is
  guessed. Actions that run a server command (tsserver's refactorings, for
  example) are for the Otto owner on a local project.
- **Inlay hints, usage lenses and hierarchies.** Inlay hints (parameter names,
  inferred and chained-call types) come from the language server, and its
  lenses ("2 references", "1 implementation"; rust-analyzer, tsserver, jdtls)
  replace the in-file counts; clicking one lists the places in Usages. **Call
  Hierarchy** (⌃⌥H with the JetBrains keymap, ⌥⇧H with Standard) and **Type
  Hierarchy** open in the Usages dock as a tree (Callers | Callees, Subtypes |
  Supertypes) that loads each level when you open it. Go and Python keep the
  in-file count: gopls and pyright have no usage lenses.
- **ESLint.** In a project whose `package.json` lists `eslint` (installed),
  ESLint's problems show in the gutter and Problems as you type, apart from
  TypeScript's, and ⌥⏎ offers its fixes with a preview. *Settings ▸ Editor ▸
  Fix ESLint problems on save* is off by default. Otto runs the project's own
  ESLint and downloads nothing, so it starts only after you trust the project.
- **Attach to process, Memory and Disassembly.** **Attach to process…** (the
  run target menu or ⌘K) attaches the debugger to a Go or native process by
  PID, to a debug port (Go `dlv --headless`, Python `debugpy`, JVM JDWP, Node
  `--inspect`), or opens a core file; **Stop** detaches and leaves the program
  running. It is for the Otto owner on a local project. While paused, the
  debugger's ⋯ opens a **Memory** view (a hex dump at an address, an
  expression or a variable) and a **Disassembly** view around the current
  instruction, on the adapters that support them (lldb-dap and CodeLLDB).
  Python attach by PID and .NET attach are not offered.
- **Java HotSwap.** While you debug a Java program Otto started (Maven, Gradle
  or javac), the debugger's ⋯ ▸ **Apply code changes** saves your edits,
  rebuilds, reloads the changed classes and sets their breakpoints again. Only
  method bodies can change: adding a method or a field, or changing a
  signature, is refused with the reason, and the program keeps its old code. A
  frame already running keeps the old code until it returns. While it rebuilds
  only **Stop** works, and Stop ends the build too. Not for attach sessions,
  Kotest runs or SSH targets.
- **Source maps for TypeScript breakpoints.** A breakpoint in a TypeScript
  Vitest test or Node script stops on that TypeScript line with its TypeScript
  locals, also below types the compiler removes. A breakpoint shows as bound
  only once Node bound it ("Not bound yet" until its script loads).
- **Rerun Failed, test history and coverage.** After a run with failed tests,
  **Rerun Failed** runs only those (Go, Cargo, pytest, Vitest, Jest, Maven).
  The clock button in the Run bar lists the last 10 runs of a configuration
  (until the daemon restarts). **Run with Coverage** draws covered / partly
  covered / not covered bars in the editor gutter and opens a **Coverage**
  tree with a percentage per folder and file, read from the tool's report (Go
  coverprofile, lcov, JaCoCo, Cobertura; checked with Go, pytest, Vitest,
  Maven and cargo-llvm-cov). An edit hides the file's bars until the next
  coverage run. Maven writes no report when a test fails, and Gradle needs its
  JaCoCo XML report turned on. Without a report file (and on SSH targets) you
  get the percentage the tool prints, as before.
- **Python console.** ⌘K ▸ *Open Python console* opens a REPL in the bottom
  dock on the project's Jupyter kernel or the built-in one, with Variables,
  Interrupt, Restart and history. In a `.py` file, **Execute Selection in
  Python Console** (⌥⇧E) sends the selection, or the line.
- **Vim keymap.** *Settings ▸ Keymap ▸ Vim* edits like Vim (Normal, Insert and
  Visual modes, motions, counts, `/`, `:` commands; `:w` saves as ⌘S does) and
  keeps the JetBrains binding for every other key, so ⌘1, ⌘B and ⌘S work in
  Normal mode. Its code loads only when you choose it.
- **Clippy and Expand macro for Rust.** *Settings ▸ Languages & Frameworks ▸
  Rust ▸ Check with Clippy on save* makes a running rust-analyzer check with
  `cargo clippy`, no restart needed. Editor ⋯ ▸ **Expand macro recursively**
  shows the expansion of the macro at the caret in a read-only Macro Expansion
  tab.
- **Run a .sql file.** In a `.sql` file, editor ⋯ ▸ **Run SQL statement** (the
  selection, or the statement at the caret) or **Run SQL file** runs it on a
  saved MySQL, PostgreSQL or ClickHouse connection (asked once per file) and
  shows the result in the Database Explorer's grid, in a SQL tab. The
  Explorer's guards apply unchanged: a read-only connection refuses writes and
  a production write asks for the typed confirmation. Checked live on MySQL.
- **Kotlin on the official kotlin-lsp.** *Toolchains ▸ Kotlin ▸ Install LSP*
  downloads JetBrains' Kotlin language server (271.2085.0, SHA-256 checked)
  and the IDE prefers it, falling back to `kotlin-language-server` when only
  that is installed: completion, diagnostics and rename across files. It still
  starts only in a trusted project, with a 1 GiB heap. SSH hosts still install
  `kotlin-language-server`.
- **Jenkins.** A new **Jenkins** page (Infrastructure). Someone with Jenkins
  Admin in Otto adds a controller (URL, user, API token kept in the Keychain,
  environment dev / staging / prod), and **Save & test** says what that
  Jenkins user may do. The page opens on the most recent failed or running
  build: the job tree with folders, multibranch projects and branches, the
  queue and agents, and for a build its stage graph (parallel branches in
  their stage's column), the live log (the whole log or one stage; a failed
  build opens on the branch that failed), Tests, Artefacts and Changes.
  **Build** (with its parameters), **Abort** and **Rebuild** say what they
  send and ask first; on a prod controller you type the job name. They show
  only when your Otto role has Jenkins Edit and the Jenkins user may build the
  job, and an agent can never use them.
- **Jenkinsfiles in the IDE.** Jenkinsfiles and Groovy files are coloured and
  outlined in Structure (Declarative and Scripted). Otto's own Jenkinsfile
  language server marks syntax errors as you type; completes steps and their
  parameters, directives, `env.` and `params.` from the controller's own step
  catalogue (from a bundled baseline when no controller can be asked); shows a
  step's signature and help on hover; and goes to definition into a shared
  library's `vars/` and `src/`. Saving a Declarative Jenkinsfile runs the
  controller's linter, and its errors land in Problems on the line Jenkins
  names. **Jenkins: <controller> ▾** in the status strip picks the controller
  per project. The server runs no project code, so it needs no trust; SSH
  projects get the colouring and the controller check only.
- **Pipeline advice with quick fixes.** Six rules from Jenkins' own guides, as
  you type: a credential (JX001) or a parameter (JX002) that Groovy
  interpolates into a shell script, no `timeout` (JX003), an image with no tag
  or `latest` (JX005), consecutive `sh` steps (JX008) and no `buildDiscarder`
  (JX009). Each links its guide, and ⌥⏎ offers the fix with a preview:
  single-quote an `sh` script (a `bat` or PowerShell script keeps the
  finding, which names that shell's own syntax), add the option, pin the image
  to its registry digest, merge the steps (each script in its own `( … )`
  subshell, so a `cd`, `export` or `exit` stays in its step). JX003 offers
  no pipeline-wide timeout when the pipeline waits for input or a stage's own
  timeout is longer than an hour. `// otto-ignore JX003: <reason>` suppresses
  one; without a reason nothing is suppressed.
- **Try on controller (Replay).** A Jenkinsfile's editor ⋯ ▸ **Try on
  controller (Replay)…** runs the buffer, saved or not, with Jenkins' Replay
  of the last build of the job that builds this repository (the current
  branch's job for a multibranch project; Otto asks when it cannot tell, and
  asks which controller when there are several and the project has none). The
  controller's linter checks it first. The confirmation shows the controller,
  the job and build, the Jenkins user it runs as, the diff against the script
  that build ran, and every line that may deploy or use credentials
  (`kubectl apply`, `helm upgrade`, `terraform apply`, `docker push`,
  `build job:`, `withCredentials`, …), as far as Otto can tell from the
  script; on prod you type the job name. The new build then opens with its
  live log. On the Jenkins page, **Replay #n…** edits and replays a build's
  own script.
- **Diagnose with an agent.** A failed build's **Diagnose with an agent…**
  starts an agent thread (you pick the agent, model and access; Supervised by
  default) with the failing stage's last 400 log lines, the stages, the failed
  tests, the parameters and the Jenkinsfile at that commit, redacted by the
  daemon. **Show what the agent receives** shows exactly that. The agent gets
  no Jenkins credential and drafts a corrected Jenkinsfile you apply in the
  IDE and try with Replay.
- **For agents (MCP).** `otto.jenkins_list_controllers`,
  `otto.jenkins_list_jobs`, `otto.jenkins_get_build`, `otto.jenkins_lint` and
  `otto.jenkins_steps` are on by default and read only;
  `otto.jenkins_build_log` (bounded and redacted) is off until you enable it
  under MCP ▸ Otto server. The bundled `jenkins-pipeline` skill shows agents
  how to read a failed build and check a Jenkinsfile. No agent tool builds,
  aborts or replays.
- **Limits.** Every controller is shared: everyone with Jenkins access in this
  Otto uses it with its token (View reads, Edit builds), so give each
  controller a Jenkins user whose permissions suit all of them; there is no
  per-controller grant yet. Otto reaches a controller directly, not through an
  SSH tunnel, so a controller on a private network needs https. Attach to
  process, Apply code changes, ESLint and the Python console are for local
  projects; SSH targets work as in 0.7.0.
- **Fixes.**
  - Debugging C, C++, Rust and Zig with CodeLLDB works. Otto installs CodeLLDB
    1.12.3 (1.11.4 crashed on programs built by the current Xcode, and Otto
    could not start newer ones); an older CodeLLDB that is already installed
    is skipped for lldb-dap, with one console line that says why.
  - *Toolchains ▸ Zig* installs Zig 0.16.0; in 0.7.0 its download failed (the
    archive's name changed).
  - **Trust project…** works for projects under /tmp, /var or another
    symlinked folder. Settings saved under the symlinked path are copied, not
    moved, so 0.7.0 still finds them.
  - Otto no longer runs a signed-out `agy` or `grok` in the background, which
    opened a Google sign-in page again and again. They are asked for models
    only once you have signed in; until agy's first turn the model picker
    shows its built-in list.
  - A Java debug session keeps the last lines its program printed.
  - **Run All Tests** in a Go repository tests every package, not only the
    root one.
  - *Security ▸ Settings ▸ HTTP audit & DAST* takes the URL there (run
    configuration, URL, Save, and Edit later) instead of asking you to set
    `OTTO_SECURITY_URL`, and shows the confirmation controls only for the URL
    they confirmed.
  - rust-analyzer finds toolchains under a non-default `RUSTUP_HOME` /
    `CARGO_HOME` (it failed with "Failed to load workspaces").
  - A file on `PATH` that is not executable no longer hides a working language
    server or debugger further down `PATH`.

### What's new in 0.7.0

- **Workflows, rebuilt around runs.** Workflows opens on **Runs**: *Needs
  you*, *Running* and *Recent*, each run in words: what it is about, what it
  is doing, why it waits. A run has its own page with one ring for progress,
  every step in the order it ran (steps that ran side by side are grouped
  under *In parallel*), a failed step's own error first with **Retry step**,
  and each agent step's conversation beside the list. **Pause**, **Resume**,
  *Skip this step* and *Add a note for the next step…* work while it runs. The
  same pages work on the phone, with touch.
- **One sidebar system.** Pages with a list (Agents, Threads, Git, the IDE,
  Database, Settings, Workflows, AWS, Kubernetes and the rest) share one list
  pane: its name and count, one primary action, ⋯ (which starts with **Hide
  … ⌘B**), one search row, the same rows and selection. What belongs to the
  selected item opens in one detail pane beside the content (⌥⌘B), as a sheet
  only when there is no room. Every page has one header row, on the desktop,
  a tablet and a phone. On a phone the list is the page: an item opens over
  it with **‹ Back** to the list, ☰ and the **Menu** tab open the one
  drawer (the Navigator, Commands, Help, Settings), and the bell lives at the
  top of that drawer. A tablet shows the Rail and can expand it to the
  Navigator.
- **Zig in the IDE.** Zig projects (`build.zig`) get what the other languages
  have: highlighting, toolchain detection and Otto's own installer, `zls`
  (SHA-256 verified via zigtools' release selector) for completion and
  navigation, run configurations and gutter Run / Debug on `main` and on tests,
  and debugging with breakpoints, stepping, watch, set variable and stops on
  `@panic`, with slices, optionals and error unions shown as values. Debugging
  `build.zig` tests needs Zig 0.14 or 0.16 (Otto installs 0.16.0 by default;
  on 0.15 and 0.17 tests run but do not debug). `zls`
  runs the project's `build.zig`, so it starts only after you trust the
  project (see the language-server note below).
- **C / C++, Unreal Engine, Kotlin, Spring Boot, .NET and web frameworks in the
  IDE.** C / C++ & Unreal Engine get highlighting, a one-click pinned LLVM
  download on the Mac (clang, clangd, clang-format, clang-tidy, SHA-256
  checked, selected per project; tested on Apple Silicon, the Intel Mac and
  Linux archives are pinned but untested, and SSH hosts are not offered it), `clangd` with auto
  `--compile-commands-dir` and `⌥O` header/source switch, CMake / Presets /
  CTest / Meson / Make / Unreal run configs, GoogleTest & Catch2 gutter runs,
  `vcpkg`/`conan`/CMake/`.uproject` inspection, and LLDB debugging (STL &
  Unreal formatters, exception breakpoints, PID/process-name attach and core
  dumps). Kotlin & Spring Boot get Kotlin highlighting,
  `kotlin-language-server`, mixed Java/Kotlin modules, JUnit 5 gutter runs
  and Kotest gutter Run / Debug of one spec, container or test (Kotest 6.1+, Gradle or Maven, local or SSH), Gradle `libs.versions.toml` inspection, JVM JDWP debugging,
  `application.properties`/`application.yml` completion, hover, and navigation
  (plus `.properties` deprecation quick fixes), a loopback-only Actuator
  inspector (every `/env` value redacted), and DevTools `.reloadtrigger` restart check. .NET (C# / F# / Unity / Unreal C#) gets
  highlighting, toolchain discovery/installer, `csharp-ls` / OmniSharp /
  `fsautocomplete`, xUnit/NUnit/MSTest gutter runs, NuGet inspection, and
  `netcoredbg` debugging (launch, VSTest test debugging, Debug All Tests
  across several test projects, and explicit PID attach), plus Unity Editor
  attach (below).
  JS/TS web frameworks (Angular, React, Next.js,
  Svelte/SvelteKit, Vue/Nuxt, Vite) get framework detection, `svelteserver` /
  `vue-language-server` (standalone mode) / `ngserver`, Vitest/Jest/Playwright/Karma runners, and
  Node + Browser CDP debugging, plus Playwright and Angular Karma test
  debugging through js-debug (local projects; plain Karma and SSH targets are
  Run-only). `zls`, `kotlin-language-server`, `vue-language-server` and
  the .NET servers (`csharp-ls`, `fsautocomplete`) run code from the project
  (its build, the plugins its `tsconfig.json` names, or its MSBuild targets),
  so they do not start until you trust the project: **Trust project…** in the
  notice above the editor (or the status strip's "needs trust" item) asks,
  then starts the server; *Edit run configurations… ▸ Project environment ▸
  Trust this project* turns it off again.
- **Jupyter notebooks & ML workflow in the IDE.** Open, edit, run and save
  `.ipynb` notebooks on real Jupyter kernels: every installed kernelspec
  (ipykernel, and other languages' kernels such as bash_kernel) runs through
  the Jupyter protocol with no `jupyter` install, so `%magic`, `!cmd`,
  `input()` and streamed output work; a built-in Python kernel covers
  environments without ipykernel (**Install ipykernel…** adds it). A kernelspec
  stored in the project asks before its first start. Inline matplotlib plots
  and `_repr_html_` tables, interpreter selection across `.venv` / `conda` /
  `uv` / Poetry / system Python, interrupt/restart, a Variables view,
  Apple Silicon MPS / GPU detection, and auto-discovered training and loopback
  TensorBoard run configurations. Debug Cell runs on the built-in kernel only;
  kernels are local (no SSH, no Jupyter Server URLs), 12 at most.
- **Unity Editor attach.** In a Unity project, **Attach to Unity Editor**
  attaches the debugger to the Editor that has the project open, through an
  open Mono debug adapter (DotRush's `monodbg`, MIT, SHA-256 checked) that
  Otto installs when you ask, with .NET 10 if it is missing. Breakpoints,
  stepping, locals, evaluate, conditional breakpoints and logpoints work, and
  **Stop** detaches and leaves the Editor running. It was verified against a
  Mono process standing in for the Editor; a real Unity Editor was not
  available. Players, IL2CPP builds and SSH targets are not supported.
- **Debug All Tests, one step at a time.** A .NET solution or folder with
  several test projects (or target frameworks), and a `build.zig` with several
  test suites, debug in one session as steps: "Step 2 of 4 · Api.Tests
  (net10.0)", a result chip per finished step, **Skip to next step**, and at
  the end the failed tests, each with its own **Debug**.
- **Goal progress, loop rounds and waiting threads.** Goal criteria show numeric
  progress (`value / target`), a progress meter, last-3-rounds trends and
  blocker counts across multiple loops on the run page and in chat status
  updates. Loop steps group children by round (current round open, earlier
  rounds folded to one line), describe the loop's current position in words,
  and list named clickable links to the threads a step or pending summarizer is
  waiting on.
- **Session inbox grouped by workspace & faster multi-terminal workspaces.**
  In Agents, *All workspaces* groups sessions by workspace by default (current
  workspace first, then by latest activity; *Needs you*, *Working*, *Idle*,
  *Done* inside each), with collapsible headers and Workspace / Status / None
  grouping saved per user. Tiled and Splits layouts mount the focused terminal
  first and pace background panes progressively, skip exited/inactive tiles in
  the auto-live budget, and keep the most-recently-focused terminal parked
  across page switches.
- **A step's conversation is the Threads view.** On the run page a step's
  Conversation is the same conversation Threads shows, folded and scrolled
  the same way (it opens on the newest line and follows it only while you are
  at the bottom),
  and every sub-session the step creates (reviewers, loop rounds, threads an
  agent opens) is listed under it while it is still working and opens in the
  same pane. The run's ring says what its time is ("Running for 2m").
- **Agent steps run as threads, side by side.** An agent step is a thread, as
  in Threads, instead of a terminal session, and steps that do not depend on
  each other run at the same time (up to 4 per run). The fixed wait before
  every agent start is gone; a step that has to wait for the machine says why.
  Replaying 149 recorded review runs on the new engine, with the agents' time
  as recorded, took the typical PR review from about 60 minutes to about 18
  without changing the workflow. A run's threads are closed when it ends and
  removed after 24 hours (7 days for a failed run), and they stay out of your
  Threads lists. The terminal runner remains behind the daemon setting
  `wf_step_runner`.
- **Model and effort per step.** Each agent step picks its provider, model and
  effort with the Threads picker; *Default* follows the provider's own
  setting.
- **Steps that need no agent.** *Check out PR / branch*, *Run script*, *Post
  review comments* and *Check criteria* do their work without an agent turn.
  **Optimize…** drafts a version of a workflow that uses them and saves it
  only when you apply it.
- **Goals are workflows.** Goal Loops moved into Workflows: *Run… ▸ A goal…*
  opens the **New goal** form (what must be true, how it is checked, the
  budget). A goal that stops short is held as *Paused*, *Blocked* or *Out of
  budget*, with **Resume** or **Extend and resume…**. Loops made before this
  release stay readable under *Older goal loops*, and an unfinished one has
  **Continue as a goal**.
- **Project security scans.** Run or schedule local Trivy and Opengrep checks in
  the IDE Security view with incremental caching, resource limits and macOS
  Seatbelt confinement. Review findings in Problems and the editor gutter,
  manage suppressions and baselines, import or export SARIF 2.1.0, and audit
  an explicitly confirmed development run target with passive HTTP header
  checks. An active Nuclei DAST scan of that target runs when a person starts
  it by hand, or on the schedule for a localhost target the person allowed
  themselves (bound to that one target, at most hourly, for 30 days,
  re-checked before every run, paused by any change; agents cannot allow it)
  ([Security scans](docs/features/security-scans.md)).
- **Chat.** A run started from chat keeps one live status message in its
  thread instead of a message per step, and flushes pending chat progress
  updates before `channel_notify` sends its final message so delivery order
  stays deterministic. Each step's file is still posted, and files attached to
  the Slack message that starts a run reach the run. The Start step's *Updates
  in the chat thread* brings back a message per step.
- **Limits and restarts.** A step that hits a usage limit with a known reset
  waits and continues when the limit resets. Runs cut by a restart or update
  continue from the step they were on — including held review summarizers,
  queued reviews with persisted prompts, `check` completion reviews and
  personal-agent delegations — and resumed workflow reviews stay on their
  configured provider without falling back to Claude.
- **For agents (MCP).** `otto.thread_close` can remove a sub-thread the agent
  no longer needs. `otto.control_workflow_run` is new, off by default and
  asks before it acts.

### What's new in 0.6.1

- **Signed and notarized by Apple.** Otto is now signed with an Apple
  Developer ID and notarized. The download opens like any other Mac app: macOS
  asks once whether to open an app downloaded from the internet, with no
  **Open Anyway** step in Privacy & Security.
- **Otto updates itself.** This is the first release that installs updates:
  *Otto ▸ Check for Updates…* (or the row at the bottom of the sidebar)
  downloads the new version, verifies it and restarts into it. *Settings ▸
  Updates ▸ Include release candidates* also offers early builds of the next
  version.
- **Coming from 0.6.0 or earlier:** install this DMG by hand once. The signer
  changed, so macOS asks again for the permissions Otto uses (Accessibility,
  Screen Recording, Microphone, the Keychain).

### What's new in 0.6.0

- **Debug with an agent, in the IDE.** Ask an agent to "use Otto to debug
  …" and it runs a real debug session you can watch: the IDE opens on the
  project, the agent's breakpoints appear in the gutter marked as its own,
  the service or the test starts under the debugger (a test by name, a
  testify suite method, build tags), and the request that triggers the code
  path is sent. At every stop the agent says what the values show and waits;
  you answer in the conversation or press **Proceed**, and using the debugger
  yourself takes over. Nothing runs without you: one prompt lets the agent
  drive, and every start, every expression it wants to evaluate and every
  breakpoint that carries code is a confirm showing exactly what will run.
  Secrets in variables, rows and responses are masked before they reach the
  agent; you still see the real values.
- **DB Watch you can read.** While you debug or run a test, DB Watch shows
  which rows your code wrote and what changed in them, at every stop, without
  setup: it takes the database the run started (or the one you picked for the
  project before), watches the tables the code path really touches, and lists
  added and removed rows and, for changed rows, only the changed cells as
  before → after. One toolbar row: Target, Tables, "Since last stop / Since
  start", Snapshot. It never picks a saved connection on its own.
- **Updates.** *Otto ▸ Check for Updates…* and a quiet row at the bottom of
  the sidebar when a new version exists: release notes, download, then
  "Restart to finish" with a list of what keeps running and what ends. The
  new version is verified before it replaces the app, and a version that
  fails to start is undone. Builds from source show that they update from
  git. The 0.6.0 DMG does not update itself yet; self-updating releases
  start with the first signed release (see `docs/RELEASE.md`).

### What's new in 0.5.3

- **IDE tabs survive a restart.** A named project comes back with the tabs it
  had: same order, same active file, pinned and split tabs, and unsaved
  drafts. They used to come back as one file after a reload. Pins, splits and
  the active tab are saved when they change, not only when the window closes,
  and switching projects quickly follows the last one you picked. The file
  tree also keeps its scroll position when you switch back to a project.
- **Dependencies.** The motion engine moves to torch 2.13.0, transformers
  5.10.1 and peft 0.19.1, checked by generating the same clip before and
  after; `rsa` 0.10.0 closes the last open Rust advisory.

### What's new in 0.5.2

A performance pass driven by real telemetry and three independent review
rounds, plus three things asked for on the way.

- **IDE.** Projects keep the order they were added in; nothing moves when
  you open, rename or switch. The file tree comes back exactly as it was
  (open folders and scroll position) in one paint and one request. A project
  with many open tabs shows the active file first and reads the hidden ones
  afterwards; unsaved drafts of tabs not read yet are kept. Typing in a large
  file no longer re-lays out the gutters or rebuilds the semantic model on
  every key.
- **Git lands on History.** The separate Changes view is gone: uncommitted
  changes are the top row of History, with the same staging, hunk picking,
  commit card and AI draft. Opening a repository reads its log beside its
  status. A pull request on a phone no longer draws its description under
  the Edit button, its actions fill one row, and **Commits** is a tab.
- **MCP servers for several workspaces or all of them.** A server that runs
  through Otto can be available in this workspace, in chosen workspaces, or
  in all of them, including ones added later. It stays one server with one
  set of credentials, which members of the other workspaces can use but not
  read. Only the owner can widen where a server is available.
- **Conversations.** A streaming answer renders each finished block once and
  keeps it on screen: no flicker, no re-drawn diagrams, no re-fetched images,
  and several threads can stream at once without long frames.
- **A lighter daemon.** The usage journal writes only what changed instead of
  rebuilding its whole checkpoint every two seconds. Kubernetes monitoring
  stores histogram buckets once, not per series. Threads nobody is using
  leave memory after a minute.
- **Less work while idle.** Pulsing indicators pause when the window is
  hidden or not in front, an unfocused window polls less, and background
  reads on slow routes no longer hold up the fast ones.
- **Faster round trips.** Push checks read the outgoing range in two git
  calls instead of two per commit and still scan signed commits. Database
  reads reuse their connection and recover from one that dropped while idle.
  Hover in the IDE, a pull request's diff, the permissions batch, and
  sending to several sessions at once all wait less.
- **Safer.** A sandboxed session cannot reach Otto's own SSH control sockets.

### What's new in 0.5.1

Fixes from the first day of real use of 0.5.0, then three independent review
rounds over the last three releases.

- **Chat on long sessions.** A session with a 100 MB+ transcript opens on its
  newest turns in a fraction of a second and pages older ones in; the Outputs
  panel opens too. The Agents Chat view scrolls and keeps the composer in
  place. A chat pane reads its thread once, not in a loop, and a deleted
  thread no longer raises a toast on every visit.
- **Commit and pull-request drafts in seconds.** Drafts run headless and
  stream into the card as they are written, with Stop and Retry. They no
  longer depend on an interactive session's start-up screens.
- **Git.** Fetch, Pull, Push, Stash and Pop are always in the header, at any
  width and with the right panel open; a tight header folds the repo tabs
  into one switcher. Deleting several branches is one push. Focus asks only
  repositories with a linked account.
- **IDE.** Colours arrive with the first paint while scrolling. Properties,
  YAML, TOML, INI, Dockerfile, HCL, proto and other config files are
  highlighted, with Structure and YAML Problems.
- **Usage and Insights.** Real session counts, "All" covers every provider,
  a range click answers in about half a second, and every listed Insights
  report opens again.
- **Repositories stay clean.** Opening a Claude session or a shell writes
  nothing into the repository. A repository's own `.mcp.json` can never be
  approved by name.
- **Safer by default.** Deleting a connection asks first. A sandboxed session
  cannot read another session's MCP files. An agent's terminal command shows
  its environment values in the approval prompt.

### What's new in 0.5.0

- **Agents is one workspace.** The session list is an inbox beside the canvas:
  status in words, what needs you first, terminals and chat threads in one
  list. A thread opens as a pane next to your terminals, in tabs, tiled or
  free layout, and its approvals are answered there. Each pane has one header
  line; an agent session switches between Terminal and Chat. New session is
  one short sheet: pick a provider, Terminal or Chat, an optional first
  message, Start. The right panel leads with a details card and a commit
  card. A resize or a shell's first prompt no longer reads as "Done".
- **Git, changes first.** A repository with changes opens on Changes: the
  message is drafted, every file is included, and one button moves Commit and
  push → Push → Create pull request. A pull request is a reading page with its
  state in words, one primary action that follows it (Fix checks, Review,
  Merge) and one details card. Opening a repository takes 3 requests instead
  of 13 and the page's first paint is a fifth of what it was.
- **Connections and Database.** Connections is a full-page list with each
  connection's state in words and a two-step New connection. The workbench is
  titled by the connection, Run is the one primary action, and rows are the
  screen, on a phone too.
- **Home, Usage, MCP and the sidebar.** Home is one column: what needs you,
  what is working. Usage opens on what is left and what the month will cost.
  The MCP Control Plane opens on what waits for you. The sidebar shows the
  pages you use and keeps the rest under More.
- **Lighter pages.** AWS, Kubernetes, Vault, Skills Lab, Goal Loops, Workflows
  and Product load their heavy views on first use; their first paint is 60 to
  90 % smaller.
- **IDE.** Makefiles are highlighted, list their targets and variables in
  Structure, jump to definitions and run a target from the gutter. Markdown
  files get a formatting row, a "/" menu for blocks and table help.

![Agents as one workspace: the inbox beside the canvas, two terminals and a chat thread with an approval tiled together](docs/screenshots/agents-workspace.jpg)

![Git, changes first: the commit card with a drafted message and one Commit and push button above the changed files and the diff](docs/screenshots/git-changes.jpg)

### What's new in 0.4.0

- **Threads, redesigned.** One centred reading column, a composer with one
  primary action (Send, Queue, Steer or Stop), and a sidebar that works as an
  inbox: status in words (Approval, Question, Done, Failed, Limited, Working),
  what needs you first, pins and History that follow you to every device.
  ⌘K opens on the threads that need you. A details card holds the folder,
  branch, one git action (commit, push, pull request, without leaving the
  thread), changes, context use and MCP servers.
- **Several agents and providers under one thread.** Say it in one sentence
  and the thread's agent delegates to subagents on other providers. They show
  as one row, one "Waiting on N subagents · Stop" line and a section in the
  details card; their approvals and questions are answered from the parent,
  and Stop stops the family. Continue any thread on another provider: the
  conversation is handed over and the switch shows in the timeline. Compare
  models side by side.
- **MCP for every agent.** Approvals for governed tools are asked in the
  thread and the waiting call then runs. Each thread lists the servers its
  agent really has and why one is missing. Server questions (elicitation)
  reach you; images and links in results render. Remote servers can use SSE
  and sign in with OAuth (tokens stay in the Keychain).
- **ACP, verified against the installed CLIs.** Live tests per agent, modes
  and models that follow the agent, session resume, "always deny", URL
  questions, and file and terminal calls served through Otto where the agent
  uses them.
- **Review and ship from the thread.** Notes on diff lines sent to the agent
  as one message, a changes card per turn, a new worktree in one step that
  arrives with the files and dependencies `.worktreeinclude` names, a usage
  limit shown as a state with "Resume at reset" or "Continue with another
  provider", and a context meter.
- **Phone and tablet.** Every Threads flow works by touch with the keyboard
  up, in both orientations; Back closes the sheet on top.
- **Fixes.** Links open again everywhere in the desktop app (the terminal
  included), and a selection in an agent's terminal survives until you copy
  it (⌥-drag, then ⌘C or ⌥⌘C).

### What's new in 0.3.0

- **IDE (Beta).** A multi-language IDE inside Otto: local and remote-SSH
  projects, multi-folder projects, SDK and toolchain manager, run and debug
  configurations (DAP), language servers, refactorings, a git gutter, local
  history, dependency and vulnerability views, live shared editing and IDE
  plugins. Chat with an agent about the open project from the IDE itself.
- **Threads: every agent, fully.** Claude, Codex, Antigravity, Gemini, Grok,
  OpenCode, pi and Muse run as structured agents. Each one reports what it
  can do (images, files, plan mode, effort, steering) and Threads offers
  exactly that. Agents name their threads, list their own slash commands and
  report cost and context; tool screenshots show inline; subagents,
  background tasks and Antigravity swarms open from **Agents & tasks**.
- **Agents survive a restart.** A deploy or daemon restart no longer kills a
  running agent: it keeps working in a holder process and the thread picks it
  up again, mid-turn, approvals and queued messages included.
- **Safer by default.** Sandboxed sessions can't reach other sessions'
  agents, shared-editing guests can't write git or agent config, and local
  language servers run only for the Mac's owner.

![The IDE (Beta) paused at a breakpoint in a Python project, with the git gutter, frames, variables and an evaluated expression](docs/screenshots/ide.jpg)

### What's new in 0.2.2

- **Threads: several agents, one conversation.** Ask another agent from inside
  a thread: its answer arrives as a child thread, shown as a live card in the
  parent and nested under it in the sidebar. **Council** sends one prompt to
  two to four agents, shows the answers side by side and synthesizes them. One
  **Related threads** control replaces the Peers tab and the relay bar. A
  session now opens where it lives: a thread opened from ⌘K, a notice or Home
  lands in Threads, and ⌘T on Threads starts a thread.
- **One home per feature.** **Design Hall** is the home for designs (new
  lobby, autosave, versions with compare / restore / approve, export; Canvas
  boards and story attachments are mirrored in and stay read-only until
  **Edit here**). **Skills Lab** holds skills and the evaluator. The **MCP
  Control Plane** holds MCP servers, each running Native or Governed. Product
  **Chat** and **Refine** are one tab.
- **Agents ask first.** An agent can no longer confirm its own destructive
  Kubernetes, AWS, Kafka or database change, turn off a connection's
  Read-only setting, change its own instructions or delivery, post in Slack as
  you, or edit API-client environments without a person. Approval cards show
  where a message goes and its full text. Read-only database connections run
  every statement in the database's own read-only mode.
- **Usage you can trust.** Remaining plan usage per account on the Usage page;
  Codex and Antigravity first-turn tokens are counted with their session
  instead of as "External"; Insights reports follow your local calendar and
  say "not available" instead of 0 for what was not measured.
- **Paths that open.** A file or folder path in a terminal or a thread opens
  from the folder where it really exists; folders open in the side panel or in
  Finder; a path found nowhere says so.
- **Phone.** An opt-in light version with five tabs (Threads, Connections,
  Git, API, Usage) and one tap back to the full app.
- **Git and pull requests.** The PR page is a workspace: PRs as tabs, a
  timeline, per-commit diffs, viewed files, review requests, changes since
  your review, reviewers, merge checks.
- **Your work is kept.** A skill you edited in a CLI's own skills folder is
  backed up instead of overwritten; an external editor's save is no longer
  lost under a Vault save; a Canvas board the Hall cannot copy still opens;
  Workbench "Paste into session" can no longer run what it pastes.
- **Calmer machine.** Background agents wait when the Mac is overloaded, old
  background sessions are archived, and the low-disk warning starts at 10 GB.

See the [0.2.2 release notes](../../releases/tag/v0.2.2) for the full list,
including behaviour changes to know before upgrading.

| Threads — ask another agent | Council — seats side by side, then a judge |
| :---: | :---: |
| ![A thread with a child thread's live card, nested under it in the sidebar](docs/screenshots/threads-ask-agent.jpg) | ![Three council seats and their synthesis as four thread panes in the Grid](docs/screenshots/council-panes.jpg) |
| **Design Hall — comments on a design** | **Phone — the light version** |
| ![A pinned comment on a checkout design, listed in the Comments tab](docs/screenshots/design-comments.jpg) | ![The phone light version with its five tabs](docs/screenshots/phone-light.jpg) |

### What's new in 0.2.1

- **Threads on structured agent protocols.** Codex, Claude, Antigravity, pi,
  opencode and Muse Code run as structured sessions instead of terminals: plans, commands,
  file edits and test runs stream into the thread, approvals appear inline
  where the agent asks, and threads can open, message and close **linked
  threads**. Thread agents get the Otto MCP tools, can make changes, and can
  drive the UI once you allow it.
- **Personal Agents on Threads.** An agent's runs and its **Chat** tab are
  threads. A **main agent** creates and delegates to a team of agents and
  collects their reports; agent-admin MCP tools set agents up with your
  approval.
- **Slack tools for agents.** `otto.slack_*` reads, searches and digests
  Slack and posts as the bot or as you (one user token per Slack workspace,
  opted in per agent), and can mark a message unread.
- **Phone access over Tailscale.** Serves Otto to your own tailnet only (never
  Funnel), pairs a phone with a QR code you approve on the Mac by a matching
  code, lists and revokes paired phones, and adds **Continue on phone** to
  every session and thread. See `docs/features/phone-access.md`.
- **Database Explorer:** ordinary read-only SQL is no longer refused on
  restricted connections (a refusal shows the reason), and a detected query
  variable can be skipped. The session **Chat** view was removed; the
  conversation view lives in Threads.

| Threads — structured runtime | Threads — inline approval |
| :---: | :---: |
| ![A Codex thread streaming its plan, commands, edit and test run](docs/screenshots/threads-runtime.jpg) | ![An inline approval before the agent opens a PR](docs/screenshots/threads-approval.jpg) |
| **Personal Agent — Chat on Threads** | **Phone access — Continue on phone** |
| ![A personal agent's Chat tab with a Slack digest tool call](docs/screenshots/personal-agent-chat.jpg) | ![Approving a phone pairing by its matching code](docs/screenshots/phone-pair.jpg) |

### What's new in 0.2

- **Threads (Experimental) — conversational workspace (`#/threads`).** A dedicated
  inbox-style workspace alongside classic terminal **Agents**: `Pinned`,
  `Active`, `Projects` (nested worker trees + branch chips), and `History` in
  the left rail; a `1-up | Split | Grid` multi-session conversation canvas (up
  to 4 live threads side-by-side) with a slide-up PTY terminal drawer; full GFM
  Markdown, inline workspace images with zoomable lightbox, expandable reasoning
  prose across Claude, Codex, and Antigravity (`agy`), `@file` mentions, inline
  permission docks, and **Steer vs Queue** mid-turn composer controls; plus a
  right-hand **Files · Changes · Connections · Peers** inspector with multi-tab
  file preview/source, unified/split diffs, live DB MCP query streams, and
  direct session-to-session messaging.
- **Streamlined sidebar & unified hubs.** **Product** unifies Jira/Confluence
  **Stories**, **Design Hall** (**Designs**), and **Learnings** in one hub;
  **Scheduled Tasks** unifies recurring **Tasks**, **Personal Agents**, and
  **Agent channels** in one hub. Rarely used standalone surfaces were retired
  for a faster, sharper app.
- **Graduated BiDi & Right-to-Left (RTL).** First-strong Unicode paragraph
  direction (`dir="auto"`) across Markdown turns, streaming drafts, and
  composers, with code blocks, diffs, paths, and SQL kept strictly LTR — plus
  full `LTR / RTL` layout support in **Settings → Appearance**.
- **One design system, everywhere.** Shared page headers, loading/empty/error
  states with Retry, Badge, Switch, docked drawers, and resizable panes, backed
  by ~30 automated `ui-guards` ratchets in `npm run check`.
- **Session Rooms**, detachable panes and multi-window, live attributed Agent
  MCP tabs in **Database Explorer**, and an updated **product tour film** in
  **Help → Walkthroughs**.
