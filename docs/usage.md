# Ruca user guide

[Overview](../README.md) · [Build guide](../BUILD.md) · [CLI reference](../crates/ruca-cli/README.md)

## Run Ruca

From the repository root, use Rust 1.95, Cargo, and a system linker. Git worktrees also require Git. On macOS, install the Xcode Command Line Tools. [Build guide and platform prerequisites](../BUILD.md)

```sh
cargo run --locked -p ruca-desktop
```

1. Choose **Add project** to open a folder, clone a Git repository, or initialize a repository at a new path. You can also drop a folder onto the sidebar.
2. Select a workspace in the left sidebar. Open a file from **Explorer** on the right, or choose **New workspace** to work on a separate branch.
3. A first visit to an empty workspace opens one shell. Use <kbd>+</kbd> in either group to open a terminal, installed agent, chat, browser or Markdown note there. Ruca restores the last workspace and its selected tabs, panes and open files. A workspace you left empty stays empty.

### If Ruca closes unexpectedly on macOS

Check recent desktop events in the macOS system log with this command.

```sh
/usr/bin/log show --last 30m --style compact --predicate 'process == "ruca-desktop" AND eventMessage BEGINSWITH "Ruca lifecycle "'
```

`window close accepted` means Ruca allowed the window to close. Command-Q can reach `shutdown callback` without a later `returned normally`. A `panel panic caught` event means Ruca handled the failure inside a panel. If the events stop abruptly, compare their timestamps with Crash Reports in Console. The last event alone cannot establish the cause.

### Use the CLI

The CLI uses the same project list. These commands create a branch and checkout in the current repository and inspect its changes. Use a path such as `../ruca-demo` that does not exist yet. If you omit `--path`, Ruca creates the checkout in its data directory.

```sh
cargo run --locked -- repo add --path .
cargo run --locked -- worktree create --repo . --name feature/demo --path ../ruca-demo
cargo run --locked -- worktree list --json
cargo run --locked -- changes --worktree ../ruca-demo --diff
cargo run --locked -- exec --worktree ../ruca-demo -- git branch --show-current
cargo run --locked -- agent installed
```

For headless development, `cargo backend-test` runs the tests and `cargo backend-release` builds the CLI, host, session tools, and cloud services. [Rust build guide](../BUILD.md) · [CLI commands](../crates/ruca-cli/README.md)

Register a plain directory with `repo add --kind folder --path <path>`. Run `worktree current` to find the innermost workspace that contains the current directory. The `repo remove --repo <path>` command unregisters a project and preserves its files and branches. Launch an installed agent in the terminal with a command such as `agent launch --agent codex --worktree <path>`. See `cargo run -- --help` for CLI options.

### Profiles and migration

Ruca stores registrations in `ruca/projects.json` under the operating system's user data directory. Set `RUCA_HOME` to an absolute path to use a separate profile. When the legacy `orca-rust` profile is the only existing profile, Ruca continues to use it. Ruca accepts the legacy `ORCA_RUST_HOME` variable and gives `RUCA_HOME` precedence. To import local project paths and display names, save the output of `orca repo list --environment local --json` and run `cargo run -- repo import --file <file>`. The importer skips remote entries and deduplicates repeat imports. If validation of a local path fails, it preserves the full registration list.

To migrate from orcad v1, run `ruca migration verify` on the exported RPC requests before importing them with `ruca migration apply`. [Offline catalog migration](legacy-migration.md)

The relay, push gateway, connector wake service, and terminal use `RUCA_RELAY_*`, `RUCA_PUSH_*`, `RUCA_WAKE_*`, `RUCA_TERMINAL_WINDOWS_SHELL`, and `RUCA_OMP_FRESH_CONFIG`. Ruca reads each legacy `ORCA_` setting when its corresponding `RUCA_` setting is absent.

## Projects and editor

### Workspaces

Use a project’s menu to set its name, default branch, and format-on-save rules. Filter or sort workspace cards by name, agent activity, or manual order. Pinned cards stay first. Cards show the open PR number and active terminal agents. Use **Parent & Children** to nest worktrees or **Board** to drag workspaces between status columns. In **Create workspace**, choose the first program and decide whether to run the project’s setup script.

### Navigation

The sidebar’s **Search** opens the jump palette. **Go to File** searches filenames, and Explorer can search file contents. Explorer follows the active file and handles creation, renaming, moving, duplication, and deletion. Right-click a file, project, or workspace to open it in VS Code, Cursor, or Zed if its launcher is installed.

