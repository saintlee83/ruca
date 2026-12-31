<h1 align="center"><img src="docs/assets/readme/ruca-macos.png" alt="" width="64" valign="middle" /> Ruca</h1>

<p align="center">
  <a href="BUILD.md"><img src="docs/assets/readme/rust.svg" alt="Rust 1.95.0" /></a>
  <a href="LICENSE"><img src="docs/assets/readme/license.svg" alt="MIT license" /></a>
  <a href="BUILD.md#desktop-prerequisites"><img src="docs/assets/readme/platforms.svg" alt="macOS, Windows, Linux" /></a>
</p>

<p align="center">
  <sub><strong>English</strong> · <a href="docs/readme/README.ko.md">한국어</a></sub>
</p>

<h2 align="center">Run coding agents in parallel Git worktrees.</h2>

<p align="center">
  Ruca is an unofficial, independently maintained Rust port of the <a href="https://github.com/stablyai/orca">Orca</a> IDE.<br />Review code beside your agent’s chat. Reconnect to the same terminal from the desktop or CLI.
</p>

<h3 align="center"><a href="#quick-start"><ins>Run Ruca</ins></a> &nbsp;·&nbsp; <a href="docs/usage.md"><ins>Read the guide →</ins></a></h3>

<p align="center">
  <a href="docs/assets/readme/hero.png"><img src="docs/assets/readme/hero.png" alt="Ruca desktop with worktrees in the sidebar, Rust code in the editor, and Claude’s file edits and test results in Chat" width="960" /></a>
</p>

## Features

<table>
<tr>
<td width="50%" valign="middle">

### Parallel worktrees

Give each task a branch and a working directory. Switch between agents without stashing your edits.

