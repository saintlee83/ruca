# Desktop UI implementation plan

On December 30, 2026, **528 of 562 planned desktop UI tasks were complete (94.0%)**. Another 29 were partially implemented and 5 had yet to start. Each task counts once, regardless of size. These counts cover 37 phases. The original feature audit below used a different unit of measurement.

The November 30, 2026 audit grouped the user-facing features in Orca’s renderer (`ref/orca`) into 13 areas. A second reviewer checked each area against Ruca’s `orca-ui-rebuild` branch. Even a small difference in wording or layout counted as a partial match. The table records that initial audit. The numbered phases below track subsequent work.

| Area | Features | Complete | Partial | Missing |
| --- | ---: | ---: | ---: | ---: |
| Left sidebar and workspace list | 65 | 1 | 35 | 29 |
| New workspace, worktree creation and cleanup | 54 | 0 | 19 | 35 |
| Remote hosts, SSH, WSL and runtime access | 43 | 0 | 3 | 40 |
| Tabs, split panes and terminals | 62 | 2 | 34 | 26 |
| Editor, right sidebar, source control and review notes | 72 | 2 | 41 | 29 |
| Native chat and agents | 71 | 1 | 22 | 48 |
| Settings: core sections | 59 | 0 | 30 | 29 |
| Settings: integrations, agents, hosts and the rest | 78 | 0 | 13 | 65 |
| Tasks page, GitHub, GitLab and pull requests | 61 | 0 | 15 | 46 |
| Automations, bots, orchestration and activity | 59 | 1 | 14 | 44 |
| Browser pane and mobile emulator | 60 | 0 | 8 | 52 |
| Status bar, app shell, onboarding and notices | 64 | 0 | 24 | 40 |
| Skills, plugins and artifacts | 60 | 0 | 2 | 58 |
| **Total** | **808** | **7** | **260** | **541** |

## Implementation order

- Start with features visible by default, then cover features behind menus or settings. Prioritize work that can use the existing backend and run without an account or network connection.
- Plan one commit per task and group 5–15 commits per phase. Build and test each group, then check the result with an offscreen render.
- The “Open decisions” section lists work that needs a scope decision before it can enter a phase.

## Implementation phases

✓ means complete, ◐ means partially complete, and an unmarked task has yet to start. Notes on partial tasks describe the remaining gaps. Those on complete tasks name limits that Ruca cannot lift, such as what an agent program does not report, and deliberate differences from Orca. S, M, and L indicate estimated task size.

### 1. App shell building blocks

Visible everywhere and UI-only; later phases reuse toasts, confirm dialogs, keycaps and icons — 12 tasks (S 8 · M 4 · L 0)

- ✓ [M] Add a bottom-right toast stack with actions and route copy and save feedback through it — `workbench.rs error_bar, main.rs save_state, new toast.rs`
- ✓ [S] Give terminal errors a toast with Retry, Close Pane and Copy error details — `terminal.rs, workbench.rs` — Retry and Close Pane appear on the error row.
- ✓ [M] Share one confirm dialog with Don't ask again and saved skips; confirm automation delete — `controls.rs, sidebar.rs prompt_dialog, automations.rs, state.rs, settings.rs`
- ✓ [M] Catch a panicking region and show 'This part hit an error' with Retry — `main.rs, workbench.rs`
- ✓ [S] Show shortcut keycaps in tooltips and menu items — `shortcuts.rs shortcut_text, sidebar.rs, workbench.rs, right_sidebar.rs`
- ✓ [S] Draw file-type icons by name and extension in tabs, explorer, search and diff lists — `icons.rs, lucide.rs, right_sidebar.rs, search.rs, review.rs`
- ✓ [S] Add filled GitHub, GitLab, Linear, Jira, Slack, Google and Linux marks — `icons.rs` — GitLab uses the Lucide Gitlab icon, as it does in Orca.
- ✓ [S] Show a cursor-following full-path tooltip on truncated paths — `controls.rs palette rows`
- ✓ [S] Add titlebar Go back / Go forward buttons with a 50-entry history and an app-name menu — `sidebar.rs sidebar_header, step_history`
- ✓ [S] Word Expand Pane / Collapse Pane and add a titlebar Collapse pane button — `split.rs, workbench.rs`
- ✓ [M] Share a page header with Close · Esc for Tasks and Automations — `workbench.rs, issues.rs, automations.rs`
- ✓ [S] Word the empty main area as Orca's and warn when git or gh is missing — `workbench.rs contents, settings.rs diagnose`

### 2. Sidebar list chrome and project rows

The default view of the app; backend already exists for every item — 16 tasks (S 12 · M 4 · L 0)

- ✓ [S] Word the Search row, add provider icons and Hide from sidebar to the Tasks and Automations rows — `sidebar.rs sidebar_nav, state.rs, settings.rs` — Uses Orca's wording when there are no bots.
- ✓ [S] Title the ungrouped list Workspaces, toggle Expand/Collapse all and show Cmd+N on New workspace — `sidebar.rs`, `sidebar/options.rs`.
- ✓ [S] Rename the crosshair Reveal current with a flash and disabled reasons, add Jump to top — `sidebar.rs sidebar_toolbar`
- ✓ [S] Show loading and empty workspace rows, reset filters and cancel an in-progress creation — `sidebar/sections.rs`, `creation/progress.rs`. While Git writes the files, cancelling removes the new folder and branch, unless the workspace is open in Ruca. Once a hook may run, it keeps the checkout and skips the launch.
- ✓ [S] Show the Drop folder to add project overlay and Orca's drop messages — `sidebar.rs sidebar_body`
- ✓ [S] Bind Cmd+1-9, arrows, Home/End, Cmd+Shift+0 and delete-selected in the list — `shortcuts.rs, sidebar.rs step_workspace, sidebar/list_keys.rs` — The list cursor supports the arrow keys, Home, End, Enter, and Cmd+Backspace. It stays on its workspace when the list changes. The list scrolls with the marked card. A key acts only on a card in sight; for one that was scrolled away it first brings it back. Deleting needs a workspace of that project to be open.
- ✓ [S] Show hover chevron, Project actions and Create workspace buttons on project headers — `sidebar.rs project_list`
- ✓ [S] Word and flatten the project actions menu as Orca's — `sidebar.rs context_menu`
- ✓ [S] Word the Remove Project dialog and count its workspaces and terminals — `sidebar.rs Prompt::RemoveProject`
- ✓ [M] Drag project headers to reorder them or move them into groups, with a Project order option — `sidebar.rs`
- ✓ [M] Replace the filter field with a Show > Projects checklist — `sidebar.rs options popover`
- ✓ [S] Mark a project whose worktree scan failed, with Retry scan and Copy diagnostics — `sidebar.rs load_listings` — By key or right-click the mark opens a menu with Git's words, Retry scan and Copy details.
- ✓ [M] Start and list the other projects while the disk of one does not answer — `reach.rs, sidebar/listings.rs`, `ruca-workspace/src/reach.rs` — The window waits at most about a second for the last workspace, then opens without it. A silent project says so, with Retry, and keeps its rows, tabs and settings. Another workspace opens once its disk answers, and the open one can be used until then. A notification does not hold the window up either, and a project that is removed meanwhile does not open. On a slow disk the form for a new workspace offers the setup script that was last read.
- ✓ [M] Cards follow branches, commits and worktrees that agents and terminals change in Git — `sidebar/listings/looks.rs`, `sidebar/listings/git_marks.rs` — Projects that are not open are looked at when a turn or command ends there, when the window returns, and every five minutes. If a folder disappears, refreshing the list keeps its card and terminal in front until the user opens another workspace.
- ✓ [S] Add Docs, Changelog, Discord, X and Restart to the Help menu — `sidebar.rs sidebar_toolbar` — Ruca has no Discord or X destination for the menu.
- ✓ [S] Step to the next and previous workspace from the other pages and with the sidebar closed — `sidebar.rs step_workspace`, `sidebar/sections.rs listed_order` — Settings keeps the keys to itself.

### 3. Workspace cards

Cards are the main list content; all items reuse existing metadata, lineage and references — 15 tasks (S 5 · M 10 · L 0)

- ✓ [M] Dim read cards and show an optional activity summary and project chip — `sidebar/display.rs`, `sidebar/project_badges.rs`.
- ✓ [S] Show muted, detached and primary badges on cards — `sidebar.rs worktree_card`
- ✓ [M] List chat agents on cards with status, unread, overflow line and a row menu — `sidebar/agents.rs, activity/native.rs` — Workspace cards list open terminal agents and local chats with unread markers, a compact +N row and actions in the original group.
- ✓ [M] Turn the card hover into Orca's sectioned hover card — `sidebar.rs card.on_hover_ui`
- ✓ [M] Show linked issues, PR checks, notes and live ports on cards — `sidebar.rs`, `github/badges.rs`. Check rollups require GitHub access. A missing result leaves the status unknown.
- ✓ [M] Attach and remove linked reviews and issues of an existing workspace in Edit Details — `sidebar/details.rs`, `creation/lookup.rs`, `ruca-workspace references/details.rs` — GitHub items are found by number or URL. GitHub Enterprise URLs cannot be linked.
- ✓ [S] Add Show/Hide child workspaces and child agent summaries — `sidebar/lineage.rs` — Parent cards show the direct child count and roll up unread and working agents across collapsed descendants. A folded card also shows that an agent below it waits for you.
- ✓ [M] Show deletion errors with Retry, local conflicts and GitHub branch conflicts on the card — `sidebar.rs`, `review.rs`. Local conflicts open Conflict Review. A remote conflict links to the PR.
- ✓ [M] Word and complete the card context menu as Orca's — `sidebar.rs card.context_menu`
- ✓ [M] Rename in place on the card title and match the details dialog (Display Name, Notes, Enter saves) — `sidebar/details.rs, workbench.rs`
- ✓ [S] Use a searchable parent picker with eligibility rules in the card menu and create dialog — `sidebar.rs, main.rs Form::Worktree`
- ✓ [M] Drag cards to a row, status heading or Pinned and offer Back after switching to Manual — `sidebar/card_drop.rs, sidebar/sections.rs` — Workspace status adds Pinned and status header drops, edge scrolling and the Manual sorting notice. Moving into an empty section starts from the card menu.
- ✓ [S] Add an emoji picker and ':' shortcodes to name fields — `controls.rs, sidebar.rs, main.rs`
- ✓ [S] Show a trash Delete workspace button on Alt-hover that opens the delete dialog — `sidebar.rs worktree_card`
- ✓ [M] Use an Open in submenu with icons everywhere and let settings choose and add apps — `sidebar.rs open_in_menu, location_menu, settings.rs`

### 4. Jump palette, quick open and workspace board

Default-visible navigation surfaces that only read data the desktop already holds — 9 tasks (S 1 · M 8 · L 0)

- ✓ [M] Rank palette matches, show Recent Workspaces, status and See more rows — `sidebar/palette.rs, sidebar/palette/, controls.rs palette` — Words match in any order across project, workspace and branch. Single settings, typed web addresses and a project filter are included, and only commands that do something are listed. Without Orca's typo tolerance, highlighting and list of site endings.
- ✓ [M] Add Current Tab, Open Tabs and Recent Chats & Terminals sections — `sidebar/recent_tabs.rs` — The jump palette shows six recent tabs, expands the list and resolves a tab by workspace and key.
- ✓ [M] Add the Actions & Settings section — `sidebar.rs, shortcuts.rs, settings.rs`
- ✓ [S] Add Create worktree "query" and Go to project rows — `sidebar/palette.rs`
- ✓ [M] Complete Go to file: recents first, more-matches note, loading and 50,000-file notes, key hints, absolute paths — `search.rs QuickOpen` — Accepts `name.rs:42` and `name.rs:42:7`, also with a path. A file name with a colon goes first.
- ✓ [M] Show a Switch Tab overlay on Ctrl+Tab with a Tab order setting — `tabs.rs recent, shortcuts.rs, settings.rs`
- ✓ [M] Open the workspace board as a sidebar drawer with status lanes and counts — `board.rs, sidebar.rs`
- ✓ [M] Add board search, New workspace in status, pin drop and box selection — `board.rs`
- ✓ [M] Let board statuses be renamed, reordered, colored and added — `board.rs, state.rs`

### 5. Tab strip and the + menu

Daily-use workbench chrome, UI-only on top of tabs.rs — 13 tasks (S 8 · M 4 · L 1)

- ✓ [S] Show scroll chevrons and a thumb on an overflowing strip, scroll while dragging — `workbench.rs tab_strip`, `right_sidebar/tree_drag.rs` — A plain wheel scrolls the strip too. A dragged tab scrolls only the strip it is over.
- ✓ [S] Show a tab hover card with program and icon — `workbench.rs tab_buttons`
- ✓ [S] Edit a terminal or standalone chat title inline and keep it across moves and restarts — `workbench/tab_rename.rs, tabs.rs, state.rs`. A permanent file tab edits the filename.
- ✓ [S] Add Tab Color swatches — `workbench.rs, state.rs SavedTabs`
- ✓ [S] Persist pins, spare pinned tabs from closes and ask Close pinned tab? — `tabs.rs, workbench.rs, state.rs`
- ✓ [S] Match the tab menu for supported tab types, including Split terminal, Move Tab to Split, Copy Tab ID, icons and shortcut hints — `workbench/tab_menu.rs`.
- ✓ [M] Rebuild the + menu: icon row, agent rows with marks, chat and terminal rows, Agent settings — `workbench/create_menu.rs, main.rs offered`
- ✓ [M] Add the + menu Customize panel (order, hidden, reset) — `workbench.rs, state.rs`
- ✓ [L] Add the + menu search (tabs, files, URLs, agents) — `workbench.rs, search.rs, browser.rs`
- ✓ [M] Add New Markdown and Open Markdown with an untitled save-as flow — `new_markdown.rs, workbench/create_menu.rs, navigation.rs` — A new note opens for editing immediately. Its first explicit save asks for a name.
- ✓ [S] Give file tabs Orca's editor menu and Unsaved Changes prompt — `workbench.rs, navigation.rs`
- ✓ [S] Italicize preview tabs, keep on double-click, strike through deleted files — `workbench.rs tab_button`
- ✓ [M] Bind the missing tab and terminal shortcuts — `shortcuts.rs, workbench.rs` — Covers commands with default key bindings.

### 6. Split groups, panes and quick commands

Completes the workbench layout model before other surfaces open into it — 13 tasks (S 4 · M 8 · L 1)

- ✓ [L] Split the workspace into tab groups with their own strips (chat panes too) — `tabs.rs, workbench.rs, split.rs` — Supports up to two groups, side by side or stacked.
- ✓ [M] Drag tabs onto group edges to split, and drag a conversation from Agents onto a group to resume — `workbench/tab_drop.rs, workbench/agent_drop.rs` — The outer fifth of the work area splits it, and a mark over the panes shows where a tab lands, also between two tabs of the other strip. With two groups the one under the pointer takes the tab, and a group of one tab can change sides; Orca would make a third group.
- ✓ [M] Show the empty-split chooser (search, New Agent, Terminal, Browser, Markdown, Files) — `workbench.rs session_page` — The chooser is the first screen in a workspace with no tabs.
- ✓ [M] Make the pane header chromeless when untitled with drag handle and Close Pane — `split.rs pane`
- ✓ [M] Dim inactive panes and add pane opacity, divider and padding settings — `split.rs, terminal.rs, settings.rs`
- ✓ [M] Drag a pane onto another pane or out into its own tab — `split.rs, workbench/tab_drop.rs` — It lands beside, above or below the pane, on the side nearest to the pointer, or at the marked place of either group's strip.
- ✓ [S] Start a split in the focused pane's OSC 7 directory — `terminal_session.rs Titles, workbench.rs`
- ✓ [S] Target terminal menu commands at the clicked pane, including Reset Terminal, Copy Terminal ID and Copy Pane ID — `split.rs, terminal_session.rs`.
- ✓ [S] Show case and regex controls in terminal Find, count individual matches and step with Enter and Shift+Enter — `split.rs, terminal/search.rs`.
- ✓ [S] Show the Terminal exited overlay with Restart and Close — `terminal.rs show`
- ✓ [M] Restore ended sessions in the layout with restored / started-fresh lines — `main.rs restore_sessions`
- ✓ [M] Store quick commands with label, action, scope and Append Enter, with Add/Edit dialog — `settings.rs, state.rs`
- ✓ [M] Add the strip Command button and the terminal menu Quick Commands submenu — `workbench.rs, split.rs, workbench/quick.rs` — The strip's menu and Settings search the commands by name and text.

### 7. Terminal input, links and appearance

Terminal fidelity and terminal settings; UI-only except vt100 callbacks — 14 tasks (S 3 · M 7 · L 4)

- ✓ [M] Open a link action popover on plain click, with hover hint and middle-click — `terminal.rs resolve, workbench.rs`
- ✓ [S] Ask once whether terminal links open in Ruca or the system browser; add link routing settings — `workbench.rs, settings.rs, state.rs`
- ✓ [M] Add OSC 52, double/triple-click selection, middle and right-click paste and interaction settings — `terminal.rs, terminal/selection.rs, terminal/feel.rs, terminal/contrast.rs, settings.rs` — A program can copy up to 768 KiB; a larger copy shows a notice and leaves the clipboard alone. A drag past the edge selects through the scrollback, and wrapped lines follow the pane's width. Settings cover scroll speed, Scroll to bottom on input, Focus follows mouse, Hide mouse while typing, Trim indentation on copy, Color contrast, bold in bright colors, cursor opacity and image previews. Divider thickness is not a setting.
- ✓ [M] Support Option as Alt, Shift+Enter and negotiated kitty keyboard events for keys exposed by egui — `terminal/keyboard.rs, ruca-terminal/src/keyboard.rs`. Separate modifier-only, keypad and lock-key events depend on the native input backend.
- ✓ [S] Zoom the focused terminal's font with an overlay, and add UI zoom and font controls — `main.rs zoom, terminal.rs, settings.rs` — Font size changes apply to all terminals together.
- ✓ [M] Configure terminal font family, ligatures, weight, line height and cursor blinking with Block as the default — `settings.rs, terminal/fonts.rs, terminal/ligatures.rs`.
- ✓ [L] Add terminal themes with overrides and Ghostty/Kitty/Warp imports — `terminal_themes.rs, terminal_import.rs, settings.rs` — Ghostty and Kitty bring themes by name, included files, font, size, cursor and padding. A dialog shows the changes before they are applied.
- ✓ [S] Choose the terminal shell in settings — `settings.rs, workbench.rs`
- ✓ [M] Apply scrollback limits to open and new panes alongside word separators and Option as Alt — `settings/scrollback.rs, terminal_session.rs`.
- ✓ [M] Save pasted or dropped images and show them as pane chips — `terminal/image_paste.rs` — Image-only paste works on macOS, Windows and X11. Wayland support depends on the available clipboard protocol or bridge. On macOS and Linux, files copied in a file manager are pasted as quoted paths.
- ✓ [L] Blink the cursor and read OSC 9;4 progress — `terminal.rs, terminal_session.rs`
- ◐ [L] Hear what terminal programs say and ask — `terminal/links/given.rs`, `terminal/cursor.rs`, `ruca-terminal view.rs` — OSC 8 links open like printed ones and show their target. Programs set the cursor shape and get focus reports, colors and theme changes, but never the pane's own shell. Shift+click extends a selection. Open: focus, colors and the automatic cursor reset on Windows.
- ✓ [L] Show pictures that programs print with Sixel, iTerm2 inline images or kitty graphics, with Orca's **Inline images** setting — `ruca-terminal/src/pictures.rs`, `vendor/vt100/src/picture.rs`, `terminal/pictures.rs` — Animations show their first frame. Files that the output names are not read.
- ✓ [M] Open printed folders and paths of other workspaces — `terminal/links/scope.rs`, `terminal/links/paths.rs`, `workbench/printed_path.rs` — A folder is selected in the Explorer, and a path in another workspace opens there. `~/`, quoted names and names broken by the pane's edge are understood. A worker asks the disk, and the target is shown before a click counts.

### 8. New workspace dialog

The main create flow; every field reuses Store creation, refs, hooks and presets — 13 tasks (S 4 · M 8 · L 1)

- ✓ [S] Title the dialog per target, submit on Cmd+Enter with a key hint and spinner — `main.rs Form::Worktree, sidebar.rs open_worktree_form` — The sidebar shows progress in the Creating workspace… row.
- ✓ [M] Add the Project picker with recent and registered Git projects and an Add project entry — `main.rs`, `sidebar.rs`. The folder workspace dialog belongs to the selected project group.
- ✓ [M] Replace Create From with a branch-search picker and Set as default, also in project settings — `settings/worktree_base.rs, main.rs` — Project settings can pin a verified local branch, remote-tracking ref, tag or commit and return to the primary branch.
- ✓ [M] Show agent icons, a default star and a settings gear in the Agent picker — `main.rs, agent_marks.rs`
- ✓ [M] Make name and branch optional under Advanced, with the smart name field — `main.rs`
- ✓ [S] Add the Note field saved on the new workspace — `main.rs start_creation`
- ✓ [M] Show the setup source and offer one-time approval, Always trust and Wait for setup — `main.rs`, `creation/setup.rs`.
- ✓ [S] Ask Run setup · repo when starting straight from a task — `issues.rs, workbench.rs` — Starting from a task uses the setup field in the same dialog.
- ✓ [M] Add a searchable sparse preset popover and an inline preset editor with folder browsing — `main.rs, sidebar.rs`
- ✓ [S] Add Create more and an in-dialog error card with Reopen draft — `main.rs finish_creation` — Errors appear in a toast with Reopen draft.
- ✓ [L] Show a chat composer while a worktree is being created — `creation/composer.rs`, `chat/creation.rs`. Queued prompts wait for the checkout and any required setup. Unsent text remains a draft.
- ✓ [M] Name an unnamed workspace and its branch after the first prompt — `creation/naming.rs`, `creation/naming/retry.rs`, `sidebar/naming_mark.rs`, `terminal/work.rs`, `auto_name/made_up.rs` in ruca-workspace — A setting, off by default. The folder keeps its name. In a terminal, a typed prompt counts only where the agent's own reports say that it took it. After a failure the card keeps a mark with the reason, Try again and Dismiss.
- ✓ [M] Run a project's issue command in a workspace created from a GitHub or GitLab issue — `creation/issue_command.rs`, `creation/setup.rs` — Runs in its own terminal, only after the user agrees to its exact text. macOS and Linux only.

