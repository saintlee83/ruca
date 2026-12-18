# Desktop UI implementation plan

On December 19, 2026, **260 of 463 planned desktop UI tasks were complete (56.2%)**. Another 99 were partially implemented and 104 had yet to start. Each task counts once, regardless of size. These counts cover 37 phases. The original feature audit below used a different unit of measurement.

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

✓ means complete, ◐ means partially complete, and an unmarked task has yet to start. Notes on partial tasks describe the remaining gaps. S, M, and L indicate estimated task size.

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

The default view of the app; backend already exists for every item — 13 tasks (S 11 · M 2 · L 0)

- ✓ [S] Word the Search row, add provider icons and Hide from sidebar to the Tasks and Automations rows — `sidebar.rs sidebar_nav, state.rs, settings.rs` — Uses Orca's wording when there are no bots.
- ✓ [S] Title the list Workspaces when ungrouped, toggle Expand/Collapse all, show Cmd+N on New workspace — `sidebar.rs sidebar_body` — Ruca always groups by project, so the ungrouped Workspaces heading does not apply.
- ✓ [S] Rename the crosshair Reveal current with a flash and disabled reasons, add Jump to top — `sidebar.rs sidebar_toolbar`
- ◐ [S] Add No workspaces found with Clear Filters, Loading workspaces and a cancellable Creating workspace row — `sidebar.rs project_list` — Workspace creation cannot be interrupted, so the Creating row has no cancel action.
- ✓ [S] Show the Drop folder to add project overlay and Orca's drop messages — `sidebar.rs sidebar_body`
- ✓ [S] Bind Cmd+1-9, arrows, Home/End, Cmd+Shift+0 and delete-selected in the list — `shortcuts.rs, sidebar.rs step_workspace` — The list cursor supports the arrow keys, Home, End, Enter, and Cmd+Backspace.
- ✓ [S] Show hover chevron, Project actions and Create workspace buttons on project headers — `sidebar.rs project_list`
- ✓ [S] Word and flatten the project actions menu as Orca's — `sidebar.rs context_menu`
- ✓ [S] Word the Remove Project dialog and count its workspaces and terminals — `sidebar.rs Prompt::RemoveProject`
- ✓ [M] Drag project headers to reorder them or move them into groups, with a Project order option — `sidebar.rs`
- ✓ [M] Replace the filter field with a Show > Projects checklist — `sidebar.rs options popover`
- ✓ [S] Mark a project whose worktree scan failed, with Retry scan and Copy diagnostics — `sidebar.rs load_listings`
- ✓ [S] Add Docs, Changelog, Discord, X and Restart to the Help menu — `sidebar.rs sidebar_toolbar` — Ruca has no Discord or X destination for the menu.

### 3. Workspace cards

Cards are the main list content; all items reuse existing metadata, lineage and references — 14 tasks (S 5 · M 9 · L 0)

- ◐ [M] Dim read cards and add the summary text and project chip — `sidebar/project_badges.rs` — Project names can appear on the workspace board. Read-card dimming and summaries remain.
- ✓ [S] Show muted, detached and primary badges on cards — `sidebar.rs worktree_card`
- ✓ [M] List chat agents on cards with status, unread, overflow line and a row menu — `sidebar/agents.rs, activity/native.rs` — Workspace cards list open terminal agents and local chats with unread markers, a compact +N row and actions in the original group.
- ✓ [M] Turn the card hover into Orca's sectioned hover card — `sidebar.rs card.on_hover_ui`
- ◐ [M] Show linked issues, PR checks, notes and live ports on cards — `sidebar.rs worktree_card` — Cards show notes and listening ports. Issue and PR check data are unavailable here.
- ✓ [S] Add Show/Hide child workspaces and child agent summaries — `sidebar/lineage.rs` — Parent cards show the direct child count and roll up unread and working agents across collapsed descendants.
- ◐ [M] Show in-card notices (Delete failed with Retry, branch conflict) instead of the global error — `sidebar.rs` — The card handles Delete failed. Branch conflict notices are pending.
- ✓ [M] Word and complete the card context menu as Orca's — `sidebar.rs card.context_menu`
- ✓ [M] Rename in place on the card title and match the details dialog (Display Name, Notes, Enter saves) — `sidebar.rs open_details, workbench.rs`
- ✓ [S] Use a searchable parent picker with eligibility rules in the card menu and create dialog — `sidebar.rs, main.rs Form::Worktree`
- ✓ [M] Drag cards to a row, status heading or Pinned and offer Back after switching to Manual — `sidebar/card_drop.rs, sidebar/sections.rs` — Workspace status adds Pinned and status header drops, edge scrolling and the Manual sorting notice. Moving into an empty section starts from the card menu.
- ✓ [S] Add an emoji picker and ':' shortcodes to name fields — `controls.rs, sidebar.rs, main.rs`
- ✓ [S] Show a trash Delete workspace button on Alt-hover that opens the delete dialog — `sidebar.rs worktree_card`
- ✓ [M] Use an Open in submenu with icons everywhere and let settings choose and add apps — `sidebar.rs open_in_menu, location_menu, settings.rs`

### 4. Jump palette, quick open and workspace board

Default-visible navigation surfaces that only read data the desktop already holds — 9 tasks (S 1 · M 8 · L 0)

- ✓ [M] Rank palette matches, show Recent Workspaces, status and See more rows — `sidebar.rs jump_palette, controls.rs palette`
- ✓ [M] Add Current Tab, Open Tabs and Recent Chats & Terminals sections — `sidebar/recent_tabs.rs` — The jump palette shows six recent tabs, expands the list and resolves a tab by workspace and key.
- ✓ [M] Add the Actions & Settings section — `sidebar.rs, shortcuts.rs, settings.rs`
- ✓ [S] Add Create worktree "query" and Go to project rows — `sidebar.rs jump_palette`
- ✓ [M] Complete Go to file: recents first, more-matches note, key hints, absolute paths — `search.rs QuickOpen`
- ✓ [M] Show a Switch Tab overlay on Ctrl+Tab with a Tab order setting — `tabs.rs recent, shortcuts.rs, settings.rs`
- ✓ [M] Open the workspace board as a sidebar drawer with status lanes and counts — `board.rs, sidebar.rs`
- ✓ [M] Add board search, New workspace in status, pin drop and box selection — `board.rs`
- ✓ [M] Let board statuses be renamed, reordered, colored and added — `board.rs, state.rs`

### 5. Tab strip and the + menu

Daily-use workbench chrome, UI-only on top of tabs.rs — 13 tasks (S 8 · M 4 · L 1)

- ✓ [S] Show scroll chevrons and a thumb on an overflowing strip, scroll while dragging — `workbench.rs tab_strip`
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
- ✓ [M] Drag tabs onto group edges to split, and drag a conversation from Agents onto a group to resume — `workbench.rs, workbench/agent_drop.rs`.
- ✓ [M] Show the empty-split chooser (search, New Agent, Terminal, Browser, Markdown, Files) — `workbench.rs session_page` — The chooser is the first screen in a workspace with no tabs.
- ✓ [M] Make the pane header chromeless when untitled with drag handle and Close Pane — `split.rs pane`
- ✓ [M] Dim inactive panes and add pane opacity, divider and padding settings — `split.rs, terminal.rs, settings.rs`
- ✓ [M] Drag a pane onto another pane or out into its own tab — `split.rs`
- ✓ [S] Start a split in the focused pane's OSC 7 directory — `terminal_session.rs Titles, workbench.rs`
- ✓ [S] Target terminal menu commands at the clicked pane, including Reset Terminal, Copy Terminal ID and Copy Pane ID — `split.rs, terminal_session.rs`.
- ✓ [S] Show case and regex controls in terminal Find, count individual matches and step with Enter and Shift+Enter — `split.rs, terminal/search.rs`.
- ✓ [S] Show the Terminal exited overlay with Restart and Close — `terminal.rs show`
- ✓ [M] Restore ended sessions in the layout with restored / started-fresh lines — `main.rs restore_sessions`
- ✓ [M] Store quick commands with label, action, scope and Append Enter, with Add/Edit dialog — `settings.rs, state.rs`
- ✓ [M] Add the strip Command button and the terminal menu Quick Commands submenu — `workbench.rs, split.rs`

### 7. Terminal input, links and appearance

Terminal fidelity and terminal settings; UI-only except vt100 callbacks — 11 tasks (S 3 · M 6 · L 2)

