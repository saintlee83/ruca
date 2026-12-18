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

On macOS, closing the main window leaves Ruca in the Dock. Click the Dock icon to return to the same workspaces. Command+Q quits the desktop app. A running terminal can stay alive and reconnect when you return.

Open **Getting started** from the sidebar, **Settings → General** or the macOS Help menu. Choose a step to open its settings or start a project, workspace or browser tab. **Review setup** reopens the first-launch wizard. The optional Tasks step reports GitHub CLI status and checks the local Linear account configuration. Use Tasks to verify Linear access.

When you reopen Ruca, it checks the previous window bounds against the connected displays. If a monitor was removed, the operating system chooses a new position. Wayland controls window placement and Ruca restores only the size.

### Desktop recovery

**Settings → General → Desktop recovery** lets you save one recovery copy in your profile. The unencrypted copy contains settings, quick commands, review notes and tab locations. Save your files separately. Unwritten changes and unsent chat text stay outside the copy.

If you see **Saving stopped**, fix the reported disk or permission issue and choose **Retry saving**. If another window has already changed the desktop state, save your edited files, then reopen Ruca to load the newer layout.

If Ruca reports **Session restore failed**, you can restart after correcting the file yourself. For a damaged layout, choose **Review recovery**, select the saved copy or default settings, then confirm **Repair and restart**. Ruca checks that the files still match your selection and keeps the unreadable original in the profile. Project files and session history stay in place.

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

To reduce clutter, turn on **Hide sleeping** in the workspace list. Use **Except default branch** to keep primary workspaces visible. A folded parent summarizes the activity of its children. Expand a compact card’s **+N** row to see its other agents. Open a chat from the row menu to return to its tab, or mark it as read without opening it.

Choose **Group by → Workspace status** to organize the list by status. Drag a card to **Pinned** to keep its status, or to a status header to change it. A collapsed header leaves the order alone. If the move switches sorting to Manual, **Back** restores the previous sort. Use the card menu to make the first pin or assign a status with no visible section.

### Navigation

The sidebar’s **Search** opens the jump palette. **Go to File** searches filenames, and Explorer can search file contents. Explorer follows the active file and handles creation, renaming, moving, duplication, and deletion. Right-click a file, project, or workspace to open it in VS Code, Cursor, or Zed if its launcher is installed.

Use **Copy** on selected files or folders in Explorer, then **Paste** in the destination folder. Ruca adds a copy suffix if a name is already taken. You can paste between local workspaces. Recopy the selection if the source has changed.

You can also drag files from Explorer or a Source Control row. Drop on an editor to open the current working file in that group. Drop on a terminal pane to type the quoted path without pressing Enter. Drop on the chat input to add a file for review. Dropping on the transcript leaves the draft unchanged.

Open UTF-8 or byte-order-marked UTF-16 files in separate tabs. The editor preserves their encoding and supports files up to 4 MiB, with syntax coloring through 256 KiB. Put the caret next to a bracket and press Command+Shift+Backslash on macOS or Ctrl+Shift+Backslash elsewhere to jump to its partner. Matching uses language-specific rules for common comments and strings.

When another tool changes an edited file, choose **Compare** to see the disk version beside your draft. **Reload from Disk** offers a short **Undo** window. **Keep My Edits** keeps the draft and allows the next save, including autosave, to replace the version you just reviewed. A process that ignores the operating system lock can still write between the final check and replacement.

In a Git workspace, **Changes** compares the current buffer with the committed file, including unsaved edits. Switch between unified and side-by-side views, edit the draft, then choose **Edit** to return to your previous view. You can assign a key to **Toggle Changes View** in Shortcuts. The original side is read-only. For a deeply nested submodule, open its own worktree.

Markdown preview supports Find and a front matter toggle. Select Markdown text to add a review note. Image previews support PNG, JPEG, GIF, WebP and SVG, with size and playback limits for large images.

### Review changes

Use **Settings → Input & Editing → Diffs** to select a layout and set word wrap, the default file tree and how to show leading and trailing whitespace changes. In a combined comparison, **Show file tree**, **Collapse All** and **Expand All** adjust the current view. The original patch still determines what gets staged. Inspect the original spacing before staging a change that may include indentation.

**Source control** handles staging, commits, branches, merges, rebases and remote operations. When a merge or rebase stops, resolve individual files, then continue or abort. In **Changes**, click a file to preview the diff, double-click to keep its tab, or Alt-click to open it in the other group. Command/Ctrl and Shift still select multiple editable rows. Use F7 and Shift+F7 to step through changes. You can mark files Viewed and attach notes to a line or range.