### 9. Adding projects, groups and folders

Project admission and grouping, all on existing Store functions — 7 tasks (S 1 · M 6 · L 0)

- ✓ [S] Split the Add project menu into Browse folder, Clone from URL and Create new project — `sidebar.rs`
- ✓ [M] Turn the Add project form into Orca's steps, with Open as Folder and name checks — `main.rs Form::Project`
- ✓ [M] Add several folders at once, show how far a clone is, name its folder when the name is taken, and make worktrees from a bare repository — `provision.rs`, `provision/adding.rs`, `ruca-workspace/provision/progress.rs`, `git.rs` — A bare project has worktrees only. The paired host shares those worktrees, but not the bare folder, and creates none from it.
- ✓ [M] Scan nested repositories in the background with a checklist and group naming — `sidebar.rs import_nested, job.rs`
- ✓ [M] Add group counts, Rename, Refresh, nested groups and a confirmed Delete group — `sidebar.rs project_rows` — Use New subgroup to create a nested group.
- ✓ [M] List and register folder workspaces in project groups — `sidebar/folder.rs`. Choose an existing directory or the group's registered root.
- ✓ [M] Provide Attached worktrees and per-repository Source Control for folder workspaces — `right_sidebar/folder.rs`, `folders/worktrees.rs`. A folder can attach registered checkouts within the group or directory.

### 10. Settings shell and general sections

Settings chrome and the default-visible sections that need no new backend — 15 tasks (S 5 · M 10 · L 0)

- ✓ [M] Add breadcrumb header, section descriptions, group cards and switch rows — `settings.rs, settings/layout.rs, settings/panes.rs` — Every section and the project page use bordered groups with titles, descriptions and switch rows. Search results can open Workspace folder settings directly.
- ✓ [M] Search single settings with highlight-and-scroll and Esc clears — `settings.rs`
- ✓ [S] Lay out Orca's settings groups with badges — `settings.rs GROUPS` — None of Ruca's current settings entries call for a badge.
- ✓ [M] List projects in the settings sidebar with a page per project, and word the formatter row — `settings.rs`, `settings/project.rs`, `settings/rules.rs`, `settings/scripts.rs`, `settings/worktree_location.rs`, `settings/fork_sync.rs`, `sidebar.rs` — A project's page saves with Save or when it is left. Refused edits come back when it is reopened. It has a folder of its own for new worktrees and, for a fork on GitHub, Sync now. It can have its own Source Control AI, pull request defaults, archive script, issue command and folder group setup. Open: Orca's automatic sync, environment variables and default Jira project.
- ✓ [S] Move Workspace folder into a sub-page with relative paths — `settings.rs, main.rs workspace_destination`
- ✓ [S] Add autosave delay, Format on save, final newline and EOL — `settings.rs, main.rs autosave, document.rs`
- ✓ [M] Add editor font, size, weight, line height and ligatures, word wrap default, inline blame and a blame hover card — `editor_text.rs, fonts.rs, settings.rs, workbench.rs, workbench/word_wrap.rs, blame.rs` — Font fields suggest installed fonts by the names in their files. A variable font has only its default weight, and diffs do not join operators. Lines are wrapped by default, as in Orca. With Editor word wrap off, each line is one row and the pane scrolls sideways beside the line numbers. The change view follows Diff word wrap. Option+Z or Alt+Z switches it, and Diff word wrap in a comparison.
- ✓ [M] Add the Diffs settings group — `settings.rs, diff/preferences.rs, diff/unchanged.rs` — Select the layout, wrapping, whitespace handling, default file tree and whether a file's diff folds its unchanged lines. Folded lines open whole or twenty at a time while the files of a patch fit in 2 MiB.
- ✓ [M] Split Theme into System/Dark/Light with light and dark theme pickers — `settings.rs appearance_settings, theme.rs` — The editor theme can be selected separately.
- ✓ [M] Configure sidebar tint, card layout, property rows, pinned copies, ignored files and symlink handling — `settings.rs`, `sidebar/display.rs`, `explorer.rs`.
- ✓ [M] Group, search, filter and edit shortcuts with multiple bindings and a terminal-first policy — `shortcuts.rs`, `shortcuts/fixed.rs`, `shortcuts/file.rs` — Keys with a fixed use, such as Cmd+S and zoom, cannot be assigned.
- ✓ [S] Offer Git username / Custom / None branch prefixes — `settings.rs`
- ✓ [M] Add compare base, source control group order and Jira key casing settings — `settings.rs, workbench.rs, issues/board.rs` — Choose a default comparison base, source control order and the case of the Jira issue key proposed for a new workspace. Manual names stay unchanged.
- ✓ [S] Edit worktree shared paths in project settings — `settings.rs`
- ◐ [M] Match notifications: descriptions, bell off, needs-input, sound, suppress-while-focused — `settings.rs, notify.rs, main.rs, agent_hooks.rs, terminal/agent_state.rs, agent_report.rs` — Agent needs input covers Claude chats, Codex in terminals (also started by hand in a shell on macOS and Linux), and Claude Code, OpenCode, Copilot and Gemini in terminals on macOS and Linux through Agent status hooks. Copilot and Gemini have not been tried live yet.

### 11. Agent settings and AI source-control actions

Agent configuration is visible by default and the backend (agent_preferences, git_draft) exists — 7 tasks (S 0 · M 5 · L 2)

- ◐ [M] Rework the agents catalog with enable switch, Set as default and re-detect — `settings.rs agent_settings, settings/agent_docs.rs` — The agents that are not installed are listed, each with **Docs**. The **Install** action waits for the user's decision, since it would run the agents' installers.
- ✓ [M] Add per-agent binary path, arguments and environment overrides — `settings.rs, main.rs agent_argv`
- ✓ [M] Choose Chat or terminal for each agent, including the first prompt in a new workspace — `settings.rs`, `creation/source.rs`.
- ✓ [L] Build the searchable agent launch picker with model and permission setup — `launch/models.rs`, `chat/model_choice.rs`, `chat/model_lists.rs`, `ruca-sessions chat/model_list.rs` — Chat launches leave the prompt in the composer for the user to send. Claude, Codex, OpenCode, Copilot and Gemini (0.67.0 or later) are asked for the models they offer; until they answer, and when they cannot, Orca's built-in catalog is shown (OpenCode and Copilot have none). Any other name can be typed in the search. Unlike Orca, OpenCode is not asked in the workspace, because it would run the project's plugins; models only a project defines have to be typed. Copilot lists its models only inside a session, so Ruca opens an empty session in a folder of its own and removes it again. Reasoning effort is offered for the Codex models Ruca knows and, in chats, for what Claude and Copilot report.
- ✓ [M] Generate a commit message with the Source Control agent — `review.rs`, `review/custom_command.rs` — Supports Claude, Codex and a custom command.
- ✓ [M] Generate a pull request's title and description — `pulls/create/write.rs`, `ruca-workspace comparison/pull_text.rs` — Starts from the repository's template. Draft and open-after-creation defaults are in Settings. Orca's generate-on-open and per-repository overrides are left out.
- ✓ [L] Add Fix with AI, Resolve conflicts and Explain changes with a launch dialog and recipes — `review.rs`, `recipes.rs`, `pulls/actions.rs`, `launch.rs`. Check failures and one or several review comments open editable prompts.

### 12. Explorer and right sidebar

Visible panel; tree data and file ops already exist — 10 tasks (S 2 · M 8 · L 0)

- ✓ [S] Order activity tabs as Orca's, fold Search into Explorer, add shortcut tooltips — `right_sidebar.rs`
- ✓ [M] Add the activity bar menu, drag reorder and overflow menu — `right_sidebar/activity_bar.rs` — Right-click a tab for Top or Side, movement, visibility and reset.
- ✓ [M] Colour tree rows by Git status, dim ignored files, page large folders, add error states — `explorer.rs, explorer/listing.rs, right_sidebar.rs` — Folders are read off the UI thread, and Git is asked once for all open ones.
- ✓ [S] Add More Explorer Actions and an empty-area New File/Folder menu — `right_sidebar.rs`
- ✓ [M] Add the Names filter to the tree — `explorer.rs`
- ✓ [M] Add Contents mode with case, word, regex and include/exclude globs — `search.rs grep`
- ✓ [M] Complete the explorer row menu and edit names inline — `explorer/copy.rs, right_sidebar/file_copy.rs` — Local copy and paste, View File and inline renaming are available. On macOS and Linux, files copied in another app can be pasted too. Download applies to remote files only.
- ✓ [M] Add multi-select, keyboard navigation, batch delete and undo — `right_sidebar/tree.rs, right_sidebar/steps.rs, right_sidebar/put_back.rs` — Undo and Redo cover the last 50 renames, moves and deletions of the open workspace, not new files.
- ✓ [M] Drag rows onto folders and import dropped OS files — `right_sidebar/tree_drag.rs, workbench/file_drop.rs` — A closed folder opens under a resting drag, the tree scrolls at its edges, and files from outside show where they land.
- ◐ [M] Group ports, show processes, Stop Process and details as Orca's — `ports.rs` — SSH forwarding is part of the deferred remote work.

### 13. Editor and Markdown

Editor surfaces that are visible by default and UI-only — 19 tasks (S 5 · M 13 · L 1)

- ✓ [L] Add folding, bracket matching and higher limits to the code editor — `workbench/folding.rs, workbench/brackets.rs, workbench/text_layout.rs, workbench/go_to_line.rs, document.rs` — The editor folds indented blocks from the gutter, highlights bracket pairs and jumps between them. The regular edit limit is 4 MiB with syntax coloring through 256 KiB, read on a worker. An edit lays out only the lines it changed, and only the characters in view are painted. Control+G or "Go to line/column" takes a line or `line:column`. Monaco's fold keys belong to tab switching here.
- ✓ [M] Add typing aids to the source editor — `workbench/typing.rs, workbench/typing/language.rs, shortcuts/fixed.rs` — Enter keeps the indentation and opens blocks, Tab and Shift+Tab move the selected lines, Cmd/Ctrl+/ comments them, brackets and quotes close themselves, and lines are moved, duplicated and deleted with Monaco's keys. Each is one undo step, and composed or pasted text is left alone. Not included: closing `<`, doc comment continuation, indenting again on `}`.
- ✓ [M] Add the path menu, click-to-rename and File actions menu to the editor header — Export Markdown to A4 PDF on macOS, Linux and Windows. WebKit prints on macOS. The portable writer paginates text, tables, code and local pictures offline, up to 500 pages and 32 megapixels of images. The export checks for a complete PDF and a changed destination before publishing. `markdown/pdf.rs`, `markdown/pdf/{portable,destination,print}.rs`.
- ✓ [S] Add case, word, regex and preserve-case to find — `find.rs` — Whole word also takes a query that begins or ends with a sign.
- ✓ [M] Give Find, Replace, word wrap and Copy Context their keys in the editor — `workbench/editor_keys.rs, find.rs, shortcuts.rs` — Find takes the selected text, and F3 (on macOS also Command+G) steps from the cursor with the bar open or closed. Shift+Command+G is the previous match only while the bar is open, as it is Source Control's key. The gutter copies all selected lines. Copy Remote URL leads to a pushed commit.
- ✓ [S] Add Copy Path to Line, relative and remote URL copies — `workbench.rs`
- ✓ [M] Reload clean files on disk change and show a banner for edited ones — `workbench/disk_change.rs` — Compare, reload with a short undo window, or keep the draft after reviewing an external edit.
- ✓ [M] Keep unsaved text of files over a crash — `unsaved_files.rs`, `unsaved_files/store.rs`, `document/kept.rs` — Written to the profile about a second after the last key and opened again as an unsaved change, with Undo to the disk. A file that changed or went asks first. Files with secrets by their name are left out. Settings → Chat turns it off and deletes what is kept.
- ✓ [S] Add Retry, Open with default app, Open anyway and non-UTF-8 opening — `document/encoding.rs` — Save preserves UTF-8 and UTF-16 with a byte order mark. Unmarked UTF-16 and UTF-32 are unsupported. A file opened anyway is read-only and follows the disk.
- ✓ [M] Add a default Markdown view menu and preview to the side — `workbench.rs`
- ✓ [M] Render front matter, code copy, find, callouts and local images in Markdown — `workbench/preview_find.rs`, `markdown/html.rs`, `markdown/pictures.rs` — Search runs inside a rendered preview, including headings, tables and inline formatting. The HTML people use on GitHub is drawn, also in issues, pull requests, skills and chat. A picture from the web loads after a click on it. SVG from the web opens in the browser, and HTML tables appear as lines.
- ✓ [M] Add the Markdown table of contents panel — `workbench.rs`
- ✓ [S] Add zoom, pan, actual size, Copy as PNG and more formats to the image viewer — `workbench/picture.rs, image_decode/` — GIF and animated WebP use bounded playback. SVG rerenders at the displayed resolution in the image tab. A changed picture shows Original and Modified in the Changes review, a file's diff, a commit and a pull request whose commits are on this computer, and **Expand image** opens one side large. In a diff also one in Git LFS, from this computer only.
- ✓ [S] Offer Open with default app for audio and video — `workbench.rs`
- ✓ [M] Save pasted or dropped pictures beside a Markdown file and link them — `workbench/note_pictures.rs` — Also picture files copied in a file manager, on macOS and Linux. A taken name gets "copy". Undo removes the link and keeps the file.
- ✓ [M] Link notes with `[[Note]]` and complete their names — `markdown/notes.rs, markdown/notes/moved.rs, workbench/note_links.rs, workbench/note_moves.rs` — Links open in the preview, with headings and other text, also to a heading of the same document. Names and headings are completed. After a rename or move in the explorer Ruca asks whether to update the links, and Undo takes them back. The editor colors and underlines note links in Markdown source, leaving escaped text and code alone (`workbench/text_layout/colors.rs`). A path with another Markdown ending finds the note too.
- ✓ [M] Light the cursor's line and the other places of a word, and mark characters that mislead — `workbench/editor_look.rs`, `workbench/editor_look/misleading.rs`
- ✓ [M] Show the problems of JSON files — JSON and JSONC show schema failures alongside syntax diagnostics. Use a relative workspace schema or a built-in meta-schema. Seven known SchemaStore documents require an explicit HTTPS download. External references are disabled. `workbench/json_problems/{schema,syntax}.rs`, `ruca-workspace/src/web_picture.rs`.
- ✓ [M] Copy, cut, paste, add, indent and select whole lines by key — `workbench/typing.rs`, `shortcuts/fixed.rs`, `text_menu.rs` — Copy and Cut take the line from the menu of a right-click too. Cmd/Ctrl+L stays the right sidebar's, as in Orca, unless it is given up.

### 14. Source Control panel

Visible panel; all Git operations exist in ruca_workspace::index — 14 tasks (S 3 · M 10 · L 1)

- ✓ [M] Show ahead/behind, Not published, detached badge and a More actions menu — `review.rs, review/base_ref.rs` — The actions menu includes Change Base Ref and Notes.
- ✓ [M] Add tree view with folder actions and a Filter files field — `review.rs`
- ✓ [S] Add a Conflicts section, collapsible sections and Discard all — `review.rs`
- ✓ [L] Open individual diffs from change rows with counts, icons and a context menu — `review/file.rs, workbench/file_diff.rs` — Click for a preview, double-click to keep the tab or use Alt-click for a side group.
- ✓ [M] Multi-select changes with a bulk bar — `review.rs`, `review/listed.rs` — A file that is folded away or filtered out is not selected any more. Files stay selected if staging them fails. The list is made once for each status, filter and fold, also with 20,000 files.
- ✓ [S] Open a changed file in Ruca's own explorer, with the system's file manager as its own item — `right_sidebar/reveal.rs`, `review/file.rs` — Of a deleted file, the closest folder that is left is shown.
- ✓ [M] Add the Commit split button, Cmd+Enter and failure dialogs — `review/recovery.rs`, `review/force_push.rs`, `index/remote/failure.rs` — Failed commits and failed post-commit pushes have separate recovery actions. Commit & Force Push and Force Push ask each time and name the commits they replace. A failed push, pull or fetch says why in one sentence with Git's own words, without credentials. What Git and its hooks print shows while they run, and Stop ends a commit, merge, rebase or switch that hangs, on macOS and Linux. A push to another branch name, to `upstream` or to another remote's default branch is asked about first.
- ✓ [M] Pick one smart remote action with reasons, Rebase from Base and pull policy — `review/remote_actions.rs, review/pull_policy.rs, index/remote/update.rs` — Pull and Sync follow Git's settings. Without one, the panel offers a merge or a rebase for this once. After a rebase of pushed commits the action is Force Push, which is offered only if nobody else loses a commit.
- ✓ [M] Search local and remote branches in the branch picker with Orca's blockers — `review.rs`
- ✓ [M] Add Uncommitted / All changes scope with Change Base Ref, and one commit as a scope — `review/base_ref.rs`, `review/commit_scope.rs`, `review/totals.rs` — The worktree keeps its comparison scope and selected reference. The lines of the shown scope split into source, tests and generated files.
- ✓ [M] Add a Commits section to the panel with filter and menu — `review.rs, history.rs`
- ✓ [M] Show the conflict status card, kind labels and confirm Abort — `review.rs sequence, review/paused.rs, index/paused.rs` — A stopped operation shows its step and commit and offers Continue, Retry, Skip and Abort. Skip and Abort name what is lost and ask.
- ✓ [M] Expand submodule rows to their own changes — `review/submodules.rs` — Expand an initialized gitlink for read-only commit, index, working and untracked changes.
- ✓ [S] Word Source Control's empty, too-many and error states with Retry — `review.rs`

### 15. Diffs, Git graph and review notes

Review surfaces; only the notes store is new local backend — 9 tasks (S 0 · M 6 · L 3)

- ✓ [L] Split the All Changes diff into collapsible file sections with a tree and Viewed marks — `diff/stack.rs`, `diff/sections.rs`, `comparison/whole.rs` — One page holds every changed file, new ones included. Each is read near the view, and very large or generated ones on request. Folding and Viewed stay for files that did not change. The page lists up to 20,000 files.
- ✓ [M] Correct a line of a diff in the editor — `diff/edit.rs`, `workbench/changes_mode/from_diff.rs` — A pencil beside a line of the unstaged changes or in a file's header, and Enter after F7, open the file in the editor's Changes view with the cursor in that line. What cannot be edited says why, and a dot marks unsaved edits. Unlike Orca, the diff has no text field of its own.
- ✓ [M] Find in every diff and on every page with a search field — `diff/find.rs`, `diff/stack/find.rs`, `find/ask.rs`, `find/removed.rs` — Command+F searches both sides of one file's diff, of all changes, a commit and a pull request's files, and the removed lines of a file's Changes view. Files that were not searched are counted. Review comments between the lines are not searched.
- ✓ [L] Add the Conflict Review tab — `conflicts.rs`, `conflicts/navigation.rs`, `workbench/conflict_blocks.rs`, `review/settling.rs`, `index/conflict/markers.rs`, `index/paused/sides.rs` — Previous and Next wrap through conflict regions in the review or the source editor. It shows the whole file in the source editor with each conflict in its place; far stretches fold; accepting a side, both or an edit by hand can be undone. The review and the file's own tab have one text. Saving and marking as resolved is one step, under the index lock and only for the text that was saved; if the file is saved but not marked, the window says so. It reads and settles off the UI thread, offers what fits each kind of conflict, and leaves a file to the hand when its markers are not certain, also when a separator alone is left. Both sides have the name of their branch or commit, also in a rebase, and none where Git does not tell. Unlike Orca, marking a file as resolved asks while marker lines are left in it. A file that both sides have and that is gone from the workspace can be kept deleted.
- ✓ [L] Move Git Graph into its own tab with filter, details, ref and commit actions — `history/graph.rs`, `history/asking.rs` — Follow commit parents, inspect refs and open per-commit or per-file diffs without losing the selected row. It follows commits, pulls, fetches and checkouts, keeps its place, and pauses between looks in a large repository. It loads more by itself near the end, up to the latest 10,000 commits, and says when that is reached. A branch can be checked out, and each action asks first and is refused if the checkout changed.
- ✓ [M] Persist review notes per worktree with ranges, edit and whole-file notes — `diff/ranges.rs, review.rs` — Quote modified lines within one hunk and retain the range when copying or handing notes to an agent.
- ✓ [M] Show a Notes section in Source Control with copy and confirmed clear — `review.rs`
- ✓ [M] Send notes to running terminals, chats or a new agent and mark them sent — `review.rs, workbench.rs` — Not to a terminal where only the shell is left.
- ✓ [M] Add review notes on Markdown selections — `workbench/markdown_notes.rs, workbench/preview_find/notes.rs` — In a preview, notes use the source block and the selected quote. In source, they use the selected lines.