Open multiple UTF-8 files from **Explorer** and edit them in separate tabs. Buffers remain open when you switch folders or tabs. When you leave the workspace or close the app, you can save or discard each modified file. The editor colors code by file type up to 64 KiB and supports up to 1 MiB per file and 512 entries per directory. It detects file replacement and external edits during save and preserves the buffer on conflict. A process that ignores the operating system lock can still write between the final check and replacement.

The editor supports find and replace, line numbers, Markdown previews, and PNG and JPEG viewing. The status bar identifies the last author of the current line.

### Review changes

**Source control** handles staging, commits, branches, merges, rebases, and remote operations. When a merge or rebase stops, resolve individual files, then continue or abort. In **Changes**, view diffs inline or side by side, use F7 and Shift+F7 to step through changes, or open the branch history and commit graph. Right-click a changed line to add a review note for a running terminal.

In **Changes**, choose **Unstaged** or **Staged** to inspect local edits. Choose **All changes** to compare the branch with its base. For a GitHub.com origin, open a pull request to see its diff, checks, reviews, and line comments. **New pull request** uses the branch as it appears on GitHub and requires write access.

You can read public repositories without signing in. GitHub limits unauthenticated requests to 60 per hour per IP address, and loading a pull request with its checks and reviews takes several requests. For private repositories, configure a GitHub account or provide `GH_TOKEN` or `GITHUB_TOKEN` with read access.

### Browser

On macOS, **Browser** opens HTTP and HTTPS links from terminals, the ports list, and pull requests in a tab with back, forward, and reload controls. The page hides while a menu or dialog covers it. Click elsewhere in the window to return keyboard focus to the IDE.

Choose **Open in a window** to use a separate native WebView. Linux and Windows always use a separate window. Both modes use private browsing. Linux builds require the WebKitGTK 4.1 development packages. Windows requires the WebView2 Runtime.

### Agent chat

In **Chat**, expand a turn to see how long the agent worked, which files it read and edited, and which commands it ran. The **Agents** sidebar lists the workspace’s conversations and searches their contents. Choose **Reply** to quote a message.