[Workspaces →](docs/usage.md#workspaces)

</td>
<td width="50%" valign="middle">
  <a href="docs/assets/readme/worktrees.png"><img src="docs/assets/readme/worktrees.png" alt="Creating a worktree from main with a first prompt for Codex" width="100%" /></a>
</td>
</tr>
<tr>
<td width="50%" valign="middle">

### Chat or terminal

Expand a chat turn to see files and commands, or run the agent’s CLI in a terminal.

[Chat](docs/usage.md#agent-chat) · [Terminal →](crates/ruca-terminal/README.md)

</td>
<td width="50%" valign="middle">
  <a href="docs/assets/readme/agents.png"><picture>
    <source media="(prefers-reduced-motion: no-preference)" type="image/webp" srcset="docs/assets/readme/agents.webp" />
    <img src="docs/assets/readme/agents.png" alt="Choosing Claude and setting its model, permissions, and launch mode" width="100%" />
  </picture></a>
</td>
</tr>
<tr>
<td width="50%" valign="middle">

### GitHub issues

Choose **Start** on an issue in **Tasks**. Review the prefilled prompt before launching an agent in a new worktree.

[Tasks](docs/usage.md#tasks-and-automations) · [GitLab, Linear, and Jira →](docs/orca-ui-plan.md#tasks)

</td>
<td width="50%" valign="middle">
  <a href="docs/assets/readme/issues.png"><picture>
    <source media="(prefers-reduced-motion: no-preference)" type="image/webp" srcset="docs/assets/readme/issues.webp" />
    <img src="docs/assets/readme/issues.png" alt="Starting a workspace from GitHub issue 48 about highlighting search results" width="100%" />
  </picture></a>
</td>
</tr>
<tr>
<td width="50%" valign="middle">

### Review changes

Compare edits inline or side by side. Click or drag over lines to add a note, then send it to an agent.

[Review workflow →](docs/usage.md#review-changes)

</td>
<td width="50%" valign="middle">
  <a href="docs/assets/readme/review.png"><picture>
    <source media="(prefers-reduced-motion: no-preference)" type="image/webp" srcset="docs/assets/readme/review.webp" />
    <img src="docs/assets/readme/review.png" alt="The same Rust change in inline and side-by-side diff views" width="100%" />
  </picture></a>
</td>
</tr>
<tr>
<td width="50%" valign="middle">

### Git history

Follow branches through the commit graph. Open a commit to inspect its diff, then stage and push your own changes.

[Git commands →](crates/ruca-cli/README.md#git-index-and-commit)

</td>
<td width="50%" valign="middle">
  <a href="docs/assets/readme/history.png"><img src="docs/assets/readme/history.png" alt="Commit graph showing the main branch and three branches with new commits" width="100%" /></a>
</td>
</tr>
<tr>
<td width="50%" valign="middle">

### Workspace bots

Choose a folder and an agent for recurring work. Start with a code review template or write your own instructions.

[Bots and schedules →](crates/ruca-sessions/README.md)

</td>
<td width="50%" valign="middle">
  <a href="docs/assets/readme/bots.png"><img src="docs/assets/readme/bots.png" alt="Configuring a code reviewer bot to use Codex in the smart-case worktree" width="100%" /></a>
</td>
</tr>
<tr>
<td width="50%" valign="middle">

### Mobile companion

Pair an iPhone or Android device to browse projects and worktrees. Enable activity sharing on the host to check terminal status.

[Host](crates/ruca-host/README.md) · [iOS and Android](crates/ruca-mobile/README.md) · [Web →](crates/ruca-web/README.md)

</td>
<td width="50%" valign="middle">
  <a href="docs/assets/readme/mobile.png"><img src="docs/assets/readme/mobile.png" alt="Projects and worktrees on a paired host in Ruca’s mobile app" width="100%" /></a>
</td>
</tr>
</table>

## Supported agents

Once installed, these agents work in **Chat** and in the **terminal**.

<p>
  <kbd>Claude Code</kbd> &nbsp;
  <kbd>Codex</kbd> &nbsp;
  <kbd>Gemini CLI</kbd> &nbsp;
  <kbd>OpenCode</kbd> &nbsp;
  <kbd>GitHub Copilot</kbd>
</p>

These work in the **terminal**. Run `cargo run --locked -- agent installed` to see which [terminal agents](crates/ruca-terminal/README.md) Ruca finds on your `PATH`.

<p>
  <kbd><img src="crates/ruca-desktop/assets/agents/cursor.png" alt="" width="16" valign="middle" /> Cursor</kbd> &nbsp;
  <kbd><img src="crates/ruca-desktop/assets/agents/amp.png" alt="" width="16" valign="middle" /> Amp</kbd> &nbsp;
  <kbd><img src="crates/ruca-desktop/assets/agents/cline.png" alt="" width="16" valign="middle" /> Cline</kbd> &nbsp;
  <kbd><img src="crates/ruca-desktop/assets/agents/goose.png" alt="" width="16" valign="middle" /> Goose</kbd> &nbsp;
  <kbd><img src="crates/ruca-desktop/assets/agents/kiro.png" alt="" width="16" valign="middle" /> Kiro</kbd> &nbsp;
  <kbd><img src="crates/ruca-desktop/assets/agents/kimi.png" alt="" width="16" valign="middle" /> Kimi</kbd> &nbsp;
  <kbd><img src="crates/ruca-desktop/assets/agents/mistral-vibe.png" alt="" width="16" valign="middle" /> Mistral Vibe</kbd> &nbsp;
  <kbd><img src="crates/ruca-desktop/assets/agents/qwen-code.png" alt="" width="16" valign="middle" /> Qwen Code</kbd>
</p>

## Quick start

Install Git, Rustup, and the [desktop prerequisites for your platform](BUILD.md#desktop-prerequisites). Run this from the Ruca repository root. Rustup selects Rust 1.95.0.

```sh
cargo app
```

1. Choose **Add project** to open a folder, clone a repository, or initialize one.
2. Choose **New workspace** for a separate Git worktree. Pick a base branch and an optional agent.
3. A new, empty workspace starts with one shell. Use <kbd>+</kbd> to open a terminal or chat in that tab group. Open **Changes** to review the diff.

After moving a project on the same drive, use [Locate moved project…](docs/usage.md#reconnect-a-moved-project) in its menu to reconnect chats and drafts. In the editor, press <kbd>F12</kbd> to [follow a definition](docs/usage.md#navigation) and <kbd>Shift</kbd> + <kbd>F12</kbd> to return. See [first push](docs/usage.md#first-push-from-a-new-workspace) for new branches created by Ruca.

Choose [Add project → Remote runtime…](docs/usage.md#check-a-paired-host-from-the-desktop) to inspect shared accounts, bot memory status or a plugin panel, or to ask the host owner to open a browser tab.

In [Tasks](docs/usage.md#tasks-and-automations), select GitHub issues or PRs from several projects. Open an existing workspace or review the starting branch and prompt for a new one. To work across repositories, [attach their checkouts to a folder workspace](docs/usage.md#folder-workspaces).

Choose **Back to app** in Settings to resume the page and input you left. Drag a divider to resize two tab groups or terminal panes. Ruca restores their proportions when you reopen the workspace. [Settings and tab shortcuts](docs/orca-ui-plan.md#settings-and-tab-workflows)

On macOS, choose a [terminal application](docs/usage.md#terminal-application-on-macos) in **Settings → Terminal**. You can open new shells in iTerm2, Ghostty or WezTerm. Split panes and managed agents stay in Ruca. Open a fresh terminal after an update to pick up the [font and color settings](docs/usage.md#terminal-fonts-and-colors).

For a local backup of settings and tabs, open [Desktop recovery](docs/usage.md#desktop-recovery) in **Settings → General**. By default, Ruca also keeps [unsent messages](docs/usage.md#unsent-messages) and [unsaved edits](docs/usage.md#unsaved-text) on this device. You can turn either option off in **Settings → Chat**.

### Try the CLI

The desktop app and CLI share a project list. Run these commands from the repository root with an unused branch name and destination.

```sh
cargo run --locked -- repo add --path .
cargo run --locked -- worktree create --repo . --name feature/demo --path ../ruca-demo
cargo run --locked -- worktree list --json
```

[CLI reference](crates/ruca-cli/README.md) · [Profiles and migration](docs/usage.md#profiles-and-migration) · [Headless builds](BUILD.md#build-targets)

## Development

Ruca builds from its own Cargo workspace. Its source and protocol baseline is [Orca 1.4.214 (`5340578`)](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015).

The 37 phases of the [desktop UI plan](docs/orca-ui-plan.md) were complete on December 30, 2026 (**562/562** tasks). The count covers the supported configurations described in that plan. The [workflow audit](docs/remaining-features.md) and [RPC inventory](docs/rpc-batches.md) track remote and provider support separately.

- [Build and test Ruca](BUILD.md#verification) or [build the offline guide](BUILD.md#build-targets).
- Learn about [terminal tabs and panes](docs/usage.md#panes-and-tabs) and [agent history and handoff](docs/usage.md#agent-history-and-handoff).
- Try the [latest desktop features](docs/orca-ui-plan.md#using-the-latest-desktop-features) or check the [feature audit](docs/remaining-features.md) for remaining gaps.
- See the [backend plan](docs/backend-plan.md), track [1,363 RPC names by batch](docs/rpc-batches.md), or [run and recover work](docs/backend-operations.md) with the local and paired CLIs.
- [Relay worker questions between hosts](docs/backend-operations.md#relay-worker-questions-between-hosts), [answer a Claude question](docs/backend-operations.md#answer-a-claude-question) or [inspect MCP configuration](docs/backend-operations.md#inspect-mcp-configuration) with separate host permissions.
- Explore [themes and plugins](docs/usage.md#themes-and-plugins), [cloud services](docs/usage.md#cloud-services-and-packages), and [signed updates](crates/ruca-update/README.md).

## License

Ruca is available under the [MIT License](LICENSE).