### 16. Chat transcript

Native chat is visible by default; these are UI-only or read existing turn data — 19 tasks (S 8 · M 11 · L 0)

- ✓ [M] Open each chat in its own tab named after the chat — `chat.rs, tabs.rs, main.rs chat_panes`
- ✓ [M] Add the chat settings gear with Width and the Chat appearance settings — `chat/appearance.rs` — Choose fonts, size, code size, contrast, line height, width and terminal theme matching.
- ◐ [M] Add the chat right-click menu — `chat/message.rs`, `chat/rewind.rs`, `ruca-sessions chat/rewind/sessions.rs`, `ruca-sessions chat/rewind/retell.rs` — Messages, code blocks, link destinations and paths can be copied. Rewind to here takes a chat back to before one of your messages and returns it to the composer. Claude, Codex, OpenCode 1 (from 1.4.0) and Copilot (from 1.0.90) go on from a fork of their session; Gemini, which has none, starts a new one and is told up to 100 KB of what the chat shows. Also rewind workspace files, off unless ticked, takes the files back too, from a snapshot before each message (Git folders of up to 100,000 files, files up to 10 MB, on macOS and Linux and only what no other account can change). The dialog lists each file with what happens to it. Undo rewind, over the message box until the agent gets another message, brings back the messages, the agent's session and the files. A message that was stopped before Claude answered can be passed too. A rewind that stops half way names the files. Windows, ignored files, submodules and OpenCode 2 remain open.
- ✓ [S] Word the empty, loading and error chat states — `chat.rs`
- ✓ [S] Fold long prompts and show images, Sending and time in user bubbles — `chat/transcript.rs` — Times use the local time zone. Hover for the full timestamp.
- ✓ [M] Offer code highlighting, copying, wrapping and file links in chat — `chat/message.rs` — CommonMark responses support block actions and workspace file links with a line and column.
- ✓ [S] Add Copy message and Scroll to top hover actions — `chat.rs` — Copy message copies the last words of a turn, Copy whole reply all of them.
- ✓ [M] Add Fork from this response — `chat/fork.rs`, `ruca-sessions chat/rewind/fork.rs` — A new chat beside this one knows a Claude or Codex chat up to and including a reply; the old chat stays as it is. Also `/fork` for the latest reply. A Claude reply from before a summary can't be forked.
- ✓ [M] Add Find in chat — `chat/find.rs` — Match and highlight individual occurrences across formatted text, also in what hooks and the agent program said.
- ✓ [M] Add the Your messages rail — `chat/rail.rs`, `chat/said.rs` — The whole chat with the time and the start of each reply. What automations, bots, other agents and Ruca itself sent is left out, by the same rule as recall in the message box.
- ✓ [M] Answer an agent's cards from the keyboard — `chat/asks/keys.rs` — 1 to 9, arrows, Space and Enter; a single choice moves on by itself. The message box stays, so a card takes the keyboard only when nothing else has it, and words typed then go to the message box, not to a button. An Enter right after words typed beside a card does not send them.
- ✓ [M] Bring back sent messages with Up and Down — `chat/recall.rs`, `ruca-sessions/chat/said.rs`
- ✓ [S] Send typing without a focus to the message box — `chat/walk.rs` — Not while a queued message is edited in its row, where Orca returns to that row, and not in a chat that goes on in a terminal.
- ✓ [S] Add Jump to latest, the New marker and prepend older turns on scroll — `chat/transcript.rs` — A sliding window of up to 100 turns preserves the reading position while older pages arrive.
- ✓ [S] Show a live Working for clock and Failed/Interrupted wording — `chat.rs worked`
- ✓ [S] Offer Continue after an interrupted turn — `chat/continuation.rs` — Continue targets the latest eligible interrupted thread and preserves the draft, quote, goal and attachments.
- ✓ [S] Preview an HTML page in a chat's code block — `chat/message/html.rs` — Text and structure only, without CSS, pictures or form fields. Orca renders the page in a sandboxed frame.
- ✓ [M] Show reply images, a gallery and text attachment previews — `chat/pictures/media.rs` — The gallery groups available message images and the images Codex generates, which are kept with the chat. Images that Codex, Claude, OpenCode or Gemini open in the workspace show below the turn's steps. Images that tools return, such as an MCP server's screenshot, show below the tool's step, and a subagent's unfolded row shows its own. Preview text and stored images on demand. Once the files of all chats take 1 GB, the oldest images of tools make room for new ones, and their steps say so. Gemini hands over no tool images, only a note that there was one.
- ✓ [M] Add selected chat text to the message box, and copy or save chat pictures — `chat/selection.rs`, `chat/pictures/out.rs` — Add to chat stands beside the selection, in its context menu and on Command/Ctrl+Shift+A, up to 32 KiB. A selection ends when one end of it scrolls out of the window. Copy Image keeps transparency and takes the first frame of an animated picture. Save Image As… writes the original bytes.

### 17. Chat composer

Composer behaviour on top of existing queue, attachment and options APIs — 12 tasks (S 5 · M 7 · L 0)

- ✓ [S] Send on Enter, steer/queue hint, Esc stops, Stop the agent label — `chat.rs`
- ✓ [M] Build the queue panel with Send now, inline edit, Clear all and Retry — `chat/queue.rs`, `chat/background.rs`, `chat/queued/delivery.rs`, `chat/queued/background.rs`, `chat/queue/order.rs`, `chat/sending.rs`. Any row can go next. Pause and edit holds apply across windows. The queue also goes on while its chat is not on screen, after each turn that completed. After a failure, a usage limit, a stop, a killed agent or a restart it waits, on screen or not, and says why. Resume queue, Send now or the next turn has it go on. Orca also delivers mail from other agents after a failure; in Ruca it waits with the queue. Rows are put into another order by dragging their handle or with the Up and Down keys on it. With Gemini, OpenCode and Copilot, Cmd/Ctrl+Enter is Interrupt & send: it stops the turn and sends the new message before the queue. Orca also does this with the first queued message from an empty box; Ruca does not. While a message is edited, its pictures and files can be taken off and added, also by dropping them on the chat. The edit waits with its chat and comes into the message box if the message went first.
- ◐ [M] Attach any file, paste and drop images with thumbnails — `chat/pictures.rs, chat/documents.rs, chat/files.rs, chat/bot_task.rs, chat/room.rs, chat/groups/attached.rs` — Choose, drop or paste files and paste images. When the clipboard has words and a picture, both arrive, unless the picture only shows the words again, and a picture can be sent alone. Pasting files works on macOS and Linux. Send workspace references, include reviewed UTF-8 text, or attach a private copy of any file up to 50 MB, which the agent opens with its own tools. A picture too large for a message can go as a copy. In a group's room each bot that answers gets its own copy, also of a workspace file. The first message to a bot takes files and pictures too, and so does the command line with `--attach-file` and `--attach-image`. Paired devices cannot attach a copy yet. Item comments, Hand to bot and automations take text only; Orca's item comments take files.
- ◐ [M] Add composer pills and the @ picker for files, agents and chats — `chat.rs`, `chat/mentions.rs`, `chat/notices.rs` — `@` and `/` work at the cursor, for folders too, with the best match first, and one Undo takes a choice back. The @ picker supports files, bots as the recipient of a new draft, the agents running in this workspace's terminals and its other open chats. A mention shows as a short name, and the agent gets the command that reads that chat or terminal. Orca's mentions give an address for `orca orchestration send`; Ruca's only read, as it has no command that sends to a chat or terminal without starting a turn or possibly answering a permission question. Mentions are plain text, not pills. Send and Continue failures, refused files and removed hidden characters show as dismissible notices above the message box. A missing sign-in or agent program is told in the agent's words, without Orca's Sign in, Install and Update buttons.
- ✓ [S] Word the permissions chip per agent with the next-message hint — `chat.rs`
- ✓ [M] Search models with descriptions and effort — `chat/model_choice.rs`, `chat/claude_choice.rs`, `ruca-sessions chat/claude.rs` — Codex, Claude and Copilot chats have a reasoning effort. Claude Code says which levels a model has and whether it has the fast mode, which is off until chosen for a named model. Explicit Codex choices are remembered for eligible new conversations. Codex's speed tiers are left out.
- ✓ [M] Add Goal mode chip and goal banner — `chat.rs`
- ✓ [S] Show the worktree/branch chip above the composer — `chat.rs`
- ✓ [S] Keep a saved draft per chat — `chat/drafts.rs`, `chat/drafts/`, `chat/{pictures,documents}/kept.rs`, `chat/room/draft.rs`, `ruca-sessions chat/sent_drafts.rs` — On by default. The message box of every chat, new chat and group comes back after quitting, a crash or an update, with its pictures, pasted texts and files, and a new chat with its agent or bot, model, permissions and modes. The unfinished edit of a queued message is kept as well. Each draft is sent once, also with two windows. Unchanged generated prompts, selected replies and text with recognizable credentials are not kept.
- ✓ [S] Show send failures with Details, Copy error and resend — `chat.rs`
- ✓ [M] Ask a side question with `/btw` or `/side` — `chat/side.rs`, `ruca-sessions chat/rewind/fork.rs` — A fork of a Claude or Codex chat from its newest finished reply opens beside it and gets the question. The chat goes on, also in the middle of a turn, and learns nothing of it. Text only. With other agents Ruca says why it can't.
- ✓ [M] Attach files and pictures to the answer of an agent's question — `chat/asks/attached.rs` — Paper clip, drop, and pasted pictures and files, up to ten for each question. Questions that only offer choices, and MCP forms, take none.

### 18. Agent sessions, history and hand-off

Agents panel and session moves, built on chat vault and transcript APIs — 11 tasks (S 2 · M 6 · L 3)

- ✓ [M] Page the Agents list by last activity, scan CLI transcripts, add Refresh — `right_sidebar.rs agents_panel, agent_list/transcripts.rs, agent_list/transcripts/resume.rs` — Lists the store's history and the history files of Claude, Codex, Gemini, Copilot and OpenCode, including OpenCode's SQLite database and Codex's compressed `.jsonl.zst` files, with resume in a terminal. Sessions of Claude and Codex can also go on in a new chat, in a fork of the session. A title finds sessions older than the newest 2,000 chats and the newest 2,000 files of each agent, and the list says what it leaves out. It is read again only after a write.
- ✓ [M] Sort local session search, load additional matches and show the index status in Agents and Session Search settings — `agent_list/search.rs, settings.rs`. The index is built in the background, says how far it is, goes on after a restart and can be turned off meanwhile. Message search in chats and terminal sessions matches the start of the last word, including Hangul stored in parts.
- ✓ [M] Search what was said in sessions outside Ruca — `chat/vault/outside.rs`, `transcripts/outside.rs` — A switch of its own, off at first, for Claude, Codex, Gemini, Copilot and OpenCode. The copy is a file of its own and goes with the search or its data.
- ✓ [M] Group sessions by project, folder or agent, filter by provider and hide empty sessions — `agent_list/view.rs, right_sidebar.rs`.
- ◐ [L] Add the session row menu, details on hover and drag to resume — `right_sidebar.rs, workbench/agent_drop.rs, agent_list/open.rs, agent_list/keys.rs, agent_list/transcripts/resume.rs, agent_list/transcripts/log.rs, agent_list/transcripts/subagents.rs` — A click goes to the terminal or chat that has the session open, and asks where that is not certain. Rows show that they are open. The menu has Jump to Original Pane, Open Log and Resume in New Chat. The search field takes the arrows and Enter, and Claude's subagents are listed under their session. Deleting provider history remains an open decision. Codex sessions include the plans of Plan mode.
- ✓ [M] Hand off recent turns or the full transcript from Agents and review the prompt before launching — `launch/handoff.rs`.
- ✓ [L] Add Fork Agent Session into a new worktree — `workbench/agent_fork.rs` — Review the context, create a separate worktree and start with an unsent draft.
- ✓ [S] Add Continue in terminal for a chat — `chat.rs`
- ✓ [S] Copy the clicked terminal’s context and identifiers — `split.rs, terminal/context.rs`. Copy Session ID requires a known provider session from Continue in CLI.
- ✓ [M] Add to chat from a terminal or editor selection — `split.rs, workbench.rs, chat.rs`
- ◐ [L] Show a terminal agent as chat and switch back — `terminal/agent_chat.rs, chat/cli.rs` — Local Claude, Codex, Gemini and Copilot conversations launched through Continue in CLI can switch in place, and the chat is refused while Claude Code or Copilot has another conversation open there. A Claude Code, Copilot or OpenCode CLI started by hand in any terminal switches too, on macOS and Linux with Agent status hooks on. The chat is drawn like every other one, with Markdown, whole steps, changed files, links and Find, from the last 25 prompts of the agent's own history, and follows it while the agent works. Paths are told from the agent's folder. A managed Claude or Copilot shows the same once it has said that it has this conversation open. While the agent asks something, the chat says so, leads to the terminal and sends nothing, as a message could allow what is asked. Codex tells of its questions itself; Claude, Gemini and Copilot need Agent status hooks for it. To a CLI started by hand it does not send while the agent works either, and the terminal's worker holds a message back when the shell or another program reads the terminal. Codex and Gemini do not say which conversation they have open: their chat shows what Ruca has and the terminal's text, and one started by hand cannot switch. Neither can an automation's terminal, nor one opened before this release. Its turns have the same order and folding as in Ruca's own chats.

### 19. Agent status, notifications and activity

Makes agent state legible on tabs, cards and a cross-workspace list — 12 tasks (S 3 · M 8 · L 1)

- ✓ [M] Show agent state dot, progress ring and unread bell on terminal tabs — `workbench.rs tab_button, terminal.rs`
- ✓ [M] Use Orca's agent status words with tooltips everywhere — `sidebar/agents.rs, activity.rs, workbench.rs` — Activity and workspace rows share status labels for open native chats and terminal agents. The Resource Manager, the pane headers and the tabs of terminals and chats use them too.
- ◐ [M] Notify on agent completion via turn state and add Windows notifications — `main.rs poll_sessions, notify.rs` — Completion notifications cover chat turns. Windows notifications are deferred.
- ✓ [M] Ask before stopping a busy terminal tab or individual split pane — `workbench/tab_closing.rs`. The confirmation stays with the requested session until answered.
- ✓ [S] Show the one-time Claude diff panel notice — `terminal/claude_panel.rs` — A supported, identifiable Claude Code session shows a dismissible hint when its wide terminal can open the built-in diff panel.
- ✓ [S] Add the prompt cache timer — `sidebar.rs, settings.rs`
- ✓ [M] Add the Activity bell that swaps the sidebar list — `sidebar.rs`
- ✓ [L] List agent threads across workspaces with grouping — `activity/native.rs, activity/inbox.rs` — Activity groups live terminal threads and open native chats with turns across workspaces. Unread threads come first and the newest on top, each with its age.
- ✓ [M] Add activity options (view, group by, filters, mark all read) — `activity.rs, activity/inbox.rs` — View, compact density, grouping, scope, filtering and read actions apply to visible threads.
- ✓ [M] Add activity thread menu and hover card — `activity/notes.rs` — Preview a terminal, edit workspace notes or clear an item without stopping a session.
- ✓ [M] Render live terminal previews outside panes — `terminal/preview.rs` — Read-only previews reuse the current live grid without resizing the terminal.
- ✓ [S] Highlight a pane after a bell until interaction (opt-in) — `split.rs, settings.rs`

### 20. Status bar, resources and onboarding

Default-visible shell surfaces with existing local backend — 11 tasks (S 4 · M 6 · L 1)

- ✓ [M] Lay out the status bar as Orca's with a segment visibility menu and View toggle — `status_bar.rs, mac_menu.rs` — The macOS View menu toggles the status bar. The in-app visibility menu and Settings are available on every desktop.
- ✓ [S] Give the blame segment an icon, details tooltip and click-to-commit — `status_bar.rs, blame.rs`
- ✓ [S] Add the Ports segment with a cross-workspace popover — `ports/popover.rs` — The popover groups workspace listeners from the local Ports snapshot. Windows limits the snapshot to the selected workspace.
- ✓ [S] Word keep-awake as On/Agent/Off with radio rows and a Settings > Agents row, with Keep the screen on — `status_bar.rs, settings.rs` — It also works while the status bar is hidden, and Agent mode counts chats.
- ✓ [L] Add the Resource Manager popover tree with per-session end — `status_bar/resources.rs` — The status bar counts attached terminals. Open Resource Manager for live CPU and memory, grouped sessions, a jump to each pane and a confirmation before stopping.
- ✓ [M] Add the bottom-right card stack and disk-almost-full notice — `toast.rs, storage_notice.rs` — Local volumes trigger a dismissible, rate-limited warning with a storage review. Cleanup is manual.
- ✓ [M] Add the first-launch onboarding shell and the agent surface step — `new onboarding.rs, main.rs`
- ✓ [M] Add default agent, theme and notification onboarding steps — `onboarding.rs, notify/sound.rs` — Onboarding and notification settings share presets, custom file selection and sound previews.
- ✓ [M] Add the GitHub tasks onboarding step — `onboarding/task_sources.rs, onboarding.rs` — Onboarding shows GitHub CLI sign-in status and checks the applicable Linear environment setting locally. Verify live access in Tasks.
- ✓ [M] Add the onboarding checklist row and Getting started modal — `onboarding/checklist.rs, mac_menu.rs` — The local checklist opens from the sidebar, General settings or macOS Help. It can reopen setup and return to the original workbench. It has eight steps, with a task source and a setup script. The steps for a browser tab and a task source stay done.
- ✓ [S] Word the Stats page as Orca's with Tracking since — `settings.rs` — Tracking since uses the viewer’s local calendar date.

### 21. Browser tab basics

Visible in the + menu; needs one wry view per tab (macOS) but no accounts — 14 tasks (S 8 · M 5 · L 1)

- ✓ [L] Hold one wry page per browser tab so a workspace can have several — `browser.rs, tabs.rs, main.rs` — macOS embeds each page. Linux and Windows use separate browser windows.
- ✓ [M] Show the page title and a browser tab menu — Browser tabs show page titles and offer Mute Tab or Unmute Tab when the engine reports audio state. WebKitGTK and WebView2 use public APIs. macOS checks private WebKit selectors at runtime and disables the action when unavailable. `browser/control.rs`, `browser.rs`, `workbench/tab_menu.rs`.
- ✓ [S] Offer Back, Forward, Reload, Stop, Retry and Hard Reload — `browser/commands.rs`, `browser/recovery.rs` on macOS.
- ✓ [M] Search plain words with a chosen engine and add Browser settings — `browser.rs typed, settings.rs`
- ✓ [S] Show loading progress and recover after the web content process exits — `browser/native.rs`, `browser/recovery.rs`.
- ✓ [M] Find in page in the embedded macOS browser — `browser/find.rs`. WebKit reports whether it found a match without a total count.
- ✓ [S] Add page zoom per site with address-bar chips — Views share host zoom from 25% to 500% and Fit to Width. Remember zoom for sites is off by default. Enabling it saves only host names and scales in the profile. Forgetting saved entries requires a named confirmation. `browser/{zoom,control}.rs`, `settings/general.rs`, `state.rs`.
- ✓ [S] Add the Browser menu with Browser Settings — `browser.rs`
- ✓ [S] Open the current web page in the default browser from the Browser menu or sidebar — `browser.rs`, `sidebar.rs`. Local previews and unfinished addresses stay in Ruca.
- ✓ [M] List the current workspace’s development servers on New Tab without first opening Ports — `browser/landing.rs`, `ports.rs`.
- ✓ [S] Open supported new-window links in the same browser tab group on macOS — `browser/native.rs`, `browser/creation.rs`, `browser/links.rs`. A separate macOS window has no tabs and asks before such a link replaces its page. Links of other apps, such as mailto:, open after the user agreed.
- ✓ [S] Scope browser shortcuts to the active browser and respect remapped keys and composition — `browser/commands.rs`.
- ✓ [S] Restore browser addresses and optionally release idle pages on macOS — `browser/idle.rs`. Reopening a released page reloads its address.
- ✓ [M] Suggest addresses while typing in the browser's address bar — `browser/suggest.rs` — Pages of this session, the workspace's other browser tabs and its local servers, ranked as in Orca, with the site completed in the field. Kept in memory only, without what looks like a secret. Switch to tab on macOS, where pages show in their tabs.

### 22. Browser page tools

Further visible browser features; platform-specific via wry and page scripts — 13 tasks (S 4 · M 8 · L 1)

