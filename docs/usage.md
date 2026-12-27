# Ruca user guide

[Overview](../README.md) · [Build guide](../BUILD.md) · [CLI reference](../crates/ruca-cli/README.md)

## Run Ruca

From the repository root, use Rust 1.95, Cargo, and a system linker. Git worktrees also require Git. On macOS, install the Xcode Command Line Tools. [Build guide and platform prerequisites](../BUILD.md)

```sh
cargo run --locked -p ruca-desktop
```

1. Choose **Add project** to open a folder, clone a Git repository, or initialize a repository at a new path. You can also drop folders onto the sidebar. [More on adding projects](#add-projects)
2. Select a workspace in the left sidebar. Open a file from **Explorer** on the right, or choose **New workspace** to work on a separate branch.
3. A first visit to an empty workspace opens one shell. Use <kbd>+</kbd> in either group to open a terminal, installed agent, chat, browser or Markdown note there. Ruca restores the last workspace and its selected tabs, panes and open files. A workspace you left empty stays empty.

On macOS, closing the main window leaves Ruca in the Dock. Click the Dock icon to return to the same workspaces. Command+Q quits the desktop app, and asks first if a file has unsaved changes or your settings and tabs could not be saved. A running terminal can stay alive and reconnect when you return.

Open **Getting started** from the sidebar, **Settings → General** or **Help** in the application menu. Choose a step to open its settings or start a project, workspace or browser tab. **Review setup** reopens the first-launch wizard. The optional Tasks step reports GitHub CLI status and checks the local Linear account configuration. Use Tasks to verify Linear access.

When you reopen Ruca, it checks the previous window bounds against the connected displays. If a monitor was removed, the operating system chooses a new position. Wayland controls window placement and Ruca restores only the size.

### Add projects

**Browse folder…** takes several folders at once, and so does a drop on the sidebar. Ruca adds each one on its own and opens the first new one. If one was in the list already or could not be added, a dialog names every folder and says why. For a folder inside a repository, it names that repository. A folder without Git is left out of such a batch, because Ruca asks before it opens one. Add it on its own.

While a repository is cloned, the dialog shows Git's own progress. **Cancel** and **Back** stop the clone. The clone runs in a hidden folder named `.ruca-project-…` beside its destination and moves into place only when it is complete, so a clone that fails or is cancelled leaves nothing behind, and a folder that was there before is never touched. If Ruca itself is killed during a clone, that hidden folder can stay. Delete it yourself.

If the folder that a clone would get is taken, the dialog shows **Folder name** with a free name. Change it if you like, then choose **Clone** again.

Ruca leaves a user name, password or token in a clone address out of its messages. Git itself stores the address in the clone's configuration, as it does on the command line.

You can also add a bare repository: a folder such as `store.git`, a `.bare` folder with a `.git` file beside it, or a `.git` folder that is set to be bare. The folder that holds `.bare` or `.git`, or one of the repository's worktrees, leads to the same project. A bare repository has no files of its own, so the project starts empty. Choose **Create worktree** to work on a branch. Without a base in the project's settings, a new worktree starts from the branch that the repository's `HEAD` names. If that branch has no commit, choose another base. Ruca reads the project's `orca.yaml` from the commit that new worktrees start from. Ruca never puts project files into the repository's own folder. For that reason the project's settings show no **Worktree shared paths**, show **MCP configs** only while one of its worktrees is open, and an automation can use the project itself only for **New run**. The **Precheck** of such an automation starts in the repository's folder. The project's scripts get that folder as `ORCA_ROOT_PATH`, so there are no files such as `.env` to copy from it. A relative **Workspace directory** does not apply to a bare repository. In a mirror clone, **Fetch** and **Pull** keep what they fetch under `refs/remotes` and leave your branches alone. Ruca refuses a bare repository that is among the committed files of another one, because its hooks and settings would have come from there.

### Application menu

macOS shows the application, **Edit**, **View**, **Window** and **Help** menus in its menu bar. On Linux and Windows the same entries are in Ruca's window: choose **Application menu** (…) at the left end of the title row, above the app rail. **File** holds Settings, Restart and Exit there, and **Help** holds **About Ruca** with the running version. **About Ruca** opens **Settings → General**. An entry that has a shortcut shows the current one from **Settings → Shortcuts**.

With the keyboard, press Tab until the button has the focus, then Enter. The up and down arrows move between entries, the right arrow opens a submenu, the left arrow goes back, Enter chooses and Escape closes the menu. Opened with the mouse, **Undo**, **Redo**, **Cut**, **Copy**, **Paste** and **Select All** act on the field, terminal or file list that had the keyboard before.

**Undo** and **Redo** in **Edit** act on the text field, file or message that has the keyboard, and on a drawing over a web page. In the explorer, **Undo** takes back up to 50 renames, moves and deletions, one at a time, and **Redo** does them again. A message says what each one did. **Redo** asks before it deletes an item again, and leaves a file that was changed since. A folder goes with everything in it by then, as the question says. The list ends when you open another workspace, paste, duplicate or drop in files, and **Undo** does not take back a new file or folder. If an undo fails, for example because the old name is taken again, free the name outside Explorer, for example in a terminal, and choose **Undo** again. A change in Explorer would be taken back first. If a renamed or moved file, or the folder it came from, is still gone the second time, the step is left out. If something else has the new name by now, or a program put a new file there to save it, Ruca asks before it renames or moves that back. In a terminal both are disabled. On Linux and Windows, Ctrl+Z goes to the program there.

### Desktop recovery

**Settings → General → Desktop recovery** lets you save one recovery copy in your profile. The unencrypted copy contains settings, quick commands, review notes and tab locations. Save your files separately. Unwritten changes and unsent chat text stay outside the copy.

If you see **Saving stopped**, the notice says why. After a problem with the disk or permissions, Ruca tries again every few seconds. **Retry saving** does so at once.

If something else changed `desktop.json`, the file with your settings and tabs, Ruca writes nothing until you choose a version. It can have been another Ruca, a sync tool or an editor.

- **Keep this window's version** saves the settings and tabs of this window.
- **Load the version on disk** leaves the file as it is. The next start reads it, so choose **Restart now** when it suits you. Until then this window saves into a copy of its own.

The other version stays beside `desktop.json` in the profile folder as `desktop.replaced-<time>.json`. Only your user account can read it on macOS and Linux, and Ruca keeps the last five of these files. If the copy cannot be written, nothing is replaced. To go back to a copy, quit Ruca and put it in the place of `desktop.json`. If the changed file cannot be read, correct it or keep this window's version. If it was deleted, you can also choose **Start with the defaults**. If only the layout of the text changed and every value is the same, Ruca goes on saving without a question.

If you quit or restart Ruca while settings and tabs are not saved, it asks first.

If Ruca reports **Session restore failed**, you can restart after correcting the file yourself. For a damaged layout, choose **Review recovery**, select the saved copy or default settings, then confirm **Repair and restart**. Ruca checks that the files still match your selection and keeps the unreadable original in the profile. Project files and session history stay in place.

### Project list recovery

Each time Ruca saves its project list, `projects.json`, it keeps the previous version beside it as `projects.backup.json`. If the list is damaged, Ruca shows **Ruca cannot read its project list**. Choose **Review recovery**, then restore the backup or start with an empty list. Project folders, worktrees and chats stay in place, and the damaged file is kept as `projects.unreadable-….json`. The file also holds groups, project settings, remote hosts, account names and agent preferences, so an empty list resets those too and turns plugins off.

If another program changes the list while you decide, Ruca replaces nothing and checks the file again. A list saved by a newer version of Ruca is not damaged. Update Ruca to open it.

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

The installed `ruca` command also drives the desktop window of the same profile (`RUCA_HOME`):

```sh
ruca open
ruca file open src/main.rs --line 12 --column 3
ruca file diff src/main.rs --staged --focus
ruca terminal send --text "cargo test" --enter
ruca terminal set-pane-title --title "Tests"
ruca terminal send --interrupt
ruca terminal close --terminal "$RUCA_TERMINAL_HANDLE"
```

`ruca open` starts the app without taking the focus. The other commands need it to be running. A tab opens behind the one you use unless you add `--focus`. Without `--terminal`, a command acts on the pane last used in the workspace that contains the current directory. `terminal close` refuses a terminal that is still working or whose tab is pinned. The terminal commands also reach a workspace you have not opened since Ruca started. They do not open it or start an ended program again. An archived workspace has to be restored first. Add `--tab` to `terminal close` for the whole tab, or `--worktree <path> --all` for every terminal of a workspace. `terminal send --interrupt` presses Ctrl+C.

For headless development, `cargo backend-test` runs the tests and `cargo backend-release` builds the CLI, host, session tools, and cloud services. [Rust build guide](../BUILD.md) · [CLI commands](../crates/ruca-cli/README.md)

Register a plain directory with `repo add --kind folder --path <path>`. Run `worktree current` to find the innermost workspace that contains the current directory. The `repo remove --repo <path>` command unregisters a project and preserves its files and branches. Launch an installed agent in the terminal with a command such as `agent launch --agent codex --worktree <path>`. `doctor` checks the tools a workspace needs, `ports list` shows its listening processes, and `cleanup scan` shows the size and changes of your worktrees. See `cargo run -- --help` for CLI options.

### Profiles and migration

Ruca stores registrations in `ruca/projects.json` under the operating system's user data directory. Set `RUCA_HOME` to an absolute path to use a separate profile. When the legacy `orca-rust` profile is the only existing profile, Ruca continues to use it. Ruca accepts the legacy `ORCA_RUST_HOME` variable and gives `RUCA_HOME` precedence. To import local project paths and display names, save the output of `orca repo list --environment local --json` and run `cargo run -- repo import --file <file>`. The importer skips remote entries and deduplicates repeat imports. If validation of a local path fails, it preserves the full registration list.

To migrate from orcad v1, run `ruca migration verify` on the exported RPC requests before importing them with `ruca migration apply`. [Offline catalog migration](legacy-migration.md)

The relay, push gateway, connector wake service, and terminal use `RUCA_RELAY_*`, `RUCA_PUSH_*`, `RUCA_WAKE_*`, `RUCA_TERMINAL_WINDOWS_SHELL`, and `RUCA_OMP_FRESH_CONFIG`. Ruca reads each legacy `ORCA_` setting when its corresponding `RUCA_` setting is absent.

## Projects and editor

### Workspaces

Open **Workspace options** above the list. **Group by** offers Project, Workspace status, PR status and None. **Sort by** offers name, agent activity, recent activity, project or manual order. Recent activity includes visits, terminal output and chat completions. The number on the options button counts active filters. **Reset filters** preserves the chosen sort and grouping.

Sorted by agent activity or recent activity, workspaces and bots keep their places while the pointer is over their list, the keys are in it, or one of its menus or a drag is open. What a row says stays up to date, and new or deleted workspaces show at once. The list is sorted again when you leave it, after a minute without a movement, or when you choose another order.

- **Pinned** stays at the top. To also see a pinned workspace in its normal group, enable **Keep pinned workspaces in their groups** under **Card display**. Keyboard navigation visits the workspace once.
- Drag a card to **Pinned** to keep its status, or to a status heading to change it. A collapsed heading leaves the order alone. If dragging changes the sort to Manual, **Back to …** in the notice restores the previous sort. Use **Parent & Children** in a card's menu to nest worktrees and **Status** to move them between statuses. A profile from an earlier Ruca also has the **Workspace board** with a column for each status.
- **PR status** groups open reviews under In review. Drafts and workspaces without a known review appear in In progress. Done and Closed require a matching branch and commit in the recent review history. Results depend on GitHub access and the available page of reviews.
- **Card display** controls title style, project badges, activity summaries, notes, ports, links and agent density. **PR focused** leads with a matching PR title. Open a compact card’s **+N** row for its remaining agents. A folded parent summarizes its descendants.
- **Hide sleeping** filters inactive workspaces. **Sleep** in a workspace menu asks before stopping its terminal panes, including running commands. Editor, chat and browser tabs stay open. Open the workspace again to start one fresh configured shell. Ruca does not replay the stopped commands.
- Other filters can hide primary or detached checkouts, CLI-created worktrees and worktrees created by paired clients. In the project menu, **Worktree visibility…** lets you choose which unrecorded worktrees stay visible. Older registrations can lack source information. Hiding a worktree keeps its files and sessions.
- **Archive Worktree** in a card's menu takes the worktree off the list and keeps its files. To bring it back, choose it under **Archived** in its project.
- **Hand to bot…** in a card's menu gives the workspace to a bot in a new chat. Agents that are open in the workspace go on.

#### Linking issues and pull requests

Right-click a card of the open project and choose **Edit Details…**. Beside the name, status and notes, **Linked work** lists the reviews and issues of the workspace, including those added by the command line.

- **Add link…** finds an item on GitHub, Linear, Jira or GitLab with the accounts of **Tasks**. For GitHub, enter a number of the project’s **Origin** or **Upstream** repository, or the URL of an issue or pull request in any GitHub.com repository. The result shows the title before you choose **Add link**. A pasted URL selects its service.
- **Link without checking** adds a full URL that Ruca could not read, for example while you are offline or without access to the item. Use it for Bitbucket, Azure DevOps and Codeberg too. GitHub Enterprise URLs cannot be linked.
- An item you add appears on the card and on the browser’s New Tab page, and **Tasks** offers **Open** or **Resume** for it. One attached with `ruca reference add` appears on the card only, until you add it here too. The first pull request you add from the origin repository also becomes the one whose checks Ruca shows, unless the workspace already shows another. So does the one that you create a workspace for in **Tasks**. In a plain folder, **Tasks** and the New Tab page use only its main item, which is the first one linked.
- The button at the end of a row removes the link in Ruca. The item on GitHub, GitLab, Linear or Jira does not change. A pull request that Ruca finds by the workspace’s branch stays on the card. Hide it with **Unlink PR from workspace** in **Checks**. It stays hidden, also after you link and unlink another one, until you choose **Link PR #…** there.
- Everything is saved together when you choose **Save**. Only what you changed is written, so what another window or the command line changed meanwhile stays. If the notes were changed there too, nothing is saved. After a failed save the dialog stays open with what you typed.
- With several Linear issues linked, `ruca-remote linear-issues … --current` keeps using the one linked first. Unlink it to use the next.

#### Deleting a workspace

Right-click a card and choose **Delete**. Ruca removes the checkout from disk. Its branch and commits stay in the repository unless you tick the box for the branch.

- If the workspace holds changed, untracked or ignored files, unsaved edits or an unfinished merge or rebase, the dialog says so and offers **Force delete**. It lists what is lost for good. Any child workspaces stay, as does the branch unless you tick its box, and terminals open in its tabs are stopped.
- Git removes commits that are on no branch after a while. The dialog shows a `git branch` command that keeps them. Choose **Copy command** and run it in the repository first.
- Force delete refuses a workspace that is locked, pinned or contains other checkouts, and one where an agent or terminal outside its tabs still runs. A primary checkout cannot be deleted.
- If only child workspaces hold it back, choose **Delete all** or **Detach and keep child workspaces**. **Delete all** takes the workspaces the dialog lists and no others. If another one comes up below it before or during the deletion, or one of them changes, Ruca deletes nothing more and opens the dialog again with what is there now.
- Commits made on a detached HEAD that was left again can be in the workspace’s own log only, which goes with it. The dialog counts those that no branch, remote branch, tag or stash has. Run `git log -g` in the workspace to see them, and `git branch <name> <commit>` to keep one.
- A workspace with a submodule that is, or was, checked out in it cannot be deleted here: Git does not remove such a checkout, and Force delete refuses the submodule’s own Git data. Once nothing in it is needed any more, run `git worktree remove --force <folder>` yourself. Submodules that were never fetched do not matter.
- A worktree that Git knows and whose folder is not there stands below the project’s workspaces as **Missing**. It cannot be opened. Click it to see its path and branch, whether its disk seems to be away, and what only Git’s registration still holds: staged changes, an unfinished merge or rebase, and commits that are on no branch or only in its own log. It also says whether an agent or terminal still runs there. **Drop registration** makes Git forget the worktree and lets go of all that, and of what Ruca keeps for it, such as its notes and open tabs. The branch stays, and so does whatever is at the path. Ruca can tell a disk that is away only by an empty or missing folder where the system connects disks, such as `/Volumes` or `/mnt`. It then drops nothing: connect the disk, or run the Git command that the dialog names if the disk is gone for good. In every other case the dialog says that the folder can also be on such a disk. A worktree that is locked, or whose submodules Git still keeps, is not dropped. One whose folder Ruca itself took away, for an archive or in a removal that was interrupted, is not listed as missing, because it can still come back.

If the project’s `orca.yaml` has an archive script (`scripts.archive`), the dialog shows it. A **Local script** chosen under **Archive script** on the project’s page in Settings takes its place on this computer. It runs only if you tick **Run archive script first**. **Always trust** ticks that box in later dialogs while the script stays exactly the same, until you delete a workspace without it.

- The script runs in the workspace before that is deleted, on macOS and Linux only. With **Delete all** it runs in the workspace you chose first, and then in each child workspace before that one goes. It gets the variables `ORCA_ROOT_PATH`, `ORCA_WORKTREE_PATH`, `ORCA_WORKSPACE_NAME`, `ORCA_WORKSPACE_ID` and `ORCA_WORKTREE_ID`, and the `CONDUCTOR_` and `GHOSTX_` names Orca sets.
- If the script fails, takes longer than 2 minutes or is stopped with **Stop script**, the workspace stays. The dialog comes back with the end of the script’s output, and you can delete without the script.
- The workspace also stays if files were added or changed, or a commit was made, while the script ran. With **Force delete**, files that the script removes do not matter.
- When the script ends, Ruca stops the programs it left in the background. A program that detached itself completely goes on. Closing Ruca stops a script that still runs, and the workspace stays.
- Removing a plain folder from Ruca and `ruca worktree remove` never run the script. The command also refuses a workspace with commits that only its own log has.

**Also delete the branch** appears if every commit of the branch is in the project’s base branch. It is never ticked for you. If you leave it unticked, a notice offers **Delete branch…** once more after the deletion, and asks before it deletes.

- Ruca checks again that the branch is still at the commit you saw, and then deletes it with `git branch -d`, never by force. If Git refuses, a notice says why and what to do.
- Git keeps a log of each branch, which goes with it, as do its settings, such as a description. Commits that were amended, rebased or reset away can be in that log only. The dialog counts them, and `git log -g <branch>` lists them.
- There is no box for the default branch, `main` or `master`, for a branch another worktree has checked out, or for one that was squashed or rebased into the base, as its own commits are nowhere else. Nor is there one if Git cannot tell the state of the remote branch it follows, for example because that remote is not set up. A remote branch that is gone, as after a merged pull request, does not matter.
- If the branch’s remote branch lacks some of its commits, or it has none and the branch checked out in the project’s main folder lacks them, Git would refuse. The dialog then says what to push or update first.

#### Deleting several workspaces

**Review workspaces** lists every linked worktree with what holds it back: changes, commits found nowhere else, open terminals or running agents. Open it from **Settings → General** or with **Clean up** in the resource manager. Ruca never deletes a workspace by itself. The confirmation names what each one loses, and Ruca checks each again right before it deletes it.

- After the checks, Ruca measures one workspace after another. Each row then shows the disk space that deleting it frees, at most: storage shared through copy-on-write stays in use, and files with a hard link elsewhere are left out. A size with **at least** belongs to a workspace with folders Ruca could not read. **Largest first** sorts by size, and the footer adds up the selected ones. Closing the dialog stops the measuring.
- The confirmation shows the archive script of each project once, and a box for each branch that can go, as for a single workspace. If the script fails in a workspace, that one is kept and the list shows the output. After the deletion, **Delete branch…** in the list offers the same for a branch that was kept.
- **Run in background** closes the dialog while the deletion goes on. **Stop after this one** keeps the workspaces that are still waiting. For a deleted workspace with commits on no branch, the list shows the command that keeps them.
- In the sidebar, Command-click (Ctrl-click on Linux and Windows) selects cards without opening them, and Shift-click selects a range. Right-click one of them and choose **Delete N Workspaces** to review just these. Primary checkouts cannot be selected. A card that is hidden, filtered out, or switched to another branch leaves the selection.

#### Creating a workspace

Choose **New workspace** and select a Git project. Start from the project default, another ref, or an existing branch under **Advanced**. **Fetch remote base before creating** refreshes a remote-tracking branch. If a fetch fails and Git has a cached commit, the notice identifies the fallback and says why the fetch failed.

This fetch begins while the dialog is open, so that **Create** usually doesn't wait for it: as soon as you tick the box or, with **Settings → Git & Source Control → Keep local main up to date** on, as soon as the dialog knows the base. Each base is fetched once per dialog. Another dialog within 30 seconds uses the same result, and **Create** fetches again if the last fetch failed or is older than five minutes. With both off, nothing is fetched. A local base is never fetched, and the early fetch moves no branch of yours. Closing the dialog does not stop one that runs, which ends after a minute at the latest. If `remote.<name>.skipFetchAll` is set for the remote in Git, the fetch waits for **Create**.

In a large repository Git writes the files with four workers at once. To choose another number, set `checkout.workers` in Git, for example `git config checkout.workers 1`. With a sparse preset, Git 2.36 or newer writes only the chosen folders and the files beside them. An older one writes everything first and then removes the rest. For a bare repository, a preset needs Git 2.36.

**Choose task…** accepts the number of an issue or pull request from Origin or Upstream, or a full GitHub.com URL. Press Enter or choose **Load**, review the result and confirm use of another repository if prompted. Escape closes the lookup and keeps the workspace form. **Use task** replaces the proposed branch and prompt. A PR can supply a checkout base only when its repository matches origin or upstream. Ruca checks that the fetched commit still matches the PR. A local branch does not confer permission to push to a fork.

Switching projects keeps a manually entered prompt, the agent surface and the permission choice. A task suggestion stays with its project while the form is open. For a PR checkout, setup starts off and any approval applies only to that review. Returning to the original base restores the earlier setup choice.

Choose **Open in Chat** for a supported agent to keep the first prompt as a draft. **Queue message** during creation explicitly schedules text for the new chat. After checkout, messages enter the chat queue together. Delivery proceeds while the chat is open. If setup is required, the queue waits for a successful exit. **Keep as draft** leaves setup running and prevents automatic delivery. Until the handoff, this draft and its queue live only in the window.

If you enter neither a name nor a branch, Ruca makes one up, such as `workspace-1f3c`. To have such a workspace named after the work, turn on **Automatically rename branches and workspaces** under **Settings → Git & Source Control**. It is off at first, because Ruca then also sends the first prompt you give an agent there, up to 4,000 characters of it, to the Source Control agent. That can be another provider than the one you wrote it to, and it costs one more request per workspace. The answer is a short English name. The workspace shows that name, and its local branch takes it after your branch prefix. The branch keeps its old name if it was pushed, if something else goes by it, such as a branch that follows it or the project's base, or if another worktree has it checked out. Ruca can't see a push to a bare address that set no upstream. The folder always keeps its name, because terminals and agents run in it.

Ruca names a workspace this way once. It leaves alone what you named yourself, switched to another branch, or created while the setting was off, and also workspaces made by the `ruca` command, automations and paired devices. A single word or a command alone, such as `/init`, does not count as the first prompt. If the agent fails, Ruca says why, and the workspace's card keeps a mark. Choose the mark to read the reason again, and then **Try again** or **Dismiss**. **Try again** sends the same prompt once more. After a restart that is the first message of the workspace's chats that says what the work is, because Ruca does not keep what you typed in a terminal. **Dismiss** keeps the name for good. The first prompt in your next chat or agent terminal counts too, also when Ruca was closed before the answer came. The new name waits while a dialog such as the one for deleting a workspace is open.

In a terminal, a line you type can also be a password, an answer or a search in a menu. It counts only in an agent that Ruca started there, and only if the agent had its prompt open and then set to work. The agent has to report its state for that: Codex does, and on macOS and Linux so do Claude Code, Copilot, Gemini and OpenCode with **Agent status hooks** on. The same goes for a prompt from the dialog that waits for a setup script in the same terminal. With any other agent only the prompt it is started with counts. If you edit the first prompt with the cursor keys or Tab, Ruca can't tell how it ended up, and nothing in that terminal counts.

While Git writes the files, the bar at the top shows Git's own percentage. Until all files are there, **Cancel creation** stops it and removes the new folder with all that is in it, and the new branch. An existing branch stays. If you open the workspace in Ruca before that, it is kept and only the launch is cancelled. Once all files are there, the repository's own `post-checkout` hook may run, which Ruca does not stop: **Cancel launch** keeps the workspace and skips setup and agent startup. On Windows, and with Git before 2.35, that is so from the moment Git begins with the files. Closing the window lets Git finish, and the workspace stays. On error, **Review and retry** returns to the draft. If Git reports a partially created checkout, inspect that path before retrying.

If you cancel the **Unsaved Changes** dialog after checkout, the original editor stays open. When the new checkout can be verified, open it to find your messages in an unsent chat draft. If the checkout changes while setup runs, Ruca keeps the queued text for review.

### Folder workspaces

Right-click a project group and choose **New folder workspace…**. Select an existing plain folder and an optional display name. For a group imported from a folder, leave the path empty to register its root, or select a directory inside that root. Ruca keeps the contents. If the group has a [setup script](#project-rules-and-scripts), the dialog shows it, and it runs only if you turn on **Run setup**. `ruca` and paired devices run no setup for a folder.

In **Attached worktrees**, choose **Attach worktree** for an existing checkout or **New worktree** for a repository in the group or inside the folder. The creation form shows the attachment target. With several attached, **Source Control** lists every repository in its own foldable section, and each stages, commits, discards and syncs only its own checkout. Unfold **Commit in each repository** above the sections to write one message for every repository with staged changes. It lists the repositories that take part and the ones left out, such as one in the middle of a merge. The commits run one after the other, each with its repository's own hooks and signing, and **Stop after this one** leaves the rest as they are. A repository where something was staged or unstaged since you saw the list is not committed. If a commit fails, the others stay, the message is kept for another try, and that repository's section shows the error. **Checks** uses the selected checkout. Opening a changed file or diff switches to the owning repository after resolving unsaved edits. Detaching removes the association and keeps the branch, files and sessions. Use **Refresh attached worktrees** after external changes.

### Navigation

The sidebar’s **Search** opens the jump palette (Command+K on macOS, Ctrl+K elsewhere). It finds workspaces, open tabs, bots, tasks, projects, commands and settings:

- Type words in any order. Each has to be in the name of the project, the workspace or its branch, so `shop login` and `login shop` find the same workspace. The best match comes first, and of equal ones the workspace used last.
- Single settings are listed with their page, such as **Font size** under **Settings: Terminal**. Choosing one opens the page at that setting.
- A web address you type is offered as **Go to**, by the rules of the address bar, and opens in a new browser tab once you choose it. The row names the site that opens. A name with other than plain letters shows as `xn--...`, so that a look-alike stands out. Without `https://`, words such as `fix/login` or `setup.py` are not taken for an address.
- With more than one project, **Filter** beside the field, or Tab, shows only the projects you select. Commands and settings stay. The filter ends when the palette closes.
- A command is listed if it can do something now. One that belongs to the workspace, such as **New terminal tab**, goes there first if you are on another page.

**Go to File** searches filenames. Add a line, or a line and a column, to go straight there: `name.rs:42` or `name.rs:42:7`. Explorer follows the active file and handles creation, renaming, moving, duplication, and deletion. Before several items go to the trash, the dialog names each of them. It stays open until they are there, and the window does not close before that. If one cannot go, the rest stays, and the dialog says which and why. The Delete key takes only the selected rows that the tree shows, not those in a folder that you closed since. After a click in the tree the arrow keys, Home, End, Page Up and Page Down move through it. Right opens a folder or goes into an open one, and Left closes it or goes to the folder around it. Hold Shift to select from where you began, by key or by click; going back gives rows up again. Command, or Ctrl on Linux and Windows, with a click adds or removes one row, and with Shift adds a range. A click opens a file in the preview tab, and a double click keeps its tab. Enter renames, with the name up to its extension selected. Right-click a file, project, or workspace and use **Open in** for the file manager, or for VS Code, Cursor, or Zed if its launcher is installed. **Customize apps...** adds your own commands.

**Next workspace** and **Previous workspace** (Command+Shift+Down and Up on macOS, Ctrl+Shift+Down and Up elsewhere) go through the cards in the order of the sidebar, also while it is closed and from pages such as Tasks and Automations. Settings keeps these keys to itself, and in a text field other than the chat box they select text.

The field at the top of Explorer finds files by name, and **Search text** looks through their contents. Command+Shift+F on macOS, or Ctrl+Shift+F elsewhere, does both at once, for the text selected in the editor if there is any. Several selected lines are joined with spaces. Matches appear while the search runs, each on its own row. Click one to open the file with the match selected. If the file has changed since, Ruca looks for the match near its old place, and otherwise goes to the start of its line. A Markdown file leaves its preview for this. The search ends when you change the query, switch workspaces or hide Explorer, and starts again when Explorer is back.

The search reads the files on disk, so save your edits first. A match is always within one line. Accents and Hangul syllables are found composed or decomposed, except with **Use Regular Expression**, which takes your pattern as it is.

A search lists the first 2,000 matches and stops after 60 seconds. If it reaches one of these limits, the heading and the end of the list say so. Files that were not searched are named below the matches, up to 200 of them, with the reason: over 5 MiB, not readable, or in an encoding that Ruca does not recognize. Files that a `.gitignore` or `.ignore` rule leaves out, binary files and symbolic links are not named, also when you search in an ignored folder.

For a cone-mode sparse checkout, **Explorer root** can show one selected directory or the full repository root. A single eligible directory opens automatically. Choosing another root changes the tree, the destination of background drops and pastes, and the default folder for new files. Search still covers the workspace on disk. Git’s index stays unchanged. Each workspace keeps its selection for the current window.

Use **Copy** on selected files or folders in Explorer, then **Paste** in the destination folder. Ruca adds a copy suffix if a name is already taken. You can paste between local workspaces. Recopy the selection if the source has changed.

On macOS and Linux, **Paste** also takes files and folders that you copied in the Finder or another file manager. Ruca copies them into the selected folder, or beside the selected file, also if they were cut there. Nothing is replaced: if a name is taken, the new item gets a copy suffix. If items cannot be copied, a message says why for the first and counts the rest, and the others still come. Links inside a copied folder are left out. A copy that takes longer than a second says so until it ends. Only one runs at a time.

Drag rows of Explorer onto a folder to move them there. Hold them on a closed folder for half a second to open it, or near the top or bottom edge to scroll. On macOS, files dragged in from the Finder are copied into the folder under the pointer, with a copy suffix if a name is taken. Explorer marks that folder, and opens and scrolls in the same way. You can also drag files from Explorer or a Source Control row. Drop on an editor to open the current working file in that group. Drop on a terminal pane to type the quoted path without pressing Enter. Drop on the chat input to add a file for review. Dropping on the transcript leaves the draft unchanged.

Open UTF-8 or byte-order-marked UTF-16 files in separate tabs. The editor preserves their encoding and supports files up to 4 MiB, with syntax coloring through 256 KiB. Put the caret next to a bracket and press Command+Shift+Backslash on macOS or Ctrl+Shift+Backslash elsewhere to jump to its partner. Matching uses language-specific rules for common comments and strings. Press Ctrl+G, on macOS too, to go to a line, or to a column in it with `12:5`.

Long lines are wrapped at the edge of the pane. To keep each line on one row, turn off **Editor word wrap** under **Settings → Input & Editing**, or **Word Wrap** in the file’s **More actions**, or press Option+Z on macOS and Alt+Z elsewhere. Then scroll sideways with a trackpad, or with Shift and the mouse wheel. The line numbers stay in view, and the cursor is followed. In earlier versions this switch had no effect: if you had turned it off, turn it off once more.

Command+F on macOS, or Ctrl+F elsewhere, searches the file. The text you selected becomes the query, unless it is longer than one line or 2,000 bytes. With **Use Regular Expression** its signs are escaped, so it is found as it is. **Match Whole Word** also works for a query such as `call()` that begins or ends with a sign. Type `:42` to go to a line instead.

- **F3** goes to the next match and **Shift+F3** to the one before, on macOS also **Command+G** and **Shift+Command+G**. They start from the cursor, and also work while you are in the text and after you closed the bar. Without an earlier search they look for the selected text. Shift+Command+G is also the key of Source Control, and goes to a match only while the bar is open. A command that you give one of these keys under **Settings → Shortcuts** keeps it.
- **Command+Option+F** on macOS, or **Ctrl+H** elsewhere, opens the same bar to replace. **Replace** changes the match that is selected and selects the next one. If none is selected yet, it only shows the next. **Undo** takes back one replacement at a time, and all those of **Replace all** at once.
- **Command+Option+C**, or **Ctrl+Alt+C**, copies the selected code with the path of the file in the workspace and the line numbers, for a chat or a person. The text is copied as it is in the editor, with your unsaved changes.
- Right-click a line number to copy the path or the web address of the line. If the line is one of several selected ones, you get them all, as in `src/main.rs:3-5`. The web address leads to the commit you have checked out. If GitHub, GitLab or Bitbucket does not have that commit yet, the address leads to the branch you pushed to, or else to the main one.

On a page with a search field, such as Tasks, Automations, Skills, Artifacts, Settings, **History** or **Git Graph**, the same key goes to that field and selects what is in it. In the Activity list it does so while the list has the keyboard and **Show search** is on. While you type in another field, it does nothing.

The editor also helps while you type, as Orca’s does:

- **Enter** keeps the indentation of the line. After an opening bracket, a line such as `if a:` in Python, or a `:` at the end of a line in YAML, the next line goes one step further in. Between two brackets, the closing one moves to a line of its own.
- **Tab** moves the selected lines one step in, and **Shift+Tab** one step out. No selected text is lost. A step is what the file already uses, a tab or some spaces. In Go files and Makefiles it is always a tab.
- **Command+/** on macOS, or **Ctrl+/** elsewhere, turns the selected lines into comments and back. Nothing happens in a file whose language has no comments.
- **Brackets and quotes** close themselves. Type the closing one, and the cursor steps over it. Backspace between the two removes both, as long as you have not left them. With text selected, an opening one goes around it. A quote does not close itself inside a word, a string or a comment.
- **Option+Up** and **Option+Down** move the selected lines, and with Shift they duplicate them. Elsewhere the key is Alt. **Command+Shift+K**, or **Ctrl+Shift+K**, deletes the lines.
- **Command+Enter**, or **Ctrl+Enter**, adds a line below that of the cursor, and with Shift one above it. The cursor can be anywhere in its line.
- **Command+]** and **Command+[**, or **Ctrl+]** and **Ctrl+[**, move the line of the cursor, or the selected lines, one step in or out.
- **Copy** and **Cut** take the whole line when nothing is selected. **Paste** then puts it above the line of the cursor. In a file that is read-only, Cut only copies.
- **Command+L**, or **Ctrl+L**, shows the right sidebar, as in Orca. If you give **Toggle right sidebar** other keys or none, it selects the line of the cursor in an editor, and each press adds the next one.

Each of these is one step for **Undo**. A command that already has one of these keys under **Settings → Shortcuts** keeps it. Only **Next pane**, **Previous pane** and **Expand or restore pane** leave theirs to the text. Text that you paste, or compose with an input method, is taken as it is. To reach other controls with the keyboard, press Escape first, then Tab.

The editor marks some places in the text by itself:

- The line of the cursor is lit, and its number is brighter. With text selected it is not.
- While the text has the keyboard, the other places of the word at the cursor get a thin frame. If you select text within one line, up to 200 characters, its other places do, also inside other words. Capitals make no difference then, unless **Match Case** is on in the search.
- **Characters that mislead** stand in a box: invisible ones, those that change the direction of the text, unusual spaces, and ones that look like another, such as a Cyrillic `а` in a Latin word. Rest the pointer on the box to read which it is. Ordinary Korean, Japanese and Chinese text and emoji are not marked. A wide sign such as `；` is only marked where no such text is near. In Markdown, characters that look like others are not marked.
- **JSON** files have a wavy line below each error, and the button **JSON problems** in the lower right corner lists the first 100. Click one to go to its place. The text is read again half a second after you change it. Files such as `tsconfig.json`, `.jsonc` and those in `.vscode` may have comments, and a comma after the last item is only a warning there. Ruca does not check a file against a schema: Orca downloads those.

None of these marks is saved or changes the text.

**Settings → Input & Editing → Editor** has the size, font, weight, line height and ligatures of the text. While an editor has the keyboard, Command+Plus, Command+Minus and Command+0 change the size of its text, and otherwise that of the window. Elsewhere the key is Ctrl. The size, font, weight and line height are for diffs, too. Only editors join operators such as `=>` to one sign. When one of these settings changes, the line at the top stays where it is.

The font fields for terminals, editors and chats suggest the fonts installed on this computer by the names they have in other apps, with the Korean name of a Hangul font beside its own. Type a part of either name, use the arrow keys and Enter, or click one. Ruca looks in the font folders of the system and of the user, and on Linux where fontconfig finds fonts. It reads them once: a font that you install while Ruca runs is there after a restart. A font that is switched off in Font Book is suggested, too. Characters that a font lacks, such as Hangul, come from the same fonts as before. A font that is missing or damaged, or a weight that it does not have, gets a note under the field, and Ruca uses the next best. Of a variable font Ruca can use only the default weight.

When another tool changes an edited file, choose **Compare** to see the disk version beside your draft. **Reload from Disk** offers a short **Undo** window. **Keep My Edits** keeps the draft and allows the next save, including autosave, to replace the version you just reviewed. A process that ignores the operating system lock can still write between the final check and replacement.

In a Git workspace, **Changes** compares the current buffer with the committed file, including unsaved edits. Find also finds text in the lines that were removed, which **Replace** leaves alone. Switch between inline and side-by-side views, edit the draft, then choose **Edit** to return to your previous view. You can assign a key to **Toggle changes view** in Shortcuts. The original side is read-only. Long lines follow **Diff word wrap**, not the editor’s switch, and Option+Z or Alt+Z changes that one here and in the tabs of diffs: while it is off, both sides scroll sideways together. For a deeply nested submodule, open its own worktree.

Markdown preview supports Find and a front matter toggle. Select Markdown text to add a review note. On macOS, **More actions → Export as PDF** saves the shown document on A4 pages, with syntax colors chosen for white paper whatever the app’s theme is. The export includes pictures from the workspace. It never downloads pictures from the web, and it prints every section that opens and closes as open. Image previews support PNG, JPEG, GIF, WebP and SVG, with size and playback limits for large images.

**Paste** a picture into the source of a Markdown file, or drop picture files on it. Ruca saves each in the folder of the note, and then puts a link to it where the cursor was. A pasted picture gets a name such as `ruca-paste-<time>-<id>.png` and takes the place of selected text. A dropped one keeps its name, or becomes `name copy.png` if that is taken: no file is ever replaced. A picture that is in the workspace already, also one dragged from Explorer, is linked where it is, without a copy. When the clipboard holds text too, the text is pasted. Picture files that you copied in the Finder or another file manager are pasted like dropped ones, in the place of selected text. If there are other files among them, only the text beside them is pasted, usually their names. A dropped picture can have up to 16 MB, and a very large pasted one is made smaller. On macOS, HEIC pictures of up to 8 MB become JPEG files. Other dropped files are ignored.

You can go on writing while a picture is saved. If its place in the text is gone by then, or the note was closed, there is no link, and a message names the file. **Undo** takes only the link away. The picture stays in the folder until you delete it in Explorer. When you move a note to another folder, or first save a new one there, its pictures stay behind and their links have to be changed.

Write `[[Note]]` to link to another Markdown file of the workspace by its name, `[[folder/Note]]` if two have the same name, `[[Note#Heading]]` for a place in it and `[[Note|other text]]` to show something else. Capital letters and the ending of the file do not matter. Once you type `[[`, a list below the cursor offers the notes: choose one with the arrow keys and Enter or Tab, or click it, and close the list with Escape. In the preview, click the link to open the note. A gray link leads nowhere: point at it to see whether there is no such note or more than one. Notes that Git ignores are found too, those in `node_modules` and in hidden folders other than `.github` are not. When you rename a note, the links to it stay as they are. A PDF shows only the name or the other text. Chats, issues and pull requests show the brackets as they are written.

Previews, issues, pull requests, skills and replies in chat show the HTML that people use in GitHub’s Markdown: sections that open and close (`<details>`), pictures with the size they ask for, keys, raised and lowered text, line breaks, headings, lists and quotes. A table written in HTML appears as lines of text. Comments (`<!-- … -->`) are hidden, any other tag is shown as text, and nothing in it runs. An agent that you start from an issue or a review still gets what is hidden: Ruca tells you when there is a comment, and you can read and change the prompt before you send it. Point at a link in a preview, a comment or a reply to see where it leads. Find opens closed sections while it searches.

A picture from the web does not load until you choose **Load image** on it, also when it is on GitHub. The line in its place names the host. When you load it, that host and any host it forwards to see your IP address, the time and that Ruca asks, but get no cookie, sign-in or referrer. Ruca loads PNG, JPEG, GIF and WebP files up to 10 MB over HTTPS, only from the public internet and never through a proxy. It keeps them in memory and not on the disk, so after a restart they wait for your click again. Choose **Open in browser** for what Ruca does not show: SVG files, such as most status badges, pictures at `http` addresses, and pictures that GitHub shows only to people who are signed in.

### Review changes

Use **Settings → Input & Editing → Diffs** to select a layout and set word wrap, the default file tree and how to show leading and trailing whitespace changes. In a combined comparison, **Show file tree**, **Collapse All** and **Expand All** adjust the current view. The original patch still determines what gets staged. Inspect the original spacing before staging a change that may include indentation.

**Source control** handles staging, commits, branches, merges, rebases and remote operations. Fetch, pull and push have no time limit, as a push can take long. While one waits for the server, **Stop** ends it and says how things are then. A pull can only be stopped before it changes files. Before a force push, Ruca first asks the server where the branch is; **Cancel** ends that too. When a merge, rebase, cherry-pick, revert or `git am` stops, resolve individual files, then continue, skip the step or abort, as described below. Finish or abort a `git am` before you commit, push, pull, merge, cherry-pick or revert: its branch holds only a part of the patches until then. In **Changes**, click a file to preview the diff, double-click to keep its tab, or Alt-click to open it in the other group. Command/Ctrl and Shift still select multiple editable rows. Use F7 and Shift+F7 to step through changes. You can mark files Viewed and attach notes to a line or range. To correct a line of an unstaged or new file, point at it and choose the pencil beside it, or go to a change with F7 and press Enter. The file opens in the editor with **Changes** on and the cursor in that line, so Save, Undo and a warning when the file changed on disk work as for every edit, and closing the tab brings you back to the same place in the diff. The pencil in a file's header does the same for the change you last went to, or for the first. A dot on it says that the file has unsaved edits in the editor, which the diff does not show. What is staged, committed, or in a pull request, and files that are deleted, binary, read-only, links, submodules or have conflicts, cannot be edited from a diff: the pencil says why. In the editor, **Changes** compares with the last commit, so a partly staged file shows its staged changes there, too. Discarding does not reach into a submodule or another Git repository inside the workspace: their rows say so, and **Discard all** leaves them as they are. A file that took the place of a submodule can be discarded, which leaves an empty folder until you run `git submodule update`.

The button for the tree view shows the changed files in their folders. Folders with nothing beside them share one row, such as `src/app`. Click a folder to fold it, or use Left and Right as in the explorer. The buttons of a folder say how many files they stage, unstage or discard, folded or not, and a discard first lists each file. With a filter, they mean the files that match it. A file that you fold away is not selected any more.

In the menu of a changed file, **Open in File Explorer** selects it in Ruca's own explorer. If the file was deleted, Ruca shows the closest folder that is still there. The item above it opens the system's file manager: **Reveal in Finder** on macOS, **Reveal in File Explorer** on Windows and **Show in file manager** on Linux.

If a push, pull or fetch fails, Ruca says why in one sentence, for example that the remote branch has commits yours does not have, that the branch is protected, or that the server could not be reached. If the SSH key of a server is not the one known for it, Ruca says that first: someone could be posing as the server. Below it is what Git, the server and the repository's hooks printed; after a push it is under **Details**. If Git gives a reason that Ruca does not know, you get Git's own words. Of long output you see the end, and Ruca says that there was more. **AI Fix** hands the output of a failed push to an agent, also that of a `pre-push` hook, but only when you choose it. A commit made just before stays, and Ruca says so. User names and passwords in addresses, `Authorization` headers, and what looks like a password or a token are taken out of all this first. A secret that looks like any other word can't be recognized, so a hook should not print one. The pull request form and the `ruca` command say the same, and the notices of a new workspace and of **Keep fork up to date** show the sentence.

Ruca reads the status, the changes and the blame of a repository by itself. For that, Git starts no program that the repository's own configuration names, nor one that a submodule's names: no file monitor, no hook, no diff program and no filter. A filter from your own Git configuration keeps working, such as Git LFS after `git lfs install`. Git LFS and git-crypt also work if only the repository sets them up, as `git lfs install --local` and `git-crypt unlock` do: the command has to be exactly the usual one, and the program has to be on your `PATH`, outside of the repository. Ruca reads the `PATH` of your login shell when it starts, so Git also finds such programs, for example Homebrew’s `git-lfs`, if you open Ruca from the Finder or a desktop launcher. It leaves out the folders inside the repository, also those of the checkout that a linked worktree belongs to. If the repository's configuration adds extensions to Git LFS, Ruca does not start Git LFS either.

Any other filter that only the repository's configuration sets up, such as nbstripout after `nbstripout --install`, does not run. Ruca can then list a file as changed that `git status` in a terminal does not, and **Source Control** says so. Discarding such a file still writes it again as Git stored it, so a notebook would lose its outputs. The dialog that asks before a discard names these files. To have the filter run, set it up in your own configuration with `git config --global`. Git before 2.26 does not say whose a filter is, so Ruca then only uses Git LFS and git-crypt. Staging, committing, discarding and switching branches start what the repository names, as in a terminal.

Beside **Uncommitted** and **All changes**, **One commit…** lists the commits of the branch, up to 200 of them. On the base branch itself, or without a base, it lists the latest commits. Choose one to see the files it changed and open their diffs. A merge is compared with its first parent. There is nothing to stage or discard in a commit; the message field above still commits what is staged. If a rebase or a switch takes the commit off the branch, Ruca says so and goes back to the scope you had before.

The numbers next to the scopes count the lines it adds and removes. Point at them to see how they split into source, tests and generated files, judged by file name and folder: lockfiles, snapshots and files in `dist` or `vendor` count as generated, for example. Untracked files are included. Binary files, and untracked files over 2 MB, count no lines. Ruca shows no numbers where they would not be exact, as with too many changes to list.

If your branch and the remote branch have both moved on, **Pull** and **Sync** do what your Git settings say, in the order Git looks at them: `pull.ff`, the `rebase` setting of the branch and `pull.rebase`, also with the value `merges`, then `merge.ff`, and `rebase.autoStash`, `merge.autoStash` or `pull.autoStash` for uncommitted changes. Git for Windows sets `pull.rebase` to `false` when it is installed, so Ruca merges there unless you set something else. If they do not say how, or say `pull.ff=only`, nothing is pulled. The panel then has **Merge now** and **Rebase now** for this once, and the commands that make a setting. The same panel appears for `pull.rebase=interactive`, which needs a terminal. Unlike `git pull`, a rebase in Ruca also keeps commits of yours that someone took off the remote branch, and nothing is done if a file that Git ignores would be overwritten or deleted: Ruca names it. If uncommitted changes that Git set aside do not fit back in afterwards, Ruca says under which ID they are in the stash. A branch that follows another branch on your computer or of `origin` is pushed under its own name: to `branch.<name>.pushRemote` or `remote.pushDefault` if you set one, and else to `origin`.

After you rebase or amend commits that are on the remote, for example with **Rebase from Base**, the button says **Force Push…** instead of **Sync**, and **Pull** does not bring the old commits back unless you choose it. The menu beside **Commit** offers **Commit & Force Push…**. The same goes after a reset. Ruca sees in Git's own log of the branch (`git reflog`) what you took off it, so it also knows after a restart and for what you did in a terminal. It offers a force push only if nobody else loses a commit by it: each one that goes from the remote has to be yours, by the name and e-mail address in your Git settings, or to be in your branch in its new form, by the same author and with the same date. So it does not after a rebase that left out or squashed the commit of a colleague, as soon as someone else pushes to the branch, if there is no such log, or if a shallow clone does not have all that would go. The dialog names the branch, the remote and how many commits there are replaced, with the latest of them, and nothing happens before you confirm. If your branch, or what is staged for the commit, changed while the dialog was open, nothing is done and you can ask again. The remote refuses the push if its branch moved since; the commit made first then stays on your computer. If the remote has commits you have not fetched, choose **Fetch** and look at them first. For the remote's default branch, only **Force Push…** under **More remote actions** is there. It asks in the same way, and says that it is the default branch. These menus hold only what can be done at the moment: nothing is pushed or pulled while an operation is stopped, for example.

A stopped operation shows which step it is at, of how many, and the commit, patch or command of that step. **Continue** goes on once no file is in conflict. **Retry** is there if Git could not do the step for another reason, such as an untracked file in the way, a hook or a signature: see to that first. After a hook or a signature, a newer Git needs only **Continue**. **Skip…** leaves the step out, and is the way on if the step changes nothing any more. **Skip…** and **Abort…** ask first and name the commit that is left out or taken off, and the files that lose uncommitted changes. If anything changed since, nothing is done. Untracked files stay. An operation that stopped in a terminal looks the same, and you can go on in either place, also after you quit Ruca.

A changed picture shows its original and modified versions, also in a commit opened from **History** or **Git Graph**. Point at a picture and choose **Expand image**, or reach the button with Tab, to see that version large. Click or use Command/Ctrl with plus, minus or zero to zoom, drag to pan, and press Escape to close. In a pull request's **Files**, pictures appear when both the pull request and its base branch are on this computer. Ruca does not download them: fetch both with Git and refresh, or open the files on GitHub. A partial clone leaves out file contents, so its pictures can stay missing after a fetch.

In **History** and **Git Graph**, right-click a commit and choose **Open commit in browser** to see its page on GitHub.com, GitLab.com or Bitbucket. Ruca opens it in a repository whose fetched branches hold the commit: the one your branch pulls from if it does, then `origin`, then the other remotes. So a commit of your fork opens in the fork, and one that is only in the upstream opens there. If no fetched branch holds the commit, Ruca says so and opens nothing.

A project is on GitHub.com if Git reaches its `origin` there: over HTTPS, also with a user name or token in the address, over SSH, also as `ssh.github.com`, by a name for it in your `~/.ssh/config`, such as `git@github-work:owner/repository.git`, or by an `insteadOf` setting of Git. Ruca reads these settings and does not connect or start a program for it. A `Match` block that could give the name another `HostName` first, such as one with `exec`, leaves the project without GitHub, as do names that only `/etc/ssh/ssh_config` has. Paired devices see only the address in the checkout's own configuration, without `insteadOf`.

In **Changes**, choose **Unstaged** or **Staged** to inspect local edits. Choose **All changes** to compare the branch with its base. All changed files stand under each other on one page, new files too; a commit from **History** or **Git Graph** opens in the same way. Ruca reads a file's diff when you come near it. For a file with more than 10,000 changed lines, a new file over 256 KiB that is not a picture, or a generated one, choose **Load diff**. Of a very large diff only the first 256 KiB are shown, and the page says so below it. The page lists up to 20,000 files and tells you when there are more.

Command+F on macOS, or Ctrl+F elsewhere, searches the lines of the diff in front, on both sides: the diff of one file, all files of a page or a commit, or the **Files** tab of a pull request. The options and the keys are those of the editor: **Enter** and **Shift+Enter** in the bar, or F3 and Shift+F3 anywhere in the diff, go from match to match, on macOS also Command+G and Shift+Command+G. A step opens a folded file or hidden lines when the match is in there. Files that are not read yet are read for the search, while you go on working. The bar says how many of them are left, and does not say **No results** before it has looked at all of them. Files with a **Load diff** button are not searched until you load them, and of a very large diff only the part that is shown is. The bar names both. Text that goes over several lines, headers and comments between the lines are not searched. Escape closes the bar.

For a GitHub.com origin, open a pull request to see its diff, checks, reviews, and line comments. In **Source Control**, **Create PR** opens the form for a new pull request. If the branch has commits that are not on GitHub, the button is **Push & Create PR** and pushes to origin first. Uncommitted changes are not included. A branch that is behind its upstream has to be pulled first. **New pull request** in the list of pull requests offers the branch as it is on GitHub. Both require write access.

The description starts with the repository's pull request template. Ruca reads it from the base branch the form opens with, as last fetched, or from the checked-out commit if that branch is not on this computer: a `pull_request_template` file, plain or ending in `.md` or `.txt`, in `.github`, the top folder or `docs`. If there are several in a `PULL_REQUEST_TEMPLATE` folder, choose one under **Template**. **Generate title and description** has the Source Control agent, the one that writes commit messages, fill the form from the branch's commits and committed changes, keeping to the text already in the description. The agent gets at most 256 KiB of the changes, and Ruca says when that was not all. The fields are locked until it is done; **Stop writing** ends it. **Undo** brings back what a draft or a template replaced. Nothing goes to GitHub before you create the pull request, so read the draft first.

Under **Settings → Git & Source Control**, **Draft by default** and **Open pull request after creation** set how pull requests are created. A project's page can set them and the Source Control agent [for itself](#project-rules-and-scripts). To use another program than Claude or Codex, choose **Custom command** as the Source Control agent and enter its command line, such as `ollama run llama3.1`. Ruca starts it in the workspace folder without a shell, so variables and `~` are not expanded. It gets the prompt on standard input, or as an argument in place of `{prompt}`; long changes only fit on standard input. The command also names a chat, when you send its first message yourself or choose **Regenerate name**, names a workspace after the first prompt you send in it, and tidies up a bot's memory when you choose **Tidy up**. Ruca can't limit what the command does, so it only runs after something you do. The nightly **Memory upkeep** never runs it and waits until the Source Control agent is Claude or Codex.

With write access, a pull request's page can also merge, squash or rebase it, close and reopen it, mark a draft ready, and change reviewers and labels. You can comment on lines, reply and resolve threads there, and edit your own comments. Ruca asks before it merges, and asks again if the pull request changed. It offers the methods that the repository and the rules of its base branch allow, with the repository's default chosen. If GitHub does not say which these are, it offers all of them and tells you so.

If the base branch merges through a GitHub merge queue, the page and the **Checks** panel offer **Merge when ready** instead. GitHub then adds the pull request to the queue as soon as its reviews and checks allow. In a repository without auto-merge nothing waits for them: GitHub adds it at once or refuses. While it is in the queue, Ruca shows its place there, and **Remove from merge queue** takes it out again. The queue decides how it is merged.

If GitHub reports conflicts, the **Checks** panel names the files and says how many commits the branch is behind its base. Git finds this out on your computer, without changing your files (this needs Git 2.38 or newer). If your clone is shallow or partial and lacks commits or files for this, the panel says so. It uses the base branch as GitHub has it now if you have that commit, and otherwise the copy from your last fetch. The panel then says when the last commit of that copy was made, and the **Fetch** button renews it. **Resolve with AI** opens the launch dialog with a prompt that has an agent merge the base branch into yours and not push. It needs the workspace at the last commit of the pull request.

For a branch without a pull request, the panel has the same **Create PR** button as **Source Control**. After the merge, it offers **Delete workspace** if the workspace is a linked worktree at the last commit of the pull request, but not for one inside a folder workspace. This opens the same dialog as in the workspace list, which names what goes. Ruca deletes nothing before you confirm.

**Files** shows all changed files of a pull request on one page, as **Changes** does, with the review threads below their lines. A resolved thread, or one about an earlier revision, takes a single line; select it to open the thread. If the diff does not have a thread's line, the thread stands below the file's name. To comment, select the plus beside a line, or drag from it over several lines. You can also select the first line and then, with Shift held, the last. GitHub only takes comments on lines of the diff, so there is no plus elsewhere. A comment belongs to the revision you see. If the pull request changes while you write, Ruca keeps your text to copy and does not post it to other lines.

GitHub leaves out the diffs of large files, and of smaller ones too in a very large pull request. **Load diff** reads such a diff from the commits on this computer. If they or a part of the history are not here, it compares both versions from GitHub, up to 16 MiB each; that does not work for links and submodules. The first 256 KiB of it are shown. GitHub lists at most 3,000 files of a pull request, and the page says how many there are. With a GitHub account, Ruca loads all files and review comments while the tab is open. Without one, select **Load more files** and **Load more review comments**. Files you mark as viewed are only marked in Ruca, not on GitHub, and until the pull request changes or you quit.

If GitHub has a pull request in a stack, its page and the **Checks** panel say so, with its place and the branch the whole stack goes into. Select that line to list the stack from the top down, each part with its state, checks and review; in the narrow panel, point at a part for all of it. On the page, select another part to open it there. The **Checks** panel stays with the branch of the workspace and opens the other part on GitHub. Only stacks registered with GitHub count: pull requests whose branches merely follow each other are not one. GitHub merges a stacked pull request only together with the open ones below it, also with auto-merge, so Ruca leaves both to GitHub's page.

When your branch contains the last commit of another open pull request in the same repository, the form for a new one names it, and **Use as base** puts its branch under **Into branch**. That keeps the other one's changes out of yours. With such a base, the form from **Source Control** also has **Stack this PR above #…**, which creates a GitHub stack or extends the one that pull request is at the top of. The base stays the default branch and the box stays empty until you choose. If the pull request is created but GitHub does not add it to the stack, the form says so, and **Stack it above #…** tries only that again. Ruca looks through the 100 newest open pull requests for this. It does not rebase, push or merge the other branches of a stack.

**Add a comment** at the end of the conversation, also in the **Checks** panel, comments on the pull request itself. The pencil beside the title and **Edit description** change its text, also after it was closed or merged. An issue has both on its page as well. On a pull request they are missing if GitHub says that your account may not edit it. If someone else changed the text on GitHub meanwhile, Ruca sends nothing, keeps yours, and shows theirs after you refresh the page. If GitHub's answer to a comment is lost, choose **Check and post**: Ruca looks for the comment on GitHub before it sends it again.

The comments of a pull request, on its page and in the **Checks** panel, can be narrowed down to those of **Humans** or **Bots**. A thread stays whole if one of its comments fits. The numbers count the comments loaded so far, and a bot is what GitHub calls one. Resolved threads are folded into one line at the end that says how many they are; one with an unsent reply or edit stays in sight. A comment that GitHub hides, such as spam, shows its text after you choose **Show comment**. Point at how long ago a comment was written to see the exact time. The menu beside it opens the comment in your web browser or copies its link. These menus and hidden comments are the same on an issue's page.

To change what you wrote, choose **Edit comment** or **Edit review** in that menu. Only comments and reviews of the account that read the page have it, and only if GitHub lets it edit them. If the text changed on GitHub meanwhile, Ruca sends nothing and keeps yours, and after a refresh you can compare both and choose **Replace the latest comment**. An unsaved edit stays when you refresh or leave the page, until you cancel or discard it, or quit. Ruca does not delete comments on GitHub.

Comments, texts, labels, people and the state of an issue or pull request are only sent with the account that read the page or list. After you select another account for the project, Ruca refuses them, keeps your text and asks you to refresh. The same goes for a cell of a GitHub project and for an item opened from one, which is not even read with another account.

To add an image to a comment or description of a GitHub issue or pull request, choose **Attach image** or paste it into the text. One picture file that you copied in the Finder or another file manager can be pasted too. Ruca uploads it to the same repository right away, with the account selected for the project (for an item of a GitHub project only if that account read the project), and adds its link at the end of your text. PNG, JPEG, GIF, WebP and SVG files up to 10 MiB work. GitHub decides whether your account may upload images. Like every picture from the web, it then appears after you choose **Load image**.

You can read public repositories without signing in. GitHub limits unauthenticated requests to 60 per hour per IP address, and loading a pull request with its checks and reviews takes several requests. For private repositories, configure a GitHub account or provide `GH_TOKEN` or `GITHUB_TOKEN` with read access.

### Browser

On macOS, **Browser** opens HTTP and HTTPS links from terminals, the ports list, and pull requests in a tab with back, forward, and reload controls. The page hides while a menu or dialog covers it. Click elsewhere in the window to return keyboard focus to the IDE.

On an active embedded page, use Command+L for the address, Command+F for Find, Command+R to reload, and Command+Shift+R for a hard reload. Remapped shortcuts take precedence. Find reports whether the text matched. Supported new-window links open another tab in the same group. The New Tab page lists local development servers and links for the current workspace. After a refused loopback connection, a newly detected listener can trigger one retry.

When a page has not answered after 5 seconds, the line below it says **Still waiting for** and the server’s name, with **Stop** and **Retry**. It goes away when the page answers or fails. **Stop** keeps the page you were on. **Retry** asks for the same address again. While a form is on its way there is only **Stop**. If a page came from a form, **Reload**, **Hard Reload** and going back to it can send the form again, so on macOS Ruca first asks and names the site. In the separate window on Linux, **Reload** in the page’s own menu sends it again without asking. In the separate window, on Linux and Windows, the title says that the first page **has not loaded yet**. There is no such notice for the pages you go on to there, nor in a separate window on macOS.

**Settings → General → Browser → Default home page** opens a page of your choice in new browser tabs. **Browser Settings…** in the Browser menu, or beside **Open browser window** on Linux and Windows, leads there. Enter a web address without a user name or password, and choose **Save**. Leave it blank for an empty tab. The address is selected in a new tab, so you can type another one at once. On Linux and Windows it only stands ready in the address field, and <kbd>Enter</kbd> opens it. Links, pop-ups, duplicated tabs and the tabs of your last session keep their own pages.

While you type an address, Ruca lists matching pages you have seen since it started, the workspace’s other browser tabs and its local development servers. The first row says what Enter does: open an address or search for the words. Enter always goes to what the field shows.

- <kbd>↑</kbd> and <kbd>↓</kbd> put a row’s address in the field. With the list closed, they open it. In a field that still has the page’s own address, they show the last pages.
- The start of a site or address you have opened before is completed in the field. Keep typing to replace the added part, or press <kbd>Backspace</kbd> to remove it.
- <kbd>Esc</kbd> closes the list and brings back what you typed. Press it again to leave the field.
- Click a row to open it in this tab, or hold a modifier key such as <kbd>⌘</kbd> or <kbd>Ctrl</kbd>, or use the middle button, to open it in a new one.
- On macOS, a page that is open in another tab of the workspace has **Switch to tab**. Click it, or press <kbd>Tab</kbd> and then <kbd>Enter</kbd>. The page hides while the list is open.

The list needs no network and writes nothing to disk. Ruca forgets the pages when it closes. It leaves out local previews, addresses with a user name or password, and addresses whose path looks like it holds a token. When the part after the path looks like it holds a token, a sign-in code or a signature, only the address up to there is offered. Pages are offered in every project of the window, tabs and servers only in their own workspace. Linux and Windows know the addresses you opened from Ruca, not the pages you went on to in the separate window.

Hover over a top-level link in an embedded macOS page or New Tab to see its destination at the bottom. To open the active HTTP or HTTPS page outside Ruca, use **Open Page In Default Browser** at the bottom of the sidebar. This uses the loaded address even if you are typing a new one.

Open a saved HTML file from Explorer or its tab menu to preview it in a browser tab. A local preview reads approved files from its workspace and is not restored as a file grant on restart. Save edits to see the new version. **Settings → General → Browser → Free inactive browser tabs** is off by default. When enabled, it can release untouched web pages after 1–168 hours out of view. Reopening reloads the address and may lose private page state. Local previews, forms and media are excluded.

When a page opens an alert, a question or a prompt, the dialog covers that page only. The page stands still until you answer. If a page keeps asking, choose **Don’t let this page open more dialogs**. Linux and Windows show the dialogs of their own web view.

A file that a page downloads goes to your **Downloads** folder, under a free name if one is taken. The list of downloads has **Show** and **Open** for each file. It has no progress and no way to stop a download. Up to 8 files download at once, and one page can save 100. A local preview cannot download.

The **Browser menu** (…) also has these for the embedded macOS page:

- **Zoom in** and **Zoom out** apply to the site, and **Fit to Width** narrows a wide page to the tab. Both last until Ruca closes. **Settings → General → Browser → Default zoom** sets the zoom for the other sites.
- **Viewport Size** shows the page at the size of another device.
- **Annotate, grab or draw** in the toolbar picks elements of the page or draws on a picture of it. Add notes, then send them to an agent. This needs macOS 11 or later.
- Drop files from Explorer on a page to upload them. The page gets copies and does not learn where your workspace is.

Choose **Open in a window** to use a separate native WebView. Linux and Windows always use a separate window. Both modes use private browsing. Linux builds require the WebKitGTK 4.1 development packages. Windows requires the WebView2 Runtime.

### Agent chat

In **Chat**, expand a turn to see how long the agent worked, which files it read and edited, and which commands it ran. The **Agents** sidebar lists the workspace’s conversations and searches their contents. Choose **Reply** to quote a message.

To quote only a part, select text in the chat: in a reply, your own message, what a tool printed, a plan or a question. **Add to chat** appears above the selection. It puts the text as a quote at the end of what is in the message box and sends nothing. The menu of a right-click on the selection has **Add to chat** and **Copy** too, and Command+Shift+A on Mac or Ctrl+Shift+A on Windows and Linux adds it without the pointer. You can add several quotes one after the other. The quote has the text as it is shown, without Markdown signs such as ** and without the bullets and numbers of a list, and the cells of a table are separated by tabs. Hidden characters are removed, which Ruca says. One selection adds up to 32 KiB. New output does not move the view while text is selected. When the selection is gone, the view goes on from the newest output, unless you scrolled away from it. A selection ends when its first or last words are scrolled out of the window, or with Escape, which then does not stop a running turn. One that goes over two chats side by side cannot be added. In a group, the quote goes into the message to the group, and a name in it asks nobody for an answer.

A step's line shows what the agent did, in one row. Point at it to see a command that has more lines or is too long for the row, up to 24 rows of it, or the path of a file from the workspace, in full if the file is elsewhere. The line ends with … if the command goes on. A search says what it looked for and in which folder, a command where it ran if that is another folder and the agent told it, and a tool of an MCP server names its server. Click a file's name to open it in the editor, at the line where the agent began to read if the agent told it. **Command** or **Details** below the line unfolds all of it, which you can select or copy. If the tool printed something, the text stands above it, under **Command and output** or **Output**. Ruca keeps the first 8,192 characters of a command, and once the commands of a turn take more than 512 KiB, the first 1,024 of the older long ones. It says when the rest is missing. Of steps from an earlier version of Ruca, only the first line of a command and the name of a file that was read are known. Hidden characters, such as marks that reverse the direction of text, appear as their codes, for example ⟨U+202E⟩.

The line of an edit unfolds to the lines it changed. Codex tells them only in the turns that take messages, see **Steer** below; in others the line names the file. Ruca keeps the first 8,192 characters of an edit's changes, and once those of a turn take more than 512 KiB, the first 1,024 of the older long ones. The line then says **Diff truncated**. Codex tells all of a file that it deletes. If that takes more than 32 MiB, the chat only says that something was too long to show.

**Output** below a tool's line opens what the tool printed. A long output scrolls in a box of its own, with the wheel or, once you click the box or reach it with Tab, with the arrows, Page Up, Page Down, Home and End. The output of a tool that failed opens at its end, where the error usually stands. **Copy output** copies all that is kept of it. Colors and other control codes of a terminal are left out.

Ruca keeps the output with the chat in its private database, up to 2 MiB each. Of a longer one it keeps the first 512 KiB and the last 1.5 MiB, and says how much there was. All long outputs together take up to 256 MiB; then the oldest go, except for their first 4,096 characters. Only that start is kept too while the disk has less than about 300 MB free, and in chats from an earlier Ruca. The box says when the rest is missing. Rewind removes the outputs of the turns it takes back once it can no longer be undone, except those that a fork of the chat still shows. Find in chat does not search outputs. Agents shorten some outputs themselves. Claude and OpenCode save a long one in a file of their own, which Ruca reads as the tool ends, but Claude cuts the long output of a failed command before anybody else gets it.

A whole HTML page in a code block of a reply has **Code** and **Preview** above it. The preview shows the text of the page: headings, lists, and tables as rows with a line between the cells. No script runs, nothing is loaded from the network or the disk, and links do nothing. Colors, layout, pictures and form fields are missing. To see a page as it is meant to look, have the agent save it as a file and open that in Ruca's browser.

With the keyboard, Shift+Tab from the message box reaches the messages; in a list or code block it first takes away the indent. The up and down arrows go from one to the next, and Home and End to the first one loaded and to the end of the chat. The marked message shows its buttons: Tab goes through them and then on to the message box. On the message itself, Shift+F10 opens the menu that a right-click opens, with **Rewind to here**. Page Up, Page Down and Space scroll. New output does not move the view while an earlier message is marked. Escape returns to the message box, and so does typing, also with an input method. A group's chat works the same, without the menu.

When an agent asks you something, its card waits above the message box, and you can answer it with the keyboard. A new card takes the keyboard by itself only if nothing else has it. While you write in the message box, in an editor or in a terminal, it stays there. Shift+Tab goes from the message box to the card, and a click in a question brings the keyboard to it too. The card then has a stronger edge, and its last line names the keys:

- In a question, 1 to 9 pick the option with that number, or take the choice back. The up and down arrows go through the options and the answer field, where Space picks. The left and right arrows go to the other questions of the card.
- Once you pick the only answer of a question, the next question comes by itself after a moment, and after the last one the answer is sent. That also happens with a click. It does not when several answers can be picked, when the options have previews to compare, or while a file is still loading. Then press Enter on the card. Enter in the answer field goes on as well.
- Permission requests, plans and the forms and pages of MCP servers have no such keys. Press Tab to go to **Allow** or another button, then Enter. Enter on the card itself allows nothing. In the field for what the agent should do instead, Enter sends what you wrote with the refusal. In a form, Enter in a text field goes to the next field, and submits in the last one.
- Escape goes back to the message box. It does not stop the turn.

Words that you type while the keyboard is on a card go to the message box. They never press a button, and an Enter right after them does not send them: press it again after half a second. If the card goes away while you write in one of its fields, the rest goes nowhere until you pause.

A key that was already held down does nothing on a card. Neither does one pressed in the half second after a card came or after you returned to the window, nor the rest of what you were typing then. When you return, the keyboard is on the card itself and not on one of its buttons. The second press of a double Enter does nothing either.

**Your messages** in the bar above the chat lists everything you wrote in it, with the time and the start of the reply, the newest at the end. The filter searches the whole text of all of them. Choose a message to go to it. Ruca loads that part of the chat first if it is not there yet. What an automation, a bot or another agent sent is not listed, and neither is what Ruca itself sends to continue or compact a chat.

Pick a model and, in a Codex, Claude or Copilot chat, a reasoning effort. Codex and Copilot have one only for a model you chose. **Chat settings** controls the text size and width. The font, contrast and line height are in **Settings → Appearance**. **Ask for approval**, **Accept edits**, and **Full access** map to the agent’s own permission settings. New chats start with **Full access**, where the agent does not ask for permission. Choose another default in **Settings → Chat → Permissions for new chats**. OpenCode chats have none of these modes: a message sent from the desktop to OpenCode 1.4 or a later 1.x waits for you to choose **Allow** or **Deny** when OpenCode’s own settings ask, or to answer its questions. You can write what it should do instead and choose **Deny and send**. OpenCode ends its turn when you dismiss a question, or deny one of several requests that wait. It reads what you wrote with your next message. Other versions do not ask in Ruca. If a turn is interrupted, **Continue** can resume the latest eligible thread while keeping your unsent draft.

Gemini chats ask in the same way from Gemini CLI 0.68.0 on: in **Ask for approval** and **Accept edits**, a message sent from the desktop waits for you to choose **Allow** or **Deny**. Gemini decides what needs that; it reads files and runs a few harmless commands, such as `ls`, without asking. In both modes Gemini itself refuses the subagents it would have to ask about, such as its generalist, and the step says so; they work with **Full access**. Some messages still go to Gemini in a way in which it cannot ask: all of them while Gemini's sandbox is on, while you or an extension have set up `BeforeTool` or `AfterTool` hooks, or with an older Gemini, and each one that begins with `/` or `$`, so that your own commands work. So do all after the first one of a chat if you only set a key such as `GEMINI_API_KEY` and never chose in `gemini` how to sign in. Gemini then refuses what needs your approval, and a line under the message says why. If Gemini does not trust the folder, messages fail until you run `gemini` there once and trust it. A message with pictures needs neither the later version nor, in **Ask for approval**, that trust, but it fails while the sandbox is on or there are such hooks, since Gemini would not run them.

The effort menu of a Claude chat shows the levels that Claude Code names for the model. An effort needs Claude Code 2.1.38 or later; an earlier one answers with its own. If `CLAUDE_CODE_EFFORT_LEVEL` is set in Claude's own settings, Claude uses that instead of your choice. In the same menu you can turn on **Fast mode** for a model you chose, if Claude Code has it for that model. It can cost more: on a Claude plan it draws from usage credits, even if the plan has usage left. It is off until you turn it on. Both apply from the next message, and go back to the default when you choose another model. A Claude bot can start its new chats with them, those of its automations and groups included: choose **Reasoning** in the bot's editor. If you turn **Fast mode** off there, it also ends in the bot's groups. The chats the bot already has elsewhere keep theirs. Ruca does not change Claude's own settings.

What you type or paste while nothing has the keyboard goes into the message box of the chat in front, also with an input method, and so do a pasted picture and copied files. Backspace and Delete only bring the keyboard there. While an agent's card waits, the digits do not go there, and Enter does not send what you type this way until you pause for half a second. Nothing goes there while you edit a queued message in its row. In a terminal that you **Continue in chat**, click the message box first. A field, a terminal, an editor, a menu, a dialog, the file tree or a list that has the keyboard keeps it.

In an empty message box, the up arrow brings back your last message in this chat, and pressing it again goes to earlier ones, also those that are not loaded. The down arrow goes on to newer ones, and after the newest the box is empty again. In a message of several lines the arrows first move the cursor to its first or last line. Nothing is sent. The box counts as empty only without pictures, files and text, so a message you have begun is never replaced; once you edit a message that came back, it stays as well. Only your words come back: attach pictures and files again, and choose **Reply** again for a quote. A chat you mentioned is mentioned again, and a command stands in the box and runs once you press Enter. Messages that an automation, a bot or another agent sent are left out. A group's message box does not bring messages back.

Type `/` at the start of a message to see the commands for this chat, such as `/new`, `/model`, `/effort`, `/permissions`, `/clear`, `/goal` and `/resume`. In a Claude or Codex chat, `/fork` forks it from its latest reply. `/btw` with a question [asks it in a side chat](#side-chats). In a Claude chat, `/plan` switches to Plan mode: Claude shows a plan and changes nothing until you approve it. The list also has what the chat's agent itself can be asked for in this workspace, [see below](#skills-and-your-own-commands). A `/` after other words lists the skills alone. The best match is marked: Enter chooses it and runs a command that stands alone, Tab and a click only write it out. So does Enter with Claude's own commands, such as `/compact`, and with `/clear` unless you typed the beginning of its name: press it again to go on. Escape closes the list until you begin another word.

While Claude is working on a message from the desktop, **Steer** puts another one into the same turn. Codex takes one in **Ask for approval** and **Accept edits** when the message came from the desktop, and in **Full access** whoever started the turn. The agent reads it after the tool that is running, or after its reply. One it did not read returns to the queue. In **Full access** this needs Codex 0.180.0 or later. With an earlier one, in a chat with **Agent settings**, in the chat of an automation with extra arguments, and if Codex signs in with `CODEX_API_KEY`, a message waits for the end of the turn.

An MCP server that Claude or Codex uses can ask you for something while the agent works on a message from the desktop. With Codex this needs **Ask for approval** or **Accept edits**; with Claude any mode does. A card over the composer names the server and waits for you, also when you close the window and come back.

- **A form** shows the server's fields with their limits. **Submit** sends it once every field fits. Ruca does not keep what you entered in the chat, but the server gets it, so do not enter passwords or keys.
- **A page** shows the site and the full address. Your browser opens it only when you choose **Open page**. Ruca offers only `https` addresses, and `http` ones on this computer. If a server tells Claude that the page is done before you opened it, the card says so and offers **Continue** instead.

**Decline** tells the server no. **Dismiss** closes the card without a decision. The card also goes away when the server's tool ends, when the server takes the request back from Claude, or when the turn is over. If Ruca cannot show a request in full, it declines it and the chat says why. When Codex itself wants to use a server's tool, the card asks you to **Allow** or **Deny** that one call. Nobody can answer in a turn that was started another way, such as by a bot or an automation, so Claude tells the server there that the request was cancelled.

In the same Claude turns a subagent that is running has a **Stop** button, in its row and in the list of running subagents. It stops that subagent only: the turn and the other subagents go on, and so do background subagents that the stopped one had started.

A subagent's row opens to what it did, live, in these turns, in those of Codex that take messages, and in the messages you send from the desktop to OpenCode 1.4 or a later 1.x. There a running subagent has the same **Stop** button. With Codex, subagents that the stopped one had started go on, and the agent can keep waiting for the stopped one until its own time limit. With OpenCode they stop with it. Elsewhere Codex and OpenCode report only a subagent's prompt and result.

The list also shows the commands, monitors and workflows that Claude runs in the background, and **Stop all** ends all of those and the subagents in it. When background work ends, Claude can go on with another reply in the same turn, which asks and takes messages like the first. A turn lasts until its background commands and workflows have ended, however long they run: if Claude started a server, stop the server there, or stop the turn, before the next queued message is sent. A monitor can be stopped until Claude has replied; Claude ends it by itself ten minutes after its last reply.

A subagent, command, monitor or workflow that failed stays in the list with its reason, also after its turn, until you choose **Clear**. **Clear failed** clears several. The list shows the four newest failures of the last four hours. A cleared one does not come back when you reopen the chat, and the transcript keeps it. What you stopped is not a failure.

The workers of an agent run stand first in the list of the chat whose agent created the run. Choose one to open its chat. **Stop** in its row ends that worker only: the other workers and the agent that coordinates them go on, and that agent reads that the owner stopped it when it next looks at the worker. Tasks that need the stopped one do not start. If the worker had already ended, Ruca says so and leaves its result as it is. **Copy error** in the row of a failed worker copies all it reported.

In a bot's chat, **Other chats** at the end of the list shows the tasks this chat handed to other bots, while they run. Choose one to open its chat; it is stopped there.

Stopping a turn, of any agent, also ends the commands and servers the agent started for it, even those it put in the background. The same happens when the turn fails or its agent crashes. On macOS and Linux, a command that an agent left running in the background when its turn completed goes on; stop it where you would stop any other program. Other chats and terminals that the agent opened through Ruca go on too.

Stop finds the programs a turn started. A program that detaches itself on purpose can get away from it and keep running. Stop is not a security boundary: do not count on it to contain a program you do not trust. If something still runs, look in **Ports** or your system's process list.

While the agent is working, choose **Queue** to save another message. **Send now** stops the displayed turn and moves that message to the front. **Pause queue** holds delivery across windows while the current turn continues. **Resume queue** lets delivery continue. Edit a queued message in place or choose **Clear all**. If another window changes the queue before you clear it, review the updated list and try again. To change the order, drag a message by the handle at its start, or reach the handle with Tab and press the Up and Down arrows. While a message is being edited in another window, the order stays as it is.

With **Settings → Chat → Queue follow-ups** on, Enter queues a message while the agent works. Command+Enter on macOS or Ctrl+Enter elsewhere sends one message into the running turn instead, where the agent can take it. With an empty message box it sends the first queued message now.

Gemini, OpenCode and Copilot take no messages while they work. With them Command+Enter or Ctrl+Enter is **Interrupt & send**, whatever that setting says. Ruca stops the turn and sends your message next, with its pictures, files and quote, before everything in the queue. The queue goes on after it. Hold Command or Ctrl for a moment and the send button turns into **Interrupt & send**, to click instead. What the agent has said and done so far stays; a request of it that waited for you is closed with the turn.

If the turn ends by itself in that moment, your message is sent all the same, unless the agent reached its usage limit: then it waits first in the queue. If the agent has begun another turn by then, that turn goes on, and your message is the next. If the agent cannot be stopped, Ruca says so and the message waits in the queue. Interrupting is not offered while the queue is paused, while the turn is already ending for another message, while you edit a queued message, or for a **Goal**: the key then queues the message like Enter. It does so too, and never stops the agent, in a turn of Claude or Codex that takes no messages, such as one that an automation started in Claude. There, choose **Send now** in the queue to stop the turn for a message.

While Ruca runs, the queue of a chat also goes on when you look at something else. The next message is sent after a turn that completed. If the turn failed, reached a usage limit, was stopped or ended because the agent was killed, the queue waits, on screen or not, and says why above its messages. **Resume queue** sends the first message, and the others follow it. **Send now** sends one of them first. You can also edit or delete them, or write something new: the queue goes on after that turn. What you queue after you pressed **Stop**, while the turn is still ending, is sent without waiting. Messages left over when Ruca was closed wait in the same way. If a chat continues by itself when its usage limit resets, its queue goes on after that. If a message could not be sent, or if you left a message in the middle of an edit, the queue waits until you open the chat.

When an agent waits before it asks its model again, the line of the running turn says why, for how long and which try comes next, such as **Rate limited · retrying in 12s (2/10)**, **Server busy** or **Request failed**. Point at it for the reason the agent gave. The turn goes on by itself. Claude, Codex and Gemini CLI 0.68.0 or later tell Ruca about it, and so does OpenCode 1.4 or a later 1.x in messages from the desktop. In other cases the line only says how long the agent has worked. It says that again too when the agent told nothing more for a minute after it was to ask again.

After a usage limit, choose **Auto-continue on reset** in the chat, or turn on **Settings → Chat → Resume chats when usage limits reset** for all chats. Ruca has to be open when the limit resets. If chats stopped because the computer restarted or an agent's process ended, Ruca offers **Resume** when it starts again. It does not send your prompts twice.

Choose **Attach images**, drop files or paste an image from the clipboard. Files that you copied in the Finder or another file manager are attached when you paste them, as if you had dropped them. Preview an image and add numbered notes before sending. Supported conversations accept up to four images totaling 8 MiB. See [chat, attachments, and profile upgrades](orca-ui-plan.md#chat-and-queued-images).

An image Codex generates appears with its reply, opens in the same preview and is kept with the chat, even if Codex's own file is deleted later. Generated PNG and JPEG images up to 8 MiB are kept, as long as the disk has about 300 MB free. Otherwise the step says why there is no preview and where Codex saved the file. An image that Codex, Claude, OpenCode or Gemini opens in the workspace appears below the steps of the turn and shows the file as it is now. For an image outside the workspace, the step only names the file.

An image that a tool returns, such as a screenshot from an MCP server, appears below the tool's step when you unfold the steps. This works in Claude, Codex, OpenCode and Copilot chats. Gemini only says that there was an image. The same PNG or JPEG format and 8 MiB limit apply. Ruca keeps the first 20 of these images in each turn, including those of its subagents, until the files in all your chats together take 1 GB. If an image is left out, the step says why. Unfold a subagent's row to see the images it generated, opened or got from its tools below their steps. Going back to an earlier message with Rewind removes the kept images of the turns it takes back, once it can no longer be undone.

Right-click an image in the chat, in the message box or in the preview for **Copy Image** and **Save Image As…**. The preview also has a button for each. The copy keeps its transparency, and of an animated image it is the first frame. Saving writes the file as the chat has it and suggests a name with the ending that fits the kind of image. Your notes are in neither. A picture from the web that you load in a reply has no such menu. If you choose a link, the image takes its place, and the file it leads to is not changed. For an image of the workspace that has changed or is gone since it was shown, Ruca says so and copies or saves nothing.

Choose **Attach files**, or drop or paste a document, then decide how to include it.

- **Use @reference** adds the workspace-relative path. An agent with file access can read the file at that location.
- **Review contents** shows the text. Choose **Include contents** to send that copy with the message and save it in chat history. An external file contributes its name and approved text. Check for sensitive information before including it.
- **Attach a copy** is for any file outside the workspace, such as a PDF, an archive, or a long log. When you send the message, the chat keeps a private copy, and the message tells the agent where that copy is. The agent opens it with its own tools and may read only the folder of this chat’s files in addition to what it could read before. Files can be up to 50 MB each. When the disk is nearly full, Ruca does not keep a copy and says so. If your own OpenCode settings deny or ask about files outside the workspace, they stay in force and the agent may be unable to open the copy. Deleting the message from the queue removes the copy, and so does rewinding the chat to before it, once that can no longer be undone. A copy whose message was never sent, because Ruca ended first, is removed after a day. A picture over 8 MiB is offered as a copy too.

A bot takes files and pictures too, also with the first message that you write to it in a new chat. In a group, **Attach a copy** is there for every file, also for one in the workspace, as a bot can work in another folder. Each bot that answers gets its own copy in its own chat of the room, and Ruca lets it into the folder of that chat only. Each copy takes twice the size of the file on the disk, as Ruca also stores the file with the chat. If one of them is still working or its agent is not installed, nothing is posted and no copy is kept. A message without words shows the names of its files. The copies stay with the bots' chats when you delete the group. **Hand to bot…**, the comments of an item and automations take text only.

Ruca checks the file again before sending. If it changed, review it again. Text attachments must be complete UTF-8 documents of at most 64 KiB each. Attach up to 16 files within the 128 KiB limit for the full message. Hidden characters in the text are removed, with a warning.

When an agent asks you a question in a chat, the answer can have files and pictures too. Choose the paper clip beside **Type your answer**, drop files on the chat, or paste a picture or copied files into the answer. A file can go with a choice or with your own words, or be the whole answer. Attach it before you choose, as the last choice sends the answer. It belongs to the question that is shown when you add it, and each question takes up to 10 files of up to 50 MB. The chat keeps a copy of each file, as with **Attach a copy**, and the answer tells the agent where that copy is. The agent opens it with its own tools, a picture as well. OpenCode may ask you first for access to it. A question that takes a choice only has no paper clip, and files you drop then go to your message. The forms of MCP servers take no files.

If the question ends before your answer is sent, because the turn stopped or it was answered in another window, what you wrote and attached stays above the message box. Choose **Add to message** to use it there, or close the notice to let go of it. A message takes up to 16 files: those there is no room for stay in the notice. Your draft and its attachments stay as they are. What you write and attach on a question is not kept when you quit Ruca.

Type @ to name a file or folder of the workspace, anywhere in the message. What you choose takes the place of the word at the cursor, and one Undo brings that word back. A few letters in their order are enough: `rdme` finds `README.md`. What you had open lately comes first, then the names that hold what you typed. Below those files, the picker lists the agents running in this workspace's terminals and its other open chats, each with what it is doing. Your message shows only the name. The agent also gets a command that prints the chat's last messages or the terminal's text. It runs the command under the chat's own permissions, so it may ask you first. A mention sends nothing to that chat or terminal. If the terminal has ended or the chat is gone when you send, the message stays in the composer and Ruca says why. A draft restored after a restart, or text copied to another chat, keeps the name as plain text, so pick it again. In a group, the list has its bots and `@everyone` instead.

A paste of 32 KiB or more becomes a **Pasted text** attachment beside the draft. Choose **Review contents** to read it. The full text is sent in the message. A paste that would exceed the 128 KiB limit stays in the draft, where you can shorten it. So does one made for a goal, which takes no attachments.

To recover unsent text between launches, enable **Settings → Chat → Remember unsent chat text**. The default is off. Ruca keeps up to 128 drafts of 64 KiB each in an unencrypted, private local database. Drafts expire after 30 days. Turning this off deletes the profile’s stored drafts and leaves the text in open composers.

Only text you type or paste is eligible. Attachments, reply selections, a draft with quotes from **Add to chat**, unfinished input-method composition and automatically generated prompts stay out of draft storage. Some recognizable credentials are filtered. Avoid typing secrets, since other sensitive text can still be saved.

To take back a message in a Claude or Codex chat, right-click it and choose **Rewind to here**. After you confirm, the message returns to the composer, everything after it leaves the chat, and the agent goes on from before it. The chat has to be idle, and its agent must still have its own record of the conversation.

To bring back what the rewind took away, choose **Undo rewind** in the line over the message box. The messages with their pictures and files are then in the chat as before, and the agent goes on from the last one. The message goes from the composer again, unless you changed it there. You can undo a rewind until the chat goes on: with the next message, another rewind or a cleared context. You can also do it after you closed the chat or Ruca, for 30 days at most, and a fork made in between changes nothing. Send or delete queued messages first. While it can be undone, what the rewind took away stays in Ruca’s private database, where no chat, search or export shows it. When the chat goes on or the 30 days are over, Ruca deletes for good what it kept. If you want something gone sooner, clear the context of the chat or send the next message. An undo can't be undone itself, but you can rewind again.

Files on disk stay as they are unless you tick **Also rewind workspace files**. The dialog lists each file with what happens to it: **Put back** gives it the content it had before that message, **Deleted** removes one that was made since, and **Brought back** returns one that is gone by now. Of a long list you see the first eight files, and **Show more** opens the rest. This undoes your own edits since then too. Files that were last changed while the chat was not working come first and in another color, because you, another chat, a program or an earlier rewind changed them last. If the agent’s last turn ended with a crash, Ruca does not know when, and takes later changes for the agent’s until you send the next message. If a file changes before you confirm, Ruca changes nothing and asks again with the new list. It looks at each file once more right before it replaces or deletes it.

If the files went back too, **Undo rewind** shows such a list as well before it changes them. It touches only the files that the rewind changed. Those that changed again since come first, and the undo takes those changes back too. Clear the box to undo the rewind of the chat alone. The files can come back in the cases in which they can go back, which the next paragraph lists.

Commits, branches, staged changes, stashes and unsaved text in open tabs stay, as do files that Git ignores, submodules, nested repositories, files over 10 MB, files or folders with access rules for single accounts (ACLs), and what other accounts on the computer can change: files they can write to, and all that is in a folder they can write to. Where the workspace folder itself or its Git data is like that, no files go back. On Windows, files never go back: only the chat does. Files that a rewind or its undo replaces or deletes are first copied to `rewind-files` in Ruca's profile, where they stay for 30 days. The notice afterwards opens that folder. The snapshots of each chat's last 30 messages are there too, and one for a rewind that can be undone. Agents run under your account and can read them, including files you have deleted since.

Ruca takes a snapshot of the chat's folder before each message of a Claude or Codex chat, and keeps those of a chat's last 30 messages in its profile. Your repository is only read. There is no snapshot for a folder without Git, with more than 100,000 files or with Ruca's profile inside, for messages from an earlier Ruca, or when taking it would hold up the message for more than 5 seconds. After two such messages in a row, Ruca tries again five minutes later. The dialog says why, and the chat can still go back alone. Files can't go back while another chat or agent works in the same folder.

- **Claude** — The turn before that message must have run in a Ruca that has this command, and Claude must not have summarized the conversation since.
- **Codex** — This needs Codex 0.180.0 or later. Your next message goes to a fork of the conversation, so Codex's own list shows both. If the fork fails, nothing is sent and you can send the message again. For a turn that ran in an earlier Ruca, the command works if Ruca can tell for certain which of Codex's turns it was.

In a Claude or Codex chat, `/mcp` shows how the MCP servers of the latest message are doing, as the agent reported them. Codex reports connections in the turns that take messages; in others it names only the servers it used.

To try something else without losing where you are, choose **Fork from this response** under a reply of a Claude or Codex chat. A new chat opens beside this one. It shows the conversation up to the end of that reply's turn, and its agent knows just as much. The chat you forked stays as it is, with its draft, its queue and a turn that is running. The line **Forked from …** in the new chat opens the original.

The new chat has the same model, effort, fast mode, permission mode, account and Plan mode, but no goal. If the context was cleared before that reply, the new chat starts after that. It has its own copies of the pictures and files in its messages, so they stay when you rewind the original, and forking needs room for them on the disk. There are no file snapshots for the turns that came along, so rewinding one of those takes back only the chat. Files in the workspace are not copied: both chats work in the same folder.

Forking has the same limits as **Rewind to here**: Claude must not have summarized the conversation after that reply or be doing so, also not before you send the first message in the new chat, and Codex must be 0.180.0 or later. If a reply can't be forked, Ruca says why and makes no chat. Chats with other agents, imported ones, and those of bots, groups, automations and agent runs can't be forked.

#### Skills and your own commands

The `/` list shows what the agent of the chat finds itself, from the project's folders and your own, with its description. It is read again each time the list opens. Choosing one only writes it into the message; you send it. The form is the one that agent understands:

| Agent | In the list | Written as |
| --- | --- | --- |
| Claude | Skills, your commands in `.claude/commands` of the project and of your home folder, and those of enabled plugins | `/name`, for a skill the name of its folder; a command in a subfolder is `/folder:name` |
| Codex | Skills | `$name`, or that name as a link to the skill's file if several skills have the name or Codex does not take it as it is |
| Copilot | Skills | `/name` |
| OpenCode | Skills | In words, as in "Use the name skill": in a chat OpenCode loads a skill that it is asked for, and reads a `/` command as text |
| Gemini | None, as Gemini runs no skill by name here | |

The hint a command gives for its argument stands behind its name. If two have the same name, the list says which file you get. With Claude yours in the home folder comes before the project's, and a skill before a command; a skill or command named like one of Claude's own, such as `/review`, takes its place, and the list says which file that is. One named like a command of Ruca's, such as `/plan`, is a row of its own: choose that row to send it to Claude. What is switched off, or not meant for you to call, is left out. So is a Claude skill with `paths`, which Claude knows only once it works on such a file, and a file behind a link that leads out of the repository or your home folder.

A message that begins with a command reaches the agent as one, also in a chat with a **Goal** and as the first message to a Claude bot. Claude is told the goal as well, except with `/compact`, `/context`, `/init` and `/review`. Copilot and Gemini are not told it with a message that begins with `/` and a word, also if that is no command, as in `/tmp is full`. If you **Steer** a message with a `$name` into a turn of Codex, Codex does not load the skill first: it is left to the agent to open it.

#### Side chats

To ask something on the side, write `/btw` and your question in the message box of a Claude or Codex chat, such as `/btw Why is this table needed?`. `/side` does the same. Ruca forks the chat from its latest finished reply, opens the new chat beside this one and asks the question there. You don't have to wait for the agent: this chat goes on, also in the middle of a turn, and its agent never learns of the question. Nor does the side chat know what the agent did since that reply. If the conversation was summarized with `/compact` after it, the side chat starts from the summary. The keyboard moves to the side chat unless you are already writing something else. If you went to another tab in the meantime, the side chat opens behind it.

Afterwards the side chat is a chat like any other fork. Go on there, or close its tab when you are done. **It may do all that the first chat may**, so its agent can change files in the same folder while the other one works. If it should only look, say so in the question, or choose **Plan** in a Claude chat before you ask. If you later choose **Rewind to here** in one of the two chats and let the files go back too, that also takes back what the other one's agent changed since that message.

Only text goes along: with pictures, files or long pasted text attached, Ruca asks you to remove them first. If you chose **Reply** on a message, or wrote quotes and an empty line over the command, the quote is part of the question. `/btw` alone opens a side chat without a question.

Your text stays in the message box until the side chat has it. If there is no finished reply yet, or the chat can't be forked, Ruca says why and sends nothing. If the agent then can't start, the side chat shows the reason and you can try again there. If Ruca is ended by force before the question goes out, it waits in the queue of the side chat, which is in the session history.

If a skill of yours is called `btw` or `side`, choose it from the list to use it; typed by hand, the command is Ruca's. Only the message box on the desktop has it, not the `ruca` command and not messages that wait in the queue.

### Project settings

Save sparse checkout presets in the project settings to use them in **Create workspace**. If Git cannot apply the preset, Ruca removes the new worktree again, and its new branch unless that changed or is in use by then, and says why. Ruca also saves changed project settings when you leave the page. If something is refused, open the page again to correct it. The settings also show the scripts of the repository and take local ones in their place, see [Project rules and scripts](#project-rules-and-scripts). [Deleting a workspace](#deleting-a-workspace) says when the archive script runs. If the page says that the formatter’s program is not the one that was chosen, **Save** chooses it as it is now. Until then Ruca does not run it. Group projects manually or choose **Import repositories from folder…** to group the repositories under one folder. On macOS, use the coffee cup in the status bar to keep the computer awake continuously or while an agent works. The screen can still turn off and lock meanwhile, unless you also turn on **Keep the screen on** there or in **Settings → Agents**. With **Agent**, both end when the agents are done. Nothing is kept awake after you turn it off or Ruca ends.

#### A folder of its own for new worktrees

**Worktree location** in the project settings decides where new worktrees of this project go. Type a folder or choose **Browse**, check the line **New worktrees go to**, and save. Without one, they go to the workspace directory of the settings or to Ruca's data directory. **Use global** empties the field.

- In a folder outside the project, Ruca makes one with the project's name, so several projects can share it. For the project `app`, `~/trees` gives `~/trees/app/<branch>`. **Folder per project** in the general settings does not change that.
- A relative path starts at the project. In a folder inside the project, such as `.ruca/worktrees`, worktrees lie directly. If that folder is empty, Ruca puts a `.gitignore` into it, so that Git leaves the worktrees out of the project.
- If a folder with the name of the branch is there already, the new one gets a number, as in `fix-2`. **Fork Agent Session** and paired clients say that the name is taken.
- Existing worktrees stay where they are. Ruca lists them and deletes them as before.
- Ruca refuses a folder it cannot write to and one that would put worktrees into its own data, into Git's, straight into a repository, or inside another project or worktree. If you keep repositories in `~/code`, choose `~/code/trees` rather than `~/code`, where `~/code/app` is the repository itself.
- The page warns about temporary folders and those of a cloud service. Ruca knows the latter only by their name, not when a service keeps your Documents folder in step.
- If the folder is on a disk that is not connected, no worktree is made and the message says so. The same goes for a folder you deleted, unless it is in the project or was given as a relative path. Ruca cannot tell for a mount point that stays behind as an empty folder.
- A worktree that Git knows and whose folder is not there counts as if it were, as its disk may only be away. If the folder is gone for good, click the worktree’s **Missing** row in the sidebar, or run `git worktree remove <folder>` in the project. That also drops what was staged there and commits that are on no branch. The message names the folder, and what else to do if the worktree is locked or something else is in its place by now.

All ways to create a worktree use this folder: **New workspace**, **Fork Agent Session**, automations, the CLI and paired clients. A destination you type in the form comes first. A running host with a grant to create a worktree has to be restarted after a change. With the CLI, use `ruca repo settings --repo <project> worktree-folder [<folder>]`, or `--clear`. An earlier Ruca does not know this setting and drops it when it saves the project list.

`ruca worktree archive-checkout` and removal by a paired client move the checkout into Ruca's data directory for a while. They need the folder to be on the same disk.

#### Keep a fork up to date

If the project has the remotes `origin` and `upstream`, and `upstream` is another repository on GitHub.com, the project settings show **Keep fork up to date**. **Sync now** asks first, then fetches the default branch of upstream and pushes its new commits to the same branch of origin. A notice says what came of it.

- Only a fast-forward is pushed. If the fork's branch has commits that upstream does not have, nothing changes. If somebody pushes to it at the same moment, the push is refused and their commits stay.
- Your local branches, files and uncommitted changes stay as they are, whatever is checked out. Pull to get the new commits.
- If upstream has renamed its default branch and the fork has none of that name, nothing is pushed. Create or rename the branch of the fork first.
- If GitHub refuses the push, for example for a protected branch, the notice says so and the fork stays as it was. As with any push, a `pre-push` hook of the repository runs first.
- If upstream and origin together take longer than 60 seconds, Ruca stops and says how far it got. Nothing is lost, and you can try again.

`ruca git fork-sync --expected-upstream <owner>/<repository>` does the same without asking and without a time limit.

#### Icon, setup and agents

Choose **Project icon** in project settings to use initials, an emoji, a color or a PNG up to 4 MiB. Ruca saves a small thumbnail in the profile. Click the project mark in the sidebar for its path and workspace count.

Under **Setup script**, choose **Repository script** or **Local script**. **Find setup suggestions** inspects project configuration without executing commands. Review a suggestion before choosing **Use as local script**. **Ask each time** leaves the script off until you choose Run setup. **Always for this script** remembers the exact reviewed text. **Never** suppresses setup. Local scripts and remembered approvals are stored as text in the desktop profile. Keep secrets out of them. On POSIX hosts, clear **Wait before agent** to run setup in its own terminal alongside the agent. The form for a new workspace has the same option. The script gets the same variables as an [archive script](#deleting-a-workspace), such as `ORCA_ROOT_PATH`. `ruca worktree create` runs no setup script.

#### Project rules and scripts

A project's page in Settings holds what this project does differently. The search in Settings finds each of these rows for every project, and Jump finds those of the open one.

- **Source Control AI** sets the agent, its model, the custom command and the instructions of each action. Each is **As in general settings**, which the page shows, or the project's own. If a project has another agent than the general settings, it uses that agent's own model until you enter one. In a workspace over several repositories, each repository's changes use the rules of its own project. A commit message for all of them, and the names of chats, go by the project of the workspace. Bots always use the general settings.
- **Pull request defaults** does the same for **Draft by default** and **Open pull request after creation**.
- **Archive script** offers the **Repository script** or a **Local script**, as **Setup script** does. **Always for this script** ticks it in the dialog that deletes a workspace, while its text stays the same.
- **Custom GitHub issue command** runs in a workspace that you create from a GitHub or GitLab issue, in a terminal of its own beside the agent and the setup. The page shows whether it comes from `.orca/issue-command` or `orca.yaml` in the repository. A **Local command** takes its place; it is the one that `ruca repo settings` and paired devices can set. `{{artifact_url}}` stands for the issue's address and `{{issue}}` for its number. The issue's title and text never go into it. The form for the new workspace shows the command under **Advanced**, and it runs only if you turn on **Run issue command**. **Always trust this command** turns that on in later forms while the command stays the same. If the issue's address has characters that a shell could take for more than text, the command does not run and the form says so. It needs macOS or Linux.
- **Folder group setup** is on the page of each project in a group with a folder. It chooses the script in the `orca.yaml` of that folder, a local one, or both after each other. The dialog for a new folder workspace of the group shows it, and it runs in the group's folder, which the dialog names, if you turn on **Run setup** there. The group keeps the script, so the CLI and paired devices see it, but a text you did not review on this computer is asked about again.

Where a script or command is shown, a character that would hide something shows as its code, such as `⟨U+202E⟩`.

Removing a project in the app also removes its rules, its local scripts and what you trusted. If the CLI removes it, what you trusted ends when the app next reads its projects. They belong to the project's folder: a second clone has its own, and a folder that was renamed and added again starts without them.

**MCP configs** in project settings lists the servers in `.mcp.json`, `.cursor/mcp.json`, `.claude.json` and `.claude/mcp.json`, for the open workspace if it belongs to the project. It shows the program or host and only the names of environment variables and headers. Linked files are not read. If there is no config, choose **Add MCP config** twice to create an empty `.mcp.json`.

On macOS and Linux, Ruca marks a workspace as trusted just before Claude Code or Codex starts in a terminal there, so the agent does not ask and loads the project's own settings and hooks. To be asked instead, choose **Let agents ask** under **Agent folder trust** in the project settings. This covers the project's worktrees too. **Settings → Agents → Automatically trust folders for agents** turns it off for all projects. Neither takes back trust the agent already has. Ruca never marks a folder outside your projects, your home folder or a folder above it.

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

In **Settings**, choose **Install theme pack…** to select a theme pack directory in the upstream `orca-plugin.json` v2 format, then apply a theme from **Theme**. The VS Code default themes and the GitHub themes come with Ruca. Turn them off under **Settings → Plugins**; they cannot be removed. A plugin's page there lists what it adds, with a button to use each theme or run each command while the plugin is on. Ruca stores installed packs and the selection in its profile. The CLI commands are `ruca plugin install --path <directory>`, `ruca theme list`, and `ruca theme use --id <pack>/<theme>`. To add a plugin that runs code, choose **Add plugin from a folder…** in **Settings → Plugins**, or install it from the CLI. It comes in turned off. **Review** shows what it can access before you choose **Enable plugin**. An enabled plugin can run its commands and events and has private storage. [Plugin commands and permissions](../crates/ruca-cli/README.md)

## Terminal, chat, and bots

### Terminal application on macOS

In **Settings → Terminal → Terminal application**, choose **Ruca (built-in)** or an installed app. The picker recognizes Terminal.app, iTerm2, Ghostty, WezTerm, Warp, kitty, and Alacritty. Ruca uses its built-in terminal by default. If an app becomes unavailable, choose another app here.

Command+T, **New Terminal** in the **+** menu, and blank shells from the workspace landing page, agent picker and session history open the selected app at the workspace folder. **Open in Terminal** in Explorer uses the folder you clicked. External apps manage their own windows, shell settings, and history. To start in the requested folder, Ruca launches Ghostty with window restoration disabled and kitty with its startup session disabled. These options apply to that launch only. Startup shells, split panes, agents and restored sessions stay inside Ruca. **Terminal shell** and **Shell arguments** configure Ruca's own shells.

### Panes and tabs

In Explorer, right-click a folder and choose **Open in Terminal**. With Ruca’s built-in terminal, this starts your configured shell in that folder, using the same **Shell arguments** as **New Terminal**. If the shell is unavailable, check **Settings → Terminal**.

After saving a quick command, use its button on the tab strip to open a fresh built-in terminal in that group. Turn off **Append Enter** to review the command before running it. Agent prompts open the launch picker for review. Each group remembers its own recent command. The arrow beside the button lists all of them. With two or more, type there to search their names and texts, choose with the arrow keys and press Enter. **Settings → Quick Commands** has the same search.

Use **Move Tab to Split** to place a second group on the left, right, top or bottom. Each group has a tab strip and remembers its selection. A strip with more tabs than fit scrolls with the mouse wheel, sideways with a trackpad, and by itself while you hold a dragged tab at one of its ends. Press Escape during a drag to leave the tab where it was. With the built-in terminal, press Command+T on macOS or Ctrl+T elsewhere to start a terminal in the active group. Clicking <kbd>+</kbd> targets the group you clicked, even if the keyboard was in the other group.

Press Escape to cancel the menu. Focus returns to the same <kbd>+</kbd> button and both groups keep their selected tabs. Press Enter to reopen the menu, then press Enter again with an empty search to start a terminal.

Double-click a terminal or standalone chat tab to edit its title. Press Enter or click away to save, or Escape to cancel. Clear the title to restore automatic naming. A terminal where Claude Code runs is then named after the conversation it has open, also when you started it by hand in a shell, once you go to another conversation in it, and after Ruca was restarted. On macOS and Linux, **Agent status hooks** in Settings tell Ruca which conversation that is. On macOS, Command+R edits the active tab. A terminal pane’s **Set Title…** action only affects that pane. A preview file becomes permanent on the first double-click. Double-click its title again to rename the file.

Use **Split terminal right** or **Split terminal down** for multiple shells in one tab. The new pane starts in the directory reported by the shell, when available. Even if that directory is another project's root, the pane stays in its original workspace. Reopening the other project won't add a second copy of the same live session.

Drag a divider to resize panes or tab groups. With the keyboard on a divider or on the right sidebar's edge (Tab reaches them), the arrow keys move it, Shift moves it further, and Home and End take it to its ends. Ruca restores the proportions, active pane and expanded state after a restart. If the window is too small, Ruca limits the size until more space is available. The pane menu can expand a pane, equalize pane sizes, clear the terminal or rename it. Each of these [can have keys](#settings). **Show Beside** keeps a second tab visible without moving it to a separate group.

When you switch back to a chat, you can continue typing at the previous cursor position. Finish composing a character in the terminal before switching panes if you want to keep it. Ruca cancels unfinished terminal input when the pane loses focus.

Reopen a closed tab with Command+Shift+T on macOS or Ctrl+Shift+T elsewhere. Reopening a closed terminal starts a fresh shell. Its previous command and output stay out of the new shell. [Settings and tab workflows](orca-ui-plan.md#settings-and-tab-workflows)

A busy pane asks for confirmation before closing. Cancel returns to the same pane. **Stop and close** or **Stop agent** affects the selected session. A program that detached itself can go on, as described for [Stop in a chat](#agent-chat). If a full-screen program left the cursor hidden or the mouse in application mode, choose **Reset Terminal** to recover the normal grid while keeping the shell and scrollback. For an older worker, the reset applies to the current view only.

**Copy Tab ID** copies a structured reference. In a pane’s menu, **Copy Terminal ID** identifies its PTY and **Copy Pane ID** identifies that pane within its tab. **Copy Session ID** appears when Continue in CLI supplied a verified provider session ID. **Copy Context** copies a bounded tail of rendered output, including up to 800 rows of history. Check for private text before sharing.

### Terminal fonts and colors

In **Settings → Terminal**, leave **Font family** empty for JetBrains Mono or choose an installed font such as Fira Code. **Font weight** lists the weights that the font comes in. **Font ligatures** defaults to **Auto** for supported coding families. Choose **On** to try another font’s OpenType substitutions or **Off** to draw operators separately. The preview uses the same grid as the terminal. Copying or editing `=>` still operates on two characters.

The bundled Symbols Nerd Font Mono supplies missing prompt icons, including Apple, Linux and the clock. In Powerlevel10k, the **os_icon** segment follows the operating system of the shell. Its position depends on the left and right prompt element lists in your Powerlevel10k configuration. The **time** segment has its own clock icon. A remote shell may show a different operating system.

Open a fresh terminal after updating Ruca to pick up its color environment. The built-in terminal advertises xterm-256color and true color. If Claude or Codex still opens in monochrome, check whether your shell startup files or the tool’s own settings disable color. External terminal applications use their own profiles.

**Import from Ghostty** and **Import from Kitty** under **Terminal themes** read the configuration of these terminals: the theme and colors, font, text size, cursor and padding, and some more that Ruca has a setting for, such as the line height. Ruca follows the files that a configuration includes, but runs nothing that it names. You first see what would change and what cannot be taken over. Nothing changes before you choose **Apply changes**. A Ghostty theme is looked for by its name in Ghostty's theme folders, not at a path. **Import from Warp** adds the themes in Warp's folder to the lists of themes.

**Color contrast** under **Rendering** makes text readable that is too close to its background, such as white on a light theme. **Automatic** aims for 4.5:1 on a light background and 3:1 on a dark one, and dim text needs half. **Off** keeps the colors a program chose, and **Custom** takes a target from 1.1 to 21. Backgrounds, the cursor, selected text, search matches and characters that draw lines, blocks or Powerline separators keep their colors. **Bold text in bright colors** draws bold text in the bright version of the eight base colors. If you used Ruca before it had these settings, both start off, and so does **Trim indentation on copy**. In a new profile they start on.

A program can ask the terminal for its colors, as Neovim, `delta` and `bat` do to choose between a light and a dark theme. Ruca answers with the colors of the pane’s theme, and tells a program that follows them when they change. It also tells a program that asks for it when its pane gets or loses the keyboard. Only a program that reads its keys one by one is told, and not the shell that the terminal started with: what a file shown with `cat` asks for would end up at its prompt. On Windows, programs are told neither.

The cursor has the shape and blinking you chose under **Settings → Terminal**, until a program such as Vim or a Zsh prompt asks for a block, a bar or an underline. When that program ends without giving the shape back, the next output brings yours back; on Windows, **Reset Terminal** does. In a pane without the keyboard the cursor stands still and a block is an outline.

**Settings → Terminal → Scrollback rows** applies immediately to all Ruca panes. Choose 5k, 10k, 25k, 50k or **Custom**. Commit a custom value from 1,000 to 50,000 with Enter or by moving focus. Lowering the limit discards older rows in the view. Raising it provides room for future output.

Drag past the top or bottom edge of a terminal to scroll and go on selecting. Shift+click extends the selection to where you click, or selects from the place you clicked before. The selection stays when you scroll with the wheel, and **Select All** includes the scrollback. A copy joins wrapped lines and leaves out blanks at the end of a line. When the pane's width changes, wrapped lines are laid out again; full-screen programs draw their own screen. A program can copy up to 768 KiB of text to the clipboard. If it tries to copy more, Ruca shows a notice and the clipboard stays as it was.

**Trim indentation on copy** removes the spaces that all selected lines start with, and keeps the indentation of the lines against each other. It applies to copies, not to **Add to chat**.

Use the terminal’s **Paste** action, or Command+V on macOS, to insert a clipboard image. Ruca inserts a quoted path to a private PNG and displays a preview. Clipboard text takes priority when both formats are present. Removing the preview leaves the file available until the pane closes. On Windows and Linux, clipboard support depends on the available image format and desktop clipboard service. You can also drop an image file into the terminal.

Files that you copied in the Finder or another file manager are pasted as their full paths, quoted for the shell and without pressing Enter, as when you drop them. A path with a control character in its name, such as a line break, is left out with a message. If the clipboard holds text that is not only the names of these files, the text is pasted. Files that another app copied can be pasted on macOS and Linux, here and in the other places that take them. Windows does not have this yet.

**Image previews in pane headers** in **Settings → Terminal** turns the previews off.

### Pictures in the terminal

Programs that print pictures, such as `chafa`, `timg`, `yazi` or `kitten icat`, show them in the pane. Ruca understands Sixel, the inline images of iTerm2 (PNG, JPEG, GIF and WebP), and kitty's graphics protocol. A picture scrolls into the history with the text around it, and goes when its place is cleared or written over. An animation shows its first frame. Selecting and copying take only the text.

A program has to send the picture itself. If it prints the name of a file instead, as kitty's protocol also allows, Ruca neither reads nor deletes that file, and tells the program so. A picture can have up to 8 million pixels and 8 MiB. Each pane keeps 32 MB of pictures, and the oldest ones go first. The 4 MiB of output that Ruca keeps of a pane also hold its pictures, so an older or very large one may be missing after a restart.

On Windows, the system's console has to let pictures through, which older versions do not. Ruca does not answer there when a program asks whether it can show them, so the program may need to be told, for example with `chafa -f sixel`.

**Settings → Terminal → Inline images** turns this off. Pictures then disappear from all panes and new ones are left out. Programs that are already running may only notice when they start again.

### Terminal scrolling and pointer

There are three speeds under **Settings → Terminal → Scroll speed**. **Normal scroll speed** is for the output a pane keeps, and for full-screen programs that do not use the mouse and get arrow keys instead. **Fast scroll speed** multiplies it while you hold Option on macOS or Alt elsewhere. **TUI scroll speed** is for programs that take the mouse themselves. Hold Shift to scroll the pane instead of such a program. A notch of a mouse wheel moves whole rows, and the small steps of a trackpad add up to rows. **Reset** brings back all three.

**Scroll to bottom on input** is on by default. Typing, pasting, dropping a file or running a quick command in a pane you have scrolled up takes you back to the newest output. Copying does not, and neither does text that `ruca terminal send` types there. Turned off, the pane stays where you read.

With **Focus follows mouse**, the keyboard goes to the terminal pane you move the pointer into, also in the other tab group. It moves only from one terminal to another: a text field, a list, a menu or a dialog keeps it, and so does a terminal with an unfinished Korean, Japanese or Chinese character. It stays where it is while you hold a mouse button or a key, and when a pane appears under a pointer that does not move.

**Hide mouse while typing** hides the pointer over the terminal you type in until you move it or click. Both are off by default.

### Terminal activity

On macOS and Linux, Ruca shows whether an agent in its terminals works, is done or waits for you, and can notify you when it needs input. It follows Claude Code, Codex, OpenCode, Copilot CLI and Gemini CLI, also when you start them by hand in a shell. **Settings → Agents → Agent status hooks** is on by default. It adds Ruca’s own entries to the hooks in the `settings.json` of Claude Code and Gemini, and a file `ruca.json` to Copilot’s `hooks` folder. Turning it off removes exactly those, and a file Ruca cannot read safely stays as it is. An agent that already runs may need a restart to pick up a change. Codex needs no hooks and reports with the setting off too.

Press Command+F on macOS or Ctrl+F elsewhere to find text in the current terminal. Use **Aa** for case-sensitive matches and `.*` for regular expressions. Enter moves forward, Shift+Enter moves back, and Escape returns to the pane. Each match counts separately even on the same line.

Command-click a path on macOS or Ctrl-click elsewhere to open a workspace file. Locations such as `src/main.rs:24:7`, grep context lines and Git rename summaries can take you to the source, also in a Markdown file that opens as a preview. Relative paths use the shell’s most recent valid directory report, and `~/` is your home folder. A folder is selected in the Explorer. A path in another workspace of Ruca opens there: unsaved text is asked about first, and running sessions go on. With the key held, point at a path to see where it leads. Paths outside your workspaces, in `.git` or behind a symbolic link are not links. A path with spaces is found in quotes, on a line of its own, and in what grep and Git’s rename summaries print.

Ruca always looks on this computer. In a shell on another machine, a path is a link only where the same one exists here.

Links that a program gives its text itself, as `gh`, `ls --hyperlink` and compilers do, open the same way. The text can say something else than where the link leads, so Ruca shows the target when you point at it; for a file, hold Command or Ctrl. Only web addresses open, and files and folders of your workspaces on this computer.

A dot on the tab and workspace card marks sessions producing output or finishing in the background. Restart an ended command from its pane. **Ports** lists listening processes and **Checks** opens checks for the branch’s GitHub pull request. On macOS and Linux, Ruca can show a desktop notification when an agent or chat finishes, fails or needs your input, or when a terminal rings the bell. Choose which under **Settings → Notifications**. **Suppress while focused** leaves out the workspace you are looking at. Ruca on Windows shows no notifications yet.

Open **Activity** to filter or group terminal and chat threads across workspaces. A terminal preview is read-only. Clearing an activity item keeps the session running. A thread of a bot that you mark as read or unread, or clear, is marked for the bot as well. On macOS, turn on **Settings → Notifications → Unread count on Dock icon** to see on Ruca’s Dock icon how many of these threads are unread. It is off by default and works without notifications too.

In the operating system’s window list, **◌ Ruca** means an agent is working. **● Ruca** takes precedence when an agent rings the bell or a chat failure needs attention. The title uses just the status symbol and application name.

Click the PTY count in the status bar to open **Resource Manager**. CPU and memory measurements refresh while the panel is open and Ruca is in the foreground. Expand a project or workspace to see its individual terminals. Review the listed panes before you end them, as running commands and unsaved terminal work can be lost.

Choose a notification sound during onboarding or in Settings. Selecting a preset or custom file plays a preview. Windows custom sounds use WAV files at system volume. On Linux, custom sounds and presets need pw-play or paplay.

### Tasks and automations

In **Settings → Git & Source Control → Jira issue key case**, choose **Lowercase** or **Uppercase key**. Starting a workspace from a Jira issue proposes a name and branch such as **proj-123** or **PROJ-123**. This choice only affects new suggestions. Existing branches, manually entered names and the prompt keep their spelling.

In **Tasks**, choose GitHub, GitLab, Linear, or Jira. In GitHub Issues, Origin and Upstream have independent filters, pages, comments and creation drafts. With multiple Git projects, use **Choose projects → Show selected** to combine issues or PRs from their origins. Each selected project uses its own account and contributes one page at a time. **Current workspace** returns to the normal list. A failed repository has its own error.

Unsaved issue, pull request and comment drafts stay in this window when you switch workspaces or remotes. If you unregister a project while editing in a combined list, you can copy or discard an orphaned issue draft. When opening a linked task, Ruca checks the checkout again after any save prompt. Reusing a directory for a new checkout does not carry over links recorded for its predecessor.

On a wide list, click a column heading to sort the current page, click again to reverse, and click a third time for provider order. Open a PR’s checks from its row. An authenticated account can load check summaries for the page in one request. An unverified result stays unlabeled until you inspect the checks.

In the table of a GitHub project under **Projects**, click a group to fold it. Click a column heading to sort the items within their groups, again to reverse, and a third time for the order of the view on GitHub. Drag the right edge of a heading to change the width of its column, or focus the edge and use the arrow keys, with Shift for larger steps. **Configure columns** at the right end hides columns and brings them back. The title stays at the left while the others scroll, and cannot be hidden. Ruca keeps the widths and hidden columns of each view on this device. Folded groups and the sort last until you choose another view. None of this changes the project on GitHub.

Click an issue or pull request in a GitHub project to open it with its description, its comments and its other fields in the project. A fine-grained token needs read access to Issues for this, also for a pull request. You can comment, and edit the title, description, labels and assignees there, and close or reopen an issue. Reviews, checks and the state of a pull request stay on its own page under **PRs**. **Start workspace** begins in a project of Ruca that has the repository of the item as its origin or upstream: the current one if it does, or else one with it as the origin. If several fit equally well, Ruca takes the first and tells you its folder; select another project before you open the item to use that one. If none has it, Ruca names the repository and offers **Add project** and **Open in GitHub**. A draft shows its text and fields. An item of a GitHub Enterprise server shows its fields and a link to its page.

In a GitHub PR’s **Checks** tab or the sidebar **Checks** panel, choose **Fix checks with AI** to prepare an editable prompt. It includes up to 32 failing or timed-out check names and outcomes. Logs stay out of the prompt. In the PR conversation, choose **Address with agent** on a current comment to review its text and location. For several at once, select **Choose** at each, or **Choose all** for every unresolved one in sight, and then **Send to agent**. The prompt has the file, the lines, the authors and the texts, with the replies in each thread, and marks comments on an earlier revision. A text of more than 8 KiB is cut. One prompt takes up to 64 KiB of comments; if there are more, the rest stay chosen for the next one. All of them stay chosen if you close the prompt without a launch. A comment that GitHub hides is left out until you show its text. None of these actions posts a reply or resolves a thread on GitHub.

On a matching checkout, review the prompt, agent and permissions before launching. A chat opens with unsent text. Launching a terminal can immediately pass the prompt to the chosen agent. If the PR needs a different checkout, Ruca opens the workspace creation form. Customize either prompt under **Settings → Git & Source Control → Action recipes**.

Choose **Start** to review the suggested branch, link, prompt and permissions. A linked issue or PR offers **Open** or **Resume**. Right-click the row to choose a specific workspace, start another or copy the task link. [Available actions by provider](orca-ui-plan.md#tasks)

Jump searches loaded issue and review lists for the current workspace. Try a title or identifier, or type `issue login`, `pr login` or `task login` and select an explicit GitHub search. Typing in Jump alone does not send a query.

**Automations** runs a saved prompt on a schedule while the app is open. Choose **Target → Bot** to use an existing bot, or choose **New automation…** from a bot’s menu. Editing a schedule keeps its ID, pause state and execution history. Changing the target leaves past chats in their original workspace.

To keep runs apart, choose **Workspace → New run** in the editor, then a Git project and the branch to create from. Each run makes a worktree named after the automation, such as `auto-repo-audit-20260101T0900-1f3a9c2e`, with a time in UTC, and the agent works there. If the worktree cannot be created, the run fails with the reason and no agent starts. **Open in Chat** on a run opens its worktree. Ruca never removes these worktrees; remove them from the sidebar when you no longer need them. **Workspace options → Hide automation-created** hides them.

**Setup** runs the project's setup script in each of these worktrees before the agent starts, for example to install dependencies. It is off until you turn it on in the automation's editor. The editor shows the script: the project's **Local script**, or else the one in `orca.yaml` where the runs start from. From then on Ruca runs it with your rights and without asking, but only while it is exactly the text you allowed there. Trusting a script for the workspaces you make yourself allows nothing here. The script gets the same variables as an archive script, such as `ORCA_ROOT_PATH`. If a run finds another text, or none, neither the script nor the agent runs. The run is recorded as **Skipped** with the reason, and you can read and allow the new text in the editor. Ruca compares only the script's own text. What it calls, such as a package's install steps or another script in the repository, can change unnoticed.

The agent starts once the script has ended without an error. If the script fails or takes longer than 30 minutes, the run fails and its worktree stays. Select a run to read the end of what the script printed, or choose **Stop this run** while it runs. Pausing, editing or deleting the automation stops the script too, and so does closing Ruca. If the computer restarts meanwhile, the run fails and is not repeated. The sidebar does not delete a workspace in which such a script still runs. If the computer sleeps, the script goes on when it wakes up, and the time asleep does not count. When the script ends, Ruca also stops what it left running in the background, but a service that detaches itself at once can remain. **Run now** runs the script as well. Setup needs macOS or Linux. Bots, the command line and paired devices cannot allow a script. A version of Ruca from before this setting shows such an automation as paused and cannot resume it.

**Open in** chooses where a run works. **Chat** is the default. **Terminal** starts Claude Code, Codex or OpenCode in a terminal of the run's workspace, with the automation's prompt, model and permission. It is there on macOS and Linux for automations of a workspace, not for those of a bot. Claude Code and OpenCode also need **Agent status hooks** in Settings, which tell Ruca when they are done. Where Terminal is not available, the editor says why. A version of Ruca from before this choice runs these automations in a chat.

A terminal run ends when the agent has finished its turn and stays idle for 30 seconds, or at once when the terminal closes. An agent that asks for permission, or that has not started after two minutes because it wants you to sign in or trust the folder, shows as **Needs input**, and Ruca notifies you while it is open, or when you open it. Answer it in the terminal: **Open Terminal** on a run opens it, also after a restart. If you interrupt the agent there yourself, the run ends with its next finished turn or when you close the terminal. Ruca stops watching a run after 6 hours, and closes its terminal if it never heard from the agent and you did not use the terminal. The next scheduled run waits until the last one has ended. After 10 minutes Ruca closes the terminals of finished runs, except the newest three of each automation. When the terminal limit leaves no room for a new terminal, chat turn or run, it closes the oldest finished ones sooner. It never closes one that you opened or typed in, or one whose agent has gone back to work. Their output stays readable. If you quit Ruca while a run waits for that room, the run is recorded as **Interrupted** and says why.

**Session** chooses whether each run starts a **Fresh** session or goes on in the last one with **Reuse**, which needs an existing workspace and no extra agent arguments. In Chat, a run continues the last run's conversation and waits while you use it. In a terminal, Ruca pastes the prompt into the last run's terminal and sends it, once; the agent there keeps the model, permission and shell variables it was started with. If the agent there is working or waiting for an answer, the run is recorded as **Skipped** with "Session busy", and no second agent starts beside it. Ruca passes over a terminal that was closed, whose run did not succeed, or that has another agent or workspace than the automation now names, and goes on in the run’s terminal before it. It starts a fresh terminal when none is left, or when it cannot tell that the agent is at its empty prompt. That is so after you typed something there without sending it, used a command such as `/model`, or interrupted the agent. A prompt that starts with `!` always gets a fresh terminal, because agents run such a line as a shell command. So does one for Codex that starts with `/`.

Three editor fields control when and how a run starts:

- **Grace** is how late a run may start after Ruca was closed or the computer was asleep. Within it the latest missed run starts once. A later one is recorded as **Skipped**. New automations use 12 hours. Automations saved before this setting show **No limit**.
- **Precheck** is a shell command that must exit with 0 before the agent starts. Any other exit code or the timeout records the run as **Precheck skipped** with the end of the command's output. It runs in the workspace. For New run it runs in the project before the worktree is made. **Run now** skips it.
- **Extra agent arguments** are added to the agent's command for each run. Claude accepts `--model`, `--effort` and `--add-dir`. Codex accepts `--model` and `-c model_reasoning_effort=…`.

Open **Automations → Runs** to search recent executions and filter by automation or outcome. The 24-hour and 7-day totals use scheduled times for up to 50 recent records per automation. Select a run to review the original prompt, result, errors and duration. Later conversation replies leave that view unchanged. Use **View runs** on an automation to narrow the list.

### Settings

Open Settings from the gear at the foot of the app rail, from the application menu, or press Command+Comma on macOS. Reopening Settings clears the search while keeping your section. **Back to app** returns to the original page and restores input focus. During text composition the input method handles Enter and Escape.

**General** shows the running version and whether this build has a configured update source. Search for **Workspace directory** or **Folder per project** to open the corresponding control inside **Workspace folder**. The General breadcrumb takes you back.

Open **Settings → Shortcuts → Edit file in Ruca** to edit `keybindings.json` in the active profile. **Save keybindings** or Mod+S validates the file. External edits reload automatically. Diagnostics keep the last valid bindings active if the file is malformed or conflicts with another shortcut. A command on a fixed key, such as Mod+S, gets a warning. Use **Reload from disk** to check again.

Closing the editor or reloading from disk asks before discarding unsaved edits. If another window changes the file, choose **Copy draft** to keep a copy of your changes before reloading.

This example assigns two shortcuts to Tasks and clears the default new-terminal shortcut. Platform entries under `platforms.darwin`, `platforms.linux` and `platforms.win32` override the shared map. Changes made through the shortcut recorder apply to the current platform.

```json
{
  "version": 1,
  "keybindings": {
    "view.tasks": ["F6", "DoubleTap+Shift"],
    "tab.newTerminal": []
  }
}
```

Buttons and menu entries of tabs, terminal panes and the sidebars can have keys as well. The commands in this table start without any. They run only where there is something to act on: elsewhere the keys go to the terminal or field you are in, and the palette (Command+K on macOS, Ctrl+K elsewhere) leaves the command out.

| Command | What it acts on |
| :- | :- |
| `terminal.clear` | The pane with the keyboard. Output and scrollback go, except for the line of the cursor. They do not return with a new size of the pane or when Ruca restarts, and the session’s transcript starts after them. The session’s file on disk still holds them until about 4 MiB of newer output has replaced them. A full-screen program keeps its screen. In a terminal that an older version of Ruca started, the output can still come back. |
| `terminal.equalizePaneSizes` | The panes of the tab in front, unless one of them fills the tab. |
| `terminal.setTitle`, `terminal.clearPaneTitle`, `terminal.copySessionId` | The pane with the keyboard. |
| `tab.openQuickCommandsMenu` | The tab strip of the active group. The same keys close the menu. |
| `tab.moveLeft`, `tab.moveRight` | The active tab, within its group and its pinned or unpinned tabs. |
| `sidebar.checks.toggle` | The right sidebar. |
| `sidebar.childWorkspaces.toggle` | The child workspaces of the open workspace, or of its parent. |
| `botItem.back` | A bot's **Home** that shows one item. It goes back to the list. |
| `tab.newAgent.claude` and so on | A new tab with that agent. **Shortcuts** lists the agents you have installed. |

These have usual keys:

| Command | macOS | Linux and Windows | Runs |
| :- | :- | :- | :- |
| Switch between Chat UI and terminal | Command+Shift+J | Ctrl+Shift+F11 or Ctrl+Shift+J | In a pane that offers **Continue in chat** or **Continue in terminal** |
| Delete workspace | Command+Shift+Backspace | Ctrl+Shift+Backspace | While the workspace list has the keyboard. It asks before it deletes. |
| Toggle dotfiles | Command+Shift+Period | Ctrl+Shift+Period | While the file tree has the keyboard |
| Open plugins | None | Ctrl+Shift+Y | Anywhere but in a text field other than the chat’s message |
| Replace in editor | Command+Option+F | Ctrl+H | In a file that can be edited |
| Toggle word wrap | Option+Z | Alt+Z | In a file or a diff |
| Copy context | Command+Option+C | Ctrl+Alt+C | In a file with selected text |

On macOS, Option+Z writes a character. Ruca takes it only where that is `Ω`, or `z` as with a Korean keyboard. If your keyboard layout writes another character with it, such as `ż`, you still get that one: choose another key for **Toggle word wrap**. The same goes for a syllable that you have not finished with an input method. Any keys you choose yourself with Option or Alt, and without Command or Ctrl, no longer write their character.

If your `keybindings.json` already uses one of these keys for another command, that command keeps it. If the file gives a command of these two tables keys that another command has, such as `terminal.clear` the palette’s Mod+K, the other command keeps them, too, and **Settings → Shortcuts** shows a warning. Names this version of Ruca does not know, such as those of a newer one, get a warning and stay in the file.

On macOS, **Shortcuts → Conflicts** flags shortcuts captured by Mission Control’s desktop switches. This check uses the current layout’s unmodified digit keys. Remap the shortcut in Ruca or change the corresponding entry in System Settings.

Search settings to configure worktree locations and branch prefixes, agents and launch arguments, terminal appearance and scrollback, keyboard shortcuts, quick commands, autosave, line wrapping, preview tabs, and notifications. Each workspace can mute its own notifications. Settings also shows profile activity and checks Git, GitHub credentials, workspace tools, and available disk space. The profile stores the desktop layout in `desktop.json`. If another version of Ruca wrote a value there that this one cannot read, this one uses the default for that value and says so. It saves nothing until you choose **Save without them**, and then keeps a copy of the file as [Desktop recovery](#desktop-recovery) describes.

### Agent history and handoff

Open **Agents** in the right sidebar. **View options** groups local history by project, folder or agent. Select providers, hide empty sessions, or switch between the current folder and all folders. Search uses titles when indexing is off. Enable message indexing to sort matches by relevance or newest activity. Use **Show more sessions** or **Load more matches** for the next 25 results.

The list also has the sessions of Claude, Codex, Gemini, Copilot and OpenCode that you started outside Ruca's chats, for example in a terminal. Ruca only reads the agents' own files, and never changes them. Click a session to resume it in a terminal. For one of Claude or Codex, the row menu also has **Resume in New Chat**:

- The chat shows what you and the agent said in the session so far. Tool calls, pictures, files and subagents are not shown, but the agent still knows what it knew of them. A line under these messages says so, and also says when the session has earlier messages that are left out: a chat takes the newest 2,000 turns with up to 16 MB of text.
- The chat goes on in a copy of the session. The session itself stays as it is, and can be open in a terminal, another window or the agent's own app meanwhile.
- No agent starts before you send a message. Until then, the line under the messages names the permission mode, which is the one for new chats in Settings. The copy keeps the session's model unless you choose another. A copy of a Codex session keeps its effort too, and one of a Claude session its Plan mode.
- The chat works in the folder of the session. If that is not the open workspace, Ruca opens the folder first. If it is gone, no chat is made.
- Choosing the command again leads to the same chat. A chat you have not written in yet takes in what the session got since, and its permission mode then allows no more than the one for new chats. Otherwise you get another chat if the session went on.
- Your first message is refused, with the reason, if the session no longer fits what the chat shows: messages were taken back or summarized meanwhile, or Codex was in the middle of a turn that went on. Choose **Resume in New Chat** again. In such a chat you also can't rewind or fork to the places in the session that the agent would no longer find.

Codex must be 0.180.0 or later. Archives that you imported yourself stay read-only.

A dot beside the time of a row says that its session is open in a terminal or a chat of Ruca. Rest the pointer on the row to read where, and whether the agent works, needs your attention or is idle.

If a terminal has the session, a click goes there, in whatever workspace, tab or split it is. If a chat of Ruca has it, the click opens the chat. Otherwise it resumes the session in a new terminal. Two agents on one session can both write to its file, so Ruca asks first when it cannot be sure:

- On macOS and Linux, Claude, Copilot and OpenCode say which session they have open while **Agent status hooks** is on, also if you started them yourself in a terminal of Ruca.
- Otherwise, Ruca knows only the session it started an agent on, until you type a command there that can change it, or until you start Ruca again. That is always so for Codex, which does not say it, and for Gemini, which says it too late after a change.
- Codex keeps a list of the sessions it has open, though not of where. Ruca does not ask about one that is not in it, unless the terminal is from before Codex began to keep it.
- If an agent of the same kind runs in the folder of the session and Ruca cannot tell which session it has open, a dialog lists those terminals. Go to one of them to look, or choose **Resume Anyway**.
- Ruca does not know of an agent that runs outside its own terminals, which includes one in `tmux` or on another computer through `ssh`.

In **Search inside sessions**, the up and down arrows go through the rows while you keep typing, and Enter opens the marked one. At first that is the first row.

**Open Log** in the row menu shows the file the agent keeps the session in, to read and copy from. Of a file larger than 16 MiB it shows the end, and of a packed one the start. Hidden characters are shown as their codes. OpenCode keeps all its sessions in one database, so its rows do not have the command.

A session of Claude that has subagents lists them under its row, with what each was asked to do and how it ended. Click one to open its log.

Drag a conversation onto a workbench group to resume it without sending text to the underlying shell. An open conversation returns to its existing tab. A session from another folder opens in its original workspace after any unsaved changes are handled.

To pass context to another agent, open the row menu and choose **Hand off to agent**. Check the destination workspace and select an agent. **Latest status** takes the most recent 1–32 completed or imported turns, eight by default, up to 2,048 characters per message. **Full transcript** includes unfinished turns and can consume more credits. **Review prompt** prepares a local snapshot and shows what will be shared. Review the permissions and prompt before launching. **Launch chat** opens an unsent draft. Cancel discards the prepared preview.

From an eligible local Claude, Codex, Gemini or Copilot conversation, **Continue in CLI** opens a managed terminal. Use **Continue in chat** or **Continue in terminal** to switch views in that pane. Messages sent from the linked chat go to the running terminal agent. On macOS and Linux, **Continue in chat** is also there for a Claude Code, Copilot or OpenCode CLI you started yourself in a terminal of Ruca, while **Agent status hooks** is on. For OpenCode it is there only while a conversation is open in it, with no menu over it. The chat then shows the last 25 prompts with the answers and the agent’s steps from the agent’s own history, follows it while the agent works, and keeps no copy. The steps tell paths from the folder the agent works in. A managed Claude or Copilot terminal shows the same once the agent has said through those hooks that it has this conversation open. Codex and Gemini do not say which one they have open, so their chat shows what Ruca has of the conversation and what the terminal shows. **Live terminal output** below the messages has the terminal’s own text. When the agent asks you something, the chat says so and sends nothing, as a message could answer the question or allow what the agent asks for: answer it in the terminal, where **Continue in terminal** takes you. Codex tells Ruca of its questions itself, and Claude, Gemini and Copilot do through **Agent status hooks** on macOS and Linux. Without them, look at the terminal before you send. To a CLI you started yourself, the chat sends nothing while it works either. If you turn down a request in the terminal, send your next message there. If you opened another conversation in Claude Code or Copilot there, go back with `/resume` before you use the chat again. **Fork Agent Session** creates a separate Git worktree and opens a bounded copy of the context as an unsent draft for review.

### Sessions and bots

Terminals run as background PTYs for each workspace. Reopen the desktop app or attach from another CLI to reconnect to the same session. Recent output and the last screen remain in a local, user-private SQLite store. **Chat** submits turns to an installed Codex, Claude, Gemini, OpenCode or Copilot CLI and stores the response and provider session ID. A message written while a turn runs is queued, listed above the composer until it is sent or removed, and sent when its turn comes, whether or not the chat is on screen. Bots support manual runs, fixed intervals, time zone-aware schedules, and event triggers. The `ruca-session scheduler` command claims and runs saved jobs. [Session, chat, and bot commands and retention](../crates/ruca-sessions/README.md)

Choose **Bot options** to move the Bots section, change its order or filter by activity and workspace. Manual order supports dragging. The sidebar summarizes recent activity. **Chats and runs** opens searchable history. Selecting a bot reuses its pinned **Home Chat**. In a new chat, type @ to pick a bot from the current workspace. Choosing a recipient leaves the message unsent.

**Search bots** finds a phrase in a bot's name, purpose, folder or chat titles, or the beginnings of several words in any order. Case and accents do not count. Press Enter to open the first match, or the down arrow to go to the list.

To act on several bots at once, hold Command or Ctrl and click each of them, or hold Shift and click the last one of a range. With the keyboard, Shift and an arrow key add the next bot. Then right-click one of them to pause, resume, mute or delete them, or to mark them as read or unread. Escape or a click beside the list ends the selection, and a bot that a filter or the search hides is no longer part of it. Delete, or Command+Backspace on a Mac, asks about the selected bots.

The question before a deletion names every bot and says what goes with it. A bot that cannot go now stays, for example because it is working or is the last one of a group, and the question says why. A bot that changed after you were asked stays as well, and you are asked about it again. The others are deleted.

On a bot's **Home** tab, **Needs you only** lists just the items that wait for you. A group's **Home** can also list the items of certain bots.

**Settings → Bots** controls visibility, new-bot defaults, editing and pictures. A bot's editor also sets which of its news raises a notification or mutes the bot, as **Mute Notifications** in its menu does, and can give the bot another agent: the Home Chat then starts fresh, and existing chats keep the agent they have. A bot picture must be a square PNG of 512–2,000 pixels and at most 2 MiB. Existing chats keep their permissions. OpenCode uses its own settings. In **Activity → Needs you**, review the current item and choose **Save reply** to add a local comment. If the item changed, reload it before submitting.

A bot can ask for permission and ask you questions while it answers a message that you wrote in its chat in Ruca on this computer, also one that was queued. You answer in that chat, and steer the bot and stop its subagents there, as in a chat with its agent. Until then the chat is listed under **Needs you** below the bot, on its **Home** and in **Activity**, and the bot counts as needing attention. What you allow for the rest of a turn ends with that turn.

What a bot does on its own never waits for you: automations, group messages, events, tasks from another bot, and messages sent from the command line or a paired device. There the agent is refused what its settings do not allow, also when you choose **Continue** after such a turn was cut short. The same goes for your own messages in the chat that an automation with **Reuse** goes on in, in a **Look around** chat of a Claude bot in **Ask for approval**, and in the chat of a Codex automation with extra arguments. A queued message that is edited from the command line or a paired device no longer counts as yours. While a question is open, only what goes on in the same chat waits: messages queued there, and an automation that you set to **Reuse** it after the bot asked.

**Tools** under a bot in **Settings → Bots** lists the MCP servers that only this bot's chats start with, in addition to the ones its agent has already. A tool is a server name with either a URL and its headers, or a command with its arguments and variables. For the value of a header or variable, enter the name of an environment variable. Ruca saves only that name, reads the value from your login shell or its own environment when a turn starts, and hands it to the agent. The agent and the programs it starts can read the value. The rest is saved as typed, so keep keys out of URLs and arguments. A bare token for an `Authorization` header is sent as `Bearer <token>`. A change applies from the next turn, and Ruca never writes a tool into the agent's or the project's own settings.

Groups and automations use the bot's tools too. Tasks handed over by another bot, **Look around** and the memory tidy-up do not. If a variable is not set, the turn runs without that tool, and in Claude and Codex chats the list of MCP servers shows why. If the agent has a server of the same name, Claude uses the bot's. Codex combines the two, or keeps its own when one is a URL and the other a command. In work that the bot does on its own, nobody is asked for permission, so without **Full access** the agent may refuse a tool that its own settings do not allow. Gemini cannot take servers for one run, so a Gemini bot starts without them.

**Skills** under a bot in **Settings → Bots** lists the skills that only this bot's chats start with, in addition to the ones its agent has already. Choose **Add skill from a folder…** and pick a folder with a `SKILL.md`. Ruca shows the skill's name, its description and the number of files, and copies the folder into its own profile once you agree. A skill can contain scripts that the agent runs, so add only one you trust. The copy has up to 1,000 files and folders and 32 MB, and a folder with a link that leads out of it is refused. To change a skill, remove it and add the folder again. A skill can be removed while the bot is not working, and deleting the bot deletes its copies.

The next turn starts with a new skill, also in groups and automations, but not in tasks handed over by another bot or in **Look around**. Claude, Copilot and OpenCode take them for the one run, without a change to their settings or to the workspace. Codex and Gemini cannot, so such a bot starts without them. Without **Full access**, Claude reads a bot's skills but may refuse to run their scripts.

### Artifacts

In **Artifacts**, use the row menu or right-click to view details, copy source or an ID, open a read-only browser tab, or delete a reviewed version. Switch between **Preview** and **Source** in the details drawer. HTML and Markdown previews show text and formatting without running scripts or loading external resources. Previews stop at 512 KiB or 2,048 blocks. Use paged source or copy the original for a longer artifact. Bulk deletion applies to the selected visible revisions.

## Remote hosts and mobile

See [Run and recover backend work](backend-operations.md) for reviewed task plans, worker and peer replies, queue recovery, activity marks and read-only storage scans. The guide lists the host grants needed for each command.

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

The [backend implementation plan](backend-plan.md) assigns all 1,363 methods in Orca `d0c61eb25f5b` to 12 batches. The [RPC report](rpc-batches.md) shows current routing coverage, the change since the start of this work and missing methods by namespace. Use the [workflow audit](remaining-features.md) for user-visible behavior and its limits.

The [backend operations guide](backend-operations.md) explains how to [relay a worker's mailbox questions](backend-operations.md#relay-worker-questions-between-hosts), [confirm a single-choice Claude response](backend-operations.md#answer-a-claude-question) and [preview MCP server definitions](backend-operations.md#inspect-mcp-configuration). Each path has a separate host grant. Local MCP diagnostics report configuration errors only.

The generated parameter catalog for the upstream baseline defines 1,159 runtime RPC names. The workflow audit counts which upstream names the Rust host dispatches and lists names unique to the fork. With an upstream checkout, run `python3 docs/runtime-coverage.py /path/to/orca` to report recognized and missing names by namespace as JSON. The table describes compatibility by user workflow. The local CLI and paired remote clients expose different sets of operations. [Upstream RPC catalog](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts) · [Rust host permissions and commands](../crates/ruca-host/README.md)

| Area | Available in Rust | Examples of upstream gaps |
| --- | --- | --- |
| Git and issues | Create and clone repositories, manage groups, worktrees, sparse presets and linked issues, sync Git remotes, stage and commit, switch branches, merge, rebase and recover from conflicts, review GitHub PRs and checks, merge at a specific commit or through a merge queue, view GitLab MR discussions, pipelines and job results, manage GitHub, GitLab, Linear and Jira issues, choose default provider accounts or repository-specific accounts, plan GitHub and GitLab review stacks, and use the Google Workspace CLI | OAuth and Keychain sign-in, merging or rebasing stacked PRs, and the full range of hosting-provider operations |
| Sessions and bots | Reconnect to PTYs, chat with Codex, Claude, Gemini, OpenCode and Copilot, import Orca and OpenCode SQLite and provider text history, preserve OpenCode 2 branch points and parent sessions, schedule jobs, verify and deduplicate GitHub, Slack and Linear webhooks, search and export chat handoffs, manage group discussions, task boards and bot memory, approve tasks, run workers explicitly, and hand off work to a selected bot | Replay full provider history and tool calls, multi-stage delegation and bot-to-bot queries, and event intake from providers such as Gmail |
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