- ✓ [M] Open a link action popover on plain click, with hover hint and middle-click — `terminal.rs resolve, workbench.rs`
- ✓ [S] Ask once whether terminal links open in Ruca or the system browser; add link routing settings — `workbench.rs, settings.rs, state.rs`
- ✓ [M] Add OSC 52, double/triple-click selection, middle and right-click paste and interaction settings — `terminal.rs, settings.rs`
- ✓ [M] Support Option as Alt, Shift+Enter and negotiated kitty keyboard events for keys exposed by egui — `terminal/keyboard.rs, ruca-terminal/src/keyboard.rs`. Separate modifier-only, keypad and lock-key events depend on the native input backend.
- ✓ [S] Zoom the focused terminal's font with an overlay, and add UI zoom and font controls — `main.rs zoom, terminal.rs, settings.rs` — Font size changes apply to all terminals together.
- ✓ [M] Configure terminal font family, ligatures, weight, line height and cursor blinking with Block as the default — `settings.rs, terminal/fonts.rs, terminal/ligatures.rs`.
- ✓ [L] Add terminal themes with overrides and Ghostty/Kitty/Warp imports — `terminal.rs ANSI, theme.rs, settings.rs`
- ✓ [S] Choose the terminal shell in settings — `settings.rs, workbench.rs`
- ✓ [M] Apply scrollback limits to open and new panes alongside word separators and Option as Alt — `settings/scrollback.rs, terminal_session.rs`.
- ✓ [M] Save pasted or dropped images and show them as pane chips — `terminal/image_paste.rs` — Image-only paste works on macOS, Windows and X11. Wayland support depends on the available clipboard protocol or bridge.
- ✓ [L] Blink the cursor and read OSC 9;4 progress — `terminal.rs, terminal_session.rs`

### 8. New workspace dialog

The main create flow; every field reuses Store creation, refs, hooks and presets — 11 tasks (S 4 · M 6 · L 1)

- ✓ [S] Title the dialog per target, submit on Cmd+Enter with a key hint and spinner — `main.rs Form::Worktree, sidebar.rs open_worktree_form` — The sidebar shows progress in the Creating workspace… row.
- ✓ [M] Add the Project combobox with Recent/Projects/Folders and an Add project entry — `main.rs, sidebar.rs` — The picker lists Git projects because creating a worktree requires a Git repository.
- ✓ [M] Replace Create From with a branch-search picker and Set as default, also in project settings — `settings/worktree_base.rs, main.rs` — Project settings can pin a verified local branch, remote-tracking ref, tag or commit and return to the primary branch.
- ✓ [M] Show agent icons, a default star and a settings gear in the Agent picker — `main.rs, agent_marks.rs`
- ✓ [M] Make name and branch optional under Advanced, with the smart name field — `main.rs`
- ✓ [S] Add the Note field saved on the new workspace — `main.rs start_creation`
- ◐ [M] Show setup with source badge, Run once / Always trust and wait-for-setup — `main.rs after_setup, sidebar.rs` — Setup always finishes before launch, so there is no separate Wait for setup option.
- ✓ [S] Ask Run setup · repo when starting straight from a task — `issues.rs, workbench.rs` — Starting from a task uses the setup field in the same dialog.
- ✓ [M] Add a searchable sparse preset popover and an inline preset editor with folder browsing — `main.rs, sidebar.rs`
- ✓ [S] Add Create more and an in-dialog error card with Reopen draft — `main.rs finish_creation` — Errors appear in a toast with Reopen draft.
- ◐ [L] Open a chat agent's pane at once while its worktree is created — `main.rs, chat.rs` — Deferred until after the chat runner work in phases 16–18.

### 9. Adding projects, groups and folders

Project admission and grouping, all on existing Store functions — 6 tasks (S 1 · M 5 · L 0)

- ✓ [S] Split the Add project menu into Browse folder, Clone from URL and Create new project — `sidebar.rs`
- ✓ [M] Turn the Add project form into Orca's steps, with Open as Folder and name checks — `main.rs Form::Project`
- ✓ [M] Scan nested repositories in the background with a checklist and group naming — `sidebar.rs import_nested, job.rs`
- ✓ [M] Add group counts, Rename, Refresh, nested groups and a confirmed Delete group — `sidebar.rs project_rows` — Use New subgroup to create a nested group.
- [M] List folder workspaces in folder-backed groups and create them — `sidebar.rs, main.rs`
- [M] Add the Attached worktrees tab and per-repository Source Control for folder workspaces — `right_sidebar.rs, review.rs`

### 10. Settings shell and general sections

Settings chrome and the default-visible sections that need no new backend — 15 tasks (S 5 · M 10 · L 0)

- ◐ [M] Add breadcrumb header, section descriptions, group cards and switch rows — `settings.rs, settings/general.rs` — General uses bordered groups and switch rows. Search results can open Workspace folder settings directly. Some other sections still use the earlier layout.
- ✓ [M] Search single settings with highlight-and-scroll and Esc clears — `settings.rs`
- ✓ [S] Lay out Orca's settings groups with badges — `settings.rs GROUPS` — None of Ruca's current settings entries call for a badge.
- ✓ [M] List projects in the settings sidebar with a page per project, and word the formatter row — `settings.rs, sidebar.rs Prompt::Project`
- ✓ [S] Move Workspace folder into a sub-page with relative paths — `settings.rs, main.rs workspace_destination`
- ✓ [S] Add autosave delay, Format on save, final newline and EOL — `settings.rs, main.rs autosave, document.rs`
- ✓ [M] Add editor font, word wrap default, inline blame and a blame hover card — `settings.rs, workbench.rs, blame.rs`
- ◐ [M] Add the Diffs settings group — `settings.rs, diff/preferences.rs` — Select the layout, wrapping, whitespace handling and default file tree. Whole files and folders can collapse. Folding arbitrary unchanged lines needs complete file context.
- ✓ [M] Split Theme into System/Dark/Light with light and dark theme pickers — `settings.rs appearance_settings, theme.rs` — The editor theme can be selected separately.
- ◐ [M] Add sidebar tint, card layout and show-row switches, explorer ignored/symlink options — `settings.rs, sidebar.rs, explorer.rs` — Showing pinned worktrees in their original list as well is pending.
- ◐ [M] Group shortcuts, allow several bindings, search, filters and a terminal-first policy — `settings.rs, shortcuts.rs` — The UI supports multiple bindings and double-tap modifiers. Direct file editing is pending.
- ✓ [S] Offer Git username / Custom / None branch prefixes — `settings.rs`
- ✓ [M] Add compare base, source control group order and Jira key casing settings — `settings.rs, workbench.rs, issues/board.rs` — Choose a default comparison base, source control order and the case of the Jira issue key proposed for a new workspace. Manual names stay unchanged.
- ✓ [S] Edit worktree shared paths in project settings — `settings.rs`
- ◐ [M] Match notifications: descriptions, bell off, needs-input, sound, suppress-while-focused — `settings.rs, notify.rs, main.rs` — Agent needs input depends on the agent status hook.

### 11. Agent settings and AI source-control actions

Agent configuration is visible by default and the backend (agent_preferences, git_draft) exists — 6 tasks (S 0 · M 4 · L 2)

- ◐ [M] Rework the agents catalog with enable switch, Set as default and re-detect — `settings.rs agent_settings` — The list of agents available to install and the **Docs** and **Install** actions are pending.
- ✓ [M] Add per-agent binary path, arguments and environment overrides — `settings.rs, main.rs agent_argv`
- ✓ [M] Choose whether agents open as Chat or CLI, per agent — `settings.rs, workbench.rs` — Prompts launched in a new worktree still open in a terminal.
- ◐ [L] Build the searchable agent launch picker with model and permission setup — `main.rs, workbench.rs, chat.rs` — Chat launches leave the prompt in the composer for the user to send. The model list is fixed.
- ✓ [M] Generate a commit message with the Source Control agent — `review.rs` — Supports Claude and Codex.
- ◐ [L] Add Fix with AI, Resolve conflicts and Explain changes with a launch dialog and recipes — `review.rs, settings.rs` — (Fix checks·Resolve comments)

### 12. Explorer and right sidebar

Visible panel; tree data and file ops already exist — 10 tasks (S 2 · M 8 · L 0)

- ✓ [S] Order activity tabs as Orca's, fold Search into Explorer, add shortcut tooltips — `right_sidebar.rs`
- ✓ [M] Add the activity bar menu, drag reorder and overflow menu — `right_sidebar/activity_bar.rs` — Right-click a tab for Top or Side, movement, visibility and reset.
- ✓ [M] Colour tree rows by Git status, dim ignored files, page large folders, add error states — `explorer.rs, right_sidebar.rs`
- ✓ [S] Add More Explorer Actions and an empty-area New File/Folder menu — `right_sidebar.rs`
- ✓ [M] Add the Names filter to the tree — `explorer.rs`
- ✓ [M] Add Contents mode with case, word, regex and include/exclude globs — `search.rs grep`
- ✓ [M] Complete the explorer row menu and edit names inline — `explorer/copy.rs, right_sidebar/file_copy.rs` — Local copy and paste, View File and inline renaming are available. Download applies to remote files only.
- ◐ [M] Add multi-select, keyboard navigation, batch delete and undo — `explorer.rs, right_sidebar.rs` — Undo is unavailable after moving items to the trash.
- ✓ [M] Drag rows onto folders and import dropped OS files — `explorer.rs`
- ◐ [M] Group ports, show processes, Stop Process and details as Orca's — `ports.rs` — SSH forwarding is part of the deferred remote work.

