---
id: connections
title: Connections
group: Infrastructure
route: connections
summary: One list for every saved SSH host, database, Kafka cluster and custom CLI, and the place you open them.
---

## What it's for

Connections is the hub for everything Otto can reach on your behalf. SSH
hosts, MySQL, PostgreSQL, Redis, MongoDB and ClickHouse databases, Kafka
clusters and custom command-line tools all live in one shared list with folders.
Define a host, its credentials and its SSH tunnel once, and the same profile
feeds a terminal session, the [Database Explorer](#/walkthroughs/database) and
the [Message Brokers](#/walkthroughs/brokers) viewer.

Opening a row takes you to the right tool:

- **Database kinds** open in the Database Explorer workbench, right on this page.
- **SSH and custom profiles** open a live terminal as a tab on this page.
- **Kafka clusters** open the cluster viewer as a tab on this page.

**All | Open** in the header moves between the list and what you have open.

Database Explorer and Message Brokers have no sidebar entries of their own.
You reach them from here, and the sidebar keeps Connections highlighted.

## Getting started

1. Choose a workspace and open **Connections** in the sidebar. Only the owner can create connections, except Kafka clusters.
2. Choose **New connection**. On the empty page this opens the setup dialog directly. In the header menu, choose **Database…**, **SSH host…** or **Custom CLI…**.
3. If you see the kind picker, choose a kind such as **MySQL** or **PostgreSQL**, or use **Paste a connection URI** and choose **Continue**.
4. Enter a name, choose an **Environment** (`dev`, `staging` or `prod`) and fill in the fields for your connection. Check the kind before saving. You can’t change it later.
5. Expand **More options** for **Section** and **Read-only**. For a database behind a bastion, turn on **SSH tunnel** here.
6. For a database or SSH host, choose **Test** to check the unsaved settings. If it fails, review the details above the buttons.
7. Choose **Create connection**. A new database opens in the workbench. SSH and custom profiles stay in the list until you open them.

For Kafka, choose **Add a Kafka cluster** on the empty page or **New connection → Kafka cluster…** in the header. See [Message Brokers](#/walkthroughs/brokers).

## Everything it can do

### Find and organize connections

- Type a name, host, kind, environment or section path in **Search connections**. Use ↑ and ↓ to highlight a match. Check the target below the search field before pressing Enter to open it.
- On a phone or tablet, tap **Details** on the highlighted search result to inspect it without connecting. With a keyboard, move from the search field to **Details** with Tab, then press Enter. Closing the sheet keeps your place in the list.
- Pick an environment beside the search field. Use **More filters** next to it to narrow the list by kind or section. Clear a filter with the × on its chip. If nothing matches, **Clear** resets both the search and filters.
- Choose **Pin** in the details pane or **⋯ → Pin to top** on a row. Pinning a profile affects the shared list. Pinning a Kafka cluster applies to this device.
- Choose **New connection → New section…**. In a section's **⋯** menu, choose **Add sub-section…**, **Rename…** or **Move into**. Choose **Top level** to move a nested section out of its parent.
- In a profile or cluster's **⋯** menu, choose **Move to section** and pick a destination. **Ungrouped** takes it out of its current section.
- You can also drag a section's heading, or a Kafka cluster's row, onto another section. Drop it on **Ungrouped** to move it back out. **Open now** and **Pinned** take no drops.
- **Delete…** on a section removes its sub-sections too. Their connections move to **Ungrouped**.

### Opening things

- Click or tap a row once to open it. Use its info button to inspect the target and last check without connecting.
- **Open now** comes first, then **Pinned**, then your folders. Each connection is listed once. A row says when you last used it, how long it has been connected, or why its last test failed. For a list by last use, choose **More filters → Sort by → Last used**. Press `/` to search, ↑ or ↓ to select and Enter to open.
- Use **All connections** to return from the workbench. Use the search button beside **Open** to list **Open sessions**, then choose a session to resume it. **Current** marks the active target. **Draft** means a query differs from its saved or last run text. The highlighted search result can be a different profile.
- **Tabs.** Database connections, Kafka clusters and terminals share one tab
  strip. A tab shows its folder name, a spinner while connecting and a red dot
  if the connection failed.
- Closing a terminal tab ends its session on the daemon.
- Open workbench tabs are restored when you come back, even after switching
  workspaces.
- **Right-click a database or SSH row** or use its **⋯** menu. Available actions depend on the profile and your access.
  - Choose **Show details** to inspect the profile or **Test** to check the connection.
  - Choose a client command such as **Copy as psql** to copy it for a terminal. **Copy connection URI (no password)** copies the address.
  - For a database, choose **Open** for the workbench or **Open beside agents (split)** to work alongside an agent. The desktop app also offers **Open in New Window**.
  - For SSH, choose **Open terminal** or **Browse files (SFTP)**.
  - Manage profiles with **Edit**, **Duplicate without password**, **Move to section**, **Access…** or **Delete…**.
- **Right-click a Kafka row** for **Open**, **Show details**, **Test**, **Edit…**, **Move to section** and **Remove…**.

### The connection form

- **Name** and **Section** (pick a folder, or **＋ New** to create one inline).
- **SSH:** host, port, user and jump host. Leave the user empty to let `ssh`
  resolve it from `~/.ssh/config`, or fall back to your local username. You
  can also set an identity file (with a file picker).
- **MySQL, PostgreSQL, Redis and ClickHouse:** host, port, user and database.
  Redis asks for a DB index instead of a database.
- **MongoDB:** one connection string. `mongodb+srv://` works. When you save,
  the password moves into the Keychain and the string keeps `{secret}` in its
  place.
- **Custom:** a command template such as `psql -h {host} -U {user} {db}`.
  `{secret}` is filled in from the Keychain when the command runs.
- **Timezone** (MySQL, PostgreSQL and ClickHouse): the session time zone.
  The default is UTC.
- **TLS / SSL** (database kinds): choose Disabled, Preferred or Required. You
  can also turn off **Verify server certificate**, and set a CA certificate,
  client cert, client key and server name (SNI).
- **SSH tunnel** (database kinds): tunnel host, port, user and identity file.
  The Database Explorer uses it to reach a database through a bastion.
- **Connect via SSH** (jump host + identity): wraps a database CLI terminal
  through a bastion.
- **First command:** text typed into the terminal right after the client
  connects, for example `USE app_db; SHOW TABLES;`.
- **Test** checks the current settings without saving them. It appears in
  database and SSH forms. On a saved profile, **⋯ → Test** checks the saved settings.

### SFTP file browser (SSH only)

- Right-click an SSH row and choose **Browse files (SFTP)**. The browser opens
  in your remote home folder.
- Click a folder name to open it. Use the breadcrumb, **Up one folder** or **Go to folder** to change folders. **Refresh** reloads the listing.
- **Filter this folder…** narrows the current listing.
- **View** a text file up to 1 MiB. Larger files are marked as truncated.
- **Download** to a folder on this Mac, **Upload** a file from this Mac, and
  use **New folder**, **Rename** and **Delete** (a folder must be empty to
  delete it).
- Every transfer shows its progress, byte count and elapsed time, with a
  **Cancel** button. A download never overwrites an existing local file.

### Import and export

- Choose **Import from another tool…** on the empty page or **More actions → Import connections…** in the header. Choose an installed tool or **From a file…** for a supported export.
- Check the preview and choose **Create new**, **Update existing** or **Skip** for each row. When updating, check the destination profile. Updates keep its existing password.
- For new profiles, review the Keychain checkbox if the file includes passwords. It starts checked. Clear it to leave passwords out. Otto prompts for missing passwords after import.
- **More actions → Export connections…** opens **Settings → Backup & restore**. Find **Export connections** there. It
  writes JSON, CSV or a format a database app can import, for all workspaces
  or selected ones. Saved passwords are included only if you tick
  **Include saved passwords and credentials**.

### Access and sharing

- **⋯ → Access…** opens per-connection rules for shell, SFTP
  read and write for SSH, and browse, query, export and change operations for
  databases.
- **Duplicate without password** copies a profile's settings and protection
  flags, but not its password or access rules.

### Used elsewhere

- **Network profiles.** In **New session**, a network profile forwards chosen
  TCP endpoints through a saved SSH connection. The agent or shell gets
  `127.0.0.1` addresses and `OTTO_TUNNEL_<NAME>_HOST` / `_PORT` variables.
  Each profile has 1–8 endpoints.
- **Agents.** Agents can list your saved connections through Otto's MCP tools
  (`list_connections`), subject to the same access rules.

## Keyboard shortcuts

| Keys | Action |
| --- | --- |
| `⌘B` | Hide or show the Tables pane in the database workbench |
| `↑` / `↓` | Highlight a search result |
| `Enter` | Open the highlighted connection |
| `Esc` | Clear the search text |
| `Enter` | In **Paste a connection URI**, fill the form from the URI |
| `⌘L` / `⇧⌘G` | Enter a folder path in the SFTP browser |
| `Enter` | In the SFTP browser, open the selected folder or preview a text file |

See [Keyboard shortcuts](#/walkthroughs/keyboard-shortcuts) for the global
keys.

## Tips and limits

- **Who can do what.** Connections appears when you have the Connections or
  Database feature.
- Editors can add Kafka clusters and sections.
- Only the owner (root) can create or import other connections, test unsaved settings or
  change credentials, host settings and environment. Users granted
  configure access can still rename a profile or move it between folders.
- Opening an SSH or custom terminal needs the connection's `shell` access.
  The SFTP browser needs SFTP read, plus SFTP write to change files.
- **Secrets stay in the macOS Keychain.** Otto's database only holds a
  reference. Deleting a connection deletes its Keychain secret too.
- **Production and read-only.** In the Database Explorer, `prod` connections
  block writes and schema changes until you confirm, and read-only
  connections refuse them outright. These flags don't restrict a terminal
  session.
- **SSH uses your own setup.** Otto runs the system `ssh` and `sftp`, so your
  ssh-agent, `~/.ssh/config` and `known_hosts` apply. There's no SSH password
  prompt. A key file must be private (`chmod 600`) or `ssh` ignores it.
- **Tunnels need forwarding on the bastion.** If `sshd` sets
  `AllowTcpForwarding no`, tunnels fail straight away with "administratively
  prohibited". Allow forwarding on the bastion.
- **Terminal warnings.** If the form warns that a terminal client may expose a password, review the warning before opening that terminal.
- **ClickHouse ports.** Use the HTTP interface: 8123, or 8443 with TLS. The
  native ports 9000 and 9440 aren't supported.
- **Client tools.** Terminals need the client binaries on your `PATH`: `ssh`,
  `sftp`, `mysql`, `psql`, `redis-cli`, `mongosh` or `clickhouse-client`.
- **SFTP uses this Mac's disk.** Downloads and uploads read and write the disk
  of the Mac running the daemon, even when you're using Otto remotely.
  Transfers don't resume after a daemon restart.
- **URI paste.** Unsupported URI options are listed in a warning instead of
  being dropped silently.

## Related

- [Database Explorer](#/walkthroughs/database)
- [Message Brokers](#/walkthroughs/brokers)
- [Agents](#/walkthroughs/agents)
- [Settings](#/walkthroughs/settings)
- [MCP](#/walkthroughs/mcp)
- [Keyboard shortcuts](#/walkthroughs/keyboard-shortcuts)
