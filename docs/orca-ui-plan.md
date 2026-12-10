# Orca UI 재구성 남은 계획

Orca(`ref/orca`)의 렌더러 컴포넌트 폴더 전부를 13개 영역으로 나눠 사용자 기능을 뽑고, 영역마다 두 번째 검토자가 Ruca 코드와 다시 대조한 결과입니다(브랜치 `orca-ui-rebuild`, 2026-11-30 기준). 판정은 엄격합니다: 문구나 배치가 조금이라도 다르면 "부분"입니다.

| 영역 | 기능 | 완료 | 부분 | 없음 |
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
| **합계** | **808** | **7** | **260** | **541** |

## 진행 원칙

- 기본으로 보이는 기능 → 숨겨진 기능, 백엔드가 있는 것 → 새 백엔드가 필요한 것, 계정·네트워크 없는 것 → 필요한 것 순서.
- 단계 하나가 커밋 5~15개 묶음, 작업 하나가 커밋 하나. 묶음마다 빌드·테스트 한 번, 묶음 끝에 오프스크린 렌더로 화면 확인.
- 아래 "결정 필요" 항목은 단계에 넣지 않았습니다. 답을 주시면 해당 단계를 추가합니다.

## 단계

표시: ✓ 끝남 · ◐ 일부(괄호 안이 빠진 것) · 표시 없음은 아직.

### 1. App shell building blocks

Visible everywhere and UI-only; later phases reuse toasts, confirm dialogs, keycaps and icons — 작업 12개 (S 8 · M 4 · L 0)

- ✓ [M] Add a bottom-right toast stack with actions and route copy and save feedback through it — `workbench.rs error_bar, main.rs save_state, new toast.rs`
- ✓ [S] Give terminal errors a toast with Retry, Close Pane and Copy error details — `terminal.rs, workbench.rs` — (오류 줄에 Retry, Close Pane)
- ✓ [M] Share one confirm dialog with Don't ask again and saved skips; confirm automation delete — `controls.rs, sidebar.rs prompt_dialog, automations.rs, state.rs, settings.rs`
- ✓ [M] Catch a panicking region and show 'This part hit an error' with Retry — `main.rs, workbench.rs`
- ✓ [S] Show shortcut keycaps in tooltips and menu items — `shortcuts.rs shortcut_text, sidebar.rs, workbench.rs, right_sidebar.rs`
- ✓ [S] Draw file-type icons by name and extension in tabs, explorer, search and diff lists — `icons.rs, lucide.rs, right_sidebar.rs, search.rs, review.rs`
- ✓ [S] Add filled GitHub, GitLab, Linear, Jira, Slack, Google and Linux marks — `icons.rs` — (GitLab은 Orca처럼 Lucide Gitlab 아이콘)
- ✓ [S] Show a cursor-following full-path tooltip on truncated paths — `controls.rs palette rows`
- ✓ [S] Add titlebar Go back / Go forward buttons with a 50-entry history and an app-name menu — `sidebar.rs sidebar_header, step_history`
- ✓ [S] Word Expand Pane / Collapse Pane and add a titlebar Collapse pane button — `split.rs, workbench.rs`
- ✓ [M] Share a page header with Close · Esc for Tasks and Automations — `workbench.rs, issues.rs, automations.rs`
- ✓ [S] Word the empty main area as Orca's and warn when git or gh is missing — `workbench.rs contents, settings.rs diagnose`

### 2. Sidebar list chrome and project rows

The default view of the app; backend already exists for every item — 작업 13개 (S 11 · M 2 · L 0)

- ✓ [S] Word the Search row, add provider icons and Hide from sidebar to the Tasks and Automations rows — `sidebar.rs sidebar_nav, state.rs, settings.rs` — (봇이 없을 때의 Orca 문구)
- ✓ [S] Title the list Workspaces when ungrouped, toggle Expand/Collapse all, show Cmd+N on New workspace — `sidebar.rs sidebar_body` — (Workspaces 제목은 프로젝트 묶음뿐이라 해당 없음)
- ✓ [S] Rename the crosshair Reveal current with a flash and disabled reasons, add Jump to top — `sidebar.rs sidebar_toolbar`
- ◐ [S] Add No workspaces found with Clear Filters, Loading workspaces and a cancellable Creating workspace row — `sidebar.rs project_list` — (Creating 취소 없음: 만드는 작업은 멈출 수 없음)
- ✓ [S] Show the Drop folder to add project overlay and Orca's drop messages — `sidebar.rs sidebar_body`
- ✓ [S] Bind Cmd+1-9, arrows, Home/End, Cmd+Shift+0 and delete-selected in the list — `shortcuts.rs, sidebar.rs step_workspace` — (목록 커서: 화살표, Home/End, Enter, Cmd+Backspace)
- ✓ [S] Show hover chevron, Project actions and Create workspace buttons on project headers — `sidebar.rs project_list`
- ✓ [S] Word and flatten the project actions menu as Orca's — `sidebar.rs context_menu`
- ✓ [S] Word the Remove Project dialog and count its workspaces and terminals — `sidebar.rs Prompt::RemoveProject`
- ✓ [M] Drag project headers to reorder them or move them into groups, with a Project order option — `sidebar.rs`
- ✓ [M] Replace the filter field with a Show > Projects checklist — `sidebar.rs options popover`
- ✓ [S] Mark a project whose worktree scan failed, with Retry scan and Copy diagnostics — `sidebar.rs load_listings`
- ✓ [S] Add Docs, Changelog, Discord, X and Restart to the Help menu — `sidebar.rs sidebar_toolbar` — (Discord, X는 Ruca에 없어 뺌)

### 3. Workspace cards

Cards are the main list content; all items reuse existing metadata, lineage and references — 작업 14개 (S 5 · M 9 · L 0)

- [M] Dim read cards and add the summary text and project chip — `sidebar.rs worktree_card, Card::of`
- ✓ [S] Show muted, detached and primary badges on cards — `sidebar.rs worktree_card`
- ◐ [M] List chat agents on cards with status, unread, overflow line and a row menu — `sidebar.rs AgentLine` — (요약과 접기만: 읽지 않음, 줄 메뉴 없음)
- ✓ [M] Turn the card hover into Orca's sectioned hover card — `sidebar.rs card.on_hover_ui`
- ◐ [M] Show linked issues, PR checks, notes and live ports on cards — `sidebar.rs worktree_card` — (노트, 열린 포트만: 이슈, PR 체크는 데이터 없음)
- ◐ [S] Add Show/Hide child workspaces and child agent summaries — `sidebar.rs nest` — (Show/Hide만: 자식 에이전트 요약 없음)
- ◐ [M] Show in-card notices (Delete failed with Retry, branch conflict) instead of the global error — `sidebar.rs` — (Delete failed만: 브랜치 충돌 없음)
- ✓ [M] Word and complete the card context menu as Orca's — `sidebar.rs card.context_menu`
- ✓ [M] Rename in place on the card title and match the details dialog (Display Name, Notes, Enter saves) — `sidebar.rs open_details, workbench.rs`
- ✓ [S] Use a searchable parent picker with eligibility rules in the card menu and create dialog — `sidebar.rs, main.rs Form::Worktree`
- ◐ [M] Drop cards onto cards, status headers or Pinned; switch to Manual with a Back toast — `sidebar.rs landing` — (카드 위 놓기, Manual·Back만: 상태·Pinned 구역 없음)
- ✓ [S] Add an emoji picker and ':' shortcodes to name fields — `controls.rs, sidebar.rs, main.rs`
- ✓ [S] Show a trash Delete workspace button on Alt-hover that opens the delete dialog — `sidebar.rs worktree_card`
- ✓ [M] Use an Open in submenu with icons everywhere and let settings choose and add apps — `sidebar.rs open_in_menu, location_menu, settings.rs`

### 4. Jump palette, quick open and workspace board

Default-visible navigation surfaces that only read data the desktop already holds — 작업 9개 (S 1 · M 8 · L 0)

- ✓ [M] Rank palette matches, show Recent Workspaces, status and See more rows — `sidebar.rs jump_palette, controls.rs palette`
- ◐ [M] Add Current Tab, Open Tabs and Recent Chats & Terminals sections — `sidebar.rs jump_palette` — (Current Tab, Open Tabs만: Recent Chats & Terminals 없음)
- ✓ [M] Add the Actions & Settings section — `sidebar.rs, shortcuts.rs, settings.rs`
- ✓ [S] Add Create worktree "query" and Go to project rows — `sidebar.rs jump_palette`
- ✓ [M] Complete Go to file: recents first, more-matches note, key hints, absolute paths — `search.rs QuickOpen`
- ✓ [M] Show a Switch Tab overlay on Ctrl+Tab with a Tab order setting — `tabs.rs recent, shortcuts.rs, settings.rs`
- ✓ [M] Open the workspace board as a sidebar drawer with status lanes and counts — `board.rs, sidebar.rs`
- ✓ [M] Add board search, New workspace in status, pin drop and box selection — `board.rs`
- ✓ [M] Let board statuses be renamed, reordered, colored and added — `board.rs, state.rs`

### 5. Tab strip and the + menu

Daily-use workbench chrome, UI-only on top of tabs.rs — 작업 13개 (S 8 · M 4 · L 1)