### 13. Editor and Markdown

Editor surfaces that are visible by default and UI-only — 11 tasks (S 5 · M 5 · L 1)

- ◐ [L] Add folding, bracket matching and higher limits to the code editor — `workbench/brackets.rs, document.rs` — The editor highlights bracket pairs and jumps between them. The regular edit limit is 4 MiB with syntax coloring through 256 KiB. Code folding remains open.
- ◐ [M] Add the path menu, click-to-rename and File actions menu to the editor header — `workbench.rs, markdown.rs` — The file menu controls front matter for Markdown previews. PDF export is pending.
- ✓ [S] Add case, word, regex and preserve-case to find — `find.rs`
- ✓ [S] Add Copy Path to Line, relative and remote URL copies — `workbench.rs`
- ✓ [M] Reload clean files on disk change and show a banner for edited ones — `workbench/disk_change.rs` — Compare, reload with a short undo window, or keep the draft after reviewing an external edit.
- ✓ [S] Add Retry, Open with default app, Open anyway and non-UTF-8 opening — `document/encoding.rs` — Save preserves UTF-8 and UTF-16 with a byte order mark. Unmarked UTF-16 and UTF-32 are unsupported.
- ✓ [M] Add a default Markdown view menu and preview to the side — `workbench.rs`
- ✓ [M] Render front matter, code copy, find, callouts and local images in Markdown — `workbench/preview_find.rs` — Search runs inside a rendered preview, including headings, tables and inline formatting.
- ✓ [M] Add the Markdown table of contents panel — `workbench.rs`
- ✓ [S] Add zoom, pan, actual size, Copy as PNG and more formats to the image viewer — `workbench/picture.rs, image_decode/` — GIF and animated WebP use bounded playback. SVG rerenders at the displayed resolution in the image tab.
- ✓ [S] Offer Open with default app for audio and video — `workbench.rs`

### 14. Source Control panel

Visible panel; all Git operations exist in ruca_workspace::index — 13 tasks (S 2 · M 10 · L 1)

- ✓ [M] Show ahead/behind, Not published, detached badge and a More actions menu — `review.rs, review/base_ref.rs` — The actions menu includes Change Base Ref and Notes.
- ✓ [M] Add tree view with folder actions and a Filter files field — `review.rs`
- ✓ [S] Add a Conflicts section, collapsible sections and Discard all — `review.rs`
- ✓ [L] Open individual diffs from change rows with counts, icons and a context menu — `review/file.rs, workbench/file_diff.rs` — Click for a preview, double-click to keep the tab or use Alt-click for a side group.
- ✓ [M] Multi-select changes with a bulk bar — `review.rs`
- ✓ [M] Add the Commit split button, Cmd+Enter and failure dialogs — `review/recovery.rs` — Failed commits and failed post-commit pushes have separate recovery actions.
- ✓ [M] Pick one smart remote action with reasons, Rebase from Base and pull policy — `review/pull_policy.rs` — The divergence panel copies terminal configuration commands and leaves the repository unchanged.
- ✓ [M] Search local and remote branches in the branch picker with Orca's blockers — `review.rs`
- ✓ [M] Add Uncommitted / All changes scope with Change Base Ref — `review/base_ref.rs` — The worktree keeps its comparison scope and selected reference.
- ✓ [M] Add a Commits section to the panel with filter and menu — `review.rs, history.rs`
- ✓ [M] Show the conflict status card, kind labels and confirm Abort — `review.rs sequence`
- ✓ [M] Expand submodule rows to their own changes — `review/submodules.rs` — Expand an initialized gitlink for read-only commit, index, working and untracked changes.
- ✓ [S] Word Source Control's empty, too-many and error states with Retry — `review.rs`

### 15. Diffs, Git graph and review notes

Review surfaces; only the notes store is new local backend — 7 tasks (S 0 · M 4 · L 3)

- ✓ [L] Split the All Changes diff into collapsible file sections with a tree and Viewed marks — `diff/sections.rs, diff/header.rs` — Both layouts retain manual folding and Viewed for unchanged, complete patches in the same scope.
- ✓ [L] Add the Conflict Review tab — `conflicts/navigation.rs` — Previous and Next wrap through conflict regions in the review or the source editor.
- ✓ [L] Move Git Graph into its own tab with filter, details, ref and commit actions — `history/graph.rs` — Follow commit parents, inspect refs and open per-commit or per-file diffs without losing the selected row.
- ✓ [M] Persist review notes per worktree with ranges, edit and whole-file notes — `diff/ranges.rs, review.rs` — Quote modified lines within one hunk and retain the range when copying or handing notes to an agent.
- ✓ [M] Show a Notes section in Source Control with copy and confirmed clear — `review.rs`
- ✓ [M] Send notes to running terminals, chats or a new agent and mark them sent — `review.rs, workbench.rs`
- ✓ [M] Add review notes on Markdown selections — `workbench/markdown_notes.rs, workbench/preview_find/notes.rs` — In a preview, notes use the source block and the selected quote. In source, they use the selected lines.

### 16. Chat transcript

Native chat is visible by default; these are UI-only or read existing turn data — 13 tasks (S 6 · M 7 · L 0)

- ✓ [M] Open each chat in its own tab named after the chat — `chat.rs, tabs.rs, main.rs chat_panes`
- ✓ [M] Add the chat settings gear with Width and the Chat appearance settings — `chat/appearance.rs` — Choose fonts, size, code size, contrast, line height, width and terminal theme matching.
- ◐ [M] Add the chat right-click menu — `chat/message.rs` — Messages, code blocks, link destinations and paths can be copied. Rewind to here remains open.
- ✓ [S] Word the empty, loading and error chat states — `chat.rs`
- ✓ [S] Fold long prompts and show images, Sending and time in user bubbles — `chat/transcript.rs` — Times use the local time zone. Hover for the full timestamp.
- ✓ [M] Offer code highlighting, copying, wrapping and file links in chat — `chat/message.rs` — CommonMark responses support block actions and workspace file links with a line and column.
- ✓ [S] Add Copy message and Scroll to top hover actions — `chat.rs`
- ✓ [M] Add Find in chat — `chat/find.rs` — Match and highlight individual occurrences across formatted text.
- ✓ [M] Add the Your messages rail — `chat.rs`
- ✓ [S] Add Jump to latest, the New marker and prepend older turns on scroll — `chat/transcript.rs` — A sliding window of up to 100 turns preserves the reading position while older pages arrive.
- ✓ [S] Show a live Working for clock and Failed/Interrupted wording — `chat.rs worked`
- ✓ [S] Offer Continue after an interrupted turn — `chat/continuation.rs` — Continue targets the latest eligible interrupted thread and preserves the draft, quote, goal and attachments.
- ◐ [M] Show reply images, a gallery and text attachment previews — `chat/pictures/media.rs` — The gallery groups available message images. Preview text and stored images on demand. Provider replies still lack a separate image attachment field.

### 17. Chat composer

Composer behaviour on top of existing queue, attachment and options APIs — 10 tasks (S 5 · M 5 · L 0)

- ✓ [S] Send on Enter, steer/queue hint, Esc stops, Stop the agent label — `chat.rs`
- ◐ [M] Build the queue panel with Send now, inline edit, Clear all and Retry — `chat.rs` — Send now stops the running turn and sends the first queued item.
- ◐ [M] Attach any file, paste and drop images with thumbnails — `chat/pictures.rs, chat/documents.rs` — Choose or drop files and paste images. Send workspace references or include reviewed UTF-8 text. Arbitrary binary uploads remain open.
- ◐ [M] Add composer pills and the @ picker for files, agents and chats — `chat.rs` — The @ picker supports files. Notification pills and mentions of agents or chats are pending.
- ✓ [S] Word the permissions chip per agent with the next-message hint — `chat.rs`
- ✓ [M] Search models with descriptions and effort — `chat/model_choice.rs` — Codex supports reasoning effort and remembers explicit model choices for eligible new conversations.
- ✓ [M] Add Goal mode chip and goal banner — `chat.rs`
- ✓ [S] Show the worktree/branch chip above the composer — `chat.rs`
- ✓ [S] Keep a saved draft per chat — `chat/drafts.rs, settings.rs` — An opt-in local store restores user-typed and pasted text by workspace, account and conversation or unsent tab. Attachments and generated prompts are excluded.
- ✓ [S] Show send failures with Details, Copy error and resend — `chat.rs`

### 18. Agent sessions, history and hand-off

Agents panel and session moves, built on chat vault and transcript APIs — 10 tasks (S 2 · M 5 · L 3)

