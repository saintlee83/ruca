# ruca

<img src="packaging/ruca-logo.png" alt="Ruca logo, a white crab on a black background" width="160">

Ruca is a standalone IDE that reimplements Orca in Rust. The native desktop app and CLI share projects, worktrees, and sessions. Phones and other computers can browse paired hosts. The application logic is written in Rust. The mobile apps use Java and Swift to connect it to the system WebView, secure storage, and deep links.

Ruca uses commit `5340578cddee7aae140a9008ab41160cca1fd015` of Orca 1.4.214 as its baseline. The project draws on the upstream source and protocol and has its own Git history and Cargo workspace. The `orca/` directory in the original working copy serves as an upstream reference. A fresh clone can build and test without it. [Upstream source](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015) · [MIT license](LICENSE)

The desktop and mobile launchers and the web client use the same Ruca logo. [Logo source](packaging/ruca-logo.png)

For headless development, run `cargo backend-test` to test and `cargo backend-release` to build the CLI, host, session tools, and cloud services. [Rust build guide](BUILD.md) · [CLI for Git, reviews, issues, and plugins](crates/ruca-cli/README.md)

Use `ruca migration verify` to check RPC requests exported from a legacy orcad v1 migration, then run `ruca migration apply` to import them into the local catalog. [Offline catalog migration](docs/legacy-migration.md)

## Run Ruca

Ruca development uses Rust 1.95, Cargo, and the system linker. Git worktree features require the Git executable. On macOS, install Xcode Command Line Tools.

```sh
cargo run --locked -p ruca-desktop
```

Add a project in the desktop app and select a workspace in the left sidebar. **Add project** takes a folder, clones a Git URL, or starts an empty repository at a path that does not exist yet, and a folder dropped on the sidebar is added too; a project's menu sets its name, the branch new worktrees start from, and a formatter that runs over a file of the patterns it is given when the file is saved by hand, and the sidebar's workspace options filter the list and sort it by name, by agent activity (workspaces that want attention first, then those at work), or in the order the open project's cards are dragged into, always with pinned workspaces first. A worktree given a parent from its card's **Parent & Children** menu, or created there with **New Child Worktree**, sits indented under it. A card shows the number of the open GitHub pull request that offers its branch and lists the agents running in its terminals; a project is marked with its two letters on a tile of its color, as in Orca. Open a file from the **Explorer** tree in the right sidebar to edit it in a tab; a file opened another way is shown in the tree, with its folders unfolded. The tree's header and row menus create, rename, move, duplicate, and trash files, and the window follows changes other programs make in the workspace. Go to File finds a file by name, and **Search** lists the lines that hold a text. The editor has find and replace, line numbers, and a rendered preview for Markdown, and a PNG or JPEG opens as a picture. The status bar names who last changed the line under the cursor. **Source control** lists staged and unstaged files, stages, discards, and commits them, switches and creates branches, merges and rebases, and fetches, pulls, and pushes; when a merge or a rebase stops on a conflict it offers to continue or abort, and a conflicted file's row marks it resolved, keeps it, or keeps it deleted. The **Changes** tab shows the patches in one column or side by side, and the branch's history, or every branch as a graph with the lanes between their commits; F7 and Shift+F7 step through the changes of a diff. A secondary click on a line of the working tree's diff takes a note, and the notes are pasted at the prompt of a running terminal. On the **New session** page or from the **+** button of the tab strip, click **New Terminal** or an installed agent to run it in a terminal tab. The same menu opens **Chat**, **New Browser Tab** and **Changes**. The sidebar's **Search** row opens the jump palette, **Tasks** lists the open issues of a GitHub.com origin, searchable, where **Start** begins a worktree from one with the issue as an agent's first prompt, and **Automations** runs a saved prompt in the workspace every so many minutes, hours, days or weeks while the app is open. The board button at the sidebar's foot opens **Board**, which sets every project's workspaces in a column per status and moves a card by dragging it; tabs can be dragged, closed in bulk from their menu, and reopened. **Split right** and **Split down** in a pane's bar add panes to that tab, and **Show beside** in a tab's menu sets any tab on the right of the front one, such as a file or the changes beside a terminal. In a terminal, find searches the output, and a path or web address opens on click with the command key held. A dot on a terminal tab and on its workspace card shows a session that is printing, or one that finished while out of sight. An ended pane restarts its command, and the status bar shows the processor share and memory of the workspace's sessions. A secondary click on a pane, or on its bar, expands the pane over the tab, equalizes the pane sizes, clears the pane, or gives it a title; on the pane it also copies, pastes, selects all, and splits. A tab's menu moves the tab and renames a terminal tab, and the menu of a workspace, a project or a file opens it in VS Code, Cursor or Zed when their launchers are installed. A pane that goes quiet while the window is in the background raises a desktop notification on macOS and Linux. **Ports** lists what the workspace's processes listen on and opens an entry in the browser. **Checks** lists the checks of the open GitHub pull request that offers the workspace's branch, and opens a check's page. **Settings** is laid out as Orca's, a section at a time under its group headings, with a search over them. It sets where new worktrees go and whether each project gets a folder there, a branch prefix, the terminal's cursor shape, copy on select and scrollback rows, System, Light or Dark appearance, preview tabs for browsed files, and which notifications are shown: a finished task, a terminal bell, or none; a workspace's card can mute its own. Quick commands and the terminal font size are set there, and it also lists the keyboard shortcuts, gives a command the keys pressed for it, and shows the profile's activity totals, and checks Git, the GitHub token, the tools the open workspace needs, and the free disk space. **New worktree** asks which program its first terminal runs, and shows the setup script of the project's `orca.yaml` with the option to run it first. **Settings** chooses which installed agents the menus offer, which one is the default, and the arguments each is started with, such as a model or a permission mode, and turns on saving files a second after the last edit and wrapping long lines. The app reopens on the workspace used last and remembers its sidebars and each workspace's tabs, split panes, and open files in `desktop.json` in the profile.