The composer lets you pick a Claude or Codex model and attach up to four images totaling 8 MiB. Preview an image and add numbered notes before sending it. **Ask for approval**, **Accept edits**, and **Full access** map to the agent’s own permission settings. See [chat, attachments, and profile upgrades](orca-ui-plan.md#chat-and-queued-images).

### Project settings

Save sparse checkout presets in the project settings to use them in **Create workspace**. The settings also show the setup and archive scripts from `orca.yaml`. Group projects manually or choose **Import repositories from folder…** to group the repositories under one folder. On macOS, use the coffee cup in the status bar to keep the computer awake continuously or while an agent works.

### Pull requests, archives, and imports

With the [CLI installed](../BUILD.md#installers), run these commands from a registered repository. Substitute your own PR number, worktree path, and profile export.

```sh
ruca pr list --worktree .
ruca pr diff 42 --worktree .
ruca worktree archive --worktree ../ruca-demo
ruca worktree list --archived
ruca worktree restore --worktree ../ruca-demo
ruca profile import --file /path/to/orca-data.json
```

Archiving a worktree hides it from the active list and preserves its files, branch, and sessions. The CLI, desktop app, and remote host reflect the same state. The upstream profile importer transfers local project and folder names and the archive state of linked worktrees still on disk. It reports remote entries, missing paths, and the number of archived folders. Upstream account credentials are excluded from the import.

### Themes and plugins

In **Settings**, choose **Install theme pack…** to select a theme pack directory in the upstream `orca-plugin.json` v2 format, then apply a theme from **Theme**. Ruca stores installed packs and the selection in its profile. The CLI commands are `ruca plugin install --path <directory>`, `ruca theme list`, and `ruca theme use --id <pack>/<theme>`. Install executable v2 plugins from the CLI to run their commands and events and give them private storage. [Plugin commands and permissions](../crates/ruca-cli/README.md)

## Terminal, chat, and bots

### Terminal application on macOS

In **Settings → Terminal → Terminal application**, choose **Ruca (built-in)** or an installed app. The picker recognizes Terminal.app, iTerm2, Ghostty, WezTerm, Warp, kitty, and Alacritty. Ruca uses its built-in terminal by default. If an app becomes unavailable, choose another app here.

Command+T, **New Terminal** in the **+** menu, and blank shells from the workspace landing page, agent picker and session history open the selected app at the workspace folder. **Open in Terminal** in Explorer uses the folder you clicked. External apps manage their own windows, shell settings, and history. To start in the requested folder, Ruca launches Ghostty with window restoration disabled and kitty with its startup session disabled. These options apply to that launch only. Startup shells, split panes, agents and restored sessions stay inside Ruca. **Terminal shell** and **Shell arguments** configure Ruca's own shells.

### Panes and tabs

Use **Move Tab to Split** to place a second group on the left, right, top or bottom. Each group has a tab strip and remembers its selection. With the built-in terminal, press Command+T on macOS or Ctrl+T elsewhere to start a terminal in the active group. Clicking <kbd>+</kbd> targets the group you clicked, even if the keyboard was in the other group.

Double-click a terminal or standalone chat tab to edit its title. Press Enter or click away to save, or Escape to cancel. Clear the title to restore automatic naming. On macOS, Command+R edits the active tab. A terminal pane’s **Set Title…** action only affects that pane. A preview file becomes permanent on the first double-click. Double-click its title again to rename the file.

Use **Split terminal right** or **Split terminal down** for multiple shells in one tab. The pane menu can expand a pane, equalize pane sizes, clear the terminal or rename it. Ruca remembers the active pane and its expanded state in each split terminal tab. After a restart, only the selected tab receives keyboard focus. **Show Beside** keeps a second tab visible without moving it to a separate group.

Reopen a closed tab with Command+Shift+T on macOS or Ctrl+Shift+T elsewhere. Reopening a closed terminal starts a fresh shell. Its previous command and output stay out of the new shell. [Settings and tab workflows](orca-ui-plan.md#settings-and-tab-workflows)

A busy pane asks for confirmation before closing. Cancel returns to the same pane. **Stop and close** or **Stop agent** affects the selected session. If a full-screen program left the cursor hidden or the mouse in application mode, choose **Reset Terminal** to recover the normal grid while keeping the shell and scrollback. For an older worker, the reset applies to the current view only.

**Copy Tab ID** copies a structured reference. In a pane’s menu, **Copy Terminal ID** identifies its PTY and **Copy Pane ID** identifies that pane within its tab. **Copy Session ID** appears when Continue in CLI supplied a verified provider session ID. **Copy Context** copies a bounded tail of rendered output, including up to 800 rows of history. Check for private text before sharing.

### Terminal fonts and colors

In **Settings → Terminal**, leave **Font family** empty for JetBrains Mono or enter an installed family such as Fira Code. **Font ligatures** defaults to **Auto** for supported coding families. Choose **On** to try another font’s OpenType substitutions or **Off** to draw operators separately. The preview uses the same grid as the terminal. Copying or editing `=>` still operates on two characters.

The bundled Symbols Nerd Font Mono supplies missing prompt icons, including Apple, Linux and the clock. Powerlevel10k chooses the symbols for each shell. A remote shell may show a different operating system. Open a fresh terminal after updating Ruca to pick up its color environment. Shell startup files can still turn color off.

**Settings → Terminal → Scrollback rows** applies immediately to all Ruca panes. Choose 5k, 10k, 25k, 50k or **Custom**. Commit a custom value from 1,000 to 50,000 with Enter or by moving focus. Lowering the limit discards older rows in the view. Raising it provides room for future output.

On macOS, paste a clipboard image with Command+V or the terminal’s **Paste** action. Ruca inserts a quoted path to a private PNG and displays a preview. Clipboard text takes priority when both formats are present. Removing the preview leaves the file available until the pane closes. Linux and Windows support dropping image files into the terminal.

### Terminal activity

Press Command+F on macOS or Ctrl+F elsewhere to find text in the current terminal. Use **Aa** for case-sensitive matches and `.*` for regular expressions. Enter moves forward, Shift+Enter moves back, and Escape returns to the pane. Each match counts separately even on the same line.

Command-click a path on macOS or Ctrl-click elsewhere to open a workspace file. Locations such as `src/main.rs:24:7`, grep context lines and Git rename summaries can take you to the source. Relative paths use the shell’s most recent valid directory report.

A dot on the tab and workspace card marks sessions producing output or finishing in the background. Restart an ended command from its pane. The status bar shows CPU and memory use, **Ports** lists listening processes, and **Checks** opens checks for the branch’s GitHub pull request. On macOS and Linux, a pane going quiet can trigger a desktop notification while the app is in the background.

### Tasks and automations

In **Tasks**, choose GitHub, GitLab, Linear, or Jira. Choose **Start** on a GitHub issue to open a worktree form with the issue as the agent’s first prompt. Review the prompt and permissions before creating the workspace. [Available actions by provider](orca-ui-plan.md#tasks)

**Automations** can run a saved prompt on a schedule while the app is open.

### Settings

Open Settings from the gear menu, or press Command+Comma on macOS. Reopening Settings clears the search while keeping your section. **Back to app** returns to the original page and restores input focus. During text composition the input method handles Enter and Escape.

Search settings to configure worktree locations and branch prefixes, agents and launch arguments, terminal appearance and scrollback, keyboard shortcuts, quick commands, autosave, line wrapping, preview tabs, and notifications. Each workspace can mute its own notifications. Settings also shows profile activity and checks Git, GitHub credentials, workspace tools, and available disk space. The profile stores the desktop layout in `desktop.json`.

### Agent history and handoff

Open **Agents** in the right sidebar. **View options** groups local history by project, folder or agent. Select providers, hide empty sessions, or switch between the current folder and all folders. Search uses titles when indexing is off. Enable message indexing to sort matches by relevance or newest activity. Use **Show more sessions** or **Load more matches** for the next 25 results.

Drag a conversation onto a workbench group to resume it without sending text to the underlying shell. An open conversation returns to its existing tab. A session from another folder opens in its original workspace after any unsaved changes are handled.

To pass context to another agent, open the row menu and choose **Hand off to agent**. Check the destination workspace and select an agent. **Latest status** takes the most recent 1–32 completed or imported turns, eight by default, up to 2,048 characters per message. **Full transcript** includes unfinished turns and can consume more credits. **Review prompt** prepares a local snapshot and shows what will be shared. Review the permissions and prompt before launching. **Launch chat** opens an unsent draft. Cancel discards the prepared preview.

### Sessions and bots

Terminals run as background PTYs for each workspace. Reopen the desktop app or attach from another CLI to reconnect to the same session. Recent output and the last screen remain in a local, user-private SQLite store. **Chat** submits turns to an installed Codex, Claude, Gemini, or OpenCode CLI and stores the response and provider session ID. A message written while a turn runs is queued, listed above the composer until it is sent or removed, and sent when its turn comes while the chat is on screen. Bots support manual runs, fixed intervals, time zone-aware schedules, and event triggers. The `ruca-session scheduler` command claims and runs saved jobs. [Session, chat, and bot commands and retention](../crates/ruca-sessions/README.md)

## Remote hosts and mobile

`ruca-host` exposes status, projects, and worktrees and exchanges mobile invitations. In an explicitly shared workspace, the remote CLI can read files and terminal output. It can save UTF-8 files with edit access after checking the signature captured at read time. Creation grants let it add files and folders while preserving existing entries. For a direct connection, use `ruca-remote status --pairing-file <link-file>` or select the link in **Remote runtime**. OpenSSH connections use a loopback link issued by the host and an existing SSH alias. Saved environments verify the original host key. Install or update signed headless tools on registered Linux guests. Add `--start --pairing-out ./private/new.link` to `ssh-prepare` to run the verified host for the SSH session and capture a new pairing link. [Host setup and device revocation](../crates/ruca-host/README.md)

```sh
ruca environment add work --pairing-file /private/work.link --ssh my-work-host
ruca environment inspect work repositories
ruca-remote --environment work ssh-prepare --feed ./signed-feed.json --public-key ./publisher.pub
ruca-remote worktrees --ssh my-work-host --pairing-file /private/work.link
```

### Mobile and web clients

The Android and iOS apps share Rust code for pairing and queries. Java and Swift connect that code to each platform’s WebView, secure storage, and deep links. Save up to 32 hosts and switch between, rename, or remove them. An invitation link connects directly to the host or through its assigned relay cell. When the host enables `--share-activity`, phones can see terminal status and chat providers for registered workspaces. Android stores credentials in Android Keystore, and iOS uses Keychain. [Mobile build and usage](../crates/ruca-mobile/README.md)

Enter the runtime link in **ruca Web** to view host status, projects, worktrees, and shared activity. Browse worktree files and save UTF-8 files when you have edit access. The connected tab keeps credentials in memory. [Build and run the web client](../crates/ruca-web/README.md)

## Cloud services and packages

Relay ingress terminates TLS and forwards signed requests. The relay director stores cell assignments for each host, and each cell relays host control connections and mobile data connections. The connector wake service verifies signed notifications and delivers them to authenticated subscribers over WebSocket. The push gateway registers devices, validates requests, queues sends in SQLite, and delivers through APNs and FCM. [Relay ingress](../crates/ruca-relay-ingress/README.md) · [Relay edge](../crates/ruca-relay-edge/README.md) · [Push gateway](../crates/ruca-push-gateway/README.md) · [Connector wake service](../crates/ruca-connector-wake/README.md)

### Installers and updates

Run `./packaging/package.sh` on macOS or a Debian-based system to build packages. Installers and headless tool archives go to `target/dist/`. The macOS app includes the CLI at `ruca.app/Contents/MacOS/ruca`. On Debian and RPM installations the command is `ruca`. Windows CI bundles the same native x64 executables in MSI and NSIS installers. [Platform packages and verification](../BUILD.md)

After an administrator configures a release feed and public key, the desktop app and `ruca-update` can check for signed releases and download installers. [Release signing and updates](../crates/ruca-update/README.md)

## Desktop UI progress

The [desktop UI implementation plan](orca-ui-plan.md) tracks progress across 37 phases. Each task counts once, regardless of size. Partial tasks include notes on the remaining gaps.

Phase 37 covers recent changes to Orca’s desktop UI. It defers upstream changes to mobile, the `orcad` daemon, WSL, accounts and usage, pairing and relays, orchestration, and MCP. The feature audit covers current desktop, CLI, and remote capabilities. [Feature audit](remaining-features.md)

## Compatibility

See the [feature audit](remaining-features.md) for known gaps, counting criteria, and the status of headless, shared, and app workflows.

The generated parameter catalog for the upstream baseline defines 1,159 runtime RPC names. The workflow audit counts which upstream names the Rust host dispatches and lists names unique to the fork. With an upstream checkout, run `python3 docs/runtime-coverage.py /path/to/orca` to report recognized and missing names by namespace as JSON. The table describes compatibility by user workflow. The local CLI and paired remote clients expose different sets of operations. [Upstream RPC catalog](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts) · [Rust host permissions and commands](../crates/ruca-host/README.md)

| Area | Available in Rust | Examples of upstream gaps |
| --- | --- | --- |
| Git and issues | Create and clone repositories, manage groups, worktrees, sparse presets and linked issues, sync Git remotes, stage and commit, switch branches, merge, rebase and recover from conflicts, review GitHub PRs and checks, merge at a specific commit, view GitLab MR discussions, pipelines and job results, manage GitHub, GitLab, Linear and Jira issues, choose default provider accounts or repository-specific accounts, plan GitHub and GitLab review stacks, and use the Google Workspace CLI | OAuth and Keychain sign-in, merge queues and stacked PRs, and the full range of hosting-provider operations |
| Sessions and bots | Reconnect to PTYs, chat with Codex, Claude, Gemini and OpenCode, import Orca and OpenCode SQLite and provider text history, preserve OpenCode 2 branch points and parent sessions, schedule jobs, verify and deduplicate GitHub, Slack and Linear webhooks, search and export chat handoffs, manage group discussions, task boards and bot memory, approve tasks, run workers explicitly, and hand off work to a selected bot | Replay full provider history and tool calls, multi-stage delegation and bot-to-bot queries, and event intake from providers such as Gmail |
| Remote hosts | Direct, SSH, WSL guest, and relay connections, catalog queries, invitations and revocation, file and folder creation, content and path search, binary chunk reads, conditional text saves, Git status, refs, history, branch or commit comparisons and blame, comparisons between HEAD, index, and working files, versioned artifact publication and withdrawal, and live JSON output, input, and resize for a selected PTY | Binary terminal multiplexing for mobile, automatic host startup on first SSH connection, native Windows WSL service validation, and guest lifecycle management |
| Plugins | v2 data themes, commands and events from ES modules in a package, installation snapshots, project reads and plugin storage, manifest defaults, and CLI or worker access to read, change, and reset settings | Full SDK permissions, Node.js modules, and UI panels |
| Cloud | Ingress, per-host drains, shared PostgreSQL assignments across directors, SQLite fencing and migration, push and wake services, and single-cell deployment on GCE | Live transfer of sessions and credentials across cells, automatic regional failover, and production cloud verification |
| Apps | Native desktop, mobile host switching, editing shared files with save-conflict handling in the web app, and attaching to and typing in existing PTYs | Upstream multi-window layouts, mobile editor and terminal, and web terminal creation and tab sync |

## Verification

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --locked --workspace
```

Tests use temporary Git repositories, isolated profiles, real PTYs, OpenSSH, WebSocket and local TLS servers, and isolated provider test processes. Ingress integration tests require the OpenSSL CLI. The tests can run without live agent accounts, push credentials, or production cloud access. Transport and push tests use the pinned upstream gzip fixtures, TweetNaCl ciphertext, and push host authentication vectors. [Geist font license](../crates/ruca-desktop/assets/Geist-OFL.txt)