- ◐ [M] Page the Agents list by last activity, scan CLI transcripts, add Refresh — `right_sidebar.rs agents_panel` — Uses history in the store. Scanning CLI history files is pending.
- ✓ [M] Sort local session search, load additional matches and show the index status in Agents and Session Search settings — `agent_list/search.rs, settings.rs`.
- ✓ [M] Group sessions by project, folder or agent, filter by provider and hide empty sessions — `agent_list/view.rs, right_sidebar.rs`.
- ◐ [L] Add the session row menu, details on hover and drag to resume — `right_sidebar.rs, workbench/agent_drop.rs`. Deleting provider history remains an open decision.
- ✓ [M] Hand off recent turns or the full transcript from Agents and review the prompt before launching — `launch/handoff.rs`.
- ✓ [L] Add Fork Agent Session into a new worktree — `workbench/agent_fork.rs` — Review the context, create a separate worktree and start with an unsent draft.
- ✓ [S] Add Continue in terminal for a chat — `chat.rs`
- ✓ [S] Copy the clicked terminal’s context and identifiers — `split.rs, terminal/context.rs`. Copy Session ID requires a known provider session from Continue in CLI.
- ✓ [M] Add to chat from a terminal or editor selection — `split.rs, workbench.rs, chat.rs`
- ◐ [L] Show a terminal agent as chat and switch back — `terminal/agent_chat.rs` — Verified local Claude, Codex and Gemini conversations launched through Continue in CLI can switch in place. Arbitrary terminal sessions cannot be linked reliably.

### 19. Agent status, notifications and activity

Makes agent state legible on tabs, cards and a cross-workspace list — 12 tasks (S 3 · M 8 · L 1)

- ✓ [M] Show agent state dot, progress ring and unread bell on terminal tabs — `workbench.rs tab_button, terminal.rs`
- ◐ [M] Use Orca's agent status words with tooltips everywhere — `sidebar/agents.rs, activity.rs` — Activity and workspace rows share status labels for open native chats and terminal agents. Some compact summaries still differ.
- ◐ [M] Notify on agent completion via turn state and add Windows notifications — `main.rs poll_sessions, notify.rs` — Completion notifications cover chat turns. Windows notifications are deferred.
- ✓ [M] Ask before stopping a busy terminal tab or individual split pane — `workbench/tab_closing.rs`. The confirmation stays with the requested session until answered.
- ✓ [S] Show the one-time Claude diff panel notice — `terminal/claude_panel.rs` — A supported, identifiable Claude Code session shows a dismissible hint when its wide terminal can open the built-in diff panel.
- ✓ [S] Add the prompt cache timer — `sidebar.rs, settings.rs`
- ✓ [M] Add the Activity bell that swaps the sidebar list — `sidebar.rs`
- ✓ [L] List agent threads across workspaces with grouping — `activity/native.rs` — Activity groups live terminal threads and open native chats with turns across workspaces.
- ✓ [M] Add activity options (view, group by, filters, mark all read) — `activity.rs, activity/inbox.rs` — View, compact density, grouping, scope, filtering and read actions apply to visible threads.
- ✓ [M] Add activity thread menu and hover card — `activity/notes.rs` — Preview a terminal, edit workspace notes or clear an item without stopping a session.
- ✓ [M] Render live terminal previews outside panes — `terminal/preview.rs` — Read-only previews reuse the current live grid without resizing the terminal.
- ✓ [S] Highlight a pane after a bell until interaction (opt-in) — `split.rs, settings.rs`

### 20. Status bar, resources and onboarding

Default-visible shell surfaces with existing local backend — 11 tasks (S 4 · M 6 · L 1)

- ◐ [M] Lay out the status bar as Orca's with a segment visibility menu and View toggle — `status_bar.rs, mac_menu.rs` — The macOS View menu toggles the status bar. The in-app visibility menu and Settings are available on every desktop.
- ✓ [S] Give the blame segment an icon, details tooltip and click-to-commit — `status_bar.rs, blame.rs`
- ✓ [S] Add the Ports segment with a cross-workspace popover — `ports/popover.rs` — The popover groups workspace listeners from the local Ports snapshot. Windows limits the snapshot to the selected workspace.
- ✓ [S] Word keep-awake as On/Agent/Off with radio rows and a Settings > Agents row — `status_bar.rs, settings.rs`
- ✓ [L] Add the Resource Manager popover tree with per-session end — `status_bar/resources.rs` — The status bar counts attached terminals. Open Resource Manager for live CPU and memory, grouped sessions, a jump to each pane and a confirmation before stopping.
- ✓ [M] Add the bottom-right card stack and disk-almost-full notice — `toast.rs, storage_notice.rs` — Local volumes trigger a dismissible, rate-limited warning with a storage review. Cleanup is manual.
- ✓ [M] Add the first-launch onboarding shell and the agent surface step — `new onboarding.rs, main.rs`
- ✓ [M] Add default agent, theme and notification onboarding steps — `onboarding.rs, notify/sound.rs` — Onboarding and notification settings share presets, custom file selection and sound previews.
- ✓ [M] Add the GitHub tasks onboarding step — `onboarding/task_sources.rs, onboarding.rs` — Onboarding shows GitHub CLI sign-in status and checks the applicable Linear environment setting locally. Verify live access in Tasks.
- ✓ [M] Add the onboarding checklist row and Getting started modal — `onboarding/checklist.rs, mac_menu.rs` — The local checklist opens from the sidebar, General settings or macOS Help. It can reopen setup and return to the original workbench.
- ✓ [S] Word the Stats page as Orca's with Tracking since — `settings.rs` — Tracking since uses the viewer’s local calendar date.

### 21. Browser tab basics

Visible in the + menu; needs one wry view per tab (macOS) but no accounts — 13 tasks (S 8 · M 4 · L 1)

- ✓ [L] Hold one wry page per browser tab so a workspace can have several — `browser.rs, tabs.rs, main.rs` — macOS embeds each page. Linux and Windows use separate browser windows.
- ◐ [M] Title browser tabs by page with favicon and Orca's browser tab menu — `browser.rs, workbench.rs` — A committed URL supplies the host name. Favicons and the full page menu are pending.
- ◐ [S] Use icon Back/Forward, Reload/Stop/Retry and Hard Reload — `browser.rs` — Retry is pending.
- ✓ [M] Search plain words with a chosen engine and add Browser settings — `browser.rs typed, settings.rs`
- ◐ [S] Show load progress and recover from a crashed page — `browser.rs` — The toolbar shows load progress. Recovery from a page crash is pending.
- [M] Add Find in page — `browser.rs, find.rs`
- ◐ [S] Add page zoom per site with address-bar chips — `browser.rs` — Per-site zoom lasts for the current app session.
- ✓ [S] Add the Browser menu with Browser Settings — `browser.rs`
- ◐ [S] Open the page in the default browser — `browser.rs, sidebar.rs browse` — Available from the browser menu. The sidebar entry is pending.
- ◐ [M] Word the New Tab page and list this workspace's dev servers — `browser.rs` — Uses the ports most recently read by the Ports panel.
- [S] Open target=_blank links as new browser tabs — `browser.rs`
- [S] Scope browser shortcuts to the browser tab — `shortcuts.rs, browser.rs`
- ◐ [S] Restore browser addresses after restart and sleep idle pages — `state.rs SavedTab::Browser, browser.rs` — Addresses are restored. Putting idle pages to sleep is pending.

### 22. Browser page tools

Further visible browser features; platform-specific via wry and page scripts — 10 tasks (S 1 · M 8 · L 1)

- ✓ [M] Add Viewport Size presets — `browser.rs`
- [M] Add per-site Appearance — `browser.rs`
- ✓ [M] Open the Web Inspector from the menu — `browser.rs, Cargo.toml (wry devtools feature)`
- [M] Replace WebKit's page menu with Orca's link, image and search items — `browser.rs`
- [M] Show load-failure causes with Retry and reload when the dev server starts — `browser.rs`
- [M] Allow downloads with a download list — `browser.rs private()`
- [S] Show hovered link URLs in a strip — `browser.rs`
- [M] Drop workspace files onto page file inputs — `browser.rs`
- [M] Ask before granting camera/microphone and show JS dialogs — `browser.rs`
- [L] Preview HTML files in a browser tab — `browser.rs address(), workbench.rs`

### 23. Browser annotate and grab

Visible browser toolbar feature, no accounts; heavy page-script work kept together — 5 tasks (S 1 · M 1 · L 3)

- [S] Add the Annotate, grab or draw toolbar button — `browser.rs`
- [L] Grab a page element and copy its contents or screenshot — `browser.rs`
- [L] Comment on elements with numbered markers — `browser.rs`
- [M] Add the notes tray and send feedback to an agent — `browser.rs, review.rs`
- [L] Draw on a page screenshot — `browser.rs`

### 24. Automations page

Default-visible page; schedules, runs and calendar parsing exist in ruca_sessions — 14 tasks (S 2 · M 11 · L 1)