In **Changes**, choose **Unstaged** or **Staged** to inspect local edits. Choose **All changes** to compare the branch with its base. For a GitHub.com origin, open a pull request to see its diff, checks, reviews, and line comments. **New pull request** uses the branch as it appears on GitHub and requires write access.

You can read public repositories without signing in. GitHub limits unauthenticated requests to 60 per hour per IP address, and loading a pull request with its checks and reviews takes several requests. For private repositories, configure a GitHub account or provide `GH_TOKEN` or `GITHUB_TOKEN` with read access.

### Browser

On macOS, **Browser** opens HTTP and HTTPS links from terminals, the ports list, and pull requests in a tab with back, forward, and reload controls. The page hides while a menu or dialog covers it. Click elsewhere in the window to return keyboard focus to the IDE.

Choose **Open in a window** to use a separate native WebView. Linux and Windows always use a separate window. Both modes use private browsing. Linux builds require the WebKitGTK 4.1 development packages. Windows requires the WebView2 Runtime.

### Agent chat

In **Chat**, expand a turn to see how long the agent worked, which files it read and edited, and which commands it ran. The **Agents** sidebar lists the workspace’s conversations and searches their contents. Choose **Reply** to quote a message.

Pick a model and, for supported Codex conversations, a reasoning effort. **Chat settings** controls the transcript width, font and line height. **Ask for approval**, **Accept edits**, and **Full access** map to the agent’s own permission settings. If a turn is interrupted, **Continue** can resume the latest eligible thread while keeping your unsent draft.

