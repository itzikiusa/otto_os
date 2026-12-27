# Remote work — run a command on another Mac

> **Summary.** Send a build or a test run to another Mac with Otto and follow it
> here. Otto sends the project's files (never ignored ones, never `.env`), runs
> the command there at low priority in a folder of its own, streams the output,
> keeps the exit code and brings back only the files you name. A Mac runs work
> for others only after a person **on that Mac** turned it on and approved the
> asking computer by a matching code.

---

## 1. Set up

On the Mac that will run the work:

1. **Settings → Daemon → Enable network listener**, then restart Otto. The other
   Mac connects to this HTTPS listener directly.
2. **Settings → Remote computers → Let this Mac run work** and confirm what it
   allows.

On your own Mac:

3. **Settings → Remote computers → Add computer…**. Macs on the same network that
   offer to run work are listed (Bonjour), and those in your Tailscale network whose
   Otto answers on the usual port, 7701. Each Mac is listed once. For any other, enter its address: a
   LAN name, or its Tailscale IP address with the listener's port. The
   `https://….ts.net` address of `tailscale serve` does not work here (§4).
   One address is enough: the other Mac tells yours its others (Tailscale, `.local`,
   local network), and Otto uses the one that works where you are.
4. Both Macs show the same 6-digit code. Compare them, and say so **on both**:
   tick **Run commands** and press **The codes match, approve** on the Mac that will
   run the work, and **The codes match** on yours. (**Control this Mac** is another
   right: see [Rooms](./session-rooms.md).) Until you did, your Mac does not keep the other one and sends
   it nothing, even when it says that it was approved. If the codes differ, press
   **They differ**: another computer answered.

The project must be in a git repository, and the tools a command needs must be
installed on the other Mac.

## 2. Run something

- **IDE → run menu → Run on another Mac…** starts from the selected run
  configuration or the last command of that project.
- **Settings → Remote computers → Run a command…** starts from any folder.

The form shows what will be sent and what stays here, file by file, before
anything leaves this Mac. Choose a computer or **Least busy**: the one with the
fewest running and waiting commands and the lowest load for its cores. A Mac that
lets this one only control it is not in the list. To let it run commands too, turn
on **Let this Mac run work** there and choose **Allow…** next to this Mac.

**Files to bring back** are names from the project's top folder, such as
`dist/app.zip` or `coverage/*.xml` (`*` stays within one folder; `**` is not
supported). Otto keeps them with the run and never writes them into the project.
Use **Save…** on each.

**Runs on other Macs** lists the last 30 days. A run opens with its output, exit
code, duration and files. **Cancel run…** ends the command and everything it
started there. **Run again…** opens the filled-in form and sends nothing by itself.

A paired phone can follow, cancel and stop, and cannot start or approve.

### Agents

| Tool | What it does | Approval |
|---|---|---|
| `otto.remote_computers` | The computers, their state and load | no |
| `otto.remote_run` | Starts a run | yes. The card shows the whole command, the folder, the computer, and which repository that folder belongs to with the number and size of its files |
| `otto.remote_run_output` | State, exit code and output | no; only runs an agent started |
| `otto.remote_run_cancel` | Cancels a run | yes; only runs an agent started |

The run is held to the repository on the card: if the folder belongs to another
one by the time it starts, nothing is sent.

**A standing rule skips the card.** With an auto-approve rule for
`otto.remote_run`, or for its whole category (**MCP → Access**), an agent starts
runs without asking you: any command, from any folder the agent names, on any of
your paired computers, as far as the rule sets no limits. Without a card nothing
holds the run to one repository either. Files that are never sent stay here all
the same, and each run is listed and audited. Leave this tool without such a rule
unless you want exactly that.

An agent cannot pair a computer, approve one, change this Mac's settings or read
what you ran yourself.

## 3. What happens

**What is sent.** Tracked files and untracked files git does not ignore, as they
are on disk now. Never sent, even when tracked: every `.env*` and `*.env` file,
key and password files (`*.pem`, `*.key`, `*.p12`, `*.p8`, `*.pfx`, `*.ppk`,
`*.jks`, `*.keystore`, `*.kdbx`, `id_rsa`, `.npmrc`, `.netrc`, `credentials`, …) and anything in `.ssh`, `.aws`,
`.gnupg`, `.kube`, `.docker` or `.azure`. Submodules and nested repositories
are not sent either. The form names each file it leaves out.

The first run sends everything; later runs send the changes (git objects). Your
repository, its index and its history are not touched.