- ✓ [M] List every project's automations with Automations/Runs tabs, count and Refresh — `automations.rs`
- ✓ [S] Show the Start from a template empty state — `automations.rs`
- ✓ [M] Turn rows into a sortable, grouped table with last-run status — `automations.rs`
- ✓ [S] Add automation search and filters — `automations.rs`
- ◐ [M] Add the create/edit dialog and row menu with Run Now and Edit — `automations.rs` — Edit replaces the existing schedule with a new one.
- ◐ [M] Pick the project, workspace or bot an automation targets — `automations.rs bot_for` — Workspaces can be selected as targets. Bot targets are pending.
- ✓ [M] Add Hourly/Daily/Weekdays/Weekly/cron cadence with time of day — `automations.rs`
- ✓ [M] Add the automation detail pane — `automations.rs`
- ◐ [M] Add the runs rail, Runs tab and run page; fix Last run not showing — `automations.rs, sidebar.rs show_tab` — The Runs tab shows recent runs. Opening a run takes you to its chat.
- ◐ [M] Add the runs dashboard across automations — `automations.rs` — Available as a list on the Runs tab.
- [M] Show automation cards in chat — `chat.rs`
- ◐ [M] Offer installed agents only, Open in Chat/Terminal and session reuse — `automations.rs` — The picker lists installed agents. Opening in a terminal and reusing sessions are pending.
- [L] Run each automation in a fresh worktree (New run mode) — `automations.rs`
- [M] Add missed-run grace, precheck and extra arguments — `automations.rs`

### 25. Bots, part 1: sidebar and home

Orca shows a Bots section by default and ChatStore bots exist; local only, no connectors — 10 tasks (S 1 · M 8 · L 1)

- ◐ [M] Add the Bots sidebar section with fold and reordering against Projects — `sidebar.rs` — The section collapses. Reordering it relative to Projects is pending.
- ✓ [M] Add the New bot dialog — `new bots.rs`
- ◐ [M] Add bot templates — `bots.rs` — Ruca provides four local templates. Orca's remote catalog is pending.
- [L] Add bot pictures — `bots.rs`
- ◐ [M] Add bot rows with status and the bot menu (rename, pause, delete) — `sidebar.rs, bots.rs` — Rows support renaming and hiding. The store has no pause or delete operation.
- [S] Add bot sort, filters and search — `sidebar.rs`
- ◐ [M] List a bot's chats, threads and runs under it — `sidebar.rs` — Shows the three most recent runs.
- ◐ [M] Add the bot page with a pinned Home Chat tab — `bots.rs, tabs.rs, chat.rs` — Selecting a bot starts a conversation in its folder. A pinned tab is pending.
- [M] Add bots to the palette and composer @ mentions — `sidebar.rs jump_palette, chat.rs`
- [M] Add the Bots settings page (enable, agent, permissions) — `settings.rs`

### 26. Bots, part 2: panel, items and groups

Rest of the local bot surfaces; some need small new backend — 12 tasks (S 0 · M 7 · L 5)

- [M] Add the bot side panel with Needs you and bot sidebar tabs — `right_sidebar.rs`
- [M] Add the bot panel Automations section — `right_sidebar.rs`
- [L] Add the bot items list and item pane — `bots.rs`
- [M] Add the bot Chats panel — `right_sidebar.rs`
- [L] Add per-bot settings pages — `bots.rs, settings.rs`
- [M] Add memory tidy-up review and undo — `bots.rs`
- [L] Add bot groups and group rooms — `bots.rs`
- [L] Render bot cards and rows in chat — `chat.rs`
- [M] Render agent-to-agent message cards — `chat.rs`
- [L] Add Look around suggestions — `bots.rs`
- [M] Add Hand to bot on cards — `sidebar.rs`
- [M] Import bots from another app or an export folder — `bots.rs`

### 27. Plugins (local)

Settings > Plugins is visible to everyone; local install, enable and inspect exist in ruca-cli and need moving into a library — 8 tasks (S 3 · M 4 · L 1)

- ✓ [M] Move the worker plugin module into a library and add the Plugins pane with system switch — `settings.rs, main.rs Page`
- ✓ [S] Add a plugin from a folder after a trust confirmation — `settings.rs`
- ◐ [M] List installed plugins as cards with enable switch and status — `new plugins.rs` — Runtime status and error indicators are pending.
- ✓ [S] Add the plugin row menu and Remove dialog — `plugins.rs`
- [M] Add the plugin page header and alerts — `plugins.rs`
- ◐ [M] Add the enable consent review and the access, settings and logs sections — `plugins.rs` — Covers consent to enable the plugin and the access list. Settings and logs sections are pending.
- [L] Add the Adds to Orca section with Try it actions — `plugins.rs`
- [S] Ship VS Code default and GitHub themes as bundled theme packs — `assets, theme.rs`

### 28. Workspace lifecycle features that need new local backend

Visible sidebar features waiting on small new records (activity time, origin, hidden flag, icons, progress) — 14 tasks (S 0 · M 11 · L 3)

- [M] Record last activity and add Sort by submenu with Recent and Project — `sidebar.rs arrange`
- [L] Add Group by None/Status/PR/Project with a Pinned section — `sidebar.rs project_list`
- [M] Record workspace origin and add the filter toggles with a count — `sidebar.rs`
- ◐ [M] Add Card style, display and layout options — `sidebar/project_badges.rs` — Project icons and names can be toggled independently. Other card styles and layout controls remain.
- [L] Sleep workspaces: stop their sessions, dim cards, resume on open — `sidebar.rs, split.rs, main.rs`
- [L] Hide worktrees not made in Ruca with Show/Keep hidden and a visibility dialog — `sidebar.rs, settings.rs`
- [M] Show a creation progress pane with phases, cancel and retry — `workbench.rs, main.rs`
- ✓ [M] Create a worktree on an existing branch — `main.rs`
- ✓ [M] Delete a worktree with its descendants or detach them — `sidebar.rs prompt_dialog`
- [M] Suggest and save a local setup script; add run policy to project settings — `sidebar.rs, settings.rs`
- ✓ [M] Hide projects from the sidebar with a Hidden projects section — `sidebar.rs, settings.rs`
- [M] Let project marks be letters, emoji, color or PNG, with a peek popover — `sidebar.rs monogram, settings.rs`
- [M] Move shortcuts into a keybindings file with reload and diagnostics — `shortcuts.rs, state.rs, settings.rs`
- [M] Add the sparse checkout root picker to the explorer — `explorer.rs`

### 29. Chat stream details that need provider parsing

Turn details need ruca_sessions to keep more of each provider's stream — 12 tasks (S 1 · M 8 · L 3)

- ◐ [M] Keep and show reasoning — `chat.rs` — Thought is collapsible. Time spent thinking is pending.
- ◐ [M] Show tool lines with tense, output, duration and exit code — `chat.rs step_line` — Shows output, failures, and exit codes. In-progress wording and elapsed time are pending.
- [M] Show per-edit diff cards and a changed-files rollup — `chat.rs, settings.rs`
- ✓ [M] Show the agent todo list card — `chat.rs`
- ◐ [S] Show Context compacted / cleared and truncation notices — `chat.rs` — Shows Context compacted and a notice for omitted steps. Context cleared is pending.
- [L] Show subagent rows and a subagent sheet — `chat.rs`
- [M] Name chats and tabs with an agent, with Regenerate name — `chat.rs, workbench.rs`
- [M] Show the context usage ring — `chat.rs`
- ◐ [M] Add the / command and skills picker — `chat.rs` — The picker lists skills. The command list is pending.
- [L] Offer resuming chats cut off by a quit — `chat.rs, main.rs`
- [L] Add Chat UI behavior settings — `settings.rs, chat.rs`
- [M] Parse usage limits and offer auto-continue at reset — `chat.rs`

### 30. Skills and artifacts pages

Orca hides both entries by default; local discovery and the ruca-artifacts store need no account — 10 tasks (S 2 · M 7 · L 1)

- ✓ [M] Add the Skills page and its hidden-by-default row — `main.rs Page, sidebar.rs, new skills.rs`
- ◐ [L] Discover skills in agent roots and list them with sources — `skills.rs` — Searches `.claude`, `.codex`, and `.agents` in the home directory and workspace. Plugin and bundled sources are pending.
- ✓ [S] Add skills views, agent filter and empty/error states — `skills.rs`
- ◐ [S] Add skill row actions and the details dialog — `skills.rs` — Copy path and Reveal file are available in the details dialog.
- [M] Add skills selection mode — `skills.rs`
- [M] Add Manage installs with install targets — `skills.rs`
- ✓ [M] Add the Artifacts page, its row and empty states — `new artifacts.rs, main.rs, Cargo.toml`
- ✓ [M] Add the artifacts table with search and filters — `artifacts.rs`
- ◐ [M] Add artifact row actions, multi-select and confirmed delete — `artifacts.rs` — Checkboxes and bulk deletion are available. The row menu is pending.
- ◐ [M] Add the artifact detail drawer — `artifacts.rs` — HTML artifacts display as source.

### 31. GitHub Tasks lists