- ✓ [S] Show scroll chevrons and a thumb on an overflowing strip, scroll while dragging — `workbench.rs tab_strip`
- ✓ [S] Show a tab hover card with program and icon — `workbench.rs tab_buttons`
- ◐ [S] Rename a tab inline on double-click and keep its title — `workbench.rs, state.rs` — (더블클릭은 기존 이름 짓기 막대로)
- ✓ [S] Add Tab Color swatches — `workbench.rs, state.rs SavedTabs`
- ✓ [S] Persist pins, spare pinned tabs from closes and ask Close pinned tab? — `tabs.rs, workbench.rs, state.rs`
- ◐ [S] Match the tab menu: Split terminal, Move Tab to Split, Copy Tab ID, icons and keys — `workbench.rs tab_buttons` — (Move Tab to Split, 메뉴 아이콘 없음)
- ✓ [M] Rebuild the + menu: icon row, agent rows with marks, chat and terminal rows, Agent settings — `workbench.rs new_tab_menu, main.rs offered`
- ✓ [M] Add the + menu Customize panel (order, hidden, reset) — `workbench.rs, state.rs`
- ✓ [L] Add the + menu search (tabs, files, URLs, agents) — `workbench.rs, search.rs, browser.rs`
- ✓ [M] Add New Markdown and Open Markdown with an untitled save-as flow — `tabs.rs, workbench.rs, navigation.rs` — (이름을 먼저 정함: 문서는 파일에 삶)
- ✓ [S] Give file tabs Orca's editor menu and Unsaved Changes prompt — `workbench.rs, navigation.rs`
- ✓ [S] Italicize preview tabs, keep on double-click, strike through deleted files — `workbench.rs tab_button`
- ✓ [M] Bind the missing tab and terminal shortcuts — `shortcuts.rs, workbench.rs` — (기본 키가 있는 것만)

### 6. Split groups, panes and quick commands

Completes the workbench layout model before other surfaces open into it — 작업 13개 (S 4 · M 8 · L 1)

- ✓ [L] Split the workspace into tab groups with their own strips (chat panes too) — `tabs.rs, workbench.rs, split.rs` — (그룹은 둘까지: 좌우·상하)
- ◐ [M] Drag tabs onto group edges to split, and sessions onto panes to resume — `workbench.rs` — (탭 끌어 가장자리에 놓기만: 세션을 패널에 끌어 재개는 없음)
- ✓ [M] Show the empty-split chooser (search, New Agent, Terminal, Browser, Markdown, Files) — `workbench.rs session_page` — (탭 없는 작업 영역의 첫 화면으로)
- ✓ [M] Make the pane header chromeless when untitled with drag handle and Close Pane — `split.rs pane`
- ✓ [M] Dim inactive panes and add pane opacity, divider and padding settings — `split.rs, terminal.rs, settings.rs`
- ✓ [M] Drag a pane onto another pane or out into its own tab — `split.rs`
- ✓ [S] Start a split in the focused pane's OSC 7 directory — `terminal_session.rs Titles, workbench.rs`
- ◐ [S] Word and complete the terminal right-click menu — `split.rs` — (Reset Terminal, Copy Pane ID 없음)
- ✓ [S] Add case and regex toggles, n/m count and Shift+Enter to terminal search — `split.rs find_bar, terminal.rs`
- ✓ [S] Show the Terminal exited overlay with Restart and Close — `terminal.rs show`
- ✓ [M] Restore ended sessions in the layout with restored / started-fresh lines — `main.rs restore_sessions`
- ✓ [M] Store quick commands with label, action, scope and Append Enter, with Add/Edit dialog — `settings.rs, state.rs`
- ✓ [M] Add the strip Command button and the terminal menu Quick Commands submenu — `workbench.rs, split.rs`

### 7. Terminal input, links and appearance

Terminal fidelity and terminal settings; UI-only except vt100 callbacks — 작업 11개 (S 3 · M 6 · L 2)

- ✓ [M] Open a link action popover on plain click, with hover hint and middle-click — `terminal.rs resolve, workbench.rs`
- ✓ [S] Ask once whether terminal links open in Ruca or the system browser; add link routing settings — `workbench.rs, settings.rs, state.rs`
- ✓ [M] Add OSC 52, double/triple-click selection, middle and right-click paste and interaction settings — `terminal.rs, settings.rs`
- ✓ [M] Add Option as Alt, Shift+Enter for agents and kitty keyboard protocol — `terminal.rs key_input` — (kitty는 플래그 추적과 Shift+Enter만: 모든 키의 CSI u 인코딩은 없음)
- ✓ [S] Zoom the focused terminal's font with an overlay, and add UI zoom and font controls — `main.rs zoom, terminal.rs, settings.rs` — (모든 터미널의 글꼴을 함께 바꿈)
- ✓ [M] Add terminal font family, weight, line height, blinking cursor and Block default — `settings.rs, theme.rs, terminal.rs` — (시스템 글꼴을 파일 이름으로 찾음)
- ✓ [L] Add terminal themes with overrides and Ghostty/Kitty/Warp imports — `terminal.rs ANSI, theme.rs, settings.rs`
- ✓ [S] Choose the terminal shell in settings — `settings.rs, workbench.rs`
- ◐ [M] Add word separators, Option as Alt and live scrollback settings — `settings.rs, terminal_session.rs` — (스크롤백 변경은 새 패널부터)
- ◐ [M] Save pasted or dropped images and show them as pane chips — `split.rs, terminal.rs` — (놓은 이미지만: egui는 클립보드 이미지를 주지 않음)
- ✓ [L] Blink the cursor and read OSC 9;4 progress — `terminal.rs, terminal_session.rs`

### 8. New workspace dialog

The main create flow; every field reuses Store creation, refs, hooks and presets — 작업 11개 (S 4 · M 6 · L 1)

- ✓ [S] Title the dialog per target, submit on Cmd+Enter with a key hint and spinner — `main.rs Form::Worktree, sidebar.rs open_worktree_form` — (진행 표시는 사이드바의 Creating workspace…)
- ✓ [M] Add the Project combobox with Recent/Projects/Folders and an Add project entry — `main.rs, sidebar.rs` — (Folders 대신 Git 프로젝트만: 워크트리는 Git에만)
- ◐ [M] Replace Create From with a branch-search picker and Set as default, also in project settings — `main.rs, sidebar.rs Prompt::Project` — (대화상자에만: 프로젝트 설정에는 없음)
- ✓ [M] Show agent icons, a default star and a settings gear in the Agent picker — `main.rs, agent_marks.rs`
- ✓ [M] Make name and branch optional under Advanced, with the smart name field — `main.rs`
- ✓ [S] Add the Note field saved on the new workspace — `main.rs start_creation`
- ◐ [M] Show setup with source badge, Run once / Always trust and wait-for-setup — `main.rs after_setup, sidebar.rs` — (Wait for setup은 늘 기다림이라 뺌)
- ✓ [S] Ask Run setup · repo when starting straight from a task — `issues.rs, workbench.rs` — (작업에서도 대화상자의 설정 칸으로 물음)
- ✓ [M] Add a searchable sparse preset popover and an inline preset editor with folder browsing — `main.rs, sidebar.rs`
- ✓ [S] Add Create more and an in-dialog error card with Reopen draft — `main.rs finish_creation` — (오류는 Reopen draft가 있는 토스트로)
- ◐ [L] Open a chat agent's pane at once while its worktree is created — `main.rs, chat.rs` — (채팅 실행기 단계 16–18 뒤로 미룸)

### 9. Adding projects, groups and folders

Project admission and grouping, all on existing Store functions — 작업 6개 (S 1 · M 5 · L 0)

- ✓ [S] Split the Add project menu into Browse folder, Clone from URL and Create new project — `sidebar.rs`
- ✓ [M] Turn the Add project form into Orca's steps, with Open as Folder and name checks — `main.rs Form::Project`
- ✓ [M] Scan nested repositories in the background with a checklist and group naming — `sidebar.rs import_nested, job.rs`
- ✓ [M] Add group counts, Rename, Refresh, nested groups and a confirmed Delete group — `sidebar.rs project_rows` — (하위 그룹은 New subgroup으로)
- [M] List folder workspaces in folder-backed groups and create them — `sidebar.rs, main.rs`
- [M] Add the Attached worktrees tab and per-repository Source Control for folder workspaces — `right_sidebar.rs, review.rs`

### 10. Settings shell and general sections

Settings chrome and the default-visible sections that need no new backend — 작업 15개 (S 5 · M 10 · L 0)

- ◐ [M] Add breadcrumb header, section descriptions, group cards and switch rows — `settings.rs settings_page, controls.rs` — (테두리 있는 그룹 카드)
- ✓ [M] Search single settings with highlight-and-scroll and Esc clears — `settings.rs`
- ✓ [S] Lay out Orca's settings groups with badges — `settings.rs GROUPS` — (Ruca 화면엔 배지 붙는 항목 없음)
- ✓ [M] List projects in the settings sidebar with a page per project, and word the formatter row — `settings.rs, sidebar.rs Prompt::Project`
- ✓ [S] Move Workspace folder into a sub-page with relative paths — `settings.rs, main.rs workspace_destination`
- ✓ [S] Add autosave delay, Format on save, final newline and EOL — `settings.rs, main.rs autosave, document.rs`
- ✓ [M] Add editor font, word wrap default, inline blame and a blame hover card — `settings.rs, workbench.rs, blame.rs`
- ◐ [M] Add the Diffs settings group — `settings.rs, diff.rs` — (공백 숨김·접기·파일 트리 기본값: 패치로 스테이징하므로 보류)
- ✓ [M] Split Theme into System/Dark/Light with light and dark theme pickers — `settings.rs appearance_settings, theme.rs` — (편집기 테마 별도 선택)
- ◐ [M] Add sidebar tint, card layout and show-row switches, explorer ignored/symlink options — `settings.rs, sidebar.rs, explorer.rs` — (고정 워크트리를 원래 목록에도 표시)
- ◐ [M] Group shortcuts, allow several bindings, search, filters and a terminal-first policy — `settings.rs, shortcuts.rs` — (keybindings.json 파일 편집, 수정키 두 번 누르기)
- ✓ [S] Offer Git username / Custom / None branch prefixes — `settings.rs`
- ◐ [M] Add compare base, source control group order and Jira key casing settings — `settings.rs, review.rs` — (Jira 키 대소문자: Jira 연동 작업공간 없음)
- ✓ [S] Edit worktree shared paths in project settings — `settings.rs`
- ◐ [M] Match notifications: descriptions, bell off, needs-input, sound, suppress-while-focused — `settings.rs, notify.rs, main.rs` — (Agent needs input은 에이전트 상태 훅 이후)