- ✓ [M] Add Viewport Size presets — `browser.rs`
- ✓ [M] Add per-site Appearance — `browser/appearance.rs`. Applies to embedded macOS pages and lasts for the current app session. Separate browser windows follow the system.
- ✓ [M] Open the Web Inspector from the menu — `browser.rs, Cargo.toml (wry devtools feature)`
- ✓ [M] Replace WebKit's page menu with Orca's link, image and search items — `browser/page_menu.rs`. Covers embedded macOS pages. Separate browser windows keep their system menu.
- ✓ [M] Explain load failures and offer Retry — `browser/recovery.rs`. A refused loopback connection gets one automatic retry when the local server appears.
- ✓ [S] Say whom a slow page waits for — `browser/slow.rs` — After 5 seconds, as in Orca, in the strip below the embedded macOS page, with Stop and Retry. A form gets no Retry. In a separate Linux or Windows window the title says it, for the first page only. A separate macOS window says nothing, as a failed load is not reported there.
- ✓ [S] Open new browser tabs at a home page — `browser/home.rs` — Default home page in Settings, only for addresses the address bar opens. On Linux and Windows the address is only filled in, as a page opens in a window of its own.
- ✓ [S] Ask before a form is sent again — `browser/links.rs`, `browser/dialogs.rs` — On macOS, embedded and in a separate window. On Linux, Reload in the page's own menu still repeats it, as wry does not tell. On Windows, WebView2 is reported to ask itself.
- ✓ [M] Allow downloads with a download list — `browser/downloads.rs`. Files go to Downloads under a free name. The web view adapter reports no progress and offers no cancel, so the list shows neither. Local previews refuse downloads.
- ✓ [S] Show hovered link URLs in a strip — `browser/link_status.rs`. Covers New Tab and top-level links in embedded macOS pages. Separate Windows and Linux WebViews, iframes and shadow roots are outside this view.
- ✓ [M] Drop workspace files onto page file inputs — `browser/upload.rs`, `workbench/file_drop.rs`. Embedded macOS pages only. The page gets temporary copies, so a text field that takes a file’s path does not learn where the workspace is.
- ✓ [M] Handle media permission requests and JavaScript dialogs — Local previews deny camera and microphone access. Web pages require user approval. macOS uses page dialogs or sheets and secure, nonpersistent HTTPS Basic and Digest sign-in. Linux and Windows keep native script and sign-in dialogs. Linux identifies the containing page for frame requests. Windows checks InPrivate before opening the page. `browser/dialogs/native.rs`, `browser/links/auth.rs`, `browser/control/{linux,webview2}.rs`.
- ✓ [L] Preview saved HTML in a workspace browser tab — `browser/preview.rs`. The embedded page is scoped to the originating workspace.

### 23. Browser annotate and grab

Visible browser toolbar feature, no accounts; heavy page-script work kept together — 5 tasks (S 1 · M 1 · L 3)

- ✓ [S] Add the Annotate, grab or draw toolbar button — `browser/annotate.rs` — A click picks elements to copy or comment on. Its context menu and the strip under the page also start a drawing.
- ✓ [L] Grab a page element and copy its contents or screenshot — `browser/annotate/page.rs`. In the macOS view only. A picture shows the part of the element that is in view.
- ✓ [L] Comment on elements with numbered markers — `browser/annotate.rs`
- ✓ [M] Add the notes tray and send feedback to an agent — `browser/annotate.rs`. Notes go to the Chat composer or an agent terminal for review, and last until the app closes.
- ✓ [L] Draw on a page screenshot — `browser/annotate/draw.rs`. In the macOS view only. As in Orca, the marked picture goes to the clipboard, to paste to an agent.

### 24. Automations page

Default-visible page; schedules, runs and calendar parsing exist in ruca_sessions — 16 tasks (S 2 · M 13 · L 1)

- ✓ [M] List every project's automations with Automations/Runs tabs, count and Refresh — `automations.rs` — The list is read in the background, and a failed read leaves it as it was.
- ✓ [S] Show the Start from a template empty state — `automations.rs`
- ✓ [M] Turn rows into a sortable, grouped table with last-run status — `automations.rs`
- ✓ [S] Add automation search and filters — `automations.rs`
- ✓ [M] Create and edit a schedule or choose Run now from its menu — `automations.rs`, `chat/schedule/local.rs`. Edits keep the schedule ID and previous runs.
- ✓ [M] Target a registered workspace or an existing bot from Automations — `automations.rs`. A bot’s menu also opens a preselected new automation.
- ✓ [M] Add Hourly/Daily/Weekdays/Weekly/cron cadence with time of day — `automations.rs`
- ✓ [M] Add the automation detail pane — `automations.rs`
- ✓ [M] Add the runs rail, Runs tab and run page, and show Last run — `automations.rs`, `automations/runs/detail.rs`. Each entry links to the original chat and its first turn.
- ✓ [M] Add the runs dashboard across automations — `automations/runs.rs`. Filter by schedule, search text or outcome. Totals use the most recent 50 recorded runs per schedule.
- ✓ [M] Show automation cards in chat — `chat/automation_runs.rs`, `chat/schedule/reuse.rs`. The row names the automation, says Scheduled or Run now and opens the automation. Runs from before this version have no row.
- ◐ [M] Offer installed agents only, Open in Chat/Terminal and session reuse — `automations/editor.rs`, `chat/schedule/reuse.rs`, `chat/schedule/terminal.rs`, `agent_run.rs` — The picker lists installed agents. Runs open in Chat or, for Claude Code, Codex and OpenCode on macOS and Linux, in a terminal whose worker records when the agent is done or needs input. Reuse continues the last run's chat, or pastes the prompt into the last run's terminal while its agent is idle there. A busy agent skips the run, as in Orca. A bot's automations stay in Chat.
- ✓ [L] Run each automation in a fresh worktree (New run mode) — `chat/schedule/new_run.rs`, `automations/editor.rs`. Worktrees go to Ruca's default folder and stay until you remove them.
- ✓ [M] Run the project's setup script in each new worktree first — `automations/setup.rs`, `chat/schedule/setup.rs`. Only the exact text allowed in the editor runs; another one skips the run.
- ✓ [M] Add missed-run grace, precheck and extra arguments — `automations/editor.rs`, `chat/schedule/options.rs`. Paired clients cannot see or set them. A run that is due while the last one works waits for it, and one run starts for the latest time.
- ✓ [M] Say what automations did not do — `automations/news.rs`, `ruca-sessions chat/schedule/news.rs`. A run that could not start and one that waits for more than an hour are announced. A stop of all automations is said on every page with Resume automations.

### 25. Bots, part 1: sidebar and home

Orca shows a Bots section by default and ChatStore bots exist; local only, no connectors — 10 tasks (S 1 · M 8 · L 1)

- ✓ [M] Collapse Bots and move it above or below Projects — `bots/sidebar.rs`.
- ✓ [M] Add the New bot dialog — `new bots.rs`
- ◐ [M] Add bot templates — `bots.rs` — Ruca provides four local templates. Orca's remote catalog is pending.
- ✓ [L] Choose, preview or remove local PNG pictures for bots — `bots/picture.rs`.
- ✓ [M] Show bot status, rename, edit, pause, hide and delete actions — `bots/sidebar.rs`, `bots/editor.rs`, `bots/several.rs`, `bots/delete.rs`, `ruca-sessions chat/bots/settings.rs`, `chat/bots/delete.rs`. A paused bot starts nothing by itself, and its chat says so with Resume. Paused bots can be hidden from the sidebar. Deleting one shows what goes and is refused while it works or has a task in a run; its chats with messages stay as ordinary chats. Several bots selected with Command, Ctrl or Shift, or with Shift and the arrow keys, are paused, resumed, marked as read or unread, muted or deleted together. One question names each bot and what goes with it; one that cannot go or changed since stays with its reason. A muted bot shows a crossed-out bell. A new name is saved on a click elsewhere.
- ✓ [S] Search, filter and sort bots, including manual row order — `bots/catalog.rs`, `bots/order.rs`, `bots/sidebar.rs`. The search finds a phrase or the beginnings of words without case and accents, Enter opens the first match, the arrow keys go through the results, and the number of matches is announced. The options button says how many filters are on.
- ✓ [M] List recent chats, threads and runs under a bot and open its searchable history — `bots/sidebar.rs`, `bots/history.rs`.
- ✓ [M] Reuse a pinned Home Chat in the bot's workspace — `bots/visit.rs`, `bots/panel.rs`. Orca's bot page is a folder workspace of the bot's own; a Ruca bot works in an existing workspace, so its page is the pinned Home Chat with the Home and Chats tabs beside it. The right sidebar opens there unless you closed it for that bot, and an empty bot chat shows the bot's picture, name and purpose.
- ✓ [M] Find a bot from Jump and choose a workspace bot with @ in a new chat — `sidebar.rs`, `chat.rs`. Choosing a recipient leaves the message unsent.
- ✓ [M] Configure bot visibility, agent and permissions in Settings — `bots/settings.rs`. Changes to defaults apply to new supported chats.

### 26. Bots, part 2: panel, items and groups

Rest of the local bot surfaces; some need small new backend — 14 tasks (S 0 · M 8 · L 6)