Repository-scoped GitHub lists use the selected workspace account when configured — 14 tasks (S 5 · M 7 · L 2)

- ✓ [M] Make the source switch clickable and save the default source — `issues.rs, state.rs` — The current profile remembers GitHub, GitLab, Linear or Jira.
- ✓ [S] Label the views PRs | Issues and save the mode — `issues.rs, state.rs` — The GitHub view survives restarts. Projects is available alongside PRs and Issues.
- [M] Pick one or many projects and merge their lists — `issues.rs, workbench.rs`
- ◐ [M] Search GitHub with qualifiers — `issues/search.rs, github/work_items/tasks.rs` — Common qualifiers and quoted phrases are supported within the selected repository. Cross-repository and grouped Boolean queries are outside this view.
- ✓ [L] Add filter menu, presets and pills — `issues/search.rs` — Apply presets and remove individual search terms.
- [M] Turn the lists into Orca's table — `issues.rs, pulls.rs`
- ◐ [M] Link started workspaces to issues and PRs; show Open/Resume and row menu — `issues/details.rs` — Issues can prefill a workspace. Matching existing workspaces and the full row menu remain.
- [S] Show a checks pill on PR rows — `pulls.rs`
- ◐ [S] Show placeholder rows, Retry and guided auth help — `issues.rs, pulls.rs` — Lists show loading, retry and account guidance. Full placeholder rows remain.
- ✓ [S] Add the page bar — `issues/search.rs` — GitHub lists show 36 results per page.
- ◐ [M] Refresh quietly on return and restore page state — `issues.rs, pulls.rs` — Switching views keeps their filters and pages in memory. Quiet background refresh and cross-session page restoration remain.
- [S] Add the Origin / Upstream issue source toggle — `issues.rs`
- ✓ [M] Show GitHub and GitLab API budgets and PR update frequency — `settings/integrations.rs` — Check REST limits on demand in Integrations. The refresh setting controls the paired host.
- [L] Search tasks in the jump palette — `sidebar.rs jump_palette`

### 32. GitHub issue and PR pages

Read and write GitHub items from inside the app, after the lists exist — 14 tasks (S 2 · M 12 · L 0)

- ✓ [S] Complete the issue page header — `issues/details.rs` — The issue header links to GitHub and identifies the issue and author.
- ✓ [M] Show comments and edit the issue description — `issues/details.rs` — Read comments in pages and save description edits explicitly.
- ◐ [M] Add the comment composer with preview, images and mentions — `issues/details.rs` — GitHub issue comments have Markdown preview and participant mentions. Image upload and PR thread replies remain.
- [S] Add reactions on PR comments — `pulls.rs`
- [M] Edit status, labels and assignees on pages and rows — `issues.rs`
- ✓ [M] Add the New GitHub issue dialog — `issues/create.rs` — Check the destination and preview the issue before submitting.
- ✓ [M] Add the PR page header and Conversation/Files/Checks tabs — `pulls/detail.rs` — Each tab loads separately for the selected PR revision.
- ◐ [M] Show PR description and review threads with reply — `pulls/conversation.rs` — Description and threads are readable. Replying to a thread remains.
- ◐ [M] Add the Files tab tree, options and Viewed marks — `pulls/files.rs` — The file tree folds, and Viewed marks follow the selected revision in memory. Additional display options remain.
- [M] Add review comments on diff lines — `pulls.rs, diff.rs note_menu`
- ◐ [M] Add the Checks tab with details, logs and rerun — `pulls/runs.rs` — Check results and run details are readable. Reruns and full log access from this tab remain.
- [M] Request and remove reviewers — `pulls.rs`
- [M] Show merge state and merge, close, reopen, ready and auto-merge actions — `pulls.rs`
- [M] Send failing checks to an agent — `pulls.rs`

### 33. Checks panel, PR creation and creating from PRs

Remaining GitHub surfaces in the right sidebar, composer and chat — 14 tasks (S 3 · M 6 · L 5)

- ✓ [S] Put a status dot on the Checks tab — `right_sidebar.rs` — The icon also reports status when the tab is in the overflow menu.
- ✓ [M] Show PR state, summary wording and empty/blocked states in Checks — `checks_panel.rs` — A missing GitHub origin, a failed lookup and an empty result have distinct states.
- ✓ [L] Show check details inline — `checks_panel.rs` — Expand a check to see available steps, annotations and log excerpts.
- [L] Show and act on PR comments in Checks — `checks_panel.rs`
- [L] Add PR actions to the Checks panel — `checks_panel.rs`
- [L] Create PRs from Source Control with Push & Create and link/unlink — `review.rs, pulls.rs`
- [M] Add PR Checks for folder workspaces — `right_sidebar.rs`
- [L] Create from a GitHub PR or issue in the dialog with source modes and cross-repo prompt — `main.rs`
- [S] Warn when a fork PR branch cannot be pushed — `main.rs`
- [S] Fetch the remote base before creating — `main.rs start_creation`
- [M] Show opened-PR and CI lines in chat — `chat.rs`
- [M] Show the workspace's PR and issue on the browser New Tab page — `browser.rs`
- [M] Show link previews for GitHub links in chat — `chat.rs`
- ✓ [M] Add GitHub and GitLab CLI cards to an Integrations page — `settings/integrations.rs` — The Integrations pane shows installed CLI paths and selected account names.

### 34. GitHub Projects and GitLab

Other read/write sources on existing github::projects and gitlab clients — 10 tasks (S 1 · M 7 · L 2)

- ✓ [M] Add the GitHub Projects picker and toolbar — `issues/projects.rs` — Select a project, choose a saved view and filter results.
- ◐ [L] Add the Projects table view with cell editors — `issues/projects.rs` — The table is read-only. Cell editors remain.
- ◐ [L] Add Projects board and roadmap views — `issues/projects.rs` — Board columns are available. Roadmaps use the table with a link to GitHub.
- ◐ [M] Add the GitLab source views in Tasks and the create dialog — `issues.rs, issues/gitlab.rs` — The source picker and item views are in Tasks. A source picker within New workspace remains.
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
- ◐ [L] Add the Linear issue preview with edits — `issues/board/status.rs` — Open an issue, read its available comments and change status. Editing other fields remains.
- ✓ [M] Add New Linear issue and project dialogs — `issues/linear/create.rs` — Create an issue or project for a team after checking the destination.
- [M] Add Linear projects and views lists — `linear view`
- ◐ [M] Create from a Linear issue in the dialog — `issues/linear.rs, workbench.rs` — Start workspace prefills the existing form. Choosing a Linear issue inside New workspace remains.
- ✓ [L] Add Jira scope, presets and saved JQL filters — `issues/jira.rs` — Enter a project key, select a preset or run a favorite or custom JQL query.
- ✓ [L] Add Jira list and board with transitions — `issues/board/status.rs` — Choose and confirm a transition from the issue. Use Jira for transitions requiring another screen.
- ✓ [L] Add the Jira issue page — `issues/jira.rs` — Read Cloud and Data Center descriptions and the available comments.
- ✓ [M] Add the New Jira issue dialog — `issues/jira/create.rs` — Choose a project and issue type, review the required fields and submit once.
- ◐ [M] Create from a Jira issue in the dialog — `issues/jira.rs, workbench.rs` — Start workspace prefills the existing form. Choosing a Jira issue inside New workspace remains.
- ✓ [M] Add Task Sources settings cards and Jira key casing — `settings/integrations.rs, issues/jira.rs` — Integrations lists task sources. Project keys are normalized to uppercase.

### 36. App and window behavior

A follow-up review identified these app-wide behaviors outside the original feature areas. They can be scheduled between earlier phases.

