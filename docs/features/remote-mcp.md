# Use another Mac’s Otto from Claude Code or Codex

Claude Code can connect directly over HTTPS on your LAN. For the paired stdio bridge used by Otto workspaces, Claude Code or Codex, see [Pair and authorize](#pair-and-authorize). These steps cover Otto’s built-in self-signed listener.

## Claude Code on a developer Mac without Otto

1. On the host, open **Settings → Daemon**. Enable the network listener on a trusted LAN and restart if prompted. Under **MCP → Tools**, enable external clients and issue each developer a scoped token. Send tokens through a secure channel.
2. Under **Settings → Daemon**, choose **Copy certificate**. Expand **Use Claude Code directly on the LAN**. Select the reachable address if several appear, then choose **Copy MCP configuration**. The current daemon supplies the public certificate and active port, even when saved settings are pending restart.
3. On the developer Mac, save the public certificate as plain text in `~/otto-lan.pem`, including the BEGIN and END lines. Compare the SHA-256 fingerprint with the host owner before using it. Run `openssl x509 -in ~/otto-lan.pem -noout -fingerprint -sha256` and ignore differences in case and colon separators.
4. In the trusted project root, paste the configuration into `.mcp.json`. If it exists, merge the new entry under `mcpServers`. Keep the literal `${OTTO_REMOTE_TOKEN}` reference. Never put a token in project files.
5. Choose **Copy zsh command** and run it from the project directory. Paste the token at the hidden prompt, approve the project server in Claude Code, then check `/mcp`. This sets `NODE_EXTRA_CA_CERTS` for the launched process. If you already use a company CA bundle, use a separate combined PEM file containing both certificates instead of replacing the company bundle.

An ordinary app update preserves the certificate. If the LAN addresses change, the daemon may reissue it on restart. Verify the new fingerprint, replace `~/otto-lan.pem`, update the URL if needed and restart Claude Code. Copying from Otto does not automatically change files on other computers.

## Pair and authorize

1. On the Mac hosting the tools, open **Settings → Daemon**. Enable the network listener only on a trusted network, restart the daemon if prompted, and find its HTTPS address and SHA-256 certificate fingerprint.
2. On the Mac running the agent, open **Settings → Remote computers**. Pair the HTTPS address. Compare the entire fingerprint with the one displayed on the host Mac before trusting it.
3. On the host Mac, open **MCP → Tools** and turn on **Let external clients use these tools**. Enable only the tools you want to share.
4. On the agent Mac choose **MCP setup** for the paired computer. Select the workspace option or a standalone client.

## Start sessions from Otto

In the desktop app, the local owner can choose **Otto workspace · Claude Code and Codex** in **MCP setup**. Select a trusted workspace. On the host Mac, choose **MCP Control Plane → Tools → Connect an external client → New token** and grant only the access that workspace needs. Paste the token into the masked field on the agent Mac and choose **Enable for workspace**. Start a new session and check `/mcp`. There is no shell export or configuration file to edit for this path.

This adds a **Direct** server to the selected workspace. The host Mac governs tool access, approvals and audit. The local MCP gateway does not intercept the calls. Other supported native agents in the same workspace may also receive this server. Otto uses its existing secret store and private launcher files. Disable or remove the entry in **MCP → External servers** before forgetting a computer. Revoke the remote token to cut off already running sessions. To change a certificate, disable the old server, verify the new fingerprint and set up the new entry.

## Start a standalone client

On the agent Mac choose **Copy configuration** to copy the server entry without its token. Then choose **Copy zsh command** and run the command in Terminal. For a single macOS **zsh** session it prompts for the token without displaying it and exports it for the client. The command looks like this, with the variable name specific to the paired computer.

```zsh
read -rs 'OTTO_REMOTE_MCP_TOKEN_0123456789ABCDEF?Remote MCP token ' && export OTTO_REMOTE_MCP_TOKEN_0123456789ABCDEF && echo
```

On the host open **MCP Control Plane → Tools → Connect an external client → New token**. Grant only the tools, write permissions and workspaces the agent needs. Copy the token when shown, paste it at the hidden prompt and press Return. This credential is separate from your browser session and local Otto token.

Keep secrets out of project files, shell history and command arguments. A shell export applies only to that shell and its children. A separately launched desktop app or managed session needs the variable supplied by its own launcher.

- **Claude Code** — copy the generated JSON into the project’s `.mcp.json`. If it exists, merge the new entry under `mcpServers` and preserve the others. Start `claude` from that project, review the project server approval and check `/mcp`. [Claude Code expands environment references in project configuration](https://code.claude.com/docs/en/mcp#environment-variable-expansion-in-mcp-json).
- **Codex** — add the generated table to `~/.codex/config.toml` or the active `$CODEX_HOME/config.toml`. Preserve existing servers. Start `codex` and check `/mcp`. [Codex forwards named variables to stdio servers through `env_vars`](https://developers.openai.com/codex/mcp/).

The generated command assumes Otto is installed at `/Applications/Otto.app`. Adjust the command path if necessary. Keep the server name, arguments and variable name together.

## Trust and troubleshooting

The local `ottod mcp-server --remote … --fingerprint …` process sends requests only to the selected origin’s `POST /api/v1/mcp/http`. It verifies the exact leaf certificate fingerprint, signature, validity and host or IP before sending a bearer token. It refuses redirects and ignores `OTTO_API_TOKEN` and `OTTO_MCP_BASE` in this mode. Pairing changes no system trust settings and needs no Node CA bundle. Tool visibility, governance, approval and audit remain on the remote Otto.

- **Server missing** — run `claude mcp get <server-name>` or `codex mcp get <server-name>` from the same project and environment as the agent. Check the active configuration directory and any client policy restricting project servers.
- **Cannot connect** — confirm the listener is running and the address is current. After a certificate change, compare the new fingerprint on the host before pairing again. Replace the old server entry with a fresh configuration and use its new variable name.
- **Access denied or missing tools** — check the token on the host, its scope, enabled tools and any profile filter. Rotating the token requires updating the environment value and restarting the client.
- **Disconnect permanently** — revoke the token on the host, remove the client configuration and clear the variable. Forgetting a computer in Otto does not revoke an independently configured MCP client.