- ✓ [M] Show Needs you in the sidebar and Activity — `bots/needs.rs`, `bots/panel.rs`. A bot chat adds Home and Chats tabs to the right sidebar.
- ✓ [M] Start an automation from a bot — `bots/sidebar.rs`, `bots/panel.rs`. Home lists the bot’s automations with their next run.
- ✓ [L] Read and reply to bot items in Needs you — `bots/needs.rs`, `bots/manage.rs`. `bots/panel.rs` groups all items by status. An item can be moved, snoozed and edited, and checked items change together with each failure named. Needs you only lists what waits for the owner on a bot's and a group's Home, and a group's items can be listed by bot. A reply is stored as a comment and does not start the bot.
- ✓ [M] Browse bot chats and runs from the bot menu — `bots/history.rs`, also as the Chats tab beside a bot chat.
- ◐ [L] Edit local bot profiles, pictures, agent, notifications, nightly tidy and what new chats start with (model, reasoning effort, Claude's fast mode, permissions) — `bots/editor.rs`, `bots/editor/agent.rs`, `bots/editor/defaults.rs`, `bots/notifications.rs`, `bots/picture.rs`, `bots/memory/nightly.rs`. Another agent starts a fresh Home Chat, and existing chats keep theirs. Tools per bot are MCP servers that only its chats get, with the names of environment variables in place of values — `bots/tools.rs`, `ruca-sessions chat/bots/own_tools.rs`. Signing in to one with OAuth is left out, and Gemini takes none for one run. Skills per bot are folders copied into Ruca's profile that only its chats start with — `bots/skills.rs`, `ruca-sessions chat/bots/own_skills.rs`. Claude, Copilot and OpenCode take them for one run. `codex exec` and Gemini cannot, which the editor says; Codex could over its app-server. Orca's skill projects remain.
- ✓ [M] Add memory tidy-up review and undo — `bots/memory.rs`, `bots/memory/tidy.rs`, `bots/memory/nightly.rs`, `chat/memory/tidy.rs`, `chat/schedule/tidy_up.rs`. Settings lists each bot’s facts and changes, with editing and undo. **Tidy up** starts the Source Control agent without tools; the owner ticks the proposed lines to save. **Memory upkeep**, off by default, does it each night after 3 AM when there are new facts, saves without asking and undoes a whole run. It runs only in the desktop app, without Orca’s weekly and time-of-day choices. A custom command runs only for **Tidy up**, never at night.
- ✓ [L] Add bot groups and group rooms — `bots/groups.rs`, `bots/groups/panel.rs`, `chat/room.rs`. Groups are listed below the bots in the store's order. A picture goes to every bot that answers; a file reference needs those bots to share the workspace's folder. Deleting a group says how many threads and messages go; its bots stay, and their chats from it become ordinary chats.
- ✓ [L] Render bot cards and rows in chat — `chat/bot_cards.rs`, `bots/record.rs`, `bots/made_in.rs`. A bot's chat shows its item changes, new automations, memory changes, the questions it asked its owner and its handoffs. Automations and memory changes from before this version have no row.
- ✓ [L] Add approval and question cards to Claude, Codex, Copilot and OpenCode 1 chats — `chat/asks.rs`, `ruca-sessions/src/chat/asks.rs`, `asks/codex.rs`, `asks/acp.rs`, `asks/opencode.rs`, `codex_server.rs`, `opencode_server.rs`. A turn sent from the desktop waits while the agent asks to use a tool or asks questions, for as long as it takes. What was written on a card that ended first can go into the message, and the comment takes several lines. Claude's answers are Allow, Allow for the rest of this turn, Deny, or what to do instead. Codex asks in Ask for approval and Accept edits, from version 0.180.0: Allow or Deny for commands and file changes, and extra permissions for the rest of the turn. Bot, group, automation and run chats do not ask. Copilot asks in every mode but Full access, and Gemini from 0.68.0: Allow or Deny, for this once. These three take what to do instead as well: Codex reads the words in the running turn where it takes messages, else they are the next message, before the queue. OpenCode 1 asks what its own settings say, over `opencode serve`: Allow, Deny, or what to do instead, for this once, and its questions are shown too. What MCP servers ask for through Claude or Codex has cards of its own. OpenCode 2 cannot ask, nor can Gemini with a sandbox, with tool hooks, or in messages that begin with `/` or `$`.
- ✓ [M] Render agent-to-agent message cards — `chat/bot_cards.rs`. Handoffs between bots, a run's questions and answers in its worker's chat, and where a group's message was posted.
- ◐ [L] Add Look around suggestions — `bots/look_around.rs`, `chat/schedule/look_around.rs`. A Codex or Claude bot looks when asked or at set times on weekdays, for what its owner says to look for, and reads only. A Claude look can only read and search files inside the workspace, without a shell, and needs Claude Code 2.1.347 or later. Its suggestions carry links, are marked until seen, and become planned items or are dismissed. Off until the owner turns it on for a bot. Connected apps remain.
- ✓ [M] Add Hand to bot on cards — `sidebar.rs`, `bots/hand_over.rs`. A Git workspace's card menu starts one new chat of the picked bot, or of a bot made in the dialog, with the workspace's path, an optional goal and the agents open there by name and state. The dialog shows the whole message before it is sent. The agents keep running and are not told. The workspace stays where it is: Ruca's bots have no home of their own to move it under, and a bot cannot yet ask an agent in another tab where things stand.
- ✓ [M] Import bots from another app or an export folder — `bots/editor/import.rs`. Notes from OpenClaw, Hermes, OpenBot or a folder become the bot's role and memory after a review. Logins, connectors, schedules, abilities, chats and pictures stay behind, and OpenBot's database is not read.
- ✓ [M] Let a bot ask its owner — `ruca-sessions chat/bots/by_hand.rs`, `chat/asks.rs` — In turns the owner starts by hand, a bot asks for permission and asks questions, takes steered messages, and its subagents can be stopped. Its other work is refused as before. Not for bots: Plan mode, rewind, groups.

### 27. Plugins (local)

Settings > Plugins is visible to everyone; local install, enable and inspect exist in ruca-cli and need moving into a library — 8 tasks (S 3 · M 4 · L 1)

- ✓ [M] Move the worker plugin module into a library and add the Plugins pane with system switch — `settings.rs, main.rs Page`
- ✓ [S] Add a plugin from a folder after a trust confirmation — `settings.rs`
- ✓ [M] List installed plugins as cards with enable switch and status — `new plugins.rs`
- ✓ [S] Add the plugin row menu and Remove dialog — `plugins.rs`
- ✓ [M] Add the plugin page header and alerts — `plugins.rs`
- ✓ [M] Add the enable consent review and the access, settings and logs sections — `plugins.rs`
- ✓ [L] Add the Adds to Orca section with Try it actions — `plugins/adds.rs` — themes can be used and commands run; the kinds Ruca has no use for are named as not supported.
- ✓ [S] Ship VS Code default and GitHub themes as bundled theme packs — `ruca-workspace themes/` — app themes only: the GitHub pack's terminal palettes are left out, as Ruca's packs have no terminal themes.

### 28. Workspace lifecycle features that need new local backend

Visible sidebar features waiting on small new records (activity time, origin, hidden flag, icons, progress) — 20 tasks (S 1 · M 16 · L 3)

- ✓ [M] Record visits, terminal output and chat completion times and offer Recent and Project sorts — `sidebar/sections.rs`, `sidebar/held_order.rs`, `state/workspaces.rs` — Workspaces, projects and bots keep their places while the pointer or the keys are at the list.
- ✓ [L] Group by None, Workspace status, PR status or Project and show Pinned first — `sidebar/sections.rs`, `ruca-workspace github/sidebar.rs`. A second display of a pin still has one keyboard position. Merged work is under Done in a repository with any number of closed pull requests, and Review workspaces says the same. While GitHub does not answer, the marks and groups stay, and a line says since when.
- ✓ [M] Record desktop, CLI, paired and automation creation sources, filter them and show the active filter count — `lineage/origins.rs`, `sidebar/options.rs`.
- ✓ [M] Choose a card style, layout, agent row density and visible properties — `sidebar/display.rs`.
- ✓ [L] Sleep a workspace's terminal panes after confirmation, dim the card and start a fresh shell on reopening — `sidebar/sleeping.rs`. Chat and editor tabs stay open. Prior commands are never replayed.
- ✓ [L] Review worktrees with no recorded Ruca source by directory, keep them hidden or show exceptions — `sidebar/visibility.rs`. This includes older checkouts. Visibility is per project.
- ✓ [M] Show creation phases, cancellation and draft-based retry — `creation.rs`, `creation/progress.rs`, `index/online.rs`. Shows Git's percentage during the checkout. Cancel also ends the wait for a server, a fetch that hears nothing ends by itself and says what to check, and several workspaces can be created at once.
- ✓ [M] Create workspaces faster in large repositories — `ruca-workspace git/adding.rs`, `creation/base_fetch.rs` — Four checkout workers, and sparse workspaces write only their folders. Copy-on-write and prepared checkouts are left out: measured on macOS, cloning a tree was slower than the parallel checkout.
- ✓ [M] Create a worktree on an existing branch — `main.rs`
- ✓ [M] Delete a worktree with its descendants or detach them — `sidebar.rs prompt_dialog`
- ✓ [S] Delete the saved output of a workspace's terminals with it — `sidebar/records.rs`, `ruca-sessions/src/records.rs` — The confirmation gives the number of terminals and the size. Only records that belong to exactly this workspace and that nothing else refers to go, after the workspace itself is gone. The CLI, a paired device and removal outside Ruca keep them.
- [M] Offer the saved output of workspaces that were deleted earlier in Review workspaces — A missing folder alone does not prove a deletion, so the confirmation has to name each path.
- ✓ [M] Force delete one worktree with local changes, after listing what is lost — `sidebar/force_delete.rs`, `lineage/force.rs`. Confirmed each time, with no saved skip. Child workspaces stay, and the branch unless its box is ticked. Work in submodules is listed too, and a worktree whose submodules hold none is deleted without force. Locked, pinned and main checkouts, and worktrees holding repositories that are no submodules, are refused.
- ✓ [M] Show a worktree whose folder is missing and drop its registration — `sidebar/missing.rs`, `lineage/registration.rs` — Confirmed each time, after naming what is lost with it. The branch stays. Not offered while its disk seems to be away, and refused for locked ones and those with submodule data.
- ✓ [M] Run the project's archive script before a workspace is deleted, and offer its branch — `sidebar/along.rs`, `sidebar/along/offer.rs`, `ruca-workspace lineage/branch.rs`, `lineage/branch/unmerged.rs`, `github/merged.rs`, `ruca-sessions chat/archive_script.rs` — The script runs only when ticked or trusted as it is. A branch the base has goes with `git branch -d`. One that GitHub squashed or rebased goes if a merged pull request of the project's repository ends with exactly its commit. Any other stays unless **Delete … anyway** is ticked, which names the commits that would be lost. No box is ticked by default, and a notice tells how to get the branch back. The dialogs count commits that only a log has, and Delete all takes only the workspaces it listed.
- ✓ [M] Suggest a local setup script, edit it in the desktop profile and choose a run policy — `settings/setup.rs`. Importing a suggestion never runs it.
- ✓ [M] Hide projects from the sidebar with a Hidden projects section — `sidebar.rs, settings.rs`
- ✓ [M] Set project initials, emoji, color or a PNG and open the project preview — `sidebar/marks.rs`.
- ✓ [M] Edit profile keybindings with reload and diagnostics — `shortcuts/file.rs`, `shortcuts/file/editor.rs` — A command on a key with a fixed use gets a warning.
- ✓ [M] Choose an Explorer root for a cone-mode sparse checkout — `explorer/sparse.rs`. This is a display setting. Git’s index and files stay unchanged.

### 29. Chat stream details that need provider parsing

Turn details need ruca_sessions to keep more of each provider's stream — 20 tasks (S 4 · M 12 · L 4)

- ✓ [L] Show replies, thoughts and command output while they are written — `chat/live.rs`, `markdown/growing.rs`, `ruca-sessions chat/live.rs` — Claude, Copilot and Gemini stream in every turn, Codex over `codex app-server`, OpenCode 1 over its server. Only complete messages are stored. A reply that broke off stays visible and is marked. Thoughts grow with Claude and Codex, output with Codex and OpenCode 1.
- ✓ [M] Keep and show reasoning — `chat.rs`, `ruca-sessions chat/timing.rs` — Thought is collapsible. Claude's stream says how long it thought. Codex's thought grows while it is at it over `codex app-server`, and the complete one has no time. OpenCode streams none, and Gemini's thoughts are not shown.
- ✓ [M] Show tool lines with tense, whole output, duration and exit code — `chat.rs step_line`, `chat/outputs.rs`, `chat/timing.rs`, `ruca-sessions chat/outputs.rs`, `chat/timing.rs`, `chat/steps/opencode.rs`, `chat/gemini_acp/tools.rs` — Up to 2 MiB of each output is kept. OpenCode 1 over its server tells a command when it starts; its other tools, and `opencode run`, only when they ended. Gemini gives no exit code. Claude shortens a failed command's long output itself.
- ◐ [M] Show the whole command, path and MCP server of each step — `chat/steps_whole.rs`, `ruca-sessions chat/steps.rs` — Under the pointer and unfolded, with copy, the folder it ran in and the line a read began at. File names open in the editor. Searches show pattern and folder. At most 512 KiB of commands for each turn. Open: the MCP server apart from the tool name for OpenCode and Copilot.
- ✓ [M] Show what an agent says between its tools, and sum up runs of tools — `chat/order.rs`, `chat/subagents/runs.rs`, `ruca-sessions chat/steps/long.rs` — Words and tools stand in the order in which they happened. A line such as "Read 5 files" opens to its steps and says how many failed. Turns of an earlier Ruca show their steps first.
- ✓ [M] Fold a finished turn to its last words — `chat/order.rs` — Only once that moves nothing the reader looks at, has selected or is answering. What the agent said before a message that went into the turn, or before a stop hook sent it back to work, stays. Find and links open it.
- ✓ [S] Keep the newest steps of a long turn — `ruca-sessions chat/steps/long.rs` — The newest 2,000, and of the older ones those that failed, changed a file, asked something or led to a picture, a pull request or a subagent, and what the agent program decided.
- ✓ [M] Say what the agent program decided by itself — `chat/decided.rs`, `ruca-sessions chat/decided.rs` — Model switches, start and configuration warnings, and stop-hook feedback of Claude and Codex are said where they happen and stay when the turn folds. Failed hooks: Codex through its app-server, Claude at session start only; `codex exec` reports none.
- ✓ [S] Show a message that a hook kept from the agent as not sent — `ruca-sessions chat/decided.rs`, `ruca-sessions chat/rewind.rs` — Edit message brings it back with its pictures and files. Bots and automations see such a turn as failed.
- ✓ [S] Say in the running turn that the agent waits to try again — `chat/timing.rs`, `ruca-sessions chat/retries.rs` — Claude, Codex, OpenCode 1 over its server and Gemini from 0.68.0 tell; `opencode run`, Gemini's text stream and Copilot do not.
- ✓ [M] Show per-edit diff cards and a changed-files rollup — `chat/edit_cards.rs`, `ruca-sessions chat/edits.rs, chat/edits/opencode.rs` — Edits by Claude, Gemini and OpenCode show their diff. Codex's edits show it where it runs over `codex app-server`; over `codex exec` it reports only paths. A file Gemini or OpenCode 2 overwrote whole has none either. File changes per turn in the settings hides the rollup.
- ✓ [M] Show the agent todo list card — `chat.rs`
- ✓ [S] Show Context compacted / cleared and truncation notices — `chat.rs`
- ✓ [L] Show subagent rows and a subagent sheet — `chat/subagents.rs`, `chat/subagents/dock.rs`, `ruca-sessions chat/subagents.rs`, `chat/subagents/stops.rs` — A row unfolds in place to the prompt, steps and result. Claude reports a subagent's steps, and so do Codex over `codex app-server` and OpenCode 1 over `opencode serve`, nested subagents included. `codex exec` and `opencode run` report only its prompt and result, and Gemini's stream does not mark subagents. The row shows how long a subagent took, and the tokens it used where its steps are reported. Several subagents of a turn stand under one summary row. Those that run are listed in a chip over the transcript's end, and those that failed until they are cleared. The workers of a run that the chat's agent created stand first in the chip, with their state and time, and lead to their chats; those that failed stay until they are cleared. A running worker can be stopped alone from its row, while the others and the coordinating agent go on, and a failed one's whole error can be copied there. What a subagent says between its steps is shown in its row, for Claude from a version that forwards it. One running subagent of such a turn sent from the desktop can be stopped from its row or from that list, while the turn and the others go on. With Codex the subagents it had started go on, with OpenCode they stop with it. A Claude turn's input stays open until its background subagents have ended. Subagents that Claude starts after those cannot be stopped one by one. Over its protocol Gemini refuses the subagents it would have to ask about, except in Full access.
- ✓ [M] Name chats and tabs with an agent, with Regenerate name — `chat/naming.rs`, `ruca-sessions chat/titles.rs`. Automatic naming is a setting, off by default. The Source Control agent writes the name.
- ◐ [M] Show the context usage ring — `chat.rs`, `ruca-sessions chat/context_usage.rs`, `chat/codex_rollout.rs` — Shown for Claude, for Codex from its session file, for OpenCode from its model list, and for Gemini from 0.68.0.
- ✓ [M] Add the / command and skills picker — `chat/commands.rs`, `chat/picker.rs`, `chat/picker/offered.rs`, `skills/offers.rs`, `ruca-sessions chat.rs` — Only what works in a chat is listed. Ruca answers `/new`, `/model`, `/effort`, `/permissions`, `/clear`, `/goal` and `/resume` itself, and Claude also runs `/compact`, `/init`, `/review` and `/context`. The agent's own skills and commands stand below with their descriptions, in the form it takes: Claude's skills, plugins and `.claude/commands` as `/name`, Codex skills as `$name` or with their file, Copilot's as `/name`, OpenCode's and Gemini's in words. The folders are those of the Skills page (`skills/places.rs`). A goal or a bot's role no longer turns a command for Claude into text. A bot's own skills are in the list of its chats (Claude, Copilot, OpenCode).
- ✓ [L] Offer resuming chats that stopped before finishing — `chat/stopped.rs`, `ruca-sessions chat/stopped.rs` — Quitting Ruca does not end a turn, since its worker keeps running. A restart, a logout, a crash or a kill does. The next start lists those chats to resume or dismiss.
- ◐ [L] Add Chat UI behavior settings — `chat/shell_variables.rs`, `ruca-sessions/src/chat/shell_env.rs`, `chat/behavior.rs`, `chat/drafts.rs`, `settings.rs` — Permissions for new chats, Queue follow-ups, Scroll to latest when sending, Mark new messages, Link previews, Opened pull requests, File changes per turn, Format Markdown as you type, Show Continue in CLI button, Resume chats when usage limits reset, Compact idle Claude chats and Variables to pass from your shell. Chats get PATH, locale and SSH_AUTH_SOCK from the login shell and the variables named in the settings. Orca passes every exported variable unless that is turned off, and reads a PowerShell profile on Windows; both are left out. Link previews turns off the GitHub cards, the only previews Ruca has; Orca's switch is for web pages and leaves GitHub cards on. CI results are part of the opened pull request's line and go with it. Spelling is only checked in the text field menu, so there is no underlining to set. Idle stop has nothing to stop, since a provider process ends with its turn. Suggested prompts and background compaction are left out until chosen: each suggestion is an extra Claude or Codex request, and background compaction, off by default in Orca, spends tokens on summaries that may never be used. Inline visuals are pending.
- ◐ [M] Parse usage limits and offer auto-continue at reset — `chat/usage_limit.rs`, `ruca-sessions chat/limits.rs` — Claude, Codex and OpenCode 2 chats show when the limit resets. Continuing at the reset is chosen per chat or for every chat (off by default) and needs Ruca open. Gemini is left out: its stream drops the type and the wait of a quota error, and uses the same words when a model is only busy. A chat whose agent is not signed in says so with the program's own words, opens the agent's own sign-in in a terminal after a click, and sends the kept message once with Try again; the queue, automations and events wait until then (`chat/signed_out.rs`, `ruca-sessions chat/signed_out.rs`).

### 30. Skills and artifacts pages

Orca hides both entries by default; local discovery and the ruca-artifacts store need no account — 10 tasks (S 2 · M 7 · L 1)

- ✓ [M] Add the Skills page and its hidden-by-default row — `main.rs Page, sidebar.rs, new skills.rs`
- ✓ [L] Discover skills in agent roots and list them with sources — `skills.rs`, `skills/places.rs`, `skills/named.rs`, `skills/codex_plugins.rs` — Lists what Claude, Codex, Copilot, OpenCode and Gemini find in the home folder and in the project, from the workspace up to the top of the repository or, outside one, to the home folder, also where `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `COPILOT_HOME`, `XDG_CONFIG_HOME`, `OPENCODE_CONFIG_DIR` and `GEMINI_CLI_HOME` put it (a relative value offers no such folder), in the folders that Copilot's `skillDirectories` and `COPILOT_SKILLS_DIRS` and OpenCode's `skills.paths` name, and the skills of enabled Claude and Codex plugins and Gemini extensions. A project's own settings can only name folders inside the project. Codex plugins come from the `[plugins."name@market"]` entries of `config.toml` and the cached version Codex loads. Ruca bundles no skills. Not listed: Codex plugins installed through a ChatGPT account, whose on/off state is not on disk, ones enabled only by system-wide Codex config, and folders that a company's or an account's settings give OpenCode.
- ✓ [S] Add skills views, agent filter and empty/error states — `skills.rs`
- ◐ [S] Add skill row actions and the details dialog — `skills.rs` — View details, Manage installs, Reveal file and Copy path are available. Deleting is on hold, and sharing needs Orca Cloud.
- ✓ [M] Add skills selection mode — `skills.rs` — Manage installs and Copy paths; the selection stays when the search changes. Deleting is on hold.
- ✓ [M] Add Manage installs with install targets — `skills/installs.rs`, `skill_copy.rs` — Each target names the agents that read it. Copilot, OpenCode and Gemini get skills through the shared `.agents/skills`, or in their own folder if a variable moves them away from that.
- ✓ [M] Add the Artifacts page, its row and empty states — `artifacts.rs, artifacts/reader.rs` — The page and an artifact's tab look at the folder every 10 seconds, never on the window's thread.
- ✓ [M] Add the artifacts table with search and filters — `artifacts.rs` — A failed reading keeps the rows. The artifacts of a Git worktree are found again when the number of its disk changes.
- ✓ [M] Use the artifact row menu, select several rows and confirm deletion of the reviewed versions — `artifacts.rs`.
- ✓ [M] Open an artifact detail drawer with preview and paged source — `artifacts.rs`. HTML and Markdown use a static reader that skips active content.

### 31. GitHub Tasks lists

Repository-scoped GitHub lists use the selected workspace account when configured — 14 tasks (S 5 · M 7 · L 2)

- ✓ [M] Make the source switch clickable and save the default source — `issues.rs, state.rs` — The current profile remembers GitHub, GitLab, Linear or Jira.
- ✓ [S] Label the views PRs | Issues and save the mode — `issues.rs, state.rs` — The GitHub view survives restarts. Projects is available alongside PRs and Issues.
- ✓ [M] Choose one or more Git projects and combine their GitHub lists — `issues/scope.rs`. Each selected primary checkout uses its own origin and account.
- ✓ [M] Search GitHub with qualifiers — `issues/search.rs, github/work_items/tasks.rs` — Qualifiers, quoted phrases, `AND`, `OR`, `NOT` and groups go to GitHub as typed. As in Orca, each search stays in the current or selected repositories.
- ✓ [L] Add filter menu, presets and pills — `issues/search.rs`, `issues/filters.rs` — Apply presets, choose authors, labels, assignees and reviewers from searchable lists, and remove individual search terms. A name can be typed where GitHub does not give the list.
- ✓ [M] Show sortable columns on wide GitHub lists, with a compact layout for narrow panes — `issues/table.rs`, `pulls.rs`. Sorting applies to the loaded page.
- ✓ [M] Link started workspaces to the original issue or PR, offer Open or Resume and use the row menu to choose another match — `issues/workspaces.rs`.
- ✓ [S] Open Checks from a PR row — `pulls/badges.rs`. An authenticated page uses one batched rollup query and ignores stale revisions.
- ✓ [S] Show placeholder rows while loading, with Retry and account guidance on failure — `issues/table.rs`, `issues.rs`, `pulls.rs`.
- ✓ [S] Add the page bar — `issues/search.rs` — GitHub lists show 36 results per page.
- ✓ [M] Refresh in the background on return and retain page state — `issues.rs`, `pulls.rs`. An already loaded list stays visible. The source, view, submitted GitHub search and selected projects survive restart. As in Orca, page numbers stay in memory.
- ✓ [S] Switch GitHub Issues between origin and upstream, with separate lists, drafts and destination checks — `issues.rs`, `issues/remote_tests.rs`.
- ✓ [M] Show GitHub and GitLab API budgets and PR update frequency — `settings/integrations.rs` — Check REST limits on demand in Integrations. The refresh setting controls the paired host.
- ✓ [L] Search loaded GitHub, GitLab, Linear and Jira tasks in Jump — `issues/jump.rs`. Choose an explicit issue or PR search to submit a new GitHub query.

### 32. GitHub issue and PR pages

Read and write GitHub items from inside the app, after the lists exist — 14 tasks (S 2 · M 12 · L 0)

- ✓ [S] Complete the issue page header — `issues/details.rs` — The issue header links to GitHub and identifies the issue and author.
- ✓ [M] Show comments and edit the issue description — `issues/details.rs`, `issues/comments.rs`, `issues/timeline.rs` — Read comments in pages and save description edits explicitly. Edit your own comments, and open or copy the link of each. What happened between the comments stands in one line each, which needs an account.
- ✓ [M] Add the comment composer with preview, images and mentions — `issues/details.rs`, `issues/images.rs` — GitHub issue and PR comments, thread replies and descriptions have Markdown preview. Comments and replies also have participant mentions. Images from a file or the clipboard are uploaded to the same repository, also for line comments. One picture file copied in a file manager can be pasted too, on macOS and Linux. Dropping an image, and images in the forms for a new issue or PR, are not included.
- ✓ [S] Add reactions on PR comments — `pulls/marks.rs` — Comments, reviews and thread replies show reactions and add or remove your own. Threads also show whether they are resolved, with Resolve and Unresolve.
- ✓ [M] Edit status, labels and assignees on pages and rows — `issues/people.rs`, `issues/original.rs`, `pulls/people.rs` — Issue and PR pages and list rows have searchable pickers. An issue can be closed as completed, not planned or a duplicate of another issue, which is picked from a list with search, and reopened. As in Orca, a PR row does not change the state of the PR, except by merging it.
- ✓ [M] Add the New GitHub issue dialog — `issues/create.rs` — Check the destination and preview the issue before submitting.
- ✓ [M] Add the PR page header and Conversation/Files/Checks tabs — `pulls/detail.rs` — Each tab loads separately for the selected PR revision.
- ✓ [M] Show PR description and review threads with reply — `pulls/conversation.rs`, `pulls/replies.rs`, `pulls/edit.rs`, `issues/comments.rs`, `issues/timeline.rs` — Comment on the PR, reply to its threads and edit its title and description. Text that changed on GitHub is not overwritten without asking. Unsent text survives refreshes and failed sends. Your own comments and review texts can be edited. Resolved threads are folded with their number. What happened between the comments stands in one line each.
- ✓ [M] Add the Files tab tree, options and Viewed marks — `pulls/files.rs`, `diff/stack.rs`, `github/pull_details/files.rs` — All changed files stand on the page that Source Control uses, with review threads at their lines. A diff that GitHub leaves out is read on request from local commits or from GitHub. The page says which files are missing. Viewed marks stay on this computer and are lost when Ruca quits.
- ✓ [M] Add review comments on diff lines — `pulls/line_comment.rs`, `diff/pick.rs` — Post one comment on a line, or several in a row, of the reviewed revision. Pending reviews are not included.
- ✓ [M] Add the Checks tab with details, logs and rerun — `pulls/runs.rs`, `pulls/runs/rerun.rs` — Finished GitHub Actions runs of the reviewed commit can be rerun. A failed job shows a bounded log excerpt with a link to the full log on GitHub.
- ✓ [M] Request and remove reviewers — `pulls/people.rs`, `pulls/row.rs` — The Conversation tab shows each reviewer with their review state. A list row opens the same picker. Requested teams can be removed but not added.
- ✓ [M] Show merge state and merge, close, reopen, ready and auto-merge actions — `pulls/merge.rs`, `pulls/lifecycle.rs`, `pulls/row.rs` — An open PR can be merged at the reviewed commit with a method that the repository and its rulesets allow, the repository's default first. If GitHub does not say which, all are offered with a note. A strip under the tabs shows the merge state and what to do about it. It also holds Reopen, Ready for review and auto-merge with a method the repository allows. Close is under More actions. On a base branch with a merge queue, Merge when ready hands the PR to the queue after a question. Its place is shown, and it can be taken out again. An open PR's list row opens the same actions in a dialog.
- ✓ [M] Send failing checks to an agent — `pulls/runs.rs`, `checks_panel.rs`, `pulls/actions.rs`, `pulls/actions/logs.rs` — The prompt has the names, the outcomes and, for the first five GitHub Actions checks, the lines of the failed step around its last failures, without known secrets. Confirm it on a matching checkout or start a workspace from the reviewed PR.

### 33. Checks panel, PR creation and creating from PRs

Remaining GitHub surfaces in the right sidebar, composer and chat — 24 tasks (S 8 · M 9 · L 7)

- ✓ [S] Put a status dot on the Checks tab — `right_sidebar.rs` — The icon also reports status when the tab is in the overflow menu.
- ✓ [M] Show PR state, summary wording and empty/blocked states in Checks — `checks_panel.rs` — A missing GitHub origin, a failed lookup and an empty result have distinct states.
- ✓ [L] Show check details inline — `checks_panel.rs` — Expand a check to see available steps, annotations and log excerpts.
- ✓ [L] Show and act on PR comments in Checks — `checks_panel.rs`, `pulls/sidebar.rs`, `pulls/picks.rs` — The PR page's comments, reviews and threads with reply, resolve, reactions and Address with agent. A comment opens its file and line in the workspace. Filter by people or bots, and send several comments to an agent at once. They are chosen again if the setup script before that agent fails.
- ✓ [L] Add PR actions to the Checks panel — `checks_panel.rs`, `pulls/sidebar.rs` — Merge with a method, auto-merge, ready for review, close, reopen, and assignees, labels and reviewers.
- ✓ [M] Name the conflicting files of a PR and resolve them with AI — `checks_panel/conflicts.rs`, `comparison/conflicts.rs` — With the commits behind the base, the age of the known base and a Fetch button. Git 2.38 or newer finds the files without touching the checkout.
- ✓ [S] Create a PR from the Checks panel — `checks_panel.rs`, `review/create_pull.rs` — The same button and form as in Source Control.
- ✓ [S] Offer Delete workspace after the merge — `checks_panel.rs` — For a linked worktree at the merged commit. It opens the existing dialog.
- ✓ [L] Create PRs from Source Control with Push & Create and link/unlink — `review/create_pull.rs`, `pulls/create.rs`, `checks_panel/link.rs` — Source Control pushes the branch when needed and creates the PR. The Checks panel links the workspace to an existing PR of the origin or upstream repository by number or URL, or unlinks it, and the card and Source Control follow.
- ✓ [L] Work from a fork whose original project is `upstream` — `github/sidebar/upstream.rs`, `github/push_create.rs`, `pulls/create.rs`, `checks_panel.rs` — The branch's PR in upstream shows on the card and in Checks, can be linked, and can be created there. The form names the repository. Only origin is pushed to. Not yet tried against the real GitHub.
- ✓ [M] Inspect PR checks for the selected attached checkout in a folder workspace — `right_sidebar/folder.rs`, `checks_panel.rs`.
- ✓ [L] Preview a GitHub issue or PR in Create workspace by number or URL and confirm cross-repository use — `creation/lookup.rs`. Only origin or upstream can supply a PR checkout.
- ✓ [S] Warn about fork PR push permissions on the worktree form — `creation/source.rs`.
- ✓ [M] Push to a contributor's fork — `ruca-workspace github/pull_fork.rs`, `creation/source.rs` — A workspace made from a fork's pull request pushes to the contributor's branch and pulls from it, if GitHub allows it. The first push asks and names the fork. Branches of `ruca review prepare-base` are not connected, and the `pr-…` remote stays after the workspace is deleted.
- ✓ [S] Offer a remote base fetch before creating a workspace and identify a cached fallback — `creation/source.rs`. The fetch begins while the dialog is open. Orca fetches without being asked, Ruca only with this box or Keep local main up to date.
- ✓ [M] Show opened-PR and CI lines in chat — `chat/github_links.rs`, `ruca-sessions/chat/opened_pulls.rs` — One line per pull request that a Claude or Codex turn opened with `gh pr create`, with its current checks.
- ✓ [M] Show selected issue and review links and a matching branch PR on the browser New Tab page — `browser/landing.rs`.
- ✓ [M] Show link previews for GitHub links in chat — `chat/github_links.rs` — Hover or focus an issue or PR link to see its card.
- ✓ [M] Add GitHub and GitLab CLI cards to an Integrations page — `settings/integrations.rs` — The Integrations pane shows installed CLI paths and selected account names.
- ✓ [M] Use the sign-in of the GitHub CLI in the window — `accounts/gh_sign_in.rs`, `accounts/gh_login.rs` — A chosen account comes first, then `GH_TOKEN` or `GITHUB_TOKEN`, then the active login of `gh`. The token stays in memory. Agents and paired devices do not get it. Not yet tried with a real keychain.
- ✓ [S] Choose the GitHub sign-in for all projects or one in Integrations — `settings/github_sign_in.rs` — A chosen login also serves the `ruca` command.
- ✓ [S] Say Connected in the welcome only once GitHub took the sign-in — `onboarding.rs`
- ✓ [S] Keep a chosen GitHub CLI login through an upgrade — `accounts/gh_login.rs` — Only for a `gh` at the same place that nobody else can change.
- ◐ [L] Show and create GitHub pull request stacks — `pulls/stack.rs`, `pulls/create/stack.rs` — The page and Checks list a registered stack with state and checks. The form offers the open pull request a branch builds on as the base and adds the new one above it. Merging a stack, rebasing it, and adding an existing pull request to one remain on GitHub.

### 34. GitHub Projects and GitLab

Other read/write sources on existing github::projects and gitlab clients — 10 tasks (S 1 · M 7 · L 2)

- ✓ [M] Add the GitHub Projects picker and toolbar — `issues/projects.rs` — Select a project, choose a saved view and filter results.
- ✓ [L] Add the Projects table view with cell editors — `issues/projects.rs`, `issues/projects/grid.rs`, `issues/projects/item.rs` — Click a single-select, iteration, text, number or date cell to edit or clear it. Fold groups, sort by a header, resize or hide columns; the title stays while the others scroll. An issue or pull request opens with its text, comments, title, labels and assignees, and starts a workspace in the project that has its repository. The issue type cannot be edited.
- ✓ [L] Add Projects board and roadmap views — `issues/projects.rs`, `issues/projects/roadmap.rs` — Board columns are available, and a card moves to another column by drag and drop or from its menu. Roadmap views show a timeline by month, quarter or year, with today's line and foldable groups. Without a date or iteration field they list their items.
- ✓ [M] Add the GitLab source views in Tasks and the create dialog — `issues/gitlab.rs, issues/pick.rs, creation/lookup.rs` — Tasks and New workspace both have a source picker. The dialog searches merge requests and issues together.
- ✓ [M] Add the GitLab item list — `issues/gitlab.rs` — Switch between issues and merge requests. Search by text, #issue or !MR number.
- ✓ [S] Add GitLab My Todos — `issues/gitlab.rs` — My Todos covers the account, including projects outside the current workspace.
- ✓ [M] Add the GitLab item dialog header — `issues/gitlab/detail.rs` — The detail view identifies the item and links to GitLab.
- ✓ [M] Add the GitLab Description tab — `issues/gitlab/detail.rs` — Read the selected description without leaving the list.
- ✓ [M] Add GitLab Conversation and Files tabs — `issues/gitlab/detail.rs` — The tabs show discussions and revision-checked merge request files.
- ✓ [M] Add the GitLab Pipeline tab — `issues/gitlab/detail/pipeline.rs` — Inspect the pipeline and its jobs. For fork pipelines, use GitLab for traces.

### 35. Linear and Jira

Last task sources; clients exist, connection by environment-variable accounts until credential storage is decided — 12 tasks (S 0 · M 7 · L 5)

- ✓ [M] Add Linear scope picker and modes — `issues/linear.rs` — Choose a team and a preset for assigned, created, active, completed or all issues.
- ✓ [L] Add Linear issue list and board — `issues/board.rs` — List and board show the current page. Local calendar dates drive overdue warnings.
- ✓ [L] Add the Linear issue preview with edits — `issues/board/status.rs, issues/linear/edit.rs` — Open an issue, change its status, priority, assignee, estimate, due date, project, labels, title or description, and add a comment.
- ✓ [M] Add New Linear issue and project dialogs — `issues/linear/create.rs` — Create an issue or project for a team after checking the destination.
- ✓ [M] Add Linear projects and views lists — `issues/linear/collections.rs` — Switch between issues, projects and views. Opening a project or view lists its issues; a project view lists its projects first.
- ✓ [M] Create from a Linear issue in the dialog — `issues/linear.rs, issues/pick.rs` — Choose an assigned issue, search, or paste an issue URL. The form is filled as Start workspace fills it.
- ✓ [L] Add Jira scope, presets and saved JQL filters — `issues/jira.rs` — Enter a project key, select a preset or run a favorite or custom JQL query.
- ✓ [L] Add Jira list and board with transitions — `issues/board/status.rs` — Choose and confirm a transition from the issue. Use Jira for transitions requiring another screen.
- ✓ [L] Add the Jira issue page — `issues/jira.rs` — Read Cloud and Data Center descriptions and the available comments.
- ✓ [M] Add the New Jira issue dialog — `issues/jira/create.rs` — Choose a project and issue type, review the required fields and submit once.
- ✓ [M] Create from a Jira issue in the dialog — `issues/jira.rs, issues/pick.rs` — Search by key or text, or paste an issue URL. The form is filled as Start workspace fills it.
- ✓ [M] Add Task Sources settings cards and Jira key casing — `settings/integrations.rs, issues/jira.rs` — Integrations lists task sources. Project keys are normalized to uppercase.

### 36. App and window behavior

A follow-up review identified these app-wide behaviors outside the original feature areas. They can be scheduled between earlier phases.

- ✓ [M] Add native application, Edit, View, Window and Help menus — `app_menu.rs, mac_menu.rs` — macOS has them in the menu bar. On Linux and Windows an Application menu button in the title row opens the same entries, with the user's own shortcuts. Undo and Redo act on the field, editor, explorer, drawing or web page that has the keyboard. Orca's Reload is left out, since it reloads a web interface Ruca does not have. Extra update channels wait for the updater.
- [M] 'Quit Completely...' in the app menu and tray: asks 'Stop all terminal sessions and quit Orca?' (Stop & Quit / Cancel, Cancel is the default), shows a 'Stopping terminal sessions, then quitting…' toast, and on failure 'Couldn't stop every terminal session, so Orca stayed open.'; a plain Quit keeps sessions running so the next launch reattaches — There is no way to quit and stop every session in one step, and no confirmation or progress for it.
- [M] System tray / macOS menu bar icon (on by default) with Open Orca, Settings, Check for Updates..., Quit Completely..., Quit; the icon turns amber with the tooltip 'Orca - activity waiting' when agents need attention — There is no tray or menu bar item, no attention tint and no tray menu.
- ◐ [M] Keep the app in the macOS Dock on close and optionally minimize to the Windows tray — `lifecycle.rs` — A regular Mac app hides to the Dock on window close and restores its workspace when reopened. Minimize to tray on Windows is pending.
- ✓ [S] Window size, position, maximized and full-screen state come back at launch, with the saved bounds checked against the displays now connected — `window_bounds.rs, state.rs` — At launch, Ruca checks the saved position against live monitor work areas, including mixed DPI and negative origins. Wayland leaves positioning to the compositor.
- ✓ [M] Launching Orca again focuses the running window instead of starting a second instance on the same profile; the second launch hands its arguments (links, files) to the first — `single_instance.rs, links.rs` — A later launch on the same profile brings the running window forward, hands over its folder, file or `ruca://` link and exits. Requests are also found without file notifications.
- ◐ [L] Opening a .md, .csv or .tsv file from Finder or Explorer ('Open With', a double-click, or a launch argument) opens it in the floating workspace and turns that on if needed; 'Failed to open the file.' toast — `open_files.rs, single_instance.rs` — A file inside a workspace opens there, also in the running window. A file outside every workspace is refused with a message until there is a floating workspace, so the packages do not register the file types yet.
- ◐ [L] orca:// links open in the desktop app: skill share and plugin install links, bot chat and home links ('That conversation isn't open on this computer.'), bot share links, bot access-request links, and GitHub/Linear connector links returning from a browser trip — `links.rs, bots/link.rs` — `ruca://bot/<bot>` opens a bot's existing Home Chat and `?session=<chat>` one of its chats, from a launch argument or the macOS and Linux packages. Skill, plugin, sharing, access-request and connector links, and registration on Windows, are pending.
- ◐ [M] Clicking a desktop notification brings Orca forward, selects its workspace and focuses the exact terminal pane or chat tab, flashing it and scrolling to the new output — `notify.rs, notify/mac.rs, activity.rs` — Works in a packaged macOS app and on Linux with libnotify 0.8 or later. A click returns a terminal or chat that was scrolled back to its newest output. Windows notifications are deferred, and a notification from an earlier run only opens the app.
- ✓ [S] On its first macOS launch Orca sends 'Orca is ready to notify you' ('Allow notifications so Orca can alert you when agents finish or terminals need attention.') once, so macOS asks for permission — `notify.rs` — Sent by a packaged app only.
- ✓ [S] Show the Session restore failed notice, preserve unreadable window state and offer Restart now — `main.rs, state.rs`
- ✓ [M] Report desktop write failures and offer profile repair or recovery from a backup — `state/saving.rs, state/saving/stopped.rs, state/saving/recovery.rs, catalog_recovery.rs, chat_recovery.rs`, `ruca-workspace/src/catalog_recovery.rs`, `ruca-sessions/src/chat/database.rs` — Failed desktop saves are tried again by themselves. After a change on disk the user keeps this window's version or loads the other one with the next start, and the one that goes stays as a copy (the last five). Quitting with unsaved settings asks first. A user-created copy or fresh desktop settings can replace an unreadable layout, and the last backup or an empty list can replace a damaged project list, after preserving the original bytes. A damaged or missing chat file is reported, and set aside after a confirmation. A copy is kept for 14 days before the form of the file changes.
- ✓ [S] Say why Ruca could not start — `start_failure.rs` — The window and the terminal name the reason, the folder and the remedy.
- ✓ [S] Wait only briefly for the project list on the window's thread — `ruca-workspace/src/reach.rs`, `workspace_meta.rs`, `references.rs` — After three seconds Ruca says that nothing was changed. Opening a workspace or changing its details asks Git before it takes the lock.
- ✓ [M] Know at the start which agents work or wait in workspaces that are not opened yet — `activity/unopened.rs`, `ruca-sessions/src/listen.rs` — Cards, Activity and the window's title show them. Running sessions and turns are read on a worker, without opening tabs, and what waited gives one notification.
- ✓ [M] Go on while the disk of the open workspace stops answering — `reach.rs`, `explorer.rs`, `document/writing.rs`, `workbench.rs` — Files, Git state and terminals are read beside the frames. A notice names the workspace, a save waits, and all is read again once the disk is back. Not yet tried with a real network share.
- ✓ [S] Ask the disk first where a project is added, in project settings, and in the editors of bots and automations — `main.rs`, `sidebar.rs`, `automations/editor.rs`, `bots/` — A form names the folder that it waits for and keeps what was typed. An import that has begun cannot be cancelled. Not yet tried with a real network drive.
- ✓ [M] Ask before unsent text is lost — `unsent.rs`, `unsent/places.rs`, `navigation.rs` — Quitting and restarting list the places first, then ask about unsaved files and settings. Covers messages that are not kept, answers to agents, commit messages, GitHub, Linear and Jira text, bots, automations, new workspaces, notes on web pages and open editors.
- ✓ [M] Enter and Escape act only on what has the keyboard — `workbench.rs, focus.rs, new_markdown.rs, board.rs, chat.rs, find.rs` — The start page starts an agent only from its own field. Escape goes to the menu or dialog in front, else to the field or program with the keyboard. Unlike Orca, Escape in a terminal leaves the board open.
- ✓ [M] The key that ends a syllable neither submits nor closes — `vendor/egui-winit/src/keys.rs` — One guard for every field on Linux and Windows. It does nothing on macOS, where winit withholds the key. Not tried with real input methods.
- ✓ [M] A key from part to part of the window and out of a terminal — `regions.rs, shortcuts.rs, terminal.rs` — Cmd+F6 or Ctrl+F6, with Shift backwards; can be changed. It goes only to what is in sight. The terminal names the bound key to screen readers. Orca has no such command.
- ✓ [S] Panels opened by key take the keyboard and give it back — `regions.rs, workbench.rs` — If the user went on elsewhere in between, the work area gets it.
- ✓ [S] The workspace board by key — `board.rs` — The card menu has Unpin, Select and Deselect.
- ✓ [S] The Menu key opens menus as Shift+F10 does — `vendor/egui-winit/src/keys.rs` — In a terminal it does nothing.
- ✓ [S] Software updates is a dialog that takes the keyboard — `updates.rs` — Closed during a download, it says in a notice how that ended.
- ✓ [S] The board and the session history fit a narrow window — `board.rs, workbench.rs`
- ✓ [S] Explain the first terminal shortcut captured by each command and offer Open Shortcuts — `workbench.rs, shortcuts.rs`
- ✓ [S] Warn about Mission Control conflicts on the current macOS keyboard layout — `shortcuts/mission.rs, shortcuts/mission/macos.rs` — Shortcuts maps the enabled desktop switches to unmodified digits on the active keyboard layout, and refreshes the list after a focus change.
- ◐ [S] A 'Switch input source / language (native)' shortcut (unbound by default; Shift-only chords such as Shift+Space are allowed) passes the key to macOS so Korean/English switching works while a terminal has focus — Shift-only chords are allowed, and the terminal does not receive the key. Actual input source switching has not been verified.
- ✓ [S] A shortcut can be a double-tap of a modifier ('Double-tap ⇧'): the recorder records it and keycaps show it — Double-tap bindings can be recorded, shown and run. The Super key is not available outside macOS.
- ✓ [S] Offer additional commands with no default shortcut — `shortcuts.rs, workbench/commands.rs, workbench/changes_mode.rs` — Clearing a pane, equal pane sizes, pane titles, the session ID, Quick Commands, moving a tab, Checks, child workspaces, a bot's item and a new tab of one agent can have keys. Switching between chat and terminal, deleting the listed workspace, dotfiles and plugins have Orca's usual keys (plugins not on macOS), which give way to the user's. F3 and Command+G are listed with the fixed keys, but give way to a command that has them.
- ✓ [S] Reopen the last active page when the app starts — `main.rs, state.rs`
- ✓ [S] Refresh stale GitHub pull requests and issues when the window becomes visible again — `github_refresh.rs`
- ✓ [M] Drag Explorer and Source Control files to workbench destinations — `workbench/file_drop.rs, chat/documents.rs, creation/file_drop.rs` — Drop files on an editor group, a specific terminal pane, a chat input, a queued message that is edited, an embedded macOS page or the message held for a new workspace. The **Create workspace** dialog takes files dropped from the system.
- ◐ [L] The orca CLI drives the running app: `orca open` starts it without taking focus, `orca file open/diff [--line --column] [--focus]` opens a tab in a worktree, and `orca terminal send/close/set-pane-title` act on panes — `cli_requests.rs, single_instance.rs, ruca-sessions/src/desktop.rs, ruca-cli/src/desktop.rs` — The commands work on the window of the same profile, also for panes of a workspace it has not opened yet, which stays unopened. `terminal close` refuses a working or pinned terminal, and one whose state is not certain. Terminals and agents that Ruca starts find `ruca` at the end of their `PATH` and by `RUCA_CLI_COMMAND` (`own_programs.rs`); `ruca-session` stays out, as it can answer permission requests. `ruca terminal create` opens a tab behind the one in use and runs a command in it; `list`, `read` and `wait` (for the exit or a text) follow it (`cli_requests/create.rs, ruca-sessions/src/terminal_text.rs`). Splitting, switching and reading on from a cursor are missing. Starting and waking the real app without focus has not been verified.
- ✓ [M] Create, edit and run automations from the command line — `ruca-cli automation.rs`, `chat/schedule/proposed.rs`, `automations.rs` — What a command creates or changes stays off until the user has read it on the Automations page and switches it on. `run` does not let a chat do more than it may. For bots, `ruca-session bot schedule` and changes with `schedule-options` also wait for this review. Chat agents cannot register or enable event triggers.
- ✓ [M] Offer Ruca's own agent skill for the command line, with Install, Update and Remove — `skills/own.rs`, `ruca-workspace/src/own_skill.rs` — Tells an agent about files, diffs, terminals, workspaces, Git and automations through `ruca`. Written only by a click, and a changed or foreign file only after a question.
- ✓ [M] Right-click in any text field offers Cut, Copy, Paste, Select All, spelling suggestions and Add to Dictionary; rich Markdown fields add Format (Bold, Italic, headings, lists…) and Insert (Link, Image, Divider) submenus — `text_menu.rs, text_menu/spelling.rs, text_menu/markdown.rs` — Every text field offers Cut, Copy, Paste and Select All, and on macOS the system's spelling suggestions and Add to Dictionary. The Markdown source editor and the chat composer add Format and Insert.
- ✓ [S] Allow key repeat on macOS while preserving explicit press-and-hold preferences — `lifecycle.rs`
- ◐ [M] Agent terminal tabs take the conversation's title from the agent's session history (Claude and Codex session names) and update as it changes — `terminal/session_title.rs, agent_report.rs` — On macOS and Linux with Agent status hooks, Claude Code names the conversation it has open. Its tab follows that through `/clear` and `/resume`, for any command, for one started by hand in a shell and for a terminal kept from an earlier run; after `/branch` from the next prompt on. Without the hooks it works for a conversation continued in the CLI, a launch command that names a session ID and a new Claude conversation, which Ruca starts with an ID of its own (`--session-id`). Codex names no thread in its terminal: a new conversation is named after the first prompt, and one started by hand or kept from an earlier run has the title Codex sets, which holds the thread's name.
- [M] Automatic updates show a 'Downloading Orca {version}…' toast, then 'Installing Orca {version}…' with 'Orca will restart automatically.' — A download that you start can be canceled and goes on on a slow line, and a build can carry its own update source. There is still no background download, no install and restart, and no toasts. Whether Ruca looks for updates by itself is not decided.
- [S] A copied webhook key leaves the clipboard after a minute unless something else replaced it — Ruca offers no secret to copy, so there is nothing to clear. Build this together with the first button that copies one.
- ✓ [M] Tell a screen reader the state of cards, headers and folds — `sidebar/states.rs, sidebar/list_keys.rs, fold_words.rs` — A card is read as its name, whether an agent waits for you, unread, what else goes on, pinned, pull request and failure; a folded header tells whether something under it waits, is unread or works; every fold says whether it is expanded. Each state has a shape of its own. Not yet tried with a real screen reader.
- ✓ [M] Say the marked row of every searched list, its match count and long waits to a screen reader — `controls/spoken.rs` — The keyboard stays in the field. Said once, when the mark has rested.
- ✓ [S] Say the end of an agent's turn in the chat in view — `chat/ended.rs` — Also in rooms and for terminal agents shown as chats. An error is said without the credentials that it can repeat.
- ✓ [S] Use the emoji picker by key — `controls/emoji.rs`
- ✓ [M] Follow the system's reduced motion — `motion.rs` — Asked at the start and when the window gets the keyboard. Animated pictures still play.
- ✓ [L] Show a workspace's whole tab strip at once after a start — `workbench/strip_filling.rs, terminal/opening.rs, explorer/expected.rs` — A worker reads terminals and files, those in view first. What is typed in a terminal that is still being read goes to it.
- ✓ [L] Read terminal output beside the frames and take it in within a time limit per frame — `terminal_session/reader.rs, terminal_session.rs, terminal/following.rs` — A flood in a hidden tab does not hold up the window. Output beyond the 4 MiB that a session keeps is lost to scrollback, as before.
- ✓ [M] Draw nothing while terminals are quiet or the window cannot be seen — `terminal/following.rs, status_bar/resources.rs, vendor/egui-winit, automations.rs` — Output, bells, questions and due automations still wake it. Windows and Wayland tell only that a window is minimized; on Windows a frame every three seconds stays.
- ✓ [S] Keep the tab of a file that cannot be opened — `explorer/expected.rs, workbench/editor_view.rs` — It is crossed out, says why, and opens the file once it is back.
- ✓ [M] Keep 320 points for the tabs in a narrow window — `side_room.rs, right_sidebar.rs, sidebar.rs, bots/panel.rs, board.rs` — Orca only narrows the right sidebar. Here it then closes, and after it the left one; both come back in their old width. One that the user opens stays.
- ✓ [S] Fit dialogs into small windows and 200 % — `controls.rs` and the dialogs — They follow the window, scroll inside, open at their start and keep their buttons in view, also under a long error.
- ✓ [S] Visible edges in the light theme — `theme.rs, board.rs` — Fields, switches that are off and the focus ring have 3:1, and so does the selected card's edge in both themes. No high contrast mode yet.
- ✓ [M] Keep long Markdown previews quick — `markdown/parsed.rs`, `workbench/preview_find.rs` — The text is parsed once for each change, and only what is in view is laid out. The first frame and a new width lay out all of it.
- ✓ [M] Read only changed files again after a change on disk, off the window's thread — `document.rs`, `explorer.rs` — An answer that comes late never replaces what was typed or saved meanwhile.
- ✓ [S] Notice changes in repositories whose status is longer than 1 MiB — `watch.rs`
- ✓ [M] Keep the bars of the editor, the Changes tab, the conflicts, the chat, Tasks and its open items whole in a narrow tab — `controls/room.rs, workbench.rs, review.rs, conflicts.rs, chat.rs, issues.rs, pulls/detail.rs` — The least needed buttons go into the menu, a switch becomes a menu, filters go on in another row. The keyboard and an open menu stay where they are.
- ✓ [S] Fold the app rail into More in a low window — `rail.rs` — Pages from the bottom up, as in Orca. Reveal current and the board go first.
- ✓ [S] Show the marked row of the palette and lists like it in the light theme — `controls.rs`

### 37. Upstream Orca changes (November 29 to December 5, 2026)

This phase covers relevant changes from the 178 feature commits Orca added between `a86245c` and `1e63cf0`. It defers upstream changes to mobile, the `orcad` daemon, WSL, accounts and usage, pairing and relays, orchestration, and MCP. The E′ redesign comes first because it revises the appearance of work already marked complete in phases 5–7.

#### E′ tab and split-pane redesign (Orca #57460)

- ✓ [M] E′ tokens and a flat app canvas: group card, pill tab and pane card tokens, one layer of lines — `theme.rs`
- ✓ [M] Pill tabs with no underline or selected outline, focused/unfocused strip cues, leading icons and compact pills when narrow — `workbench.rs, tabs.rs` — Pill tabs, dividers, and unfocused group styling are in place. Tabs shrink evenly and the chevron is hidden below 260 px. The selected tab stays at the edge of a scrolled strip, beside that end's chevron.
- ✓ [M] Tab groups as borderless tiles holding a pane card, gutters only at 2+ groups, flush outer edges with inner-seam rounding — `workbench.rs` — Each group owns its tab strip and creation menu. Cards have a 6 px gutter. Every card has 8 px corners, at the seams too, and its toolbar or page no longer covers them.
- ✓ [M] Every split pane as a rounded pane card with 4px gaps, a borderless single pane, and a focus outline on every side — `split.rs` — Cards have 6 px gaps and an active border. A pane reached from an agent row, a notice or the pane shortcuts flashes at its edge. Orca flashes it for the first two only.
- ✓ [M] A quiet 24px pane header with status, agent icon and a derived title in every split pane; plain shells named after their folder; a narrow pane drops its sub-label whole — `split.rs, terminal.rs, terminal/session_title.rs, terminal/prompt_title.rs` — Includes header and title rules for narrow panes and folder-based tab names with a · 2 suffix for duplicates. An agent pane shows the name the user gave it, else its session's name, else the first clause of its first prompt, else its program's title.
- ✓ [S] Status bar painted on the app canvas with no top line — `status_bar.rs`
- ✓ [S] Right sidebar closed into a card that follows the pane cards, the selected activity tab as a pill, a faint light-only edge next to a lone pane — `right_sidebar.rs` — As in the upstream revision, the sidebar sits directly on the frame and the selected tab uses a pill. That revision's shell hides the light-only edge, so there is none here either.
- ✓ [S] Browser toolbar tinted like the strip and editor insets inside cards; full app pages have no pane card — `browser.rs, workbench.rs` — Editor insets, the browser toolbar tint and the address field are in place. The toolbar is 41 pt tall, as Orca's.
- ✓ [S] Drag-handle design D on tab-group and right panel dividers — `workbench.rs, right_sidebar.rs` — Group and split-pane gutters show the handle band and line after a 200 ms delay. As in Orca, a sidebar's edge has only the cursor. The arrows, Shift with them, Home and End move a focused divider or the right sidebar's edge, which then shows a line. The grab area is egui's own.

#### Other UI changes

- ✓ [S] Workspaces removed toast in one row with an outlined Review action — `sidebar/cleanup.rs, toast.rs` — It appears when a run of Review workspaces ends while its dialog is closed, and Review opens the result.
- ✓ [M] Tell build output from the user's ignored files in Review workspaces, and keep its ticks on Refresh — `sidebar/cleanup.rs`, `ruca-workspace/src/lineage/made.rs` — Ignored files are listed by name. Only what a tool certainly makes again is listed apart, and the confirmation says that every file in those folders goes.
- ✓ [S] Local main behind toast redesign (no icons) — `local_base.rs` — The 'Keep main up to date?' suggestion is offered for a checked-out base too.
- ✓ [S] Animated disclosures in the editor, settings, dialogs and Hidden projects — `controls.rs` — The Markdown outline and the collapsing sections of settings, the create dialog and Hidden projects use Orca's 200/180 ms. Sections elsewhere keep egui's timing. The files of a diff fold at once: a diff is laid out as one text, so a file has no height of its own to animate.
- ✓ [S] Draw the Jump loading skeleton with leading circles, trailing pills and a 150 ms height glide — `controls.rs`.
- ✓ [S] Hide the command button when empty and offer the last command plus a menu when commands exist — `workbench/quick.rs`
- ✓ [S] Organize Advanced as a compact property list — `main.rs`, `creation/setup.rs`. More options includes the sparse preset editor. Setup is in the list under Branch, and Advanced opens by itself while its script still waits for a choice. The script is always shown, where Orca folds it under Show details.
- ✓ [S] Show a folded PTYs list with one row per workspace in Resource Manager — `status_bar/resources.rs`
- ✓ [S] Group worktrees with unknown origin by directory in one bounded list, show worktree scan failures and allow dismissal of the Bots introduction from its context menu — `sidebar/visibility.rs`, `sidebar.rs`, `bots/sidebar.rs`.

#### Defaults for new profiles

- ✓ [S] App rail and Activity Center on for new profiles; the app rail auto-hides like the Dock (grabber, hover the left edge, pin) — `state.rs`, `rail.rs` — Activity is on the rail under Workspaces with an unread dot, and takes the sidebar while open. Without the rail its bell stays in the sidebar's header. The dot does not count bots that need you.
- ✓ [S] Hide the default branch in the sidebar by default, with a one-time notice (Show / dismiss) and Undo — `sidebar.rs, state.rs` — Orca reverted this in #54580. Ruca already matches the upstream revision.
- ✓ [S] Hide the Workspace board for new profiles; Reveal current moves to the app rail — `sidebar.rs, rail.rs` — New profiles start with the board hidden. Reveal current and Board are on the rail, and Jump to top remains at the foot of the sidebar. The board has a shortcut command, unbound as in Orca. Orca's one-time notice says the board moved to the bottom bar and shows only without the rail, where Ruca's board has always been, so it is left out.
- ✓ [S] Composer details row (folder and branch) on for new profiles — `chat/details.rs, state.rs` — The row sits below the composer and its setting is under Appearance › Chat. It names the machine, and its branch picker switches the checkout once uncommitted changes are committed or discarded and no agent works in it.
- ✓ [S] Offer Minimal and PR focused card styles — `sidebar/display.rs`. A new profile is asked once, above the workspace list, after its first agent run with two workspaces. Orca's note floats beside the sidebar and also has the Card display switches, which Ruca keeps in Workspace options.

#### New features

- ✓ [S] Source Control header button to switch list and tree view (replaces View as tree in the menu) — `review.rs`, `review/tree.rs`, `state.rs` — The profile keeps the chosen layout across workspaces and restarts. Folders nest, share a row when nothing is beside them, and fold by click and arrow keys.
- ✓ [M] Give Explorer one search field for file names and text — `right_sidebar.rs, search.rs` — Filename results have file actions. The app keeps up to 64 workspace drafts in memory and delays text scans by 300 ms. Text search runs on up to four threads and lists matches as they arrive, one row each. It stops at 2,000 matches or 60 s and says so, and names the files not searched. A click selects the match, and Command+Shift+F takes the selected text.
- ✓ [M] One-click Sync for local-only commits on the base branch: backup branch, compare-and-swap move, Undo — `ruca-workspace, main.rs` — For a base branch that is not checked out, Ruca supports fast-forward, Sync, Undo, and Stop checking. The setting defaults to off. While it is on, the base is fetched before a workspace is created (at most 60 seconds, then the copy fetched earlier is used), and a checked-out base without tracked changes is updated with `merge --ff-only`. A shallow clone offers Unshallow, which runs in a terminal tab.
- ✓ [M] Activity keeps read rows: Unreads toggle, mark read/unread, Clear, Select All/None/Read/Unread, J/K/Enter/U/E/X keys — `activity.rs, activity/inbox.rs` — The terminal thread list supports range selection and scoped keyboard actions. Cleared items return on new activity. What is unread in chats survives a restart. Marks of terminals and cleared rows do not.
- ✓ [M] Reply to a bot item from Activity — `bots/needs.rs`. A local owner comment requires an explicit save against the displayed revision. The reply does not start the bot.
- ✓ [M] Chat: reply to a specific message — `chat/reply.rs` — Reply from a prompt or answer and review the quote in the composer.
- ✓ [M] Find across a chat’s stored history — `chat/find.rs` — Search stored prompts, visible Markdown replies and notices across history pages.
- ✓ [L] Style Markdown live in the composer and continue code blocks and lists with the keyboard — `chat/composer.rs`, `chat/composer/code.rs` — Enter adds a line inside a fenced block. Shift+Enter continues a list. A closed block has the colours of its language, which a button on its first line or Option/Alt+Down chooses from a list. Only code that changed is read again.
- ✓ [M] Chat diff cards with syntax colours and changed-word marks (after phase 29's diff cards) — `chat/edit_cards.rs, diff/ink.rs`
- ✓ [S] Compaction row with sizes, a running state and failures — `chat.rs, ruca-sessions` — Claude chats show progress, sizes and failures. Codex chats show a finished compaction and the size it left, and one that is running where Codex runs over `codex app-server`, which now includes Full access. `codex exec` does not report its start, and neither reports a failure. Idle Claude chats over 200k tokens are compacted before their prompt cache expires when that is turned on (off by default).
- ✓ [M] Notes on chat images; every attachment opens in a preview, HEIC/TIFF converted to JPEG — Open draft, queued and sent attachment chips for local image, text or binary previews. Stored copies are checked against the owning chat. Image notes remain available. Supported HEIC, HEIF and TIFF pictures convert to JPEG on macOS, Linux and Windows within the image limits. `chat/{documents,files}.rs`, `chat/pictures/{data,media/text}.rs`, `workbench/note_pictures.rs`.
- ✓ [S] Queue messages while a worktree is being created — `creation/composer.rs`, `chat/creation.rs`, `chat/queued.rs`. Persist accepted messages together and recover the draft after a failed handoff.
- ✓ [S] Hidden characters stripped from pasted and quoted prompt text, with a warning — `chat.rs`, `chat/documents.rs` — Pasted text, Add to chat, terminal quotes and the included text of dropped documents are cleaned, with a warning. A paste of 32 KiB or more becomes a **Pasted text** attachment, sent whole in the message. A paste over the limit of a message becomes the file `Pasted text.txt`, up to 16 MiB.
- ✓ [M] Pasted links keep their addresses — `chat/pasted_links.rs`, `terminal/image_paste` — Links that are copied from a page arrive as Markdown links, and an address pasted over words links them, with one Undo back. Code, text with Markdown links of its own, more than 256 links, HTML over 1 MiB and a page that takes over half a second to read stay as copied. Command+Shift+V or Ctrl+Shift+V pastes the words alone.
- ✓ [S] Offer chat line height and share text size with bots and automations — `chat/appearance.rs, automations/runs/detail.rs` — Native chat supports line height and text size. Bot chats and group rooms use both, and an automation run's output and prompt share the text size.
- ✓ [S] Open saved HTML and Markdown from chat links and diff headers — `chat/message.rs`, `chat/edit_cards.rs`, `browser/preview.rs`. The file names of per-edit chat cards and of the changed-files list have the same menu.
- ◐ [L] Group local repositories, register folder workspaces and show the changes of all attached repositories at once in Source Control — `folders/worktrees.rs`, `right_sidebar/folder.rs`, `review/sections.rs`. As in Orca, View all opens one repository's diff. One message can be committed in every repository with staged changes (`review/shared_commit.rs`). Shared project secrets remain open.
- ✓ [M] Bots: reassign an item to another bot or owner; block closing items with open PRs, live workers or waits — `bots/needs.rs`, `chat/items/assignment.rs`, `chat/items/guard.rs` — A linked GitHub pull request counts as open for a day after the sidebar last read it open. Reassigning starts no bot.
- ✓ [S] Show Skip on the first-bot introduction and preserve the suggested agent in New bot — `bots/sidebar.rs`, `bots/editor.rs`.
- ✓ [M] Browser: select several elements, copy/cut them, and move through the DOM with the keyboard (after phase 23) — `browser/annotate.rs`, `browser/annotate/picker.js`. As in Orca, a cut copies and clears the selection, and the page stays as it is.
- ✓ [M] Mermaid diagrams in Markdown — Mermaid fences draw locally in Markdown and chat. Switch to source, copy code or use Find. Unsupported or oversized diagrams stay readable as code. Exports include rendered diagrams as PNG. `markdown/diagrams.rs`, `markdown/pdf/code.rs`, `chat/message.rs`.
- ✓ [S] Plugins page: Alpha tag on the heading instead of the banner — `plugins.rs`
- ✓ [S] Agents: Gemini CLI back as a terminal, chat and bot agent; MiniMax Code and Reasonix as terminal agents — `main.rs, settings.rs` — MiniMax Code and Reasonix are added, and Gemini takes its place in the picker order with --yolo. Gemini chats offer Orca's model list, and the three agents have their logos.
- ◐ [M] Continue a Copilot CLI terminal session in chat — `chat.rs, chat/copilot.rs, ruca-sessions` — Copilot is a chat agent over `copilot --acp`, and a conversation opened with Continue in CLI goes on in chat. A Copilot CLI started by hand in a terminal is shown as a chat in place once one of its hooks named its session. The CLI goes on running there, so `copilot --acp` does not load that session. Requests for approval wait on a card in turns sent from the desktop and are refused in others. The model picker shows the models Copilot reports for the account, and the reasoning efforts it reports for the chosen model; both are set before every message, and one Copilot does not offer or refuses ends the turn unsent. There is no Assisted mode: Copilot's own lets a model judge each request, commands included, and nothing in the protocol says reliably that a request is only a file edit. Not yet run against a signed-in Copilot CLI.

## Using the latest desktop features

### Activity

Open the sidebar bell to browse agent terminals and native chat threads. Select a range with Shift-click or filter to **Unreads**. While the list has focus, J/K move, Enter opens the thread, X selects, U toggles read status and E clears finished activity without closing its session.

### Tasks

Choose a source in **Tasks**. The selection survives a restart. **Settings → Integrations** shows the active account or environment setup, the local GitHub and GitLab CLIs, on-demand API limits and the paired host’s check frequency.

| Source | What you can do |
| --- | --- |
| GitHub | Switch between PRs, Issues and Projects. Type to filter the current page and press Enter to search the repository. Choose filters from lists. Merge a PR or ask for reviewers from its row. Open a PR’s Conversation, Files or Checks. Preview and submit a new issue, edit an issue description or post a comment. Comment on a PR and edit its title and description. Attach images to comments and descriptions. Change the status, labels and assignees of an issue and the labels and assignees of a PR on its page or in the list. Edit text, number, date, select and iteration cells in a Projects table. Drag a board card to another column, or use the menu on the card. |
| GitLab | Search issues and merge requests or look up `#123` or `!123`. Read descriptions, discussions, changes and available pipeline details. My Todos covers the selected account. |
| Linear | Pick a team and filter by assignment, creator or status. Use list or board view, read the issue and check its due date. Create an issue or project for a team. |
| Jira | Filter by project or preset, run JQL and choose a saved Jira filter. Read Cloud and Data Center issues and available comments. Create issues using the selected project’s supported fields. |

Open a Linear or Jira issue and choose **Change status** to review the account, current status and destination before applying a change. Jira transitions that require an additional screen stay in Jira. **Start workspace** opens a form with an issue-based branch name and prompt for review.

### Chat and queued images

Expand a turn for its duration, files and commands. **Find in chat** searches saved prompts and visible reply text across pages. Use **Reply** on a message to quote it in your next turn. The composer styles Markdown as you type. Enter adds a line inside fenced code and Shift+Enter continues lists. Use the Send button to submit explicitly. The right sidebar’s **Agents** lists conversations in the workspace.

Choose a model for Claude or Codex and attach up to ten images totaling 8 MiB. Ruca accepts PNG and JPEG, converts TIFF, HEIC and HEIF locally on macOS, Linux and Windows. Preview an image, add a numbered note and send a marked copy. Queued prompts keep their image references. Choose Ask for approval, Accept edits or Full access to set the permission mode.

**Profile upgrade.** Opening the chat database upgrades it to schema 8 for queued images. Existing text-only queue entries are retained. Older binaries that support only schema 7 cannot open the upgraded database. If you need to switch back, keep a backup of your profile from before the upgrade.

## Settings and tab workflows

A first visit to an empty workspace starts a shell after session restoration. A restored workspace keeps its tabs. Closing the last tab intentionally leaves the workspace on the empty chooser.

The table uses **Mod** for Command on macOS and Ctrl on Linux and Windows. These are the default bindings.

| Action | Expected result |
| --- | --- |
| Open Settings with work in progress | Settings occupies the work area. The tab count, split layout and unsaved edits stay intact. On macOS, Command+Comma also opens Settings. |
| Open Settings again | Search clears and the current section stays selected. Back to app still returns to the view that first opened Settings. |
| Leave Settings | Back to app restores the originating view and input. Escape clears a nonempty search first. The Shortcuts section asks for a second Escape. |
| Choose Move Tab to Split from the tab menu | The moved tab takes focus. Ruca supports two groups, either side by side or stacked. |
| Double-click a terminal or standalone chat title | Enter or clicking away commits. Escape cancels the edit. Clear the title to follow the automatic title again. |
| Rename a file while Settings opens | The renamed file retains its tab and receives input when Settings closes. |
| Open **+** on the inactive side | Escape closes the menu and returns keyboard focus to that **+** without switching groups. Enter on the button reopens the menu. With the search field empty, press Enter again to start one shell. |
| Navigate the **+** menu | Down enters the action row, Left and Right select an icon, and Enter runs it. Holding Enter while opening the menu should leave the search field empty and the tab count unchanged. |
| Search in **+** | Up and Down select results. Enter activates an existing tab where it lives or opens the chosen file in the invoking group. Retry and Open anyway keep that destination. |
| Run a saved command from a strip | A new local terminal opens in the group you chose. Without **Append Enter**, the command waits for review. A saved agent prompt opens the launch picker. |
| Press Mod+T, Mod+Shift+B or Mod+Shift+M | The active group gets a new built-in terminal, browser page or Markdown note. A configured external terminal opens in its own window. Repeated chat and browser creations keep independent state. |
| Duplicate a browser tab | The copy opens beside the original in the same strip. It uses the committed web address. Unsubmitted address text and access to local files stay with the source. |
| Open a browser in a split on macOS | Command+Option+B opens the right group or creates it. In a stacked pair, the new page opens in the opposite group without rearranging the split. |
| Switch or close tabs | Ctrl+Tab stays in the current group. Let go of Ctrl to switch or press Escape to cancel. Mod+W closes the focused terminal pane first. Closing a selected tab prefers the last visited tab in that group, then a neighbor. |
| Close several tabs | Close Others and directional closes affect the clicked strip and skip pins. Mod+Alt+W targets unpinned editor tabs across the workspace. A canceled save prompt stops remaining closes. |
| Reopen a closed terminal with Mod+Shift+T | A fresh shell opens. Ruca does not rerun the old program or restore its scrollback. |
| Save a new Markdown note | A blank note starts as `untitled.md`, with a numbered suffix on collision. Save as retains the cursor, selection, undo history and scroll position. After a restart, Ruca keeps restored notes on disk when you close them. |

To check placement, open three tabs, move the middle one to the right split and leave it selected. Open a file with the left **+**, then click the right terminal and press Mod+T. Closing the new shell should return typing to the previous right terminal. Repeat with an upper split and with Settings opened twice while both files have unsaved edits.

Reference behavior comes from Orca’s [Settings actions](https://github.com/stablyai/orca/blob/a1fe5129c59/src/renderer/src/store/slices/ui/ui-slice-settings-actions.ts), [group creation commands](https://github.com/stablyai/orca/blob/a1fe5129c59/src/renderer/src/components/tab-group/workspace-model/useTabGroupCreationCommands.ts), [keyboard creation commands](https://github.com/stablyai/orca/blob/a1fe5129c59/src/renderer/src/components/terminal/tab-lifecycle/use-terminal-create-actions.ts) and [tab selection history](https://github.com/stablyai/orca/blob/a1fe5129c59/src/renderer/src/store/slices/tabs/tab-selection-history.ts).

## December 17 upstream review

The [Orca comparison](https://github.com/stablyai/orca/compare/1e63cf00c51...a1fe5129c59) covers 5,064 commits since the phase 37 reference. Of these, 362 had a subject beginning with `feat(` or `feat:`. That count describes the upstream history. The task totals above still use the same 463 planned entries.

| Selected upstream change | Where to try it in Ruca |
| --- | --- |
| [GitLab search](https://github.com/stablyai/orca/commit/bd8300efc22) | Choose GitLab in Tasks, then search issues or merge requests. |
| [Linear due dates](https://github.com/stablyai/orca/commit/fad4f5ee13a) | Open a Linear list or board. Overdue labels use the local calendar and exclude completed and canceled issues. |
| [GitHub close reasons](https://github.com/stablyai/orca/commit/979c7d8f54b) | Search closed issues in Tasks to see the available reason. |
| [Explorer search](https://github.com/stablyai/orca/commit/1ddc4ff4998) | Focus the file tree and use Find. The toolbar also exposes the search shortcut. |
| [Shortcut search terms](https://github.com/stablyai/orca/commit/f114136f162) | Search Settings for hotkey, keybind or keymap. |
| [Project badges](https://github.com/stablyai/orca/commit/d7ecfc4e6d7) | Use the card display controls for project icons and names. Korean and CJK initials use a single character. |
| [Composer height](https://github.com/stablyai/orca/commit/ed17837e69d) | Type a multiline chat draft. Its growth limit follows the pane height. |

The original protocol comparison stays pinned to `5340578`. Later renderer changes are tracked independently.

## December 18 desktop verification

The [December 18 comparison](https://github.com/stablyai/orca/compare/0a6cc07d0d5...056ed2fd807) covered 252 upstream changes. The checks below use Ruca’s own PTYs, local conversation store and isolated profiles.

| Interaction | What to check |
| --- | --- |
| Restore a split at a saved zoom level | Both groups use the saved scale and font on the first layout. A session notice avoids prompts and the cursor. |
| Close Find and immediately edit a title | Typing edits the label. Enter returns focus to the original pane. |
| Reset after a full-screen command | The same shell keeps its history. The worker records where the reset occurred, including repeated resets. |
| Navigate terminal output | Search a line with two matches, step backward, and open a diagnostic after Korean text. The editor reveals the requested line and column. |
| Move between conversations | Drag a result from Agents onto the other group. Existing conversations keep their original tabs and an unsaved workspace still asks before navigation. |
| Hand off an agent session | Choose the destination and range. Cancel at either step to discard the prepared copy. Launch chat opens a draft. |

See [terminal and agent workflows](usage.md#panes-and-tabs) for controls and limitations.

## December 19 desktop verification

The [December 19 comparison](https://github.com/stablyai/orca/compare/056ed2fd807...d0c61eb25f5) adds 138 upstream commits to the desktop review. The protocol audit stays pinned to its earlier reference. The UI task count measures completed interactions, with each task weighted equally.

| Interaction | What to check |
| --- | --- |
| Leave a split comparison open | With three tabs in two groups, open General, Getting started and Terminal, then return to the app. The same comparison, Markdown preview and selected files should remain visible. |
| Resize a split | Drag the divider between groups and a divider inside a terminal tab to different positions. Quit and reopen. Check both proportions, then shrink the window and enlarge it again. |
| Split in another project's directory | From a shell in workspace A, change to the root of workspace B and split. With a shell that reports its directory, the child should start in B and stay on A’s strip. Reopen B first. Its Sessions list should omit A’s child. |
| Open a folder in the built-in terminal | Set a custom shell and arguments. Open a folder with spaces in its name from Explorer. The active group should gain one shell in that folder with the chosen arguments. |
| Switch during Korean composition | Begin composing a character, then change tabs or open Settings. The new field should receive neither the unfinished character nor its confirmation key. Return to the terminal and type normally. |
| Return to an existing chat | Leave the cursor in the middle of a draft. Open a second chat in the same group, then close it or select the original tab in **+** search. Type immediately and verify the insertion point. |
| Resume an interrupted reply | Only the latest eligible conversation resumes. An existing draft stays in the composer. |
| Review a document in chat | Check the workspace path or review the full UTF-8 text. Changing the file after approval should require a new review. Dropping onto the transcript leaves the draft alone. |
| Reopen a draft | Text, pictures and files should return to the matching account, workspace and conversation. A new unsent tab has a separate identity. Sending clears what was stored, and **Remember unsent chat text** turns it off after a confirmation. |
| Check terminal output | Split a Unicode terminal title across reads. Its terminator should leave the next visible character, bell and color intact. |
| Move a workspace card | A collapsed status header changes status without reordering. Moving a card into Pinned preserves its status. |
| Check resource usage | Open the PTY count to see the live tree. Close the panel or leave the window to stop requesting samples. A completed session whose files change must be checked again. |
| Restore a window | Keep a visible window on its secondary display, including a window at the minimum size. Remove that display to let the OS choose another location. Wayland manages its own positions. |

See the [desktop user guide](usage.md#projects-and-editor) for setup, keyboard controls and storage limits.

## December 21 desktop verification

The [usage guide](usage.md#workspaces) covers these controls. The table describes local verification without a live provider account.

| Interaction | Expected result |
| --- | --- |
| Enable repeated pins and switch grouping | A pinned checkout can appear twice. Keyboard navigation counts it once. Dragging from Recent to a new position offers a return to Recent. |
| Replace a linked checkout at the same path | Its old creation source and folder attachment no longer identify that directory. |
| Create from a task | Confirm a cross-repository selection and review the prompt. A changed PR head stops creation. A failed base fetch identifies the cached commit if one is available. |
| Cancel or retry creation | Before and during the checkout, cancellation leaves no files and no new branch. A wait for a server ends with it. Once the files are written, or on Windows once Git begins, the checkout stays and the launch is skipped. A failed request reopens for review. |
| Cancel a change of workspace with an unsaved editor | The file stays open. The new checkout has an unsent chat draft and starts no agent. |
| Prioritize a queued message | Only the reviewed turn can be interrupted. Other messages retain their order. A concurrent edit prevents clearing the queue. |
| Return to an issue draft | The project, remote and issue select the draft. A removed project cannot receive a submission. |
| Attach two repositories to a folder | Select each checkout in Source Control. Its files and checks belong to that checkout. Detaching leaves files and branches in place. |
| Prepare a fix for a failing check | The prompt includes failing check names and outcomes and the lines around the last failures in the failed steps' logs, which can be left out. If the checkout or origin changes, launching stops and the user can copy the prompt. |
| Choose projects in GitHub Tasks | Same-numbered issues keep separate targets. One failed repository does not erase other results. |
| Enter a malformed keybindings file | Diagnostics explain the error and the last working key map stays active. |
| Switch sparse Explorer roots | A file outside the selected root can still open. Returning to the previous root keeps uncommitted and unsaved changes. |
| Edit an automation | The schedule keeps its identity and prior runs. A stale bot revision or replaced destination requires a fresh selection. |
| Inspect a scheduled run | The first turn, time and original workspace remain available after changing the schedule target. |
| Open an HTML artifact | Text and structural formatting are rendered locally. Updating or deleting the source retires the old preview. |

## Open decisions

- **Bulk workspace cleanup** (21 features with the force delete of one worktree, the Review workspaces dialog, its size scan and the batch delete from the sidebar, which are built). Decided on 2026-11-30 in a practical form: a cleanup list to review, and no deletion without a confirmation. The dialog lists every linked worktree with what holds it back and the disk space it takes, sorts by size, names what is lost before one confirmation, and deletes one after another. Cards selected in the sidebar with Command, Ctrl or Shift open the same review with just these. Still open are automatic cleanup rules.
- **Ending sessions in bulk** (4 features). Add Kill all sessions, the PTY list with End selected, and terminal-service restart banners? Ruca has one worker per session and no daemon, so this is new destructive behavior.
- **Deleting data outside the workspace** (3 features). Should Ruca delete agent history (~/.claude, ~/.codex) with a workspace, delete skill folders from agent directories, and offer an Uninstall that removes app data and hooks?
- **Interactive chat provider protocol and MCP** (8 features, of which approval and question cards are built for Claude, Codex, Copilot and OpenCode 1, cards for what MCP servers ask in Claude and Codex chats, steer for Claude and Codex, and Plan mode for Claude). Decided on 2026-11-30: the chat runner becomes interactive. Claude turns from the desktop keep their input open now. Codex turns in Full access run over `codex app-server`, whoever sent them, and so do those from the desktop in Ask for approval or Accept edits; the rest stay on `codex exec`, listed at the head of `codex_server.rs`. What an MCP server asks for through such a Codex turn, a form or a page to open, is shown on a card that names the server, and so is Codex's request to use a server's tool (`chat/asks/form.rs`, `ruca-sessions/src/chat/asks/form.rs`). The same requests from Claude have the same cards, in every permission mode of a turn sent from the desktop (`ruca-sessions/src/chat/asks/claude_mcp.rs`). When a server tells Claude that a page is done, the card or its row says so. OpenCode 1 turns from the desktop run over `opencode serve` from version 1.4 on, one server for each turn on 127.0.0.1 with a random password; all others stay on `opencode run`. Its questions are shown on the question card, with OpenCode's question tool on only for such a turn, and a denial can say what to do instead. OpenCode ends its turn when a question is dismissed or one of several requests is denied, and the chat says so. Plan mode has a switch and `/plan` in the composer: Claude changes no file while planning, shows its plan on a card, and goes on with the chat's own permission once the user approves it. A message can be steered into a running turn sent from the desktop, to Claude or to a Codex that runs over `codex app-server`. The agent reads it after the tool that runs, or right after its reply; Codex breaks off a reply it is still writing. One that was refused or never read goes back to the queue, and one nobody can tell about is shown and not sent again. Codex turns over `codex exec` take no messages. `/mcp` shows the MCP servers of a Claude or Codex chat's latest turn as the agent reported them (`chat/mcp_tray.rs`, `ruca-sessions/src/chat/mcp_servers.rs`), and project settings list the project's MCP configs without their secrets (`settings/mcp.rs`). Signing in, reconnecting and turning servers off need an agent that keeps running between turns. Rewind to here is built for the chats of every agent: the next turn goes on from a fork of the agent's session at that point, except in Gemini. Codex forks over `codex app-server` before the turn, for both ways its turns run, and needs 0.180.0 or later. OpenCode forks over `opencode serve` and needs 1.4.0 or a later 1.x, Copilot over the server that its own SDK drives (`copilot --headless --stdio`) and needs 1.0.90 or later; the place in both is found by the time of the message, so what was said in a terminal counts too (`ruca-sessions/src/chat/rewind/sessions.rs`). Gemini can neither fork nor shorten a session: its next message starts a new one and brings along up to 100 KB of what the chat shows, marked as a record and not as instructions (`rewind/retell.rs`). Rewind in OpenCode 2, and forks and side chats of these three agents, are still to come. Each turn of a chat that can go back starts after a file snapshot of at most 5 seconds, which Rewind can restore together with the conversation. The worker dock is begun: the chip over the transcript's end lists the running subagents and, for Claude, the commands and monitors it runs in the background. It also lists Claude's workflows, and the tasks a bot's chat handed to other bots while they run. It leads to each, and in a Claude turn sent from the desktop it stops one or all of the subagents and background work. In turns over `codex app-server` and `opencode serve` it stops one or all of the subagents, whose steps those servers report too. What failed stays with its reason for four hours, the newest four, until it is cleared; the transcript keeps it (`ruca-sessions chat/subagents/dock.rs`). A Claude turn's input stays open while a subagent or a background command runs: Claude waits for such a command without end even when its input is closed. A turn that started a server therefore lasts until the server or the turn is stopped. When background work ends, Claude can go on with another reply in the same turn. The input stays open for it, so it can ask, take messages and have what it starts stopped. A monitor alone does not hold the input open; Claude stops it ten minutes after its last reply. The dock still lacks the workers of a run: a run belongs to a workspace, and Ruca does not record which chat coordinates it. Background commands that outlive their turn need an agent that keeps running between turns. Approvals for OpenCode 2 and steering for the other agents are still to come.
- **Writing into agent config and skipping trust prompts** (4 features). Decided on 2026-11-30: Ruca may do both, as Orca does. Status hooks are built for Claude Code on macOS and Linux: Ruca adds its own entries to the hooks in Claude's `settings.json`, on by default, and Agent status hooks in Settings removes exactly those. Codex needs none: it writes its state to its terminal (OSC 7501, seen in 0.180.0), so its hook trust stays untouched. OpenCode needs no change to its config either: new terminals name a TUI plugin in Ruca's profile through `OPENCODE_TUI_CONFIG`, under the same switch. It is not a server plugin, because OpenCode waits for an npm install before it loads those. Copilot gets a hook file of Ruca's own, `hooks/ruca.json`, and Gemini gets entries in its `settings.json`, whose `Notification` hook comes before it asks. Both are built from documentation and source, not tried live. Skipping the folder trust prompt is built for Claude Code and Codex in Ruca's terminals on macOS and Linux: right before the user starts one in a workspace of a project, Ruca adds that exact folder to the agent's own config as trusted. It is on by default, and Automatically trust folders for agents in Settings turns it off. An entry that is there already, also an untrusted one, and a config Ruca cannot read safely stay as they are, and then the agent asks. Each project can choose Trust project or Let agents ask, and its worktrees follow. Open: the other agents, chats, and Windows.
- **Full access as the default permission** (2 features). Decided on 2026-11-30: as in Orca, new chats and agents start in Full access. Built, and Permissions for new chats in Settings changes it.
- **Storing pasted credentials** (7 features). Ruca stores only environment-variable names. Linear/Jira/Bitbucket connect dialogs and per-project GitHub accounts need pasted tokens saved. Use the OS keyring (new dependency), and what if none is available?
- **SSH hosts and paired runtime servers as workspaces** (46 features). Running projects, terminals, chat and the browser on SSH hosts or paired servers is large platform work with credentials. Build it, and in what order relative to the phases above?
- **Windows and WSL support** (24 features). These only matter on Windows (WSL hosts and moves, shell choices, custom titlebar). Is Windows a target for this rebuild, or macOS only for now?
- **Sharing this computer and mobile pairing** (10 features). Pairing a phone or another computer exposes this machine's terminals on a network address. Build the Share this computer and Mobile pages (mobile is in the 'last' group you set)?
- **Account sign-in and cloud sharing** (16 features). Orca's account, public skill/bot/artifact links and cloud offers rely on Orca Cloud, which Ruca has no equivalent of. Skip them, or define a Ruca service?
- **AI provider accounts and usage meters** (16 features). Managing Claude/Codex/other provider accounts and reading their usage limits handles credentials and calls provider APIs. Build it, and which providers?
- **Downloading and installing binaries** (10 features). Installing agent runtimes, updating agent CLIs, auto-installing app updates and registering the CLI in /usr/local/bin all download or install code. Which of these should Ruca do itself?
- **Bot connectors and webhooks** (8 features). Slack, GitHub app, Linear, Google and Composio connectors, webhooks and access grants need credentials and outward calls. Build them after the local bot phases?
- **Agent orchestration** (6 features). Ruca has no worker dispatch or orchestration skill. Build coordinator/worker orchestration (including coordinators approving worker prompts)?
- **Uploading feedback and diagnostics** (2 features). The feedback dialog and diagnostics bundle upload text, screenshots and logs to a support service. Is there a destination, or drop them?
- **App rail and Orca's experiments** (10 features). Decided on 2026-11-30: Ruca adopts the app rail. The rail and the Activity Center are built and on for new profiles. Still open: the Agent Dashboard and Orca's other experiments?
- **Persisting browser data** (10 features). Ruca's browser is deliberately incognito. Keep history, profiles, cookies, saved passwords and passkeys, and allow bypassing certificate errors?
- **Agents driving the browser and desktop** (3 features). Let agents control browser tabs and desktop apps (Browser Use, Computer Use)? Needs a CLI bridge and OS permissions.
- **Mobile emulator** (9 features). Streaming iOS/Android simulators needs simctl/adb, H.264 decoding and input injection. Build it (you placed mobile last)?
- **Rich Markdown editor and heavy viewers** (5 features). A WYSIWYG Markdown editor (Orca's default), CSV grid, PDF viewer and Jupyter notebooks are each large and need new crates. Build them, or open these files with the default app?
- **UI translations** (2 features). Ruca is English-only with hard-coded strings. Add a translation layer and language picker?
- **Voice dictation** (4 features). Dictation needs microphone access and on-device or cloud speech models. Build it (voice is in your 'last' group)?
- **Plugin catalog and plugin UI** (15 features). Catalog browsing, Git URL installs, auto-updates and live dev folders reach the network or run unreviewed code; plugin panels, editors, status items and icon themes run third-party UI. Port these, or keep plugins local-only (phase 27)?
- **macOS system integration** (4 features). A permissions page, Full Disk Access nudges, notification-permission card, tray/menu-bar icon and app icon picker need native APIs and likely a signed bundle (notifications go through osascript today). Worth it?

## Features recommended for exclusion

- Chromium/Electron only: WKWebView cannot run Chrome extensions, and the HTTP/1.1 switch is an Electron networking flag — Chrome extensions: Extensions submenu (installed list, Pin to toolbar/Unpin, Options, Remove, Manage extensions, Visit Chrome Web Store, 'No extensions are on for this profile'), pinned action buttons and popups, extension items in the page menu, install dialog 'Add {name}?' / 'Allow {name} more access?', side panel dock; Browser extensions: install from the Chrome Web Store, 'Load unpacked…', 'Reload from folder', on/off toggle, Remove; Advanced: 'HTTP/1.1 Compatibility' (Restart required) and Network ('HTTP proxy', 'Proxy bypass rules', 'Node.js Download Mirror')
- Telemetry and crash uploads; Ruca sends none — First-launch telemetry notice 'Help us decide what to build next' with Got it, Opt out, Privacy policy; Privacy & Telemetry: 'Share anonymous usage data' switch, env-var notices (DO_NOT_TRACK, ORCA_TELEMETRY_DISABLED, CI), Privacy policy link; After a crash or freeze: 'Report a crash' / 'Orca stopped responding', optional description, 'Include recent logs (redacted)', Send report / Don't send, Copy details
- Marketing nags and feature tours, not product features — After about 35 agent value moments, an 'Enjoying Orca?' card or toast: Star on GitHub, Open GitHub, Later, Dismiss; the threshold doubles on each dismissal; 'Get to know Orca' tour (opened from the app menu): Workflows rail (Workspaces, Tasks, Agents, Workbench, Code Review) with animated storyboards, Setup checklist, Completed marks, Continue/Done, keep-awake and AI commit/PR cards; Startup tip dialogs for features the user has not seen: Chat UI is here (with corner card), Your AI teammate, Search every agent session, Let agents drive Orca with the Orca CLI (install), Jump to a worktree with ⌘J, Dictate into any pane; First-visit coach marks with arrow, progress dots and Next/Finish for the board, agent sessions, browser, tasks, automations, floating workspace, collapse-all projects, workspace creation; First-run contextual tour highlighting the Project, Name and Agent fields of the dialog; Intro callout 'Preview iOS simulators while agents drive the screen.' with Keep / Hide / Dismiss; after hiding, the toast 'Mobile Emulator removed from the + menu' ('Bring it back from the gear at the end of the icon row.')
- Pet overlay — Experimental pet: status bar menu (Show/Hide pet, Choose pet, Pet size, Upload your own…, Pet settings…) and an animated sprite overlay that reacts to agent state; Experimental 'Pet' (off): animated pet in the bottom-right corner, chosen or uploaded from a status-bar menu
- Orca hides these behind developer flags, env vars or a cohort (VM recipes, ORCA_MCP_SERVERS=1, floating workspace) — Per-Workspace Environment (VM recipe) run targets and the VM build sheet: Building your VM, recipe log, failure card with Fix with agent / Open anyway / Edit recipe / Retry checks / Dismiss; Experimental 'Cloud VM' (off): when on, environment recipes, Cloud VM runtimes with Cleanup, and a Cloud VM setup skill guide; MCP servers page: Yours / In your agents / From plugins lists, add dialog with catalog and custom server (URL, command or config), per-server page (Launch, Agents, Workspaces, Environment, Headers, Sign in/out), Copy/Move to Orca, restart-sessions offer; Floating Workspace: 'Enable floating workspace', Terminal directory, Toggle button location (Floating button / Status bar); Floating workspace (setting floatingTerminalEnabled, off): a button or status-bar trigger and Mod+Alt+A open a panel with its own tabs. Minimize/Maximize/Restore, 'Reset position/size', 'Move to Status Bar', resize handles; empty state New Terminal / New Browser / New Markdown Note; orchestration setup card; Status bar button that toggles the floating terminal, with an amber new-activity dot and a menu to move the trigger
- Tied to Orca's own upgrade history or Node/Codex app-server runtime, which Ruca does not have — Upgrade notices: Codex shared-server banner with Fix dialog, Codex shared settings card, Claude old-terminal banner, 'Open new terminal' dialog, 'Terminal text on Windows is now lighter', 'This terminal was opened in a newer version of Orca' (Reopen terminal); 'Orca updates now need macOS N' dialog with Check compatibility, How to update macOS, Why is this changing?, Join the discussion; "Use a Node.js mirror" dialog (Mirror URL, URL checks, checksum note, Save and retry) opened from "Use a Node.js mirror…" / "Open mirror setting" on an SSH host whose Node.js download failed, with the matching status messages; Experimental 'Shared Codex servers': Codex chats with the same setup share one background process
- Ruca ships no bundled agent skills, so there is nothing to install or update; the rest of the Linear page duplicates Task Sources — Orca's bundled skills update: a toast 'N installed Orca skills are out of date' with Update skills (the dismissal is remembered), silent auto-update of unedited copies with backup toasts, the Updating skills dialog (rows, 'Replace with Orca's copy (keeps a backup)', backup path with Show folder / Copy path, Re-check, refusal notice), and a status pill (Update available / Up to date / Not installed / Check failed / Connect the SSH host) in the Settings sidebar; Shared agent-skill setup panel used in Settings (CLI, Browser use, Computer use, Task Sources > Linear, Mobile emulator): Checking... / Installed / Not installed / Needs attention, Install / Update / Replace with Orca's, 'Install for N more agents', Re-check, failure notice, replace-backup hint; Linear agent skill: a 'Set up Linear agent skill' prompt on workspace cards with linked Linear tickets, the dialog 'Enable Linear ticket access' (Install skill, Don't show again, a ready state), a reminder toast, and an 'Agent skill: Installed / Not installed' call to action on the Linear integration card; Linear page (only when Linear is connected): setup checklist (API key, /orca-linear skill, Show in Tasks), example prompts, 'Good to know' notes
- Manages a third-party app (OpenClaw) Ruca does not target; shown only when it is installed — External (OpenClaw) automations: rows in the list, Run/Pause/Resume/Delete external automation, External automations managers panel, unchecked-hosts line (Retry, Remove host)