**git there knows one commit.** Your `.git` and the history are not sent. The
command finds a small repository made for it, with a single commit of exactly the
files that were sent, your changes included. `git status` starts out clean, and
`git rev-parse HEAD`, `git log`, `git diff`, `git ls-files` and Go's build info
work. What is different from home:

- The commit has an id and a date (14 November 2023) of its own. The same files give the same id.
- There is no branch, tag or remote. `git describe` needs `--always`, and a version
  taken from a tag has to be passed to the command.
- It is made anew for each run: a commit or tag a command makes is gone in the next one.

**Where it runs.** In a folder of Otto's own for that computer and repository,
`~/.otto/rw/<8 characters>/s`. The path is short and has no space, because
Makefiles, scripts and socket files fail in a long one or one with a space. (An
Otto with a data folder of its own keeps them in `rw` inside that.)
Ignored files there (`target/`, `node_modules/`, …) stay between runs, so caches
keep working. The other Mac's own checkouts are never used. One repository runs
one command at a time; the rest wait.

**How it runs.** At low priority and with the processor limit set there. Build
tools are told the limit through variables such as `CARGO_BUILD_JOBS`,
`GOMAXPROCS` and `MAKEFLAGS`; a program that reads none of them can use more.
There is no time limit.

**When the connection breaks.** The command goes on. Otto shows **Reconnecting**,
finds the run again and continues the output where it stopped, also after a
restart of Otto on either side. It never starts a command a second time by
itself. When it cannot learn how a run ended it says **Unknown result**, also when you
press **Stop waiting…**: the command may still run there.

## 4. Security

Approving a Mac with **Run commands** gives it the right to **run any command** on
this one, as you.

| Layer | What it does |
|---|---|
| Off by default | Only a person in Otto on that Mac can turn it on and approve a computer. A stolen password used from elsewhere, an agent and a paired phone cannot. |
| Matching code | The code is made from random numbers both sides commit to first and from the certificate key. Someone in between produces two different codes. A person confirms it on each Mac, and each Mac checks its own person's answer. A request ends after 5 minutes. |
| Pinned certificate | Each later connection must show the same certificate or key. Otherwise nothing is sent and the computer is shown as **Identity changed**. |
| Its own token | It opens only `/remote-work/worker/*`, never the rest of Otto's API. Hashed on the worker, in the Keychain of the sender, dead after 90 days without use. |
| Direct only | Requests that passed a proxy (Tailscale serve, Cloudflare) are refused: there the pinned certificate would mean nothing. |
| macOS sandbox | What a command can and cannot reach is listed below. |
| Environment | The command gets a short list of variables (`PATH`, `HOME`, toolchain locations). Tokens and keys of the daemon's environment are not in it. |
| Remove | On either side. On the worker the token is dead at once, its commands end and its folders are deleted. |
| Audit | `remote_work.*`, on both Macs, with the command. |

### What a command can reach

It runs as the person who is signed in to that Mac, inside a macOS sandbox.

| | It can | It cannot |
|---|---|---|
| Write | Its own three folders (files, caches, temporary files) | Anything else. Nor replace these three folders by something else |
| Read | The system, installed tools and **your other files**, such as documents and other projects | The passwords and settings below, Otto's data, the folders of other computers and of its own other projects |
| Network | The internet, your local network and other programs' servers on that Mac, such as a local database | Otto's own ports, at any address of that Mac, and the ports Otto sets aside for its services |
| Other programs | Start and end its own | End others. Reach the SSH agent, Docker or any other program through a socket file. Use `launchctl` or the Keychain |

Hidden from it in the home folder: `.ssh`, `.aws`, `.gnupg`, `.kube`, `.docker`,
`.azure`, `.terraform.d`, `.password-store`, `.netrc`, `.npmrc`, `.pypirc`, the
sign-ins of git and Cargo, the shell's history, the Keychains, the data of the
browsers (Safari, Chrome, Edge, Brave, Firefox, Arc), the folders of the agent
CLIs (`.claude`, `.codex`, `.gemini`, `.cursor`), `.otto`, the Otto app's own
storage, and all of `.config` except `git/config`, `git/ignore` and
`git/attributes`. A tool that keeps its settings in `.config` runs as if it had
none. The access tokens of running agent sessions, in the system's temporary
folder, are hidden too.

**Which servers on that Mac a command can still reach.** Each of these is
protected only by its own password, if it has one:

- Everything other programs run there, at any time: a database (MySQL, Postgres,
  Redis, MongoDB), a development server, a local model server, a container's open
  port, file or screen sharing.
- What Otto opens **after** the command started: an SSH tunnel to a database, a
  Kubernetes port forward or sign-in relay, the browser's local proxy, a server
  you start in one of Otto's terminals.