The CLI uses the same project list. These commands create a branch and checkout in the current repository and inspect its changes. Use a path such as `../ruca-demo` that does not exist yet. If you omit `--path`, Ruca creates the checkout in its data directory.

```sh
cargo run --locked -- repo add --path .
cargo run --locked -- worktree create --repo . --name feature/demo --path ../ruca-demo
cargo run --locked -- worktree list --json
cargo run --locked -- changes --worktree ../ruca-demo --diff
cargo run --locked -- exec --worktree ../ruca-demo -- git branch --show-current
cargo run --locked -- agent installed
```

Register a plain directory with `repo add --kind folder --path <path>`. Run `worktree current` to find the innermost workspace that contains the current directory. The `repo remove --repo <path>` command unregisters a project and preserves its files and branches. Launch an installed agent in the terminal with a command such as `agent launch --agent codex --worktree <path>`. See `cargo run -- --help` for CLI options.

Ruca stores registrations in `ruca/projects.json` under the operating system's user data directory. Set `RUCA_HOME` to an absolute path to use a separate profile. When the legacy `orca-rust` profile is the only existing profile, Ruca continues to use it. Ruca accepts the legacy `ORCA_RUST_HOME` variable and gives `RUCA_HOME` precedence. To import local project paths and display names, save the output of `orca repo list --environment local --json` and run `cargo run -- repo import --file <file>`. The importer skips remote entries and deduplicates repeat imports. If validation of a local path fails, it preserves the full registration list.

The relay, push gateway, connector wake service, and terminal use `RUCA_RELAY_*`, `RUCA_PUSH_*`, `RUCA_WAKE_*`, `RUCA_TERMINAL_WINDOWS_SHELL`, and `RUCA_OMP_FRESH_CONFIG`. Ruca reads each legacy `ORCA_` setting when its corresponding `RUCA_` setting is absent.

## Projects and editor

Open multiple UTF-8 files from **Explorer** and edit them in separate tabs. Buffers remain open when you switch folders or tabs. When you leave the workspace or close the app, you can save or discard each modified file. The editor colors code by file type up to 64 KiB and supports up to 1 MiB per file and 512 entries per directory. It detects file replacement and external edits during save and preserves the buffer on conflict. A process that ignores the operating system lock can still write between the final check and replacement.

**Changes** shows local diffs, unstaged, staged, or all of a branch's changes since it left its base, open PRs from a GitHub.com origin, and each PR's diff, checks, reviews, and line comments. **New pull request** offers the checked-out branch as it is on GitHub, which needs a token with write access. Public repositories are available without signing in, within the 60 requests an hour GitHub allows an address that does not; a pull request with its checks and reviews takes several. Reading private repositories requires `GH_TOKEN` or `GITHUB_TOKEN` with read access. On macOS, **Browser** shows an HTTP(S) address as a page inside the tab, with back, forward, and reload, and links from a terminal, the ports list, or a pull request open there; the page hides while a menu or a dialog lies over it, and it takes the keyboard until the window is clicked again. **Open in a window** and the other platforms launch a separate native WebView window. Either way the page is private and saves nothing. In **Chat**, a turn shows how long the agent worked and, unfolded, the files it read and edited and the commands it ran; the composer picks the model for Claude and Codex and attaches up to four PNG or JPEG pictures. The right sidebar's **Agents** lists the workspace's conversations and searches inside them. A chat can be given Orca's permission modes, Ask for approval, Accept edits or Full access, which become each agent's own switches. On macOS the status bar's coffee cup keeps the computer awake always or while an agent works. A project's settings hold its sparse checkout presets, which Create worktree offers, and show the setup and archive scripts of its `orca.yaml`; projects can be put in groups, and **Import repositories from folder…** adds every repository under a folder as a group. Linux builds require the WebKitGTK 4.1 development packages. Windows requires the WebView2 Runtime.

```sh
ruca pr list --worktree .
ruca pr diff 42 --worktree .
ruca worktree archive --worktree ../ruca-demo
ruca worktree list --archived
ruca worktree restore --worktree ../ruca-demo
ruca profile import --file /path/to/orca-data.json
```

Archiving a worktree hides it from the active list and preserves its files, branch, and sessions. The CLI, desktop app, and remote host reflect the same state. The upstream profile importer transfers local project and folder names and the archive state of linked worktrees still on disk. It reports remote entries, missing paths, and the number of archived folders. Upstream account credentials are excluded from the import.