### 11. Agent settings and AI source-control actions

Agent configuration is visible by default and the backend (agent_preferences, git_draft) exists — 작업 6개 (S 0 · M 4 · L 2)

- ◐ [M] Rework the agents catalog with enable switch, Set as default and re-detect — `settings.rs agent_settings` — (설치 가능한 에이전트 목록·Docs/Install)
- ✓ [M] Add per-agent binary path, arguments and environment overrides — `settings.rs, main.rs agent_argv`
- ✓ [M] Choose whether agents open as Chat or CLI, per agent — `settings.rs, workbench.rs` — (새 워크트리의 프롬프트 실행은 터미널 유지)
- ◐ [L] Build the searchable agent launch picker with model and permission setup — `main.rs, workbench.rs, chat.rs` — (채팅 실행 시 프롬프트는 작성창에 두고 자동 전송 안 함, 모델 목록은 고정)
- ✓ [M] Generate a commit message with the Source Control agent — `review.rs` — (Claude·Codex만)
- ◐ [L] Add Fix with AI, Resolve conflicts and Explain changes with a launch dialog and recipes — `review.rs, settings.rs` — (Fix checks·Resolve comments)

### 12. Explorer and right sidebar

Visible panel; tree data and file ops already exist — 작업 10개 (S 2 · M 8 · L 0)

- ✓ [S] Order activity tabs as Orca's, fold Search into Explorer, add shortcut tooltips — `right_sidebar.rs`
- ◐ [M] Add the activity bar menu, drag reorder and overflow menu — `right_sidebar.rs, state.rs` — (Activity Bar Position: Top/Side)
- ✓ [M] Colour tree rows by Git status, dim ignored files, page large folders, add error states — `explorer.rs, right_sidebar.rs`
- ✓ [S] Add More Explorer Actions and an empty-area New File/Folder menu — `right_sidebar.rs`
- ✓ [M] Add the Names filter to the tree — `explorer.rs`
- ✓ [M] Add Contents mode with case, word, regex and include/exclude globs — `search.rs grep`
- ◐ [M] Complete the explorer row menu and edit names inline — `right_sidebar.rs, sidebar.rs open_in_menu` — (Copy/붙여넣기, View File, Download)
- ◐ [M] Add multi-select, keyboard navigation, batch delete and undo — `explorer.rs, right_sidebar.rs` — (휴지통으로 보낸 항목은 되돌리기 없음)
- ✓ [M] Drag rows onto folders and import dropped OS files — `explorer.rs`
- ◐ [M] Group ports, show processes, Stop Process and details as Orca's — `ports.rs` — (SSH 포워딩은 보류된 원격 범위)

### 13. Editor and Markdown

Editor surfaces that are visible by default and UI-only — 작업 11개 (S 5 · M 5 · L 1)

- ◐ [L] Add folding, bracket matching and higher limits to the code editor — `workbench.rs editor, document.rs` — (접기: egui TextEdit 위에선 줄을 숨길 수 없음)
- ◐ [M] Add the path menu, click-to-rename and File actions menu to the editor header — `workbench.rs` — (Front Matter 토글, Export as PDF)
- ✓ [S] Add case, word, regex and preserve-case to find — `find.rs`
- ✓ [S] Add Copy Path to Line, relative and remote URL copies — `workbench.rs`
- ◐ [M] Reload clean files on disk change and show a banner for edited ones — `main.rs follow_disk, document.rs` — (Compare 대화상자)
- ◐ [S] Add Retry, Open with default app, Open anyway and non-UTF-8 opening — `document.rs` — (UTF-16 등 다른 인코딩 해석)
- ✓ [M] Add a default Markdown view menu and preview to the side — `workbench.rs`
- ◐ [M] Render front matter, code copy, find, callouts and local images in Markdown — `workbench.rs, chat.rs, pulls.rs` — (미리보기 안 찾기)
- ✓ [M] Add the Markdown table of contents panel — `workbench.rs`
- ◐ [S] Add zoom, pan, actual size, Copy as PNG and more formats to the image viewer — `workbench.rs picture` — (GIF·WebP: 잠금 파일에 없는 디코더)
- ✓ [S] Offer Open with default app for audio and video — `workbench.rs`

### 14. Source Control panel

Visible panel; all Git operations exist in ruca_workspace::index — 작업 13개 (S 2 · M 10 · L 1)

- ◐ [M] Show ahead/behind, Not published, detached badge and a More actions menu — `review.rs panel` — (메뉴의 Change Base Ref·Notes 항목)
- ✓ [M] Add tree view with folder actions and a Filter files field — `review.rs`
- ✓ [S] Add a Conflicts section, collapsible sections and Discard all — `review.rs`
- ◐ [L] Open a single-file diff tab from a change row; add counts, icons and a row menu — `review.rs, diff.rs, tabs.rs` — (파일 하나만의 diff 탭: 행은 Changes 탭의 그 파일 위치로 엶)
- ✓ [M] Multi-select changes with a bulk bar — `review.rs`
- ◐ [M] Add the Commit split button, Cmd+Enter and failure dialogs — `review.rs` — (실패 상세 대화상자; 실패 알림과 Fix with AI는 있음)
- ◐ [M] Pick one smart remote action with reasons, Rebase from Base and pull policy — `review.rs` — (pull 정책 명령 복사 버튼)
- ✓ [M] Search local and remote branches in the branch picker with Orca's blockers — `review.rs`
- ◐ [M] Add Uncommitted / All changes scope with Change Base Ref — `review.rs` — (Change Base Ref 대화상자)
- ✓ [M] Add a Commits section to the panel with filter and menu — `review.rs, history.rs`
- ✓ [M] Show the conflict status card, kind labels and confirm Abort — `review.rs sequence`
- [M] Expand submodule rows to their own changes — `review.rs`
- ✓ [S] Word Source Control's empty, too-many and error states with Retry — `review.rs`

### 15. Diffs, Git graph and review notes

Review surfaces; only the notes store is new local backend — 작업 7개 (S 0 · M 4 · L 3)

- ◐ [L] Split the All Changes diff into collapsible file sections with a tree and Viewed marks — `review.rs, diff.rs` — (양쪽 나란히 보기에는 접기 없음, Viewed는 diff를 다시 읽으면 초기화)
- ◐ [L] Add the Conflict Review tab — `new tab in tabs.rs, review.rs` — (이전/다음 충돌 이동 버튼)
- ◐ [L] Move Git Graph into its own tab with filter, details, ref and commit actions — `history.rs, tabs.rs` — (커밋 상세 패널)
- ◐ [M] Persist review notes per worktree with ranges, edit and whole-file notes — `diff.rs, review.rs` — (여러 줄 범위)
- ✓ [M] Show a Notes section in Source Control with copy and confirmed clear — `review.rs`
- ✓ [M] Send notes to running terminals, chats or a new agent and mark them sent — `review.rs, workbench.rs`
- ◐ [M] Add review notes on Markdown selections — `workbench.rs` — (미리보기에서의 선택)

### 16. Chat transcript

Native chat is visible by default; these are UI-only or read existing turn data — 작업 13개 (S 6 · M 7 · L 0)

- ✓ [M] Open each chat in its own tab named after the chat — `chat.rs, tabs.rs, main.rs chat_panes`
- ◐ [M] Add the chat settings gear with Width and the Chat appearance settings — `chat.rs, settings.rs` — (Width만; 글꼴·대비 등 다른 Chat appearance 설정 없음)
- ◐ [M] Add the chat right-click menu — `chat.rs` — (Copy message, Find in chat만; Copy code/link/Path, Rewind to here 없음)
- ✓ [S] Word the empty, loading and error chat states — `chat.rs`
- ◐ [S] Fold long prompts and show images, Sending and time in user bubbles — `chat.rs` — (시각은 UTC)
- ◐ [M] Highlight code blocks with Copy and wrap toggle; open file links in the editor — `chat.rs` — (wrap 토글 없음, 링크의 줄 번호는 무시)
- ✓ [S] Add Copy message and Scroll to top hover actions — `chat.rs`
- ◐ [M] Add Find in chat — `chat.rs, find.rs` — (일치하는 턴으로 이동만, 본문 하이라이트 없음)
- ✓ [M] Add the Your messages rail — `chat.rs`
- ◐ [S] Add Jump to latest, the New marker and prepend older turns on scroll — `chat.rs` — (Jump to latest만; New 표시와 스크롤 시 이전 턴 자동 로드 없음)
- ✓ [S] Show a live Working for clock and Failed/Interrupted wording — `chat.rs worked`
- ◐ [S] Offer Continue after an interrupted turn — `chat.rs` — (작성 중인 글이 있으면 비활성)
- ◐ [M] Show reply images, a gallery and text attachment previews — `chat.rs` — (보낸 이미지와 확대 보기만; 갤러리·텍스트 첨부 미리보기 없음)

### 17. Chat composer

Composer behaviour on top of existing queue, attachment and options APIs — 작업 10개 (S 5 · M 5 · L 0)