Choose **Attach images**, drop files or paste an image from the clipboard. Preview an image and add numbered notes before sending. Supported conversations accept up to four images totaling 8 MiB. See [chat, attachments, and profile upgrades](orca-ui-plan.md#chat-and-queued-images).

Choose **Attach files** or drop a document, then decide how to include it.

- **Use @reference** adds the workspace-relative path. An agent with file access can read the file at that location.
- **Review contents** shows the text. Choose **Include contents** to send that copy with the message and save it in chat history. An external file contributes its name and approved text. Check for sensitive information before including it.

Ruca checks the file again before sending. If it changed, review it again. Text attachments must be complete UTF-8 documents of at most 64 KiB each. Attach up to 16 files within the 128 KiB limit for the full message.

To recover unsent text between launches, enable **Settings → Chat → Remember unsent chat text**. The default is off. Ruca keeps up to 128 drafts of 64 KiB each in an unencrypted, private local database. Drafts expire after 30 days. Turning this off deletes the profile’s stored drafts and leaves the text in open composers.

Only text you type or paste is eligible. Attachments, reply selections, unfinished input-method composition and automatically generated prompts stay out of draft storage. Some recognizable credentials are filtered. Avoid typing secrets, since other sensitive text can still be saved.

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

**Settings → Plugins** manages the local profile. With a remote destination selected, **Local only** indicates that the controls still apply to this computer.

In **Settings**, choose **Install theme pack…** to select a theme pack directory in the upstream `orca-plugin.json` v2 format, then apply a theme from **Theme**. Ruca stores installed packs and the selection in its profile. The CLI commands are `ruca plugin install --path <directory>`, `ruca theme list`, and `ruca theme use --id <pack>/<theme>`. Install executable v2 plugins from the CLI to run their commands and events and give them private storage. [Plugin commands and permissions](../crates/ruca-cli/README.md)

## Terminal, chat, and bots

### Terminal application on macOS

In **Settings → Terminal → Terminal application**, choose **Ruca (built-in)** or an installed app. The picker recognizes Terminal.app, iTerm2, Ghostty, WezTerm, Warp, kitty, and Alacritty. Ruca uses its built-in terminal by default. If an app becomes unavailable, choose another app here.

Command+T, **New Terminal** in the **+** menu, and blank shells from the workspace landing page, agent picker and session history open the selected app at the workspace folder. **Open in Terminal** in Explorer uses the folder you clicked. External apps manage their own windows, shell settings, and history. To start in the requested folder, Ruca launches Ghostty with window restoration disabled and kitty with its startup session disabled. These options apply to that launch only. Startup shells, split panes, agents and restored sessions stay inside Ruca. **Terminal shell** and **Shell arguments** configure Ruca's own shells.

### Panes and tabs

In Explorer, right-click a folder and choose **Open in Terminal**. With Ruca’s built-in terminal, this starts your configured shell in that folder, using the same **Shell arguments** as **New Terminal**. If the shell is unavailable, check **Settings → Terminal**.

After saving a quick command, use its button on the tab strip to open a fresh built-in terminal in that group. Turn off **Append Enter** to review the command before running it. Agent prompts open the launch picker for review. Each group remembers its own recent command.

Use **Move Tab to Split** to place a second group on the left, right, top or bottom. Each group has a tab strip and remembers its selection. With the built-in terminal, press Command+T on macOS or Ctrl+T elsewhere to start a terminal in the active group. Clicking <kbd>+</kbd> targets the group you clicked, even if the keyboard was in the other group.

Press Escape to cancel the menu. Focus returns to the same <kbd>+</kbd> button and both groups keep their selected tabs. Press Enter to reopen the menu, then press Enter again with an empty search to start a terminal.

Double-click a terminal or standalone chat tab to edit its title. Press Enter or click away to save, or Escape to cancel. Clear the title to restore automatic naming. On macOS, Command+R edits the active tab. A terminal pane’s **Set Title…** action only affects that pane. A preview file becomes permanent on the first double-click. Double-click its title again to rename the file.

Use **Split terminal right** or **Split terminal down** for multiple shells in one tab. The new pane starts in the directory reported by the shell, when available. Even if that directory is another project's root, the pane stays in its original workspace. Reopening the other project won't add a second copy of the same live session.

Drag a divider to resize panes or tab groups. Ruca restores the proportions, active pane and expanded state after a restart. If the window is too small, Ruca limits the size until more space is available. The pane menu can expand a pane, equalize pane sizes, clear the terminal or rename it. **Show Beside** keeps a second tab visible without moving it to a separate group.

When you switch back to a chat, you can continue typing at the previous cursor position. Finish composing a character in the terminal before switching panes if you want to keep it. Ruca cancels unfinished terminal input when the pane loses focus.

Reopen a closed tab with Command+Shift+T on macOS or Ctrl+Shift+T elsewhere. Reopening a closed terminal starts a fresh shell. Its previous command and output stay out of the new shell. [Settings and tab workflows](orca-ui-plan.md#settings-and-tab-workflows)

A busy pane asks for confirmation before closing. Cancel returns to the same pane. **Stop and close** or **Stop agent** affects the selected session. If a full-screen program left the cursor hidden or the mouse in application mode, choose **Reset Terminal** to recover the normal grid while keeping the shell and scrollback. For an older worker, the reset applies to the current view only.

**Copy Tab ID** copies a structured reference. In a pane’s menu, **Copy Terminal ID** identifies its PTY and **Copy Pane ID** identifies that pane within its tab. **Copy Session ID** appears when Continue in CLI supplied a verified provider session ID. **Copy Context** copies a bounded tail of rendered output, including up to 800 rows of history. Check for private text before sharing.

### Terminal fonts and colors

In **Settings → Terminal**, leave **Font family** empty for JetBrains Mono or enter an installed family such as Fira Code. **Font ligatures** defaults to **Auto** for supported coding families. Choose **On** to try another font’s OpenType substitutions or **Off** to draw operators separately. The preview uses the same grid as the terminal. Copying or editing `=>` still operates on two characters.

The bundled Symbols Nerd Font Mono supplies missing prompt icons, including Apple, Linux and the clock. In Powerlevel10k, the **os_icon** segment follows the operating system of the shell. Its position depends on the left and right prompt element lists in your Powerlevel10k configuration. The **time** segment has its own clock icon. A remote shell may show a different operating system.

Open a fresh terminal after updating Ruca to pick up its color environment. The built-in terminal advertises xterm-256color and true color. If Claude or Codex still opens in monochrome, check whether your shell startup files or the tool’s own settings disable color. External terminal applications use their own profiles.

**Settings → Terminal → Scrollback rows** applies immediately to all Ruca panes. Choose 5k, 10k, 25k, 50k or **Custom**. Commit a custom value from 1,000 to 50,000 with Enter or by moving focus. Lowering the limit discards older rows in the view. Raising it provides room for future output.

Use the terminal’s **Paste** action, or Command+V on macOS, to insert a clipboard image. Ruca inserts a quoted path to a private PNG and displays a preview. Clipboard text takes priority when both formats are present. Removing the preview leaves the file available until the pane closes. On Windows and Linux, clipboard support depends on the available image format and desktop clipboard service. You can also drop an image file into the terminal.

### Terminal activity

Press Command+F on macOS or Ctrl+F elsewhere to find text in the current terminal. Use **Aa** for case-sensitive matches and `.*` for regular expressions. Enter moves forward, Shift+Enter moves back, and Escape returns to the pane. Each match counts separately even on the same line.

Command-click a path on macOS or Ctrl-click elsewhere to open a workspace file. Locations such as `src/main.rs:24:7`, grep context lines and Git rename summaries can take you to the source. Relative paths use the shell’s most recent valid directory report.

A dot on the tab and workspace card marks sessions producing output or finishing in the background. Restart an ended command from its pane. **Ports** lists listening processes and **Checks** opens checks for the branch’s GitHub pull request. On macOS and Linux, a pane going quiet can trigger a desktop notification while the app is in the background.

Open **Activity** to filter or group terminal and chat threads across workspaces. A terminal preview is read-only. Clearing an activity item keeps the session running.

In the operating system’s window list, **◌ Ruca** means an agent is working. **● Ruca** takes precedence when an agent rings the bell or a chat failure needs attention. The title uses just the status symbol and application name.

Click the PTY count in the status bar to open **Resource Manager**. CPU and memory measurements refresh while the panel is open and Ruca is in the foreground. Expand a project or workspace to see its individual terminals. Review the listed panes before confirming a stop, as running commands and unsaved terminal work can be lost.

Choose a notification sound during onboarding or in Settings. Selecting a preset or custom file plays a preview. Windows custom sounds use WAV files at system volume. On Linux, custom sounds and presets need pw-play or paplay.

### Tasks and automations

In **Settings → Git & Source Control → Jira issue key case**, choose **Lowercase** or **Uppercase key**. Starting a workspace from a Jira issue proposes a name and branch such as **proj-123** or **PROJ-123**. This choice only affects new suggestions. Existing branches, manually entered names and the prompt keep their spelling.

In **Tasks**, choose GitHub, GitLab, Linear, or Jira. Choose **Start** on a GitHub issue to open a worktree form with the issue as the agent’s first prompt. Review the prompt and permissions before creating the workspace. [Available actions by provider](orca-ui-plan.md#tasks)

**Automations** can run a saved prompt on a schedule while the app is open.

### Settings

Open Settings from the gear menu, or press Command+Comma on macOS. Reopening Settings clears the search while keeping your section. **Back to app** returns to the original page and restores input focus. During text composition the input method handles Enter and Escape.

**General** shows the running version and whether this build has a configured update source. Search for **Workspace directory** or **Folder per project** to open the corresponding control inside **Workspace folder**. The General breadcrumb takes you back.

On macOS, **Shortcuts → Conflicts** flags shortcuts captured by Mission Control’s desktop switches. This check uses the current layout’s unmodified digit keys. Remap the shortcut in Ruca or change the corresponding entry in System Settings.

Search settings to configure worktree locations and branch prefixes, agents and launch arguments, terminal appearance and scrollback, keyboard shortcuts, quick commands, autosave, line wrapping, preview tabs, and notifications. Each workspace can mute its own notifications. Settings also shows profile activity and checks Git, GitHub credentials, workspace tools, and available disk space. The profile stores the desktop layout in `desktop.json`.

### Agent history and handoff

Open **Agents** in the right sidebar. **View options** groups local history by project, folder or agent. Select providers, hide empty sessions, or switch between the current folder and all folders. Search uses titles when indexing is off. Enable message indexing to sort matches by relevance or newest activity. Use **Show more sessions** or **Load more matches** for the next 25 results.

Drag a conversation onto a workbench group to resume it without sending text to the underlying shell. An open conversation returns to its existing tab. A session from another folder opens in its original workspace after any unsaved changes are handled.

To pass context to another agent, open the row menu and choose **Hand off to agent**. Check the destination workspace and select an agent. **Latest status** takes the most recent 1–32 completed or imported turns, eight by default, up to 2,048 characters per message. **Full transcript** includes unfinished turns and can consume more credits. **Review prompt** prepares a local snapshot and shows what will be shared. Review the permissions and prompt before launching. **Launch chat** opens an unsent draft. Cancel discards the prepared preview.

From an eligible local Claude, Codex or Gemini conversation, **Continue in CLI** opens a managed terminal. Use **Continue in chat** or **Continue in terminal** to switch views in that pane. Messages sent from the linked chat go to the running terminal agent. **Fork Agent Session** creates a separate Git worktree and opens a bounded copy of the context as an unsent draft for review.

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