- ◐ [M] Add native application, Edit, View, Window and Help menus — `mac_menu.rs` — macOS has native app, Edit, View, Window and Help menus. Platform menu parity, reload and extra update channels are pending.
- [M] 'Quit Completely...' in the app menu and tray: asks 'Stop all terminal sessions and quit Orca?' (Stop & Quit / Cancel, Cancel is the default), shows a 'Stopping terminal sessions, then quitting…' toast, and on failure 'Couldn't stop every terminal session, so Orca stayed open.'; a plain Quit keeps sessions running so the next launch reattaches — There is no way to quit and stop every session in one step, and no confirmation or progress for it.
- [M] System tray / macOS menu bar icon (on by default) with Open Orca, Settings, Check for Updates..., Quit Completely..., Quit; the icon turns amber with the tooltip 'Orca - activity waiting' when agents need attention — There is no tray or menu bar item, no attention tint and no tray menu.
- ◐ [M] Keep the app in the macOS Dock on close and optionally minimize to the Windows tray — `lifecycle.rs` — A regular Mac app hides to the Dock on window close and restores its workspace when reopened. Minimize to tray on Windows is pending.
- ✓ [S] Window size, position, maximized and full-screen state come back at launch, with the saved bounds checked against the displays now connected — `window_bounds.rs, state.rs` — At launch, Ruca checks the saved position against live monitor work areas, including mixed DPI and negative origins. Wayland leaves positioning to the compositor.
- [M] Launching Orca again focuses the running window instead of starting a second instance on the same profile; the second launch hands its arguments (links, files) to the first — A second ruca-desktop starts a second window on the same profile.
- [L] Opening a .md, .csv or .tsv file from Finder or Explorer ('Open With', a double-click, or a launch argument) opens it in the floating workspace and turns that on if needed; 'Failed to open the file.' toast — The OS cannot hand Ruca a file to open.
- [L] orca:// links open in the desktop app: skill share and plugin install links, bot chat and home links ('That conversation isn't open on this computer.'), bot share links, bot access-request links, and GitHub/Linear connector links returning from a browser trip — The desktop app has no protocol registration and no link routing.
- [M] Clicking a desktop notification brings Orca forward, selects its workspace and focuses the exact terminal pane or chat tab, flashing it and scrolling to the new output — A notification has no click action and does not belong to the app.
- [S] On its first macOS launch Orca sends 'Orca is ready to notify you' ('Allow notifications so Orca can alert you when agents finish or terminals need attention.') once, so macOS asks for permission — There is no first-run notification and no permission prompt.
- ✓ [S] Show the Session restore failed notice, preserve unreadable window state and offer Restart now — `main.rs, state.rs`
- ◐ [M] Report desktop write failures and offer profile repair or recovery from a backup — `state/saving.rs, state/saving/recovery.rs` — Desktop saves can be retried. A user-created copy or fresh desktop settings can replace an unreadable layout after preserving its original bytes. Recovery of the project catalog is separate and remains open.
- ✓ [S] Explain the first terminal shortcut captured by each command and offer Open Shortcuts — `workbench.rs, shortcuts.rs`
- ✓ [S] Warn about Mission Control conflicts on the current macOS keyboard layout — `shortcuts/mission.rs, shortcuts/mission/macos.rs` — Shortcuts maps the enabled desktop switches to unmodified digits on the active keyboard layout, and refreshes the list after a focus change.
- ◐ [S] A 'Switch input source / language (native)' shortcut (unbound by default; Shift-only chords such as Shift+Space are allowed) passes the key to macOS so Korean/English switching works while a terminal has focus — Shift-only chords are allowed, and the terminal does not receive the key. Actual input source switching has not been verified.
- ◐ [S] A shortcut can be a double-tap of a modifier ('Double-tap ⇧'): the recorder records it and keycaps show it — Double-tap bindings can be recorded, shown and run. The Super key is not available outside macOS.
- ✓ [S] Offer additional commands with no default shortcut — `shortcuts.rs, workbench/changes_mode.rs`
- ✓ [S] Reopen the last active page when the app starts — `main.rs, state.rs`
- ✓ [S] Refresh stale GitHub pull requests and issues when the window becomes visible again — `github_refresh.rs`
- ◐ [M] Drag Explorer and Source Control files to workbench destinations — `workbench/file_drop.rs, chat/documents.rs` — Drop files on an editor group, a specific terminal pane or a chat input. Browser upload controls and the workspace creation note remain.
- [L] The orca CLI drives the running app: `orca open` starts it without taking focus, `orca file open/diff [--line --column] [--focus]` opens a tab in a worktree, and `orca terminal send/close/set-pane-title` act on panes — The CLI cannot open tabs or act on panes in the desktop window.
- [M] Right-click in any text field offers Cut, Copy, Paste, Select All, spelling suggestions and Add to Dictionary; rich Markdown fields add Format (Bold, Italic, headings, lists…) and Insert (Link, Image, Divider) submenus — There is no context menu on chat, search, settings or dialog text fields.
- ✓ [S] Allow key repeat on macOS while preserving explicit press-and-hold preferences — `lifecycle.rs`
- [M] Agent terminal tabs take the conversation's title from the agent's session history (Claude and Codex session names) and update as it changes — Ruca does not look up the provider session's own title.
- [M] Automatic updates show a 'Downloading Orca {version}…' toast, then 'Installing Orca {version}…' with 'Orca will restart automatically.' — There is no background download, no install and restart, and no toasts.
- [S] A copied webhook key leaves the clipboard after a minute unless something else replaced it — There is no secret copy and no timed clear.

### 37. Upstream Orca changes (November 29 to December 5, 2026)

This phase covers relevant changes from the 178 feature commits Orca added between `a86245c` and `1e63cf0`. It defers upstream changes to mobile, the `orcad` daemon, WSL, accounts and usage, pairing and relays, orchestration, and MCP. The E′ redesign comes first because it revises the appearance of work already marked complete in phases 5–7.

#### E′ tab and split-pane redesign (Orca #57460)

- ✓ [M] E′ tokens and a flat app canvas: group card, pill tab and pane card tokens, one layer of lines — `theme.rs`
- ◐ [M] Pill tabs with no underline or selected outline, focused/unfocused strip cues, leading icons and compact pills when narrow — `workbench.rs, tabs.rs` — Pill tabs, dividers, and unfocused group styling are in place. Tabs shrink evenly and the chevron is hidden below 260 px. Pinning the selected tab is pending.
- ◐ [M] Tab groups as borderless tiles holding a pane card, gutters only at 2+ groups, flush outer edges with inner-seam rounding — `workbench.rs` — Each group owns its tab strip and creation menu. Cards have a 6 px gutter. Inner corner rounding still differs.
- ◐ [M] Every split pane as a rounded pane card with 4px gaps, a borderless single pane, and a focus outline on every side — `split.rs` — Cards have 6 px gaps and an active border. The focus flash is pending.
- ◐ [M] A quiet 24px pane header with status, agent icon and a derived title in every split pane; plain shells named after their folder; a narrow pane drops its sub-label whole — `split.rs, terminal.rs` — Includes header and title rules for narrow panes and folder-based tab names with a · 2 suffix for duplicates. Titles derived from sessions or prompts are pending.
- ✓ [S] Status bar painted on the app canvas with no top line — `status_bar.rs`
- ◐ [S] Right sidebar closed into a card that follows the pane cards, the selected activity tab as a pill, a faint light-only edge next to a lone pane — `right_sidebar.rs` — As in the upstream revision, the sidebar sits directly on the frame and the selected tab uses a pill. The light-theme edge is pending.
- ◐ [S] Browser toolbar tinted like the strip and editor insets inside cards; full app pages have no pane card — `browser.rs, workbench.rs` — Editor insets, the browser toolbar tint and the address field are in place. The toolbar stays 32 pt tall.
- ◐ [S] Drag-handle design D on tab-group and right panel dividers — `workbench.rs, right_sidebar.rs` — Group gutters show the handle band and line after a 200 ms delay. Sidebar and split-pane dividers have no line. The grab area is egui's own, and there is no keyboard focus band.

#### Other UI changes

- [S] Workspaces removed toast in one row with an outlined Review action — `sidebar.rs, toast.rs` — Ruca has no bulk delete. This belongs to bulk workspace cleanup under Open decisions.
- ◐ [S] Local main behind toast redesign (no icons) — `main.rs` — A 'Keep main up to date?' suggestion toast is in place. It is not offered for a checked-out base.
- ◐ [S] Animated disclosures in the editor, settings, dialogs and Hidden projects — `controls.rs` — The Markdown outline now animates. egui's collapsing sections already animate, but not with Orca's 200/180 ms timing. Diff files do not fold.
- ◐ [S] Jump palette loading skeleton and a 150ms height glide — `sidebar.rs` — Skeleton rows, the 150 ms height glide and No matches are in place. The leading circles and right-hand pills are pending.
- ✓ [S] Hide the command button when empty and offer the last command plus a menu when commands exist — `workbench/quick.rs`
- ◐ [S] New workspace Advanced section as a compact property list — `main.rs` — The property list and More options are in place. Setup stays outside the list, and there is no preset editing state.
- ✓ [S] Show a folded PTYs list with one row per workspace in Resource Manager — `status_bar/resources.rs`
- ◐ [S] Non-Orca worktrees dialog grouped by source in one bounded list; redesigned worktree scan failure card; hide a section's onboarding card from its right-click menu — `sidebar.rs` — Only the scan failure card is in place. Ruca has neither the dialog nor section onboarding cards.

#### Defaults for new profiles

- ◐ [S] App rail and Activity Center on for new profiles; the app rail auto-hides like the Dock (grabber, hover the left edge, pin) — `state.rs, rail.rs` — New profiles already enable the rail, and auto-hide is complete. Activity Center depends on the Activity inbox.
- ✓ [S] Hide the default branch in the sidebar by default, with a one-time notice (Show / dismiss) and Undo — `sidebar.rs, state.rs` — Orca reverted this in #54580. Ruca already matches the upstream revision.
- ◐ [S] Hide the Workspace board for new profiles; Reveal current moves to the app rail — `sidebar.rs, rail.rs` — New profiles start with the board hidden. Reveal current and Board are on the rail, and Jump to top remains at the foot of the sidebar. The board shortcut and a notice about the move are pending.
- ◐ [S] Composer details row (folder and branch) on for new profiles — `chat.rs, state.rs` — The row sits below the composer and its setting is under Appearance › Chat. The machine name and branch picker are pending.
- [S] Card styles named Minimal and PR focused, with the card onboarding polish — `sidebar.rs, settings.rs` — Depends on the Card style option in phase 28.