- ✓ [S] Send on Enter, steer/queue hint, Esc stops, Stop the agent label — `chat.rs`
- ◐ [M] Build the queue panel with Send now, inline edit, Clear all and Retry — `chat.rs` — (Send now는 첫 항목만, 실행 중인 턴을 멈춰서 보냄)
- ◐ [M] Attach any file, paste and drop images with thumbnails — `chat.rs` — (이미지 드롭과 썸네일만; 일반 파일 첨부·붙여넣기 없음)
- ◐ [M] Add composer pills and the @ picker for files, agents and chats — `chat.rs` — (@ 파일 선택만; 알림 pill, 에이전트·채팅 언급 없음)
- ✓ [S] Word the permissions chip per agent with the next-message hint — `chat.rs`
- ◐ [M] Search models with descriptions and effort — `chat.rs models` — (검색과 설명만; Effort는 저장소에 없음)
- ✓ [M] Add Goal mode chip and goal banner — `chat.rs`
- ✓ [S] Show the worktree/branch chip above the composer — `chat.rs`
- ◐ [S] Keep a saved draft per chat — `chat.rs, state.rs` — (창이 열려 있는 동안만 유지)
- ✓ [S] Show send failures with Details, Copy error and resend — `chat.rs`

### 18. Agent sessions, history and hand-off

Agents panel and session moves, built on chat vault and transcript APIs — 작업 10개 (S 2 · M 5 · L 3)

- ◐ [M] Page the Agents list by last activity, scan CLI transcripts, add Refresh — `right_sidebar.rs agents_panel` — (CLI 기록 파일 스캔 없음; 저장소의 기록만)
- ◐ [M] Add search sort, Load more, index status and a Session Search settings section — `right_sidebar.rs, settings.rs` — (결과 정렬 없음)
- ◐ [M] Add Session History view options — `right_sidebar.rs` — (정렬과 폴더만; 그룹·에이전트 필터 없음)
- ◐ [L] Add the session row menu, details hover and drag to resume — `right_sidebar.rs` — (드래그로 재개 없음, Delete 없음)
- ◐ [M] Add the Hand off to another agent dialog — `chat.rs, split.rs` — (최근 8턴을 에이전트 실행 대화상자로 넘김; 범위 선택 없음)
- [L] Add Fork Agent Session into a new worktree — `split.rs, workbench.rs`
- ✓ [S] Add Continue in terminal for a chat — `chat.rs`
- ◐ [S] Add Copy Context and the ID copy items to the terminal menu — `split.rs` — (Add to chat만; Ruca엔 별도 Pane ID 없음, Copy Context 없음)
- ✓ [M] Add to chat from a terminal or editor selection — `split.rs, workbench.rs, chat.rs`
- [L] Show a terminal agent as chat and switch back — `chat.rs, tabs.rs`

### 19. Agent status, notifications and activity

Makes agent state legible on tabs, cards and a cross-workspace list — 작업 12개 (S 3 · M 8 · L 1)

- ✓ [M] Show agent state dot, progress ring and unread bell on terminal tabs — `workbench.rs tab_button, terminal.rs`
- ◐ [M] Use Orca's agent status words with tooltips everywhere — `sidebar.rs, workbench.rs` — (탭과 Activity만; 카드 요약 문구는 그대로)
- ◐ [M] Notify on agent completion via turn state and add Windows notifications — `main.rs poll_sessions, notify.rs` — (채팅 턴 완료 알림; Windows 알림은 보류)
- ◐ [M] Ask Stop the running command? before closing busy terminals — `workbench.rs close_tab` — (탭 닫기만; 분할 창 하나 닫기는 묻지 않음)
- [S] Show the one-time Claude diff panel notice — `split.rs`
- ✓ [S] Add the prompt cache timer — `sidebar.rs, settings.rs`
- ✓ [M] Add the Activity bell that swaps the sidebar list — `sidebar.rs`
- ◐ [L] List agent threads across workspaces with grouping — `new activity view in sidebar.rs` — (터미널 에이전트만, 채팅 스레드 없음)
- ◐ [M] Add activity options (view, group by, filters, mark all read) — `sidebar.rs` — (View·Compact mode 없음)
- ◐ [M] Add activity thread menu and hover card — `sidebar.rs` — (Clear from List, Edit notes 없음)
- [M] Render live terminal previews outside panes — `terminal.rs, board.rs`
- ✓ [S] Highlight a pane after a bell until interaction (opt-in) — `split.rs, settings.rs`

### 20. Status bar, resources and onboarding

Default-visible shell surfaces with existing local backend — 작업 11개 (S 4 · M 6 · L 1)

- ◐ [M] Lay out the status bar as Orca's with a segment visibility menu and View toggle — `status_bar.rs, state.rs` — (View 메뉴 대신 설정의 Status bar 스위치)
- ✓ [S] Give the blame segment an icon, details tooltip and click-to-commit — `status_bar.rs, blame.rs`
- ◐ [S] Add the Ports segment with a cross-workspace popover — `status_bar.rs, ports.rs` — (현재 워크스페이스 개수, 클릭 시 Ports 패널; 팝오버 없음)
- ✓ [S] Word keep-awake as On/Agent/Off with radio rows and a Settings > Agents row — `status_bar.rs, settings.rs`
- ◐ [L] Add the Resource Manager popover tree with per-session end — `status_bar.rs` — (현재 워크스페이스 세션 목록과 End; 트리 없음)
- [M] Add the bottom-right card stack and disk-almost-full notice — `main.rs, toast.rs`
- ✓ [M] Add the first-launch onboarding shell and the agent surface step — `new onboarding.rs, main.rs`
- ◐ [M] Add default agent, theme and notification onboarding steps — `onboarding.rs` — (테마는 Light/Dark/Match OS만; 소리 선택 없음)
- ◐ [M] Add the GitHub tasks onboarding step — `onboarding.rs` — (gh 설치·로그인 확인만; Linear 없음)
- ◐ [M] Add the onboarding checklist row and Getting started modal — `sidebar.rs, onboarding.rs` — (사이드바 행이 온보딩을 다시 엶; 별도 모달 없음)
- ◐ [S] Word the Stats page as Orca's with Tracking since — `settings.rs Pane::Stats` — (날짜는 UTC)

### 21. Browser tab basics

Visible in the + menu; needs one wry view per tab (macOS) but no accounts — 작업 13개 (S 8 · M 4 · L 1)

- [L] Hold one wry page per browser tab so a workspace can have several — `browser.rs, tabs.rs, main.rs`
- [M] Title browser tabs by page with favicon and Orca's browser tab menu — `browser.rs, workbench.rs`
- ◐ [S] Use icon Back/Forward, Reload/Stop/Retry and Hard Reload — `browser.rs` — (Retry 없음)
- ✓ [M] Search plain words with a chosen engine and add Browser settings — `browser.rs typed, settings.rs`
- ◐ [S] Show load progress and recover from a crashed page — `browser.rs` — (진행 표시만; 페이지 충돌 복구 없음)
- [M] Add Find in page — `browser.rs, find.rs`
- ◐ [S] Add page zoom per site with address-bar chips — `browser.rs` — (사이트별 배율은 앱 실행 동안만)
- ✓ [S] Add the Browser menu with Browser Settings — `browser.rs`
- ◐ [S] Open the page in the default browser — `browser.rs, sidebar.rs browse` — (브라우저 메뉴에서만; 사이드바 항목 없음)
- ◐ [M] Word the New Tab page and list this workspace's dev servers — `browser.rs` — (Ports 패널이 마지막으로 읽은 포트)
- [S] Open target=_blank links as new browser tabs — `browser.rs`
- [S] Scope browser shortcuts to the browser tab — `shortcuts.rs, browser.rs`
- ◐ [S] Restore browser addresses after restart and sleep idle pages — `state.rs SavedTab::Browser, browser.rs` — (주소 복원만; 유휴 페이지 재우기 없음)

### 22. Browser page tools

Further visible browser features; platform-specific via wry and page scripts — 작업 10개 (S 1 · M 8 · L 1)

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

Visible browser toolbar feature, no accounts; heavy page-script work kept together — 작업 5개 (S 1 · M 1 · L 3)

- [S] Add the Annotate, grab or draw toolbar button — `browser.rs`
- [L] Grab a page element and copy its contents or screenshot — `browser.rs`
- [L] Comment on elements with numbered markers — `browser.rs`
- [M] Add the notes tray and send feedback to an agent — `browser.rs, review.rs`
- [L] Draw on a page screenshot — `browser.rs`

### 24. Automations page

Default-visible page; schedules, runs and calendar parsing exist in ruca_sessions — 작업 14개 (S 2 · M 11 · L 1)

- ✓ [M] List every project's automations with Automations/Runs tabs, count and Refresh — `automations.rs`
- ✓ [S] Show the Start from a template empty state — `automations.rs`
- ✓ [M] Turn rows into a sortable, grouped table with last-run status — `automations.rs`
- ✓ [S] Add automation search and filters — `automations.rs`
- ◐ [M] Add the create/edit dialog and row menu with Run Now and Edit — `automations.rs` — (Edit은 새 일정으로 바꿔 넣음)
- ◐ [M] Pick the project, workspace or bot an automation targets — `automations.rs bot_for` — (워크스페이스만; 봇 대상 없음)
- ✓ [M] Add Hourly/Daily/Weekdays/Weekly/cron cadence with time of day — `automations.rs`
- ✓ [M] Add the automation detail pane — `automations.rs`
- ◐ [M] Add the runs rail, Runs tab and run page; fix Last run not showing — `automations.rs, sidebar.rs show_tab` — (Runs 탭과 최근 실행; 실행 페이지는 채팅으로 엶)
- ◐ [M] Add the runs dashboard across automations — `automations.rs` — (Runs 탭 목록만)
- [M] Show automation cards in chat — `chat.rs`
- ◐ [M] Offer installed agents only, Open in Chat/Terminal and session reuse — `automations.rs` — (설치된 에이전트만; 터미널 열기·세션 재사용 없음)
- [L] Run each automation in a fresh worktree (New run mode) — `automations.rs`
- [M] Add missed-run grace, precheck and extra arguments — `automations.rs`