In **Settings**, choose **Install theme pack…** to select a theme pack directory in the upstream `orca-plugin.json` v2 format, then apply a theme from **Theme**. Ruca stores installed packs and the selection in its profile. The CLI commands are `ruca plugin install --path <directory>`, `ruca theme list`, and `ruca theme use --id <pack>/<theme>`. Install executable v2 plugins from the CLI to run their commands and events and give them private storage. [Plugin commands and permissions](crates/ruca-cli/README.md)

## Terminal, chat, and bots

Terminals run as background PTYs for each workspace. Reopen the desktop app or attach from another CLI to reconnect to the same session. Recent output and the last screen remain in a local, user-private SQLite store. **Chat** submits turns to an installed Codex, Claude, Gemini, or OpenCode CLI and stores the response and provider session ID. A message written while a turn runs is queued, listed above the composer until it is sent or removed, and sent when its turn comes while the chat is on screen. Bots support manual runs, fixed intervals, time zone-aware schedules, and event triggers. The `ruca-session scheduler` command claims and runs saved jobs. [Session, chat, and bot commands and retention](crates/ruca-sessions/README.md)

## Remote hosts and mobile

`ruca-host` exposes status, projects, and worktrees and exchanges mobile invitations. In an explicitly shared workspace, the remote CLI can read files and terminal output. It can save UTF-8 files with edit access after checking the signature captured at read time. Creation grants let it add files and folders while preserving existing entries. For a direct connection, use `ruca-remote status --pairing-file <link-file>` or select the link in **Remote runtime**. OpenSSH connections use a loopback link issued by the host and an existing SSH alias. Saved environments verify the original host key. Install or update signed headless tools on registered Linux guests. Add `--start --pairing-out ./private/new.link` to `ssh-prepare` to run the verified host for the SSH session and capture a new pairing link. [Host setup and device revocation](crates/ruca-host/README.md)

```sh
ruca environment add work --pairing-file /private/work.link --ssh my-work-host
ruca environment inspect work repositories
ruca-remote --environment work ssh-prepare --feed ./signed-feed.json --public-key ./publisher.pub
ruca-remote worktrees --ssh my-work-host --pairing-file /private/work.link
```

The Android and iOS apps share Rust code for pairing and queries. Save up to 32 hosts and switch between, rename, or remove them. An invitation link connects directly to the host or through its assigned relay cell. When the host enables `--share-activity`, phones can see terminal status and chat providers for registered workspaces. Android stores credentials in Android Keystore, and iOS uses Keychain. [Mobile build and usage](crates/ruca-mobile/README.md)

Enter the runtime link in **ruca Web** to view host status, projects, worktrees, and shared activity. Browse worktree files and save UTF-8 files when you have edit access. The connected tab keeps credentials in memory. [Build and run the web client](crates/ruca-web/README.md)

## Cloud services and packages

Relay ingress terminates TLS and forwards signed requests. The relay director stores cell assignments for each host, and each cell relays host control connections and mobile data connections. The connector wake service verifies signed notifications and delivers them to authenticated subscribers over WebSocket. The push gateway registers devices, validates requests, queues sends in SQLite, and delivers through APNs and FCM. [Relay ingress](crates/ruca-relay-ingress/README.md) · [Relay edge](crates/ruca-relay-edge/README.md) · [Push gateway](crates/ruca-push-gateway/README.md) · [Connector wake service](crates/ruca-connector-wake/README.md)

Run `./packaging/package.sh` on macOS or a Debian-based system to build packages. Installers and headless tool archives go to `target/dist/`. The macOS app includes the CLI at `ruca.app/Contents/MacOS/ruca`. On Debian and RPM installations the command is `ruca`. Windows CI bundles the same native x64 executables in MSI and NSIS installers. [Platform packages and verification](BUILD.md)

After an administrator configures a release feed and public key, the desktop app and `ruca-update` can check for signed releases and download installers. [Release signing and updates](crates/ruca-update/README.md)

## Compatibility

See the [feature audit](docs/remaining-features.md) for known gaps, counting criteria, and the status of headless, shared, and app workflows.

The generated parameter catalog for the upstream baseline defines 1,159 runtime RPC names. The workflow audit counts which upstream names the Rust host dispatches and lists names unique to the fork. With an upstream checkout, run `python3 docs/runtime-coverage.py /path/to/orca` to report recognized and missing names by namespace as JSON. The table describes compatibility by user workflow. The local CLI and paired remote clients expose different sets of operations. [Upstream RPC catalog](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts) · [Rust host permissions and commands](crates/ruca-host/README.md)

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

Tests use temporary Git repositories, isolated profiles, real PTYs, OpenSSH, WebSocket and local TLS servers, and isolated provider test processes. Ingress integration tests require the OpenSSL CLI. The tests can run without live agent accounts, push credentials, or production cloud access. Transport and push tests use the pinned upstream gzip fixtures, TweetNaCl ciphertext, and push host authentication vectors. [Geist font license](crates/ruca-desktop/assets/Geist-OFL.txt)