#### New features

- ✓ [S] Source Control header button to switch list and tree view (replaces View as tree in the menu) — `review.rs, state.rs` — The profile keeps the chosen layout across workspaces and restarts.
- ✓ [M] Give Explorer one search field for file names and text — `right_sidebar.rs, search.rs` — Filename results have file actions. The app keeps up to 64 workspace drafts in memory and delays text scans by 300 ms.
- ◐ [M] One-click Sync for local-only commits on the base branch: backup branch, compare-and-swap move, Undo — `ruca-workspace, main.rs` — For a base branch that is not checked out, Ruca supports fast-forward, Sync, Undo, and Stop checking. The setting defaults to off. Fetching before creation, `merge --ff-only` on a checked-out base, a suggestion toast, and Unshallow are pending.
- ✓ [M] Activity keeps read rows: Unreads toggle, mark read/unread, Clear, Select All/None/Read/Unread, J/K/Enter/U/E/X keys — `activity.rs, activity/inbox.rs` — The terminal thread list supports range selection and scoped keyboard actions. Cleared items return on new activity.
- [M] Activity answers bot items inline in a side popover — `activity.rs, bots.rs`
- ✓ [M] Chat: reply to a specific message — `chat/reply.rs` — Reply from a prompt or answer and review the quote in the composer.
- ✓ [M] Find across a chat’s stored history — `chat/find.rs` — Search stored prompts and visible Markdown replies across history pages.
- ✓ [L] Style Markdown live in the composer and continue code blocks and lists with the keyboard — `chat/composer.rs` — Enter adds a line inside a fenced block. Shift+Enter continues a list.
- [M] Chat diff cards with syntax colours and changed-word marks (after phase 29's diff cards) — `chat.rs, diff.rs`
- ◐ [S] Compaction row with sizes, a running state and failures — `chat.rs, ruca-sessions` — Claude chats show progress, sizes and failures. Codex and idle compaction are pending.
- ◐ [M] Notes on chat images; every attachment opens in a preview, HEIC/TIFF converted to JPEG — `chat.rs` — Draft, queued and sent images support zoom and numbered notes. TIFF conversion is local. HEIC and HEIF conversion currently requires macOS.
- [S] Messages sent while the worktree is being created wait in the queue — `chat.rs, main.rs` — Depends on the creation progress view in phase 28.
- ◐ [S] Hidden characters stripped from pasted and quoted prompt text, with a warning — `chat.rs` — Pasted text, Add to chat and terminal quotes are cleaned, with a warning. Dropped text and turning long pastes into files are pending.
- ◐ [S] Offer chat line height and share text size with bots and automations — `chat/appearance.rs` — Native chat supports line height and text size. The shared sizing for bots and automations remains open.
- ◐ [S] Open changed HTML and Markdown files from chat and diffs — `chat.rs, diff.rs` — The Source Control menu and a diff header button open them. Chat file cards depend on the diff cards in phase 29.
- [L] Multi-repo projects, plain-folder task folders, unified Source Control and project secrets — `ruca-workspace, sidebar.rs, review.rs`
- [M] Bots: reassign an item to another bot or owner; block closing items with open PRs, live workers or waits — `bots.rs, ruca-sessions`
- [S] Bots: Skip instead of Templates on the sidebar onboarding card; a New bot card shows and keeps the agent it asks for — `bots.rs` — Ruca has no first-bot onboarding card and no New bot card proposed by a bot.
- [M] Browser: select several elements, copy/cut them, and move through the DOM with the keyboard (after phase 23) — `browser.rs`
- [M] Mermaid diagrams in Markdown — `markdown.rs`
- ✓ [S] Plugins page: Alpha tag on the heading instead of the banner — `plugins.rs`
- ◐ [S] Agents: Gemini CLI back as a terminal, chat and bot agent; MiniMax Code and Reasonix as terminal agents — `main.rs, settings.rs` — MiniMax Code and Reasonix are added, and Gemini takes its place in the picker order with --yolo. The Gemini model list and logos for the three agents are pending.
- [M] Continue a Copilot CLI terminal session in chat — `chat.rs, ruca-sessions`

## Using the latest desktop features

### Activity

Open the sidebar bell to browse agent terminals and native chat threads. Select a range with Shift-click or filter to **Unreads**. While the list has focus, J/K move, Enter opens the thread, X selects, U toggles read status and E clears finished activity without closing its session.

### Tasks

Choose a source in **Tasks**. The selection survives a restart. **Settings → Integrations** shows the active account or environment setup, the local GitHub and GitLab CLIs, on-demand API limits and the paired host’s check frequency.

| Source | What you can do |
| --- | --- |
| GitHub | Switch between PRs, Issues and Projects. Type to filter the current page and press Enter to search the repository. Open a PR’s Conversation, Files or Checks. Preview and submit a new issue, edit an issue description or post a comment. Projects tables and boards are read-only. |
| GitLab | Search issues and merge requests or look up `#123` or `!123`. Read descriptions, discussions, changes and available pipeline details. My Todos covers the selected account. |
| Linear | Pick a team and filter by assignment, creator or status. Use list or board view, read the issue and check its due date. Create an issue or project for a team. |
| Jira | Filter by project or preset, run JQL and choose a saved Jira filter. Read Cloud and Data Center issues and available comments. Create issues using the selected project’s supported fields. |

Open a Linear or Jira issue and choose **Change status** to review the account, current status and destination before applying a change. Jira transitions that require an additional screen stay in Jira. **Start workspace** opens a form with an issue-based branch name and prompt for review.

### Chat and queued images

Expand a turn for its duration, files and commands. **Find in chat** searches saved prompts and visible reply text across pages. Use **Reply** on a message to quote it in your next turn. The composer styles Markdown as you type. Enter adds a line inside fenced code and Shift+Enter continues lists. Use the Send button to submit explicitly. The right sidebar’s **Agents** lists conversations in the workspace.

Choose a model for Claude or Codex and attach up to four images totaling 8 MiB. Ruca accepts PNG and JPEG, converts TIFF locally and can convert HEIC and HEIF on macOS. Preview an image, add a numbered note and send a marked copy. Queued prompts keep their image references. Choose Ask for approval, Accept edits or Full access to set the permission mode.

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
| Reopen a draft after opting in | Typed text should return to the matching account, workspace and conversation. A new unsent tab has a separate identity. Queue acceptance clears the stored text. |
| Check terminal output | Split a Unicode terminal title across reads. Its terminator should leave the next visible character, bell and color intact. |
| Move a workspace card | A collapsed status header changes status without reordering. Moving a card into Pinned preserves its status. |
| Check resource usage | Open the PTY count to see the live tree. Close the panel or leave the window to stop requesting samples. A completed session whose files change must be checked again. |
| Restore a window | Keep a visible window on its secondary display, including a window at the minimum size. Remove that display to let the OS choose another location. Wayland manages its own positions. |

See the [desktop user guide](usage.md#projects-and-editor) for setup, keyboard controls and storage limits.

## Open decisions

- **Force delete and bulk workspace cleanup** (21 features). Ruca refuses to delete a worktree with local files and has no force path. Should we add force delete, multi-select batch delete, the Review workspaces cleanup dialog, size scan and automatic cleanup rules (all of which can remove uncommitted work)?
- **Ending sessions in bulk** (4 features). Add Kill all sessions, the PTY list with End selected, and terminal-service restart banners? Ruca has one worker per session and no daemon, so this is new destructive behavior.
- **Deleting data outside the workspace** (3 features). Should Ruca delete agent history (~/.claude, ~/.codex) with a workspace, delete skill folders from agent directories, and offer an Uninstall that removes app data and hooks?
- **Interactive chat provider protocol and MCP** (8 features). Steer, plan mode, approval and question cards, the worker dock, MCP tray, repo MCP configs and fork/rewind need providers run interactively instead of today's --print / exec mode. Take on that rewrite of the chat runner?
- **Writing into agent config and skipping trust prompts** (4 features). Orca installs status hooks into agent config files and trusts folders so agents skip their trust prompt (both on by default). Allow Ruca to write agent config and bypass the trust prompt?
- **Full access as the default permission** (2 features). Orca starts new chats and agents in Full access. Match that default, or keep each agent's own setting as Ruca does now?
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
- **App rail and Orca's experiments** (10 features). Orca turns the app rail on for new profiles, which moves Tasks/Automations/Settings/Help off the sidebar. Ruca copies the rail-off layout. Adopt the rail, and the Activity Center and Agent Dashboard experiments?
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