### 25. Bots, part 1: sidebar and home

Orca shows a Bots section by default and ChatStore bots exist; local only, no connectors — 작업 10개 (S 1 · M 8 · L 1)

- ◐ [M] Add the Bots sidebar section with fold and reordering against Projects — `sidebar.rs` — (접기만; Projects와 순서 바꾸기 없음)
- ✓ [M] Add the New bot dialog — `new bots.rs`
- ◐ [M] Add bot templates — `bots.rs` — (Ruca 자체 템플릿 4개; Orca의 원격 카탈로그 없음)
- [L] Add bot pictures — `bots.rs`
- ◐ [M] Add bot rows with status and the bot menu (rename, pause, delete) — `sidebar.rs, bots.rs` — (이름 바꾸기·숨기기; 일시정지·삭제는 저장소에 없음)
- [S] Add bot sort, filters and search — `sidebar.rs`
- ◐ [M] List a bot's chats, threads and runs under it — `sidebar.rs` — (최근 실행 3개)
- ◐ [M] Add the bot page with a pinned Home Chat tab — `bots.rs, tabs.rs, chat.rs` — (봇을 고르면 그 폴더의 채팅에 새 대화; 고정 탭 없음)
- [M] Add bots to the palette and composer @ mentions — `sidebar.rs jump_palette, chat.rs`
- [M] Add the Bots settings page (enable, agent, permissions) — `settings.rs`

### 26. Bots, part 2: panel, items and groups

Rest of the local bot surfaces; some need small new backend — 작업 12개 (S 0 · M 7 · L 5)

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

Settings > Plugins is visible to everyone; local install, enable and inspect exist in ruca-cli and need moving into a library — 작업 8개 (S 3 · M 4 · L 1)

- ✓ [M] Move the worker plugin module into a library and add the Plugins pane with system switch — `settings.rs, main.rs Page`
- ✓ [S] Add a plugin from a folder after a trust confirmation — `settings.rs`
- ◐ [M] List installed plugins as cards with enable switch and status — `new plugins.rs` — (실행 상태·오류 표시 없음)
- ✓ [S] Add the plugin row menu and Remove dialog — `plugins.rs`
- [M] Add the plugin page header and alerts — `plugins.rs`
- ◐ [M] Add the enable consent review and the access, settings and logs sections — `plugins.rs` — (켜기 동의와 접근 목록만; 설정·로그 구역 없음)
- [L] Add the Adds to Orca section with Try it actions — `plugins.rs`
- [S] Ship VS Code default and GitHub themes as bundled theme packs — `assets, theme.rs`

### 28. Workspace lifecycle features that need new local backend

Visible sidebar features waiting on small new records (activity time, origin, hidden flag, icons, progress) — 작업 14개 (S 0 · M 11 · L 3)

- [M] Record last activity and add Sort by submenu with Recent and Project — `sidebar.rs arrange`
- [L] Add Group by None/Status/PR/Project with a Pinned section — `sidebar.rs project_list`
- [M] Record workspace origin and add the filter toggles with a count — `sidebar.rs`
- [M] Add Card style, display and layout options — `sidebar.rs, settings.rs`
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

Turn details need ruca_sessions to keep more of each provider's stream — 작업 12개 (S 1 · M 8 · L 3)

- ◐ [M] Keep and show reasoning — `chat.rs` — (Thought를 접어서 보여 줌; 생각한 시간 없음)
- ◐ [M] Show tool lines with tense, output, duration and exit code — `chat.rs step_line` — (출력·실패·종료 코드; 진행 중 시제와 걸린 시간 없음)
- [M] Show per-edit diff cards and a changed-files rollup — `chat.rs, settings.rs`
- ✓ [M] Show the agent todo list card — `chat.rs`
- ◐ [S] Show Context compacted / cleared and truncation notices — `chat.rs` — (Context compacted와 생략된 단계 안내; Context cleared 없음)
- [L] Show subagent rows and a subagent sheet — `chat.rs`
- [M] Name chats and tabs with an agent, with Regenerate name — `chat.rs, workbench.rs`
- [M] Show the context usage ring — `chat.rs`
- ◐ [M] Add the / command and skills picker — `chat.rs` — (스킬만; 명령 목록 없음)
- [L] Offer resuming chats cut off by a quit — `chat.rs, main.rs`
- [L] Add Chat UI behavior settings — `settings.rs, chat.rs`
- [M] Parse usage limits and offer auto-continue at reset — `chat.rs`

### 30. Skills and artifacts pages

Orca hides both entries by default; local discovery and the ruca-artifacts store need no account — 작업 10개 (S 2 · M 7 · L 1)

- ✓ [M] Add the Skills page and its hidden-by-default row — `main.rs Page, sidebar.rs, new skills.rs`
- ◐ [L] Discover skills in agent roots and list them with sources — `skills.rs` — (.claude/.codex/.agents의 홈·워크스페이스 폴더; 플러그인·번들 소스 없음)
- ✓ [S] Add skills views, agent filter and empty/error states — `skills.rs`
- ◐ [S] Add skill row actions and the details dialog — `skills.rs` — (상세 대화상자에서 Copy path·Reveal file)
- [M] Add skills selection mode — `skills.rs`
- [M] Add Manage installs with install targets — `skills.rs`
- ✓ [M] Add the Artifacts page, its row and empty states — `new artifacts.rs, main.rs, Cargo.toml`
- ✓ [M] Add the artifacts table with search and filters — `artifacts.rs`
- ◐ [M] Add artifact row actions, multi-select and confirmed delete — `artifacts.rs` — (체크와 일괄 삭제; 행 메뉴 없음)
- ◐ [M] Add the artifact detail drawer — `artifacts.rs` — (HTML은 소스로 보임)

### 31. GitHub Tasks lists (needs a GitHub token)

First account-bound phase: read-only GitHub lists on the existing integration — 작업 14개 (S 5 · M 7 · L 2)

- [M] Make the source switch clickable and save the default source — `issues.rs, state.rs`
- [S] Label the views PRs | Issues and save the mode — `issues.rs`
- [M] Pick one or many projects and merge their lists — `issues.rs, workbench.rs`
- [M] Search GitHub with qualifiers — `issues.rs`
- [L] Add filter menu, presets and pills — `issues.rs, pulls.rs`
- [M] Turn the lists into Orca's table — `issues.rs, pulls.rs`
- [M] Link started workspaces to issues and PRs; show Open/Resume and row menu — `issues.rs`
- [S] Show a checks pill on PR rows — `pulls.rs`
- [S] Show placeholder rows, Retry and guided auth help — `issues.rs, pulls.rs`
- [S] Add the page bar — `issues.rs`
- [M] Refresh quietly on return and restore page state — `issues.rs, state.rs`
- [S] Add the Origin / Upstream issue source toggle — `issues.rs`
- [M] Show GitHub and GitLab API budgets and PR update frequency — `settings.rs`
- [L] Search tasks in the jump palette — `sidebar.rs jump_palette`

### 32. GitHub issue and PR pages

Read and write GitHub items from inside the app, after the lists exist — 작업 14개 (S 2 · M 12 · L 0)

- [S] Complete the issue page header — `issues.rs`
- [M] Show comments and edit the issue description — `issues.rs`
- [M] Add the comment composer with preview, images and mentions — `issues.rs, pulls.rs`
- [S] Add reactions on PR comments — `pulls.rs`
- [M] Edit status, labels and assignees on pages and rows — `issues.rs`
- [M] Add the New GitHub issue dialog — `issues.rs`
- [M] Add the PR page header and Conversation/Files/Checks tabs — `pulls.rs`
- [M] Show PR description and review threads with reply — `pulls.rs`
- [M] Add the Files tab tree, options and Viewed marks — `pulls.rs, diff.rs`
- [M] Add review comments on diff lines — `pulls.rs, diff.rs note_menu`
- [M] Add the Checks tab with details, logs and rerun — `pulls.rs`
- [M] Request and remove reviewers — `pulls.rs`
- [M] Show merge state and merge, close, reopen, ready and auto-merge actions — `pulls.rs`
- [M] Send failing checks to an agent — `pulls.rs`

### 33. Checks panel, PR creation and creating from PRs

Remaining GitHub surfaces in the right sidebar, composer and chat — 작업 14개 (S 3 · M 6 · L 5)

- [S] Put a status dot on the Checks tab — `right_sidebar.rs, checks_panel.rs`
- [M] Show PR state, summary wording and empty/blocked states in Checks — `checks_panel.rs`
- [L] Show check details inline — `checks_panel.rs`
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
- [M] Add GitHub and GitLab CLI cards to an Integrations page — `settings.rs`

### 34. GitHub Projects and GitLab

Other read/write sources on existing github::projects and gitlab clients — 작업 10개 (S 1 · M 7 · L 2)

- [M] Add the GitHub Projects picker and toolbar — `new projects view in issues.rs`
- [L] Add the Projects table view with cell editors — `issues.rs`
- [L] Add Projects board and roadmap views — `issues.rs`
- [M] Add the GitLab source views in Tasks and the create dialog — `issues.rs, main.rs`
- [M] Add the GitLab item list — `issues.rs`
- [S] Add GitLab My Todos — `issues.rs`
- [M] Add the GitLab item dialog header — `new gitlab view`
- [M] Add the GitLab Description tab — `gitlab view`
- [M] Add GitLab Conversation and Files tabs — `gitlab view`
- [M] Add the GitLab Pipeline tab — `gitlab view`