Not reachable, also after a restart of Otto: Otto itself, and the usage store,
plugins and debuggers it starts. These use 32 ports that Otto chose once and keeps
in its data folder (`service-ports`). What else Otto and its terminals had open
when the command started is closed to it too. If all 32 ports are taken by other
programs, a service gets another port, and a command that already runs can reach
that one.

Files of yours outside this list can be read, and a command can use the network.
Approve only a computer whose user you would also give a login on this Mac.

## 5. Disk and limits

**Disk space** shows everything remote work keeps on this Mac: the
folders of other computers' repositories, the output and result files of their
commands, and the copies of your own repositories that Otto keeps to send changes
only. Delete one, or all that are not in use. A command starts only with 5 GB
free. A transfer, the writing of the files and the command are ended below 2 GB.

| | |
|---|---|
| Commands at the same time | 1 to 8 (default 1), 50 waiting per computer |
| Project | 8 GB and 2,000,000 files, counted as they are on the disk |
| Transfers at the same time | 1 per computer |
| Output kept | 512 MB; above it the command is ended |
| Result files | 32 names, 200 files, 2 GB together |
| Runs kept | 30 days |

### What does not work there

The sandbox stops these, usually with "Operation not permitted":

- **Swift packages**: `swift build`, `swift test`, `swift run`, and Xcode projects
  that use packages. Swift starts a sandbox of its own, and macOS does not allow
  one inside another. `--disable-sandbox` does not help.
- **iOS simulators** (`xcrun simctl`, tests on a simulator).
- Other Xcode builds may fail as well.
- **Code signing** and anything else that needs the Keychain.
- **Docker** and other container engines.
- Tools that write outside the project, for example into `~/Library` or a global
  `npm install -g`.

These fail without the sandbox's doing: a command that asks a question (there is
no terminal), and one that needs files that are not sent, such as `.env`.

`error: couldn't create cache file '…/xcrun_db-…'` is **harmless**. Xcode's tools
can print it in a sandbox and go on. Look further down for the real error.

## 6. Troubleshooting

- **No address under "Let this Mac run work".** The network listener is off:
  Settings → Daemon.
- **Not reachable.** The other Mac sleeps, Otto is not running there, or it answers at
  none of the addresses it told. Away from its network it needs Tailscale, on both Macs.
  **Change address…** keeps the pairing.
- **"No route to host", or no Mac is found nearby.** The other Mac is away, or macOS
  does not let Otto use the local network: System Settings → Privacy & Security →
  Local Network, on both Macs. A guest Wi-Fi often keeps computers apart as well.
- **Identity changed.** Its certificate was replaced, or another computer answers
  at that address. When you know why, remove it and pair again.
- **"Operation not permitted" in the output.** Often the sandbox: see *What does
  not work there* in §5.
- **"No names found", or a wrong version or commit id.** git there knows one commit
  and no tag: see *git there knows one commit* in §3.
- **"command not found".** The tool is not installed there, or not on the `PATH`
  of a login shell.
- **Refuses this Mac.** That Mac took the permission back (it also ends after 90
  days without use): remove it here and pair it again. When a run says that the Mac
  does not run work for other computers, that is only turned off there.
- **"the git settings of … point to another folder".** The repository's
  `core.worktree` names a folder elsewhere. Otto sends only a repository's own folder.
- **"the folder for these files was replaced by something else".** Delete that
  folder under **Disk space** on the other Mac, and run again.

## 7. API and code

- Contract: `docs/contracts/api.md` → *Remote work*. Live updates: the
  `remote_work` kind of `resource_updated` (`docs/contracts/ws.md`).
- `crates/otto-remote-work`: `pair.rs` (pairing), `ident.rs` and `remote.rs`
  (pinning, the client), `wire.rs` (what another Mac may ask), `send.rs` (what is
  sent), `job_git.rs` (the repository a command finds), `confine.rs` (paths, result files), `places.rs` (the folders), `proc.rs` (sandbox, process tree),
  `worker.rs`, `control.rs` (the two sides), migration `0332_remote_work`. Glue:
  `crates/otto-server/src/remote_work.rs`.
- UI: `ui/src/lib/remoteWork/`, `ui/src/modules/settings/remote-work/`.
- Two real daemons on one Mac, from pairing to removal over the TLS listener, with
  a restart of each in the middle of a run (about 35 seconds, macOS; `--crash`
  kills them instead). It announces a worker on the network while it runs:

  ```bash
  cargo build -p ottod
  OTTO_E2E_BIN="$PWD/target/debug/ottod" node scripts/test-remote-work.mjs
  ```