### 35. Linear and Jira

Last task sources; clients exist, connection by environment-variable accounts until credential storage is decided — 작업 12개 (S 0 · M 7 · L 5)

- [M] Add Linear scope picker and modes — `new linear view`
- [L] Add Linear issue list and board — `linear view`
- [L] Add the Linear issue preview with edits — `linear view`
- [M] Add New Linear issue and project dialogs — `linear view`
- [M] Add Linear projects and views lists — `linear view`
- [M] Create from a Linear issue in the dialog — `main.rs`
- [L] Add Jira scope, presets and saved JQL filters — `new jira view`
- [L] Add Jira list and board with transitions — `jira view`
- [L] Add the Jira issue page — `jira view`
- [M] Add the New Jira issue dialog — `jira view`
- [M] Create from a Jira issue in the dialog — `main.rs`
- [M] Add Task Sources settings cards and Jira key casing — `settings.rs`

### 36. 앱과 창 동작 (완결성 점검에서 추가)

어느 영역에도 안 잡혔던 전역 동작입니다. 위 단계 사이에 끼워 넣을 수 있습니다.

- [M] Native menu bar: Settings and Check for Updates in the app menu, plus Edit, View (Reload, Reset Size/Zoom, Open Worktree Palette, Toggle Full Screen, Appearance checkboxes), Window and Help (Report Crash, Explore Orca, Getting Started) menus — The app menu has no Settings or Check for Updates. There are no Edit, View, Window or Help menus. The Appearance checkboxes are missing (Toggle Left/Right Sidebar, Show Status Bar, Show Tasks/Automations/Orca Mobile Button, Show Titlebar App Name). Toggle Full Screen, Minimize, Zoom, Report Crash, Explore Orca and Getting Started are missing too, and so are the Shift/Cmd/Alt-click update channels on Check for Updates. About does not show the GPU status. Windows and Linux have no File menu (Settings, Exit).
- [M] 'Quit Completely...' in the app menu and tray: asks 'Stop all terminal sessions and quit Orca?' (Stop & Quit / Cancel, Cancel is the default), shows a 'Stopping terminal sessions, then quitting…' toast, and on failure 'Couldn't stop every terminal session, so Orca stayed open.'; a plain Quit keeps sessions running so the next launch reattaches — There is no way to quit and stop every session in one step, and no confirmation or progress for it.
- [M] System tray / macOS menu bar icon (on by default) with Open Orca, Settings, Check for Updates..., Quit Completely..., Quit; the icon turns amber with the tooltip 'Orca - activity waiting' when agents need attention — There is no tray or menu bar item, no attention tint and no tray menu.
- [M] On macOS, closing the main window keeps Orca running in the Dock and clicking the Dock icon reopens it; with 'Minimize to tray on close' set, Windows hides the window instead of quitting — Closing the window quits the app on every platform, and there is no Dock reopen.
- ◐ [S] Window size, position, maximized and full-screen state come back at launch, with the saved bounds checked against the displays now connected — The window's place, size, maximized and full-screen state are not remembered. — (크기·위치·최대화·전체 화면 복원; 위치는 저장 당시 디스플레이 기준으로만 확인)
- [M] Launching Orca again focuses the running window instead of starting a second instance on the same profile; the second launch hands its arguments (links, files) to the first — A second ruca-desktop starts a second window on the same profile.
- [L] Opening a .md, .csv or .tsv file from Finder or Explorer ('Open With', a double-click, or a launch argument) opens it in the floating workspace and turns that on if needed; 'Failed to open the file.' toast — The OS cannot hand Ruca a file to open.
- [L] orca:// links open in the desktop app: skill share and plugin install links, bot chat and home links ('That conversation isn't open on this computer.'), bot share links, bot access-request links, and GitHub/Linear connector links returning from a browser trip — The desktop app has no protocol registration and no link routing.
- [M] Clicking a desktop notification brings Orca forward, selects its workspace and focuses the exact terminal pane or chat tab, flashing it and scrolling to the new output — A notification has no click action and does not belong to the app.
- [S] On its first macOS launch Orca sends 'Orca is ready to notify you' ('Allow notifications so Orca can alert you when agents finish or terminals need attention.') once, so macOS asks for permission — There is no first-run notification and no permission prompt.
- ✓ If saved tabs cannot be restored, a sticky 'Session restore failed' toast says "Changes won't be saved until restart. Your previous tabs are safe on disk." (Restart now), and the app stops saving so the old layout is not overwritten — There is no notice and no write lock, so the next save overwrites the unreadable desktop.json with defaults.
- [M] Profile repair dialogs: 'Orca profile state cannot be opened' (Copy Commands / Quit), 'Choose profile state', 'Repair profile' (restore a backup or start fresh, files on disk untouched), and 'Saving stopped' when writes fail — There is no recovery UI, no backup choice and no notice when saving fails.
- [S] A one-time 'Terminal shortcut handled' toast names the command and its keys when an Orca shortcut takes a key press from a focused terminal, with an 'Open Shortcuts' button — Nothing tells the user a key went to the app instead of the terminal, and there is no toast system to say it.
- ◐ [S] Shortcuts settings mark a binding that macOS Mission Control already uses (Switch to Desktop N on Ctrl+digit): 'Blocked by Mission Control. Remap here or change it in System Settings.' — Ruca does not read com.apple.symbolichotkeys and gives no warning. — (경고와 Conflicts 필터; 키보드 배열은 확인하지 않음)
- ◐ [S] A 'Switch input source / language (native)' shortcut (unbound by default; Shift-only chords such as Shift+Space are allowed) passes the key to macOS so Korean/English switching works while a terminal has focus — There is no such command, and Chord::of rejects Shift-only chords. — (Shift 단독 조합 허용, 터미널이 그 키를 받지 않음; 실제 입력 소스 전환은 확인하지 못함)
- ◐ [S] A shortcut can be a double-tap of a modifier ('Double-tap ⇧'): the recorder records it and keycaps show it — Double-tap bindings are not supported. — (기록·표시·실행; macOS 밖에서는 Super 키 없음)
- ◐ [S] Commands with no default keys that users can bind in Shortcuts: Open Tasks, Toggle Sleeping Workspaces, Send Review Notes to Agent, Toggle Changes View, Toggle Workspace Board — These commands are not in Ruca's command list, so they cannot be bound. — (Open tasks·Send review notes to agent·Toggle workspace board; Toggle sleeping workspaces와 Toggle changes view는 Ruca에 대상이 없음)
- ✓ [S] The app reopens on the page that was open (Tasks, Automations, Settings, Skills…) rather than always on the workspace — The open page is not saved or restored.
- [S] GitHub pull request and issue data refresh when the window comes back into view — Nothing refreshes when the window regains focus or becomes visible.
- [M] Drag explorer or Source Control rows onto a terminal (types the paths), a chat composer (attaches the files), the editor area (opens them), a browser page's file input, or the new-workspace note — Rows cannot be dragged inside the app.
- [L] The orca CLI drives the running app: `orca open` starts it without taking focus, `orca file open/diff [--line --column] [--focus]` opens a tab in a worktree, and `orca terminal send/close/set-pane-title` act on panes — The CLI cannot open tabs or act on panes in the desktop window.
- [M] Right-click in any text field offers Cut, Copy, Paste, Select All, spelling suggestions and Add to Dictionary; rich Markdown fields add Format (Bold, Italic, headings, lists…) and Insert (Link, Image, Divider) submenus — There is no context menu on chat, search, settings or dialog text fields.
- [S] On macOS, holding a key repeats it in the terminal instead of opening the accent picker (Orca turns off ApplePressAndHoldEnabled once for its bundle and keeps a choice the user made) — Ruca does not set the default, so the accent picker can open where key repeat is expected.
- [M] Agent terminal tabs take the conversation's title from the agent's session history (Claude and Codex session names) and update as it changes — Ruca does not look up the provider session's own title.
- [M] Automatic updates show a 'Downloading Orca {version}…' toast, then 'Installing Orca {version}…' with 'Orca will restart automatically.' — There is no background download, no install and restart, and no toasts.
- [S] A copied webhook key leaves the clipboard after a minute unless something else replaced it — There is no secret copy and no timed clear.

### 37. Orca 업데이트 반영 (2026-11-29 `a86245c` → 2026-12-05 `1e63cf0`)

계획을 만든 뒤 Orca에 들어온 기능 커밋 178개 중 Ruca가 다루는 영역의 것입니다. 모바일, 데몬·orcad, WSL, 계정·사용량, 페어링·릴레이, 오케스트레이션, MCP 쪽 커밋은 보류한 영역이라 넣지 않았습니다. E′ 재디자인은 이미 완료로 표시한 5–7단계의 모양을 바꾸므로 먼저 합니다.

E′ 탭과 분할 창 재디자인 (Orca #57460)
- ✓ [M] E′ tokens and a flat app canvas: group card, pill tab and pane card tokens, one layer of lines — `theme.rs`
- ◐ [M] Pill tabs with no underline or selected outline, focused/unfocused strip cues, leading icons and compact pills when narrow — `workbench.rs, tabs.rs` — (알약 탭·구분선·포커스 없는 그룹·좁을 때 고르게 줄어듦·260 미만 셰브런 숨김; 선택 탭 고정은 없음)
- ◐ [M] Tab groups as borderless tiles holding a pane card, gutters only at 2+ groups, flush outer edges with inner-seam rounding — `workbench.rs` — (카드와 6px 간격; Ruca는 첫 그룹 탭 줄이 창 위쪽 전체에 걸침)
- ◐ [M] Every split pane as a rounded pane card with 4px gaps, a borderless single pane, and a focus outline on every side — `split.rs` — (카드·6px 간격·활성 테두리; 포커스 반짝임 없음)
- ◐ [M] A quiet 24px pane header with status, agent icon and a derived title in every split pane; plain shells named after their folder; a narrow pane drops its sub-label whole — `split.rs, terminal.rs` — (머리·제목 규칙·좁을 때 규칙·탭 이름의 폴더화와 · 2 번호; 세션 제목·프롬프트 제목 없음)
- ✓ [S] Status bar painted on the app canvas with no top line — `status_bar.rs`
- ◐ [S] Right sidebar closed into a card that follows the pane cards, the selected activity tab as a pill, a faint light-only edge next to a lone pane — `right_sidebar.rs` — (Orca HEAD처럼 카드 없이 프레임 위, 선택 탭 알약; 밝은 테마 가장자리 없음)
- ◐ [S] Browser toolbar tinted like the strip and editor insets inside cards; full app pages have no pane card — `browser.rs, workbench.rs` — (에디터 여백, 브라우저 툴바 색과 주소 칸; 툴바 높이는 32pt 그대로)
- ◐ [S] Drag-handle design D on tab-group and right panel dividers — `workbench.rs, right_sidebar.rs` — (그룹 간격의 띠와 선·200ms 지연, 사이드바와 분할 창은 선 없음; 잡는 영역은 egui 것, 키보드 포커스 띠 없음)

다른 화면 변경
- [S] Workspaces removed toast in one row with an outlined Review action — `sidebar.rs, toast.rs` — (Ruca에 일괄 삭제가 없음; '결정 필요'의 대량 정리에 속함)
- ◐ [S] Local main behind toast redesign (no icons) — `main.rs` — (Keep main up to date? 제안 토스트; 체크아웃된 base에는 제안하지 않음)
- ◐ [S] Animated disclosures in the editor, settings, dialogs and Hidden projects — `controls.rs` — (Markdown 목차가 새로 움직임; egui 접기는 이미 움직이지만 Orca의 200/180ms와 다름, diff 파일 접기는 없음)
- ◐ [S] Jump palette loading skeleton and a 150ms height glide — `sidebar.rs` — (뼈대 줄·150ms 높이 변화·No matches; 줄 앞 원과 오른쪽 알약 없음)
- ◐ [S] Tab bar hides an empty Command button; a 24px play icon when one is set — `workbench.rs` — (빈 버튼 숨김과 Pane Actions의 Add command…; Orca가 이후 바꾼 분할 버튼은 없음)
- ◐ [S] New workspace Advanced section as a compact property list — `main.rs` — (속성 목록·More options; Setup은 밖에 그대로, 프리셋 편집 상태 없음)
- [S] Resource Manager PTYs tab as one folded list, one line per workspace — `status_bar.rs` — (Ruca에 PTYs 탭 없음; 전체 워크스페이스 세션 목록과 일괄 종료가 먼저)
- ◐ [S] Non-Orca worktrees dialog grouped by source in one bounded list; redesigned worktree scan failure card; hide a section's onboarding card from its right-click menu — `sidebar.rs` — (스캔 실패 카드만; 대화상자와 섹션 온보딩 카드는 Ruca에 없음)

새 프로필 기본값
- ◐ [S] App rail and Activity Center on for new profiles; the app rail auto-hides like the Dock (grabber, hover the left edge, pin) — `state.rs, rail.rs` — (레일은 이미 기본 켜짐, 자동 숨김 완료; Activity Center는 Activity 인박스가 생긴 뒤)
- ✓ [S] Hide the default branch in the sidebar by default, with a one-time notice (Show / dismiss) and Undo — `sidebar.rs, state.rs` — (Orca가 #54580에서 되돌려 HEAD에는 없음; Ruca는 이미 같음, 할 일 없음)
- ◐ [S] Hide the Workspace board for new profiles; Reveal current moves to the app rail — `sidebar.rs, rail.rs` — (새 프로필은 보드 없음, 레일에 Reveal current와 보드; Jump to top은 사이드바 아래에 남음, 보드 단축키·옮김 안내 없음)
- ◐ [S] Composer details row (folder and branch) on for new profiles — `chat.rs, state.rs` — (입력창 아래 줄과 설정, 설정은 Appearance › Chat; 기기 이름·브랜치 선택기 없음)
- [S] Card styles named Minimal and PR focused, with the card onboarding polish — `sidebar.rs, settings.rs` — (28단계의 Card style 옵션이 먼저 필요)

새 기능
- ◐ [S] Source Control header button to switch list and tree view (replaces View as tree in the menu) — `review.rs` — (헤더 버튼, 메뉴 항목 제거; 보기 모드는 저장 안 함)
- ◐ [M] Explorer: one search field for file names and text — `explorer.rs, search.rs` — (한 칸에서 이름 필터, Search text 행·⌘↵로 텍스트 검색, Files/Text 섹션·상태 줄·길이 제한 알림; 이름 행 파일 메뉴·워크스페이스별 초안·300ms 지연 없음)
- ◐ [M] One-click Sync for local-only commits on the base branch: backup branch, compare-and-swap move, Undo — `ruca-workspace, main.rs` — (체크아웃 안 된 base만: 빨리감기·Sync·Undo·Stop checking, 설정은 기본 꺼짐; 생성 전 fetch, 체크아웃된 base의 merge --ff-only, 제안 토스트, Unshallow 없음)
- [M] Activity keeps read rows: Unreads toggle, mark read/unread, Clear, Select All/None/Read/Unread, J/K/Enter/U/E/X keys — `activity.rs`
- [M] Activity answers bot items inline in a side popover — `activity.rs, bots.rs`
- [M] Chat: reply to a specific message — `chat.rs, ruca-sessions`
- [M] Chat: find across a chat's whole stored history — `chat.rs, find.rs`
- [L] Chat composer styles Markdown live; Enter stays in code blocks and continues lists — `chat.rs`
- [M] Chat diff cards with syntax colours and changed-word marks (after phase 29's diff cards) — `chat.rs, diff.rs`
- ◐ [S] Compaction row with sizes, a running state and failures — `chat.rs, ruca-sessions` — (Claude: 진행·크기·실패; Codex와 idle compaction 없음)
- [M] Notes on chat images; every attachment opens in a preview, HEIC/TIFF converted to JPEG — `chat.rs`
- [S] Messages sent while the worktree is being created wait in the queue — `chat.rs, main.rs` — (28단계의 생성 진행 창이 먼저)
- ◐ [S] Hidden characters stripped from pasted and quoted prompt text, with a warning — `chat.rs` — (붙여넣기·Add to chat·터미널 인용과 경고; 드롭과 긴 붙여넣기 파일화 없음)
- [S] Chat line height setting; chat text size also covers bots and automations — `settings.rs, chat.rs` — (Markdown 렌더러가 줄 간격을 받지 못함; 채팅 글자 크기 설정도 아직 없음)
- ◐ [S] Open changed HTML and Markdown files from chat and diffs — `chat.rs, diff.rs` — (소스 컨트롤 메뉴와 diff 머리 버튼; 채팅 파일 카드는 29단계 diff 카드가 먼저)
- [L] Multi-repo projects, plain-folder task folders, unified Source Control and project secrets — `ruca-workspace, sidebar.rs, review.rs`
- [M] Bots: reassign an item to another bot or owner; block closing items with open PRs, live workers or waits — `bots.rs, ruca-sessions`
- [S] Bots: Skip instead of Templates on the sidebar onboarding card; a New bot card shows and keeps the agent it asks for — `bots.rs` — (Ruca에 첫 봇 카드와 봇이 제안하는 New bot 카드가 없음)
- [M] Browser: select several elements, copy/cut them, and move through the DOM with the keyboard (after phase 23) — `browser.rs`
- [M] Mermaid diagrams in Markdown — `markdown.rs`
- ✓ [S] Plugins page: Alpha tag on the heading instead of the banner — `plugins.rs`
- ◐ [S] Agents: Gemini CLI back as a terminal, chat and bot agent; MiniMax Code and Reasonix as terminal agents — `main.rs, settings.rs` — (MiniMax Code·Reasonix 추가, Gemini 선택 순서와 --yolo; Gemini 모델 목록과 세 에이전트의 로고 없음)
- [M] Continue a Copilot CLI terminal session in chat — `chat.rs, ruca-sessions`

## 결정 필요

- **Force delete and bulk workspace cleanup** (21개 기능): Ruca refuses to delete a worktree with local files and has no force path. Should we add force delete, multi-select batch delete, the Review workspaces cleanup dialog, size scan and automatic cleanup rules (all of which can remove uncommitted work)?
- **Ending sessions in bulk** (4개 기능): Add Kill all sessions, the PTY list with End selected, and terminal-service restart banners? Ruca has one worker per session and no daemon, so this is new destructive behavior.
- **Deleting data outside the workspace** (3개 기능): Should Ruca delete agent history (~/.claude, ~/.codex) with a workspace, delete skill folders from agent directories, and offer an Uninstall that removes app data and hooks?
- **Interactive chat provider protocol and MCP** (8개 기능): Steer, plan mode, approval and question cards, the worker dock, MCP tray, repo MCP configs and fork/rewind need providers run interactively instead of today's --print / exec mode. Take on that rewrite of the chat runner?
- **Writing into agent config and skipping trust prompts** (4개 기능): Orca installs status hooks into agent config files and trusts folders so agents skip their trust prompt (both on by default). Allow Ruca to write agent config and bypass the trust prompt?
- **Full access as the default permission** (2개 기능): Orca starts new chats and agents in Full access. Match that default, or keep each agent's own setting as Ruca does now?
- **Storing pasted credentials** (7개 기능): Ruca stores only environment-variable names. Linear/Jira/Bitbucket connect dialogs and per-project GitHub accounts need pasted tokens saved. Use the OS keyring (new dependency), and what if none is available?
- **SSH hosts and paired runtime servers as workspaces** (46개 기능): Running projects, terminals, chat and the browser on SSH hosts or paired servers is large platform work with credentials. Build it, and in what order relative to the phases above?
- **Windows and WSL support** (24개 기능): These only matter on Windows (WSL hosts and moves, shell choices, custom titlebar). Is Windows a target for this rebuild, or macOS only for now?
- **Sharing this computer and mobile pairing** (10개 기능): Pairing a phone or another computer exposes this machine's terminals on a network address. Build the Share this computer and Mobile pages (mobile is in the 'last' group you set)?
- **Account sign-in and cloud sharing** (16개 기능): Orca's account, public skill/bot/artifact links and cloud offers rely on Orca Cloud, which Ruca has no equivalent of. Skip them, or define a Ruca service?
- **AI provider accounts and usage meters** (16개 기능): Managing Claude/Codex/other provider accounts and reading their usage limits handles credentials and calls provider APIs. Build it, and which providers?
- **Downloading and installing binaries** (10개 기능): Installing agent runtimes, updating agent CLIs, auto-installing app updates and registering the CLI in /usr/local/bin all download or install code. Which of these should Ruca do itself?
- **Bot connectors and webhooks** (8개 기능): Slack, GitHub app, Linear, Google and Composio connectors, webhooks and access grants need credentials and outward calls. Build them after the local bot phases?
- **Agent orchestration** (6개 기능): Ruca has no worker dispatch or orchestration skill. Build coordinator/worker orchestration (including coordinators approving worker prompts)?
- **Uploading feedback and diagnostics** (2개 기능): The feedback dialog and diagnostics bundle upload text, screenshots and logs to a support service. Is there a destination, or drop them?
- **App rail and Orca's experiments** (10개 기능): Orca turns the app rail on for new profiles, which moves Tasks/Automations/Settings/Help off the sidebar. Ruca copies the rail-off layout. Adopt the rail, and the Activity Center and Agent Dashboard experiments?
- **Persisting browser data** (10개 기능): Ruca's browser is deliberately incognito. Keep history, profiles, cookies, saved passwords and passkeys, and allow bypassing certificate errors?
- **Agents driving the browser and desktop** (3개 기능): Let agents control browser tabs and desktop apps (Browser Use, Computer Use)? Needs a CLI bridge and OS permissions.
- **Mobile emulator** (9개 기능): Streaming iOS/Android simulators needs simctl/adb, H.264 decoding and input injection. Build it (you placed mobile last)?
- **Rich Markdown editor and heavy viewers** (5개 기능): A WYSIWYG Markdown editor (Orca's default), CSV grid, PDF viewer and Jupyter notebooks are each large and need new crates. Build them, or open these files with the default app?
- **UI translations** (2개 기능): Ruca is English-only with hard-coded strings. Add a translation layer and language picker?
- **Voice dictation** (4개 기능): Dictation needs microphone access and on-device or cloud speech models. Build it (voice is in your 'last' group)?
- **Plugin catalog and plugin UI** (15개 기능): Catalog browsing, Git URL installs, auto-updates and live dev folders reach the network or run unreviewed code; plugin panels, editors, status items and icon themes run third-party UI. Port these, or keep plugins local-only (phase 27)?
- **macOS system integration** (4개 기능): A permissions page, Full Disk Access nudges, notification-permission card, tray/menu-bar icon and app icon picker need native APIs and likely a signed bundle (notifications go through osascript today). Worth it?

## 옮기지 않기를 권하는 것

- Chromium/Electron only: WKWebView cannot run Chrome extensions, and the HTTP/1.1 switch is an Electron networking flag — Chrome extensions: Extensions submenu (installed list, Pin to toolbar/Unpin, Options, Remove, Manage extensions, Visit Chrome Web Store, 'No extensions are on for this profile'), pinned action buttons and popups, extension items in the page menu, install dialog 'Add {name}?' / 'Allow {name} more access?', side panel dock; Browser extensions: install from the Chrome Web Store, 'Load unpacked…', 'Reload from folder', on/off toggle, Remove; Advanced: 'HTTP/1.1 Compatibility' (Restart required) and Network ('HTTP proxy', 'Proxy bypass rules', 'Node.js Download Mirror')
- Telemetry and crash uploads; Ruca sends none — First-launch telemetry notice 'Help us decide what to build next' with Got it, Opt out, Privacy policy; Privacy & Telemetry: 'Share anonymous usage data' switch, env-var notices (DO_NOT_TRACK, ORCA_TELEMETRY_DISABLED, CI), Privacy policy link; After a crash or freeze: 'Report a crash' / 'Orca stopped responding', optional description, 'Include recent logs (redacted)', Send report / Don't send, Copy details
- Marketing nags and feature tours, not product features — After about 35 agent value moments, an 'Enjoying Orca?' card or toast: Star on GitHub, Open GitHub, Later, Dismiss; the threshold doubles on each dismissal; 'Get to know Orca' tour (opened from the app menu): Workflows rail (Workspaces, Tasks, Agents, Workbench, Code Review) with animated storyboards, Setup checklist, Completed marks, Continue/Done, keep-awake and AI commit/PR cards; Startup tip dialogs for features the user has not seen: Chat UI is here (with corner card), Your AI teammate, Search every agent session, Let agents drive Orca with the Orca CLI (install), Jump to a worktree with ⌘J, Dictate into any pane; First-visit coach marks with arrow, progress dots and Next/Finish for the board, agent sessions, browser, tasks, automations, floating workspace, collapse-all projects, workspace creation; First-run contextual tour highlighting the Project, Name and Agent fields of the dialog; Intro callout 'Preview iOS simulators while agents drive the screen.' with Keep / Hide / Dismiss; after hiding, the toast 'Mobile Emulator removed from the + menu' ('Bring it back from the gear at the end of the icon row.')
- Pet overlay — Experimental pet: status bar menu (Show/Hide pet, Choose pet, Pet size, Upload your own…, Pet settings…) and an animated sprite overlay that reacts to agent state; Experimental 'Pet' (off): animated pet in the bottom-right corner, chosen or uploaded from a status-bar menu
- Orca hides these behind developer flags, env vars or a cohort (VM recipes, ORCA_MCP_SERVERS=1, floating workspace) — Per-Workspace Environment (VM recipe) run targets and the VM build sheet: Building your VM, recipe log, failure card with Fix with agent / Open anyway / Edit recipe / Retry checks / Dismiss; Experimental 'Cloud VM' (off): when on, environment recipes, Cloud VM runtimes with Cleanup, and a Cloud VM setup skill guide; MCP servers page: Yours / In your agents / From plugins lists, add dialog with catalog and custom server (URL, command or config), per-server page (Launch, Agents, Workspaces, Environment, Headers, Sign in/out), Copy/Move to Orca, restart-sessions offer; Floating Workspace: 'Enable floating workspace', Terminal directory, Toggle button location (Floating button / Status bar); Floating workspace (setting floatingTerminalEnabled, off): a button or status-bar trigger and Mod+Alt+A open a panel with its own tabs. Minimize/Maximize/Restore, 'Reset position/size', 'Move to Status Bar', resize handles; empty state New Terminal / New Browser / New Markdown Note; orchestration setup card; Status bar button that toggles the floating terminal, with an amber new-activity dot and a menu to move the trigger
- Tied to Orca's own upgrade history or Node/Codex app-server runtime, which Ruca does not have — Upgrade notices: Codex shared-server banner with Fix dialog, Codex shared settings card, Claude old-terminal banner, 'Open new terminal' dialog, 'Terminal text on Windows is now lighter', 'This terminal was opened in a newer version of Orca' (Reopen terminal); 'Orca updates now need macOS N' dialog with Check compatibility, How to update macOS, Why is this changing?, Join the discussion; "Use a Node.js mirror" dialog (Mirror URL, URL checks, checksum note, Save and retry) opened from "Use a Node.js mirror…" / "Open mirror setting" on an SSH host whose Node.js download failed, with the matching status messages; Experimental 'Shared Codex servers': Codex chats with the same setup share one background process
- Ruca ships no bundled agent skills, so there is nothing to install or update; the rest of the Linear page duplicates Task Sources — Orca's bundled skills update: a toast 'N installed Orca skills are out of date' with Update skills (the dismissal is remembered), silent auto-update of unedited copies with backup toasts, the Updating skills dialog (rows, 'Replace with Orca's copy (keeps a backup)', backup path with Show folder / Copy path, Re-check, refusal notice), and a status pill (Update available / Up to date / Not installed / Check failed / Connect the SSH host) in the Settings sidebar; Shared agent-skill setup panel used in Settings (CLI, Browser use, Computer use, Task Sources > Linear, Mobile emulator): Checking... / Installed / Not installed / Needs attention, Install / Update / Replace with Orca's, 'Install for N more agents', Re-check, failure notice, replace-backup hint; Linear agent skill: a 'Set up Linear agent skill' prompt on workspace cards with linked Linear tickets, the dialog 'Enable Linear ticket access' (Install skill, Don't show again, a ready state), a reminder toast, and an 'Agent skill: Installed / Not installed' call to action on the Linear integration card; Linear page (only when Linear is connected): setup checklist (API key, /orca-linear skill, Show in Tasks), example prompts, 'Good to know' notes
- Manages a third-party app (OpenClaw) Ruca does not target; shown only when it is installed — External (OpenClaw) automations: rows in the list, Run/Pause/Resume/Delete external automation, External automations managers panel, unchecked-hosts line (Retry, Remove host)

