# ruca CLI for usage without an app

We use `cargo headless-release` to create `ruca`, `ruca-host`, `ruca-remote`, `ruca-session`. The local test profile specifies a separate absolute path in `RUCA_HOME`. The default git workspace operation is the registered worktree including the current directory. [profile and build ](../../BUILD.md)

## Projects and worktrees

`ruca repo create` creates a Git repository and its first commit in a new directory. The Git author name and email are required. `--kind folder` creates a regular folder, and `ruca repo clone` registers a new project by accepting an HTTPS/SSH URL or a local checkout. When reassigning to an existing copy path that already has an origin registered, the checkout, working files, and project settings are preserved. Local origins use absolute paths, while network origins are compared against the saved URL. Multiple origin URLs, different repositories, and unregistered targets are not overwritten.

If an upper path is specified, use the name derived by removing `.git` from the final name of the URL or local repository. `check-clone-target` checks whether a registered copy from the same source can be reused. If a name conflict occurs, first check candidates with owner or group names appended, and then check numbers from 2 to 21. Existing folders that are not registered are displayed as occupied even if they are empty. Files and folders created between the check and execution are preserved as-is. A clone that fails or is interrupted (Ctrl+C included) removes the private `.ruca-project-*` folder it prepared beside the target, and no other.


`ruca repo default-create-parent` checks the top-level path of a new project. The default is the home directory of the current host user `ruca/projects`. `--set /absolute/path` saves the path per profile and `--reset` restores the default. `ruca repo create --name demo` creates a project underneath it. Clients that are paired or connected via SSH can read the path set on the host using `ruca-remote default-create-parent`.

```sh
ruca repo check-target --path demo
ruca repo clone --url "$SOURCE" --path demo
ruca repo check-clone-target --url "$SOURCE" --destination "$HOME/projects"
ruca repo clone --url "$SOURCE" --destination "$HOME/projects" --folder-name demo-copy
ruca repo settings --repo demo set-base main
ruca repo settings --repo demo save-preset rust crates
ruca repo settings --repo demo worktree-folder "$HOME/trees"
ruca worktree create --repo demo --name review --path review --sparse-preset rust
ruca worktree metadata --worktree review --name "Review" --pinned true
ruca worktree activate --worktree review
ruca reference add https://github.com/example/demo/pull/7 --worktree selected
ruca reference select https://github.com/example/demo/pull/7 --worktree selected
ruca reference deselect https://github.com/example/demo/pull/7 --worktree selected
ruca reference find https://github.com/example/demo/pull/7
ruca worktree set-parent --worktree review --parent demo
ruca worktree lineage --repo demo
ruca worktree preview-removal --worktree review
ruca doctor --worktree selected
```

`ruca repo settings --repo <path> worktree-folder <folder>` chooses the folder for new worktrees of that project, `--clear` goes back to the managed directory of the profile, and without either it shows the choice. A relative folder starts at the project. In a folder outside the project, worktrees go into one with the project's name. Existing worktrees stay. [What happens in which folder](../../docs/usage.md#a-folder-of-its-own-for-new-worktrees)

`ruca worktree remove --worktree <path> --expect-head <full-sha>` removes a pre-verified connection checkout while preserving the Git branch. It fails if there is a default checkout, a detached HEAD, uncommitted and untraced files, ignored files, or a subdirectory workspace. It also fails if commits are only in the checkout's own log, as after work on a detached HEAD, and names them: `git log -g` in the checkout shows them, `git branch <name> <commit>` keeps one, and `onlyLogged` in `preview-removal --json` counts them. Submodules go with the checkout if nothing in them would be lost. Otherwise it fails and names the submodule with its files or its commits that are on no remote, which `submodules` in `preview-removal --json` lists. After the removal it stops the terminals and agents that still run in the checkout, as the desktop does. It does not run the project's archive script, neither the repository's nor a local one set in the desktop app, and says so if there is one. To hide files in a list while keeping the files in the folder, use `worktree archive`.

`worktree list` and `reference find` leave out what they cannot read and name it on standard error. That includes a worktree whose path is not valid UTF-8: move it with `git worktree move` to use it in Ruca. A command whose standard output is closed, as by `| head`, ends without a message and exits with 141.

Find nested repositories with `ruca project group scan <root>` and import selected entries with `ruca project group import --root <root> --group <name> <relative-path>...`. If Ruca is available in the remote login, use `ruca project group scan --environment lab -- /srv/projects` to run the same scan over SSH. Register the remote results in that SSH account’s Ruca catalog with `ruca project group import --environment lab --root /srv/projects --group Backend -- api jobs`. Omitting `--group` registers only the projects. Retrying the same selection reuses existing registrations and groups. The root, selected paths, and group name go over standard input as JSON on a host- and key-verified SSH connection. Import waits up to 60 seconds for a response. If it is interrupted, retry with the same selection. The remote CLI rescans the current root and updates the catalog once if all 1 to 100 selected paths are valid. This operation leaves the local catalog intact. `ruca project group check-hooks GROUP_ID` reads setup, archive, and issue commands from `orca.yaml` in the selected group’s parent directory. It does not execute them. The `group move` and `group update-many` commands modify the same local catalog. Give `ruca repo reorder` every project path in the desired order.

To view folders and hidden files in your registered SSH environment, run `ruca environment browse lab /work --json`. Omitting the path queries the remote home directory. On remote Windows, select `--windows` to use PowerShell. This command uses saved SSH credentials and OpenSSH host keys. It reads up to 4,096 UTF-8 items or 1 MiB of response per directory. It passes file names containing line breaks as a single JSON item.

The name, path, group, memo, fixed, unread, and archived status of registered general folders are retrieved as `ruca folder list --json`. Registered entries remain even if the folder is moved or deleted. The list's ID is `ruca folder path-status --id "$FOLDER_ID"`, and the group's default path is `ruca folder path-status --group "$GROUP_ID"`. The owner can also directly query the local path via `--path /absolute/path`. Normal directories are `exists: true`, paths that have been deleted are `missing`, and general files located at the same position are `not-directory`. If the path has been changed to a link or is inaccessible, it is `unavailable`.

## Git index and commit

```sh
ruca repo add --path .
ruca git status
ruca git status --line-stats --ignored
ruca git status --submodule modules/example --json
ruca git status --branch-line-total-merge-base "$BASE_COMMIT" --json
ruca git mutation-in-flight
ruca git conflict-operation
ruca git diff
ruca git branches
ruca git history --limit 20 --path src/main.rs
ruca git blame src/main.rs --start 10 --end 15
ruca git commit-diff "$COMMIT_SHA" --path src/main.rs
ruca git stage -- 'src/array[1].rs' README.md
ruca git stage --scope tracked
ruca git stage --scope all
ruca git diff --staged
ruca git unstage -- README.md
ruca git commit -m 'Handle an empty array'
```

Paths are relative to the worktree root and both square brackets and asterisks are treated as part of file names. `commit-diff` compares a merge with its first parent. When selecting a different registration path, specify `--worktree <path>`. Commits use the Git hooks and signing settings of the current index and repository. Multi-line messages are passed using `-F <file>` or `-F -`.

`ruca git fetch`, `pull --ff-only`, `push` use remote repositories registered in the system. `fork-sync --expected-upstream OWNER/REPO` checks out the source and fast-forwards the default branch of a fork. `remote-commit-url` and `remote-file-url` generate shared links for GitHub·GitLab·Bitbucket. `ruca agent version <agent>` queries the version of the installed launcher.

## Local branch and conflict resolution

Specifies a checkout registered with `--worktree`. If omitted, the current project is used. When creating a branch or performing fast-forward, cherry-pick, or revert operations, provide the full commit ID. `--json` returns the resulting commit ID.

```sh
ruca git branch-create review --start "$base_oid"
# Desktop pairing project approved by the host via --create-git-branches
ruca-remote git-create-branch --environment dev --worktree /projects/example --name review/topic --start "$base_oid"
ruca-remote git-switch-branch --environment dev --worktree /projects/example --name review/topic
ruca git switch review
ruca git fast-forward "$tip_oid"
ruca git merge "$tip_oid"
ruca git rebase "$new_base_oid"
ruca git cherry-pick "$change_oid"
ruca git revert "$change_oid"
ruca git detach "$base_oid"
```

When a conflict occurs, Git records the conflict in the working files and index. Stage the modified file with `ruca git stage <path>` and complete it with `ruca git sequencer cherry-pick continue`. To abort, use `ruca git sequencer cherry-pick abort`. Specify `sequencer` followed by `merge`, `rebase`, `cherry-pick`, `revert` according to your workflow. Local change protection, working tree occupancy checks, hook, and signing settings from standard Git are applied.

`resolve-conflict` checks the current conflict of a specified file and records the resolution result in the index. Files modified or added on both sides are first edited in the working file, then staged using `mark_resolved`. When a conflict arises between modifications and deletions, `keep_file` preserves the current file, and `keep_deletion` removes the file and records the deletion decision. You can also select a file that has already been deleted. If a file may still have conflict markers in it, `mark_resolved`, `keep_file` and `ruca git stage` refuse it and name the first line. If the lines belong to the text, use `git add` for that file.

```sh
ruca git resolve-conflict --resolution mark_resolved -- 'src/merge [1].rs'
ruca git resolve-conflict --resolution keep_file -- notes.md
ruca git resolve-conflict --resolution keep_deletion -- old.md
```

Each call processes one file. It re-verifies the current state if another worker has already resolved it or if it is currently being written to the Git index. Paths are relative to the checkout root, and links, directories themselves, and submodules within the path are rejected. After verifying all files to be resolved, it directly executes `ruca git sequencer ... continue` at the appropriate time. Following an abnormal termination, it checks the completion status of the write process and the worktree's `index.lock`. During deletion, any remaining `.ruca-resolution-*/saved` serves as a recovery copy of the file. [Original Resolution Agreement ](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/source-control/listing/source-control-entry-actions.ts#L27)

`mutation-in-flight` prints `true` while a CLI or desktop command in the same Ruca profile is modifying the selected worktree. If commands overlap, the flag stays set until the last one finishes. The OS clears the lock when the process exits. Independently started Git commands and the `index.lock` files they leave do not count toward this status. `conflict-operation` identifies `merge`, `rebase`, `cherry-pick`, or `revert` in that worktree. If it cannot identify the operation, it reports `unknown`.

## Git remote repository and working files

Runs checkout from registered checkouts: `ruca git fetch --remote origin\`, `ruca git pull --ff-only\`, `ruca git push --remote origin --branch feature\`. Forced update is specified as `--force-with-lease\` and verifies the last fetched remote reference. Without `--remote` and `--branch`, a push to an unusual place, such as a contributor's fork, is refused and named, unless you agreed to it in Ruca. `ruca git fork-sync --expected-upstream OWNER/REPO\` checks the configured GitHub upstream and performs update only if the origin's default branch can be fast-forwarded.

`ruca git remote-commit-url <commit>` and `ruca git remote-file-url src/lib.rs --line 12 --end-line 18` create public source links from GitHub·GitLab·Bitbucket using local references. `ruca git submodule-status <path> [--staged]` reads changes in initialized submodules. The JSON work status includes child HEAD·branch·tracking status, and the number of added/deleted lines between parent-commits is displayed. `ruca git at-risk-local-files` compares ignored local files in the connected worktree against the base checkout, and `complete` indicates whether the check is complete. `ruca git discard -- <path>…` restores the tracking file to index content and removes the specified untracked files and directories; this removal includes files that Git ignores.

`ruca git blame src/lib.rs` shows line-by-line modification information for the file being edited. To check against the committed HEAD, use `ruca git blame src/lib.rs --committed --json`. The result includes the HEAD original, commit and author, and the associated line range. If you pass the `headOid` from a previous result to `--known-head`, the same history will return `unchanged`. Before the first commit, it is `unavailable`, files not present in HEAD are `untracked`, and shallow clones' HEADs have `+shallow` appended.


## Select API account

`ruca account` selects a service-specific account for GitHub, GitLab, Linear, and Jira in the Rust profile. `--token-env` specifies the **environment variable name** that the current process will read. Credentials are read from that variable during API requests, while the profile file stores only the variable name and selection.

```sh
ruca account set github work --token-env WORK_GITHUB_TOKEN
ruca account select github work
ruca pr list
ruca account set gitlab personal --token-env PERSONAL_GITLAB_TOKEN
ruca account set gitlab company --gitlab-host git.example.org:8443 --token-env COMPANY_GITLAB_TOKEN
ruca account set linear work --token-env WORK_LINEAR_KEY
ruca account set jira work --token-env WORK_JIRA_TOKEN --email-env WORK_JIRA_EMAIL --site-env WORK_JIRA_SITE
ruca account list --json
ruca account select jira work
ruca jira connection
ruca account select github --default
ruca account remove github work
```

Requests are terminated if variables for the selected account are missing or contain control characters. Jira uses the site, email, and token for the selected account; accounts using Cloud ID are registered as `--cloud-id-env`. Registering an account only retains the existing default values. Use `select SERVICE --default` to return to the standard environment for the service. To delete the selected account, first select a different account or the default environment.

Registered Git repositories can specify a service account. `--repo` uses the default checkout path you specified. Connected worktrees and their subdirectories use the same designation. Separate nested Git repositories select their own accounts.

```sh
ruca account select github work --repo /projects/team
ruca account select jira work --repo /projects/team
ruca account list github --json
ruca pr list --worktree /projects/team-review
ruca jira connection --worktree /projects/team-review
ruca linear team list --worktree /projects/team-review
ruca account select github --default --repo /projects/team
```

GitHub PR·issue and GitLab commands use the account of the selected worktree. Linear·Jira checks the repository of the current directory, and `--worktree` allows selecting a different checkout registration. The account selection order is repository specification, service profile default account, and standard environment variables. If the environment variables of the selected account are missing, the request fails. `account list`'s `repositories` displays the repository path and specified account name. `--default --repo PATH` removes repository specification. To delete the currently used account, you must first remove its specification. `repo remove` deletes all service specifications for that repository.

## Document publishing and sharing revocation

`ruca artifact --worktree PATH publish --source-key KEY --file docs/file.md` saves an HTML or Markdown snapshot of the registered worktree to the local profile. If the host is started `--share-artifacts PATH`, you can read the document published by the paired runtime. `update` and `unpublish` require the document UUID and the verified revision. [command examples and access scope ](../ruca-artifacts/README.md)

## GitHub PR creation, review, and merging

```sh
ruca pr list
ruca pr create --base main --head feature/build --title 'Build headless tools' --body-file pr.md --draft
ruca pr show 42 --json
ruca pr checks 42 --commit "$PR_HEAD_SHA" --json
ruca pr edit 42 --title 'Build and test headless tools'
ruca pr diff 42
ruca pr reviews 42 --page 1
ruca pr comments 42 --json
ruca pr review 42 request-changes --commit "$PR_HEAD_SHA" --body-file review.md
ruca pr comment 42 --commit "$PR_HEAD_SHA" --path src/lib.rs --start-line 12 --line 15 --body-file note.md
ruca pr reply 42 123456 --body 'I will address this in the next commit.'
```

Toggles the open state between `ruca pr close 42` and `ruca pr reopen 42`. Specifies a reviewed commit in `ruca pr merge 42 --commit "$PR_HEAD_SHA" --method squash` to merge a regular PR. Confirms the value in `show --json` and `head.sha`. The merge strategy is `merge`, `squash`, `rebase`. [GitHub PR API](https://docs.github.com/en/rest/pulls/pulls)

Reviews, comments, and replies are posted on a selected GitHub.com origin PR. Review types are `approve`, `comment`, `request-changes`. Inline comments specify the full SHA of the target commit and file path and line number within the diff. Deleted lines use `--left`. Replies are posted under the GitHub-generated top-level inline comment ID. The review and comment list is limited to 100 items per page. Authentication uses `GH_TOKEN` or `GITHUB_TOKEN`, which have repository permissions. [GitHub review](https://docs.github.com/en/rest/pulls/reviews) · [GitHub inline comment](https://docs.github.com/en/rest/pulls/comments)

`ruca pr checks <pr-number>` captures the PR head SHA before reading check runs, legacy commit statuses, and check suites awaiting approval without a run on that commit. The `kind` and numeric ID distinguish runs and commit statuses with the same name. JSON includes the commit SHA, individual results, and counts of passing, failed, pending, and neutral results. When the provider returns them, the command also shows start and end times and the GitHub Actions run ID in the same repository. Retry if the PR head changes during the query or page counts disagree. The selected account needs read access to PRs, checks, and commit statuses in the repository. Each API list reads up to 1,000 items in pages of 100. If a fine-grained token lacks Checks API access but can read Actions, run information comes from up to 100 workflows and 1,000 jobs in the same repository for the same head. [GitHub check runs](https://docs.github.com/en/rest/checks/runs#list-check-runs-for-a-git-reference) · [Commit status](https://docs.github.com/en/rest/commits/statuses#get-the-combined-status-for-a-specific-reference) · [Check suites](https://docs.github.com/en/rest/checks/suites#list-check-suites-for-a-git-reference)

`ruca pr check-details 42 --check-run 123 --commit "$PR_HEAD_SHA" --json` retrieves a description of the GitHub repository and account, the first 20 comments, and GitHub Actions workflows and steps. `--workflow-run ID` is sufficient on its own. Providing both IDs allows verification of whether they refer to the same run. `--check-name` displays only the workflow that exactly matches. It verifies the PR head at the beginning and end, with a total network request limit of 25 seconds. `--url` is the display address used in the results. [GitHub check run and comments](https://docs.github.com/en/rest/checks/runs) · [GitHub workflow job](https://docs.github.com/en/rest/actions/workflow-jobs)

The first page contains up to 100 jobs. You can read logs for up to 5 jobs that failed or were canceled, and the result of `logState` is one of `available`, `empty`, `error`, `not_requested`. With `error`, `logError` is `expired` or `denied` when that is the reason. Truncation is limited to 16 KiB per job, capturing up to 200 recent lines or error context, plus up to 100 recent lines prior to the error. The download limit for a single log is 64 MiB. Signed log download URLs do not include a GitHub API token. GitHub may require repository access, check access, or Actions read permissions. [log download ](https://docs.github.com/en/rest/actions/workflow-jobs#download-job-logs-for-a-workflow-run) · [GitHub Logs Service Domain ](https://docs.github.com/en/actions/reference/runners/github-hosted-runners#communication-requirements-for-github-hosted-runners)

To read checklists and details in GitHub Enterprise Server, register the HTTPS host and dedicated token as environment variable names, then select the account from the checkout.

```sh
ruca account set github corp --github-host git.example.org:8443 --token-env CORP_GH_TOKEN --github-log-host artifacts.example.org:9443
ruca account select github corp --repo /work/example
ruca pr checks 42 --worktree /work/example --json
ruca pr check-details 42 --worktree /work/example --check-run 123 --json
```

Check requests are directed to the registered host's `/api/v3/repos/OWNER/REPO`. For HTTPS Git origins, both host and port must match, while SSH Git origins can use a separate SSH port on the same server. `--github-log-host` is used when Enterprise Actions sends signed logs to a separate storage destination. Ruca redirects logs to a single approved storage origin, either via HTTPS origin or via this option. New requests do not include API authentication headers. The trusted CA is installed on the host operating system. If a host is not specified for an account, GitHub.com is selected. Enterprise support scope includes PR check lists and detailed inspection, and refresh requests read the current PR head each time. [GHES workflow jobs and log API ](https://docs.github.com/en/enterprise-server@3.20/rest/actions/workflow-jobs?apiVersion=2022-11-28) · [GHES Actions log storage ](https://docs.github.com/en/enterprise-server@3.19/admin/managing-github-actions-for-your-enterprise/getting-started-with-github-actions-for-your-enterprise/getting-started-with-github-actions-for-github-enterprise-server)



The owner checks the PR check timer setting at `ruca profile github-check-refresh`. `--cadence reduced` is applied immediately to the running host, and if `--reuse-seconds 30` is provided together, the system retrieves the latest list of `--reason swr` for the same project, account, and PR, up to a 30-second window. During this period, any access revocation or forced push events visible only in GitHub will not be detected until the next real-time check. The default is 0 seconds, with each check verifying the provider's permissions and the current PR head. `--no-cache` and `--user-refresh` are re-requested to the provider. Detailed checks and the owner's CLI continue to verify permissions in real time. [Pairing host setup ](../ruca-host/README.md#list-github-pr-checks-for-a-paired-project)

You can query the merge waiting queue status of the selected PR as follows.

```sh
ruca pr merge-queue 42 --worktree /work/example --commit "$PR_HEAD_SHA" --json
```

You need read access to the PR and base branch on the selected account in GitHub.com and Enterprise Server. Ruca first verifies the PR number and base repository, branch, and head, then passes these values to a fixed GraphQL query. If the PR target or head changes between the two responses, the query fails. A result of `mergeQueueRequired` indicates the presence of a queue or active `MERGE_QUEUE` rule in the base branch; otherwise, it returns `true`. If there's no queue and all rules have been verified, it returns `false`; if insufficient information is available from the first 50 rules or branch details, it returns `null`. It also displays `autoMergeAllowed`, `autoMergeEnabled`, and `mergeStateStatus`. [Original branch policy evaluation ](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/github/client/detect/repository-merge-metadata.ts) · [Original PR information format ](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/github/pull-requests/pull-request-types.ts)

`mergeQueueEntry` contains the status, sequence, registration timestamp, and expected wait time (in seconds) reported by GitHub when a PR is in the queue. PRs not in the queue are `null`. The request fails if the server does not support the GraphQL field or denies access. [GitHub merge queue field ](https://docs.github.com/en/graphql/reference/pulls#mergequeueentry) · [GHES GraphQL endpoint ](https://docs.github.com/en/enterprise-server@3.20/graphql/guides/forming-calls-with-graphql#the-graphql-endpoint)

The owner registers the commit to the queue from the GitHub repository they've registered, `ruca pr enqueue 12 --commit "$head" --worktree "$checkout"`. After verifying `ruca pr merge-queue 12 --commit "$head" --worktree "$checkout"`'s `mergeQueueEntry.id`, it is removed via `ruca pr dequeue 12 --commit "$head" --entry "$entry" --worktree "$checkout"`. Both commands verify the selected account's repository write permission, PR number, node ID, base branch, and current head. If the same head is already in the queue or the PR to be removed is already absent, `changed: false` is returned. Registration also sends `expectedHeadOid` to GitHub. [GitHub Queue Registration API ](https://docs.github.com/en/graphql/reference/pulls#enqueuepullrequestinput)

The removal API processes based on the PR node ID. Ruca compares the selected item by the user just before the request with the item ID, PR, and head in the response. During this time, GitHub may replace the item. In such cases, or if the response is lost, a result-not-verified error is shown, so you should recheck the current queue. The `entryId` in a successful response refers to the registered or removed item. Pairing queue inspection permission is read-only. [GitHub Queue Removal API](https://docs.github.com/en/graphql/reference/pulls#dequeuepullrequestinput)

PR reviewers add or remove GitHub usernames and team slugs. Threads and replies are passed a GitHub GraphQL node ID. The CLI verifies the PR associated with the node and then updates it. When a failed check is re-run, the workflow with the same check suite as the PR's current head SHA is selected. If multiple jobs belong to the same workflow, the request is counted as one. If only some re-runs are received, the list of errors is displayed. [GitHub review request API](https://docs.github.com/en/rest/pulls/review-requests) · [GitHub Actions re-run API](https://docs.github.com/en/rest/actions/workflow-runs)

```sh
ruca pr reviewers 42
ruca pr request-reviewers 42 --user octocat --team backend
ruca pr remove-reviewers 42 --user octocat
ruca pr ready 42
ruca pr draft 42
ruca pr viewed 42 src/lib.rs
ruca pr thread 42 "$THREAD_NODE_ID" --reopen
ruca pr reaction 42 "$COMMENT_NODE_ID" heart
ruca pr auto-merge 42 --commit "$PR_HEAD_SHA" --method squash
ruca pr disable-auto-merge 42
ruca pr rerun-checks 42 --commit "$PR_HEAD_SHA" --failed-only
ruca pr for-branch feature/build --owner my-fork
ruca pr file 42 src/lib.rs --commit "$PR_HEAD_SHA"
```

`pr project` queries GitHub Projects v2 using the account from the selected worktree. On Enterprise Server, the repository's specified account's `--github-host` and the checkout's origin must match, and the `/api/graphql` of the host is used. The default owner is the repository owner, and the organization or user login is specified as `--owner`. `items --view` reads the filters from the saved view and applies them to server searches. The top-level list is read via `--cursor`. Item-level field values are the first 50, and the response indicates whether a next page exists. [GitHub Projects GraphQL Guide ](https://docs.github.com/en/issues/planning-and-tracking-with-projects/automating-your-project/using-the-api-to-manage-projects)

```sh
ruca pr project list --owner my-org
ruca pr project show 4 --owner my-org
ruca pr project views 4 --owner my-org
ruca pr project view 4 2 --owner my-org
ruca pr project fields 4 --owner my-org
ruca pr project items 4 --owner my-org --view 2 --limit 25
ruca pr project set-field 4 ITEM_ID FIELD_ID --owner my-org --value '{"number":3.5}'
ruca pr project clear-field 4 ITEM_ID FIELD_ID --owner my-org
ruca pr project labels --worktree /projects/example
ruca pr project assignees --worktree /projects/example --seed-login current-assignee
ruca pr project issue-types --worktree /projects/example
ruca pr project set-issue-type 42 ISSUE_TYPE_ID --worktree /projects/example
ruca pr project clear-issue-type 42 --worktree /projects/example
```

Issue types are scoped to the checkout's repository and account. The list returns up to 50 IDs, names, colors and descriptions. Assignment and clearing require GitHub's `viewerCanType` permission on the selected issue. Set accepts an enabled type from that repository. Ruca verifies the repository and issue IDs, rechecks the account and origin before sending one mutation, and checks the issue type in the returned issue. A GitHub Enterprise version missing the repository issue types field returns an empty list after a separate visibility check. Authentication and permission failures remain errors. [GitHub issue objects and mutations](https://docs.github.com/en/graphql/reference/issues)


Use the item ID and field ID retrieved from the selected project. Write access is required for this project. Confirm ownership, project number, and assignment of the two IDs prior to making changes. `set-field` is a JSON object containing one of `text`, `number`, `date`, `singleSelectOptionId`, `multiSelectOptionIds`, `iterationId`. The date format is `YYYY-MM-DD`. The selected item ID can be found in `project fields`. [GitHub Projects official documentation ](https://docs.github.com/en/graphql/reference/projects)

## GitHub issue

```sh
ruca issue list --state open --limit 25 --json
ruca issue show 12
ruca issue upload-attachment screenshot.png --repository OWNER/REPO
ruca issue create --title 'Cache empty builds' --body-file issue.md
ruca issue edit 12 --title 'Cache empty release builds'
ruca issue comments 12 --page 2
ruca issue comment 12 --body-file comment.md
ruca issue close 12
ruca issue reopen 12
```

Uses PR commands and Git worktrees along with GitHub authentication. The list returns only issues from a single page provided by GitHub. On a page containing PRs, the number of items may be less than `--limit`. Use the JSON field `nextPage` to check the next page. Confirm that the target number actually refers to an issue before making edits or adding comments. [GitHub Issues API ](https://docs.github.com/en/rest/issues/issues) · [Issue Comments API ](https://docs.github.com/en/rest/issues/comments)

`ruca issue upload-attachment` returns a URL to embed a PNG, JPEG, GIF, WebP, or SVG file up to 10 MiB in size on GitHub.com, which can be included in an issue or PR body. The default target is the checked-out `origin`, and can be specified as `--upstream` or `--repository OWNER/REPO`.

`ruca issue labels`, `assignees`, `test-connection`, `rate-limit` check the label, assignee candidates, login and API quotas for the selected account and repository. `work-item` retrieves and combines issues and PRs by type, sorted chronologically upon update. The search term consists of words from the title, and GitHub search results for each type can retrieve up to the first 1,000 pages. If a source fails, `complete`, `errors`, `counts` retain that status. [GitHub Search API ](https://docs.github.com/en/rest/search/search)

```sh
ruca issue work-item source --upstream
ruca issue work-item count --state open --query 'build'
ruca issue work-item list --repository my-org/project --page 1 --limit 20
ruca issue work-item show 42 --kind pr
```

## Linear

Connects to the selected account or default environment `LINEAR_API_KEY`. Can be queried by issue key, UUID, or Linear issue URL.

```sh
ruca linear issue ENG-23 --comments
ruca linear list --filter assigned --team ENG --limit 25 --json
ruca linear search 'build failure'
ruca linear team list
ruca linear team states --team ENG
ruca linear team members --team ENG
ruca linear team labels --team ENG
ruca linear project list --query Backend
ruca linear status set ENG-23 --to 'In Progress'
ruca linear comment add ENG-23 --body-file comment.md --write-id "$COMMENT_UUID"
ruca linear comment edit "$COMMENT_UUID" --body-file revised.md
```

List and search continues from `endCursor` to `--cursor` as in the previous response. The issue status name must be determined by the team responsible for the issue. When replying to a comment, specify `--reply-to <comment-uuid>`. When reusing the fixed `--write-id` for comment creation, you can verify the original comment by comparing the issue, parent, and body when a response is lost. [Linear GraphQL API](https://linear.app/developers/graphql)

Issue creation requires a team UUID, while project creation requires one or more team UUIDs. The creation command sends a write UUID, and if the response cannot be confirmed, it queries the record once for the same UUID. To verify the same request later, specify the UUID as `--write-id`. Relationship and comment deletion first verifies whether the record belongs to the issue. Custom views distinguish between issue and project types. [Linear GraphQL API](https://linear.app/developers/graphql)

```sh
ruca linear test-connection
ruca linear create --team "$TEAM_UUID" --title 'Fix the build' --priority 2 --write-id "$WRITE_UUID"
ruca linear update ENG-7 --title 'Fix the release build' --unassign
ruca linear update ENG-7 --estimate 3 --due-date 2028-02-29
ruca linear update ENG-7 --clear-estimate --clear-due-date
ruca linear project create --name 'Release' --team "$TEAM_UUID"
ruca linear project show "$PROJECT_UUID"
ruca linear project issues "$PROJECT_UUID"
ruca linear view list issue
ruca linear view items "$VIEW_UUID" issue --limit 30
ruca linear relation add ENG-7 blocked-by ENG-8
ruca linear relation remove ENG-7 "$RELATION_UUID"
ruca linear attach-link ENG-7 https://example.org/plan --title 'Plan'
ruca linear comment delete ENG-7 "$COMMENT_UUID"
```

## Workspace Skill

`ruca skills inspect <directory>\` reads the file to be deployed together with `SKILL.md\` and returns `sha256\`. Below, `$new\` is the hash of the original checked, and `$old\` is the hash recorded in the installation list.

\`\`\`sh
ruca skills --worktree "$repo" install ./release-notes --hash "$new"
ruca skills --worktree "$repo" list
ruca skills --worktree "$repo" update ./release-notes --hash "$new" --expected "$old"
ruca skills --worktree "$repo" remove release-notes --expected "$new"
\`\`\`

The registered active workspace `.agents/skills/<name>/\` is the target for installation, and Codex uses this profile to locate project skills. Only items installed with this profile can be updated or removed. Both operations will re-read the target files to preserve local modifications or directly installed folders. If a replacement is interrupted and the previous version is pending, recovery will be attempted on the next update or removal. If the process is forcibly terminated during the preparation stage, a private temporary folder may remain in `.agents/.ruca-managed-skills/\`.

The UTF-8 frontmatter of `SKILL.md\` requires \`name\` and \`description\`, composed of lowercase English letters, digits, and hyphens. Bundles support 1 MiB per file, up to 4 MiB total, 256 items, and 12-level paths. Paths are restricted to portable ASCII names and reject hidden files, links, special files, and empty subdirectories. Copied files do not inherit the original file's execution permissions. Installation management commands do not execute the skill's code.

## Offline plugin catalogs

A local directory containing `orca-catalog.json` can supply a reviewed
v2 release list. Obtain the catalog and the unpacked plugin independently.
Catalog commands never fetch a repository or execute plugin code.

```sh
ruca --json plugin catalog inspect "$CATALOG_DIR"
ruca --json plugin catalog add team "$CATALOG_DIR" --fingerprint "$CATALOG_SHA"
ruca --json plugin catalog list
ruca --json plugin catalog list team --limit 10
ruca --json plugin catalog verify "$WORKER_DIR" --catalog team
ruca --json plugin catalog install team "$WORKER_DIR" --fingerprint "$WORKER_SHA"
ruca --json plugin catalog remove team --fingerprint "$CATALOG_SHA"
```

The first fingerprint comes from `inspect` and binds the exact catalog bytes.
The second comes from `verify` and binds the worker manifest and modules.
`verify` also computes `contentHash` using the catalog's length-framed SHA-256
directory format, including non-code assets and excluding the root `.git`.
Installation requires a matching publisher-qualified plugin key, version,
trusted-worker execution type and full directory hash. The installed worker
starts disabled. Removing the catalog keeps installed workers and their data.

The offline reader accepts up to 64 catalogs of 1 MiB each, with up to 2,048
entries and 32 releases per entry. It recognizes GitHub and GitLab HTTPS
sources owned by the publisher and numeric three-part versions. Unsupported
and duplicate entries count toward `skipped`. Use `--offset` and `--limit`
for pages of up to 50 entries. Commit IDs and `minimumOrca` are listing data.
The offline verifier checks local content against the catalog and cannot
verify upstream Git provenance. A worker must also satisfy Ruca's local
plugin API and module limits. Catalog verification accepts up to 2,000
directory entries, 50 MiB in total and 1 MiB per file, without links.

## Runnable plugin

`ruca plugin system` or `ruca plugin system status` indicates the global active state of the current profile. The default value for both existing and new profiles is `enabled`. `ruca plugin system disable` waits until the currently running worker call completes, then disables subsequent worker commands, manual events, and automatic worktree events. The theme list is cleared and upon re-reading the appearance, the system default theme is applied. From this state, the selected theme saved as `theme reset` can be directly removed.

`ruca plugin system enable` will reapply the previously activated plugin and the saved theme. Snapshot approval, individual activation status, settings, and repository are preserved in the profile. `ruca plugin status <key>` displays the settings for an individual plugin.

```sh
ruca plugin worker install --path /path/to/hello-orca
ruca plugin worker show hello-orca
ruca plugin worker show hello-orca --snapshot
ruca plugin worker run hello-orca hello-ping
ruca plugin worker list
ruca plugin worker remove hello-orca
```

Installation verifies v2 `orca-plugin.json`'s `execution: trusted-worker` and saves the UTF-8 `.js`·`.mjs` module inside the package to the profile. The result's `snapshotId` is a serialized manifest along with SHA-256 identifiers for the module path and content. Even if the original folder is moved or modified, the installed version is used during execution. Installing again from the same path takes in changes while the worker is disabled. While it is enabled, changed code is refused: review it, then run `ruca plugin refresh <worker-key> --approve <approvalFingerprint>`. Saved key-value pairs are preserved. A single-file worker installed from a previous version can be executed immediately. The `snapshotId` of this worker is issued when it is refreshed.

Static `import`·`export … from` and dynamic `import()` are connected only within the package using relative paths from the current module's `./` or `../`. If no extension is specified, they are searched in the order of `.js`, `.mjs`, `/index.js`, `/index.mjs`. When installing, QuickJS compiles the static dependencies of the entry point. Modules loaded dynamically are compiled the first time they are used. TypeScript source files to be deployed must be pre-converted to JavaScript. Hidden items and `node_modules` are excluded from collection, and symbolic links are not allowed in the package root or collection target. Modules are limited to a maximum of 128, 1 MiB per file, and a total of 4 MiB. Directory traversal is limited to 24 levels and 2,048 items.

When executing a command, the Rust host starts QuickJS. `--args` can receive JSON. `workspace:read` retrieves the list of registered project and worktree entries; `storage:own` allows the plugin to access a persistent key-value store. On command failure, the store changes are reverted. Removal also deletes the plugin's state.

When a worker declares `settings:own` permission, it reads and saves settings to `orca.settings.get()` and `set(key, value)`. For the key declared in `contributes.settings`, it applies the manifest's default value, data type, enumeration values, numeric range, and string length constraints. Operators can also query, modify, and restore keys declared via CLI.

```sh
ruca plugin worker setting hello-worker-panel
ruca plugin worker setting hello-worker-panel suggestionOrder --value '"reversed"'
ruca plugin worker setting hello-worker-panel suggestionOrder --reset
```

Settings are stored separately from the main repository on a per-plugin basis. When a plugin is reinstalled, its settings are preserved, and failed worker calls rollback both settings and repository changes together. Keys directly saved by a worker can be read within the worker. `settings.onDidChange` and `storage.onDidChange` convey changes that occurred during the same execution.

Each plugin can be verified by its installation folder or installed key. When the worker is disabled, all command invocations, manual events, and automatic worktree events are halted, while the repository and settings are preserved. Upon re-enabling, the plugin checks the installed manifest and module hashes. The final argument of the following command should contain the full \`approvalFingerprint\` of the verification result. When reinstalled in a disabled state, the new snapshot remains disabled.

\`\`\`sh
ruca plugin inspect ./hello-worker
ruca plugin disable hello-worker
ruca plugin inspect hello-worker
ruca plugin enable hello-worker --approve 'sha256:…'
\`\`\`

The data-only theme pack is activated with \`ruca plugin enable <key>\`. When a selected theme is deactivated, it reverts to the default theme. If the worker and theme pack keys match, specify the target with \`--kind worker\` or \`--kind theme\`. Existing profile workers and theme packs are read in an active state.

The installation status is queried as \`ruca plugin status <key>\`. \`ruca plugin refresh <worker-key>\` reads the package with the same key from the registered source folder. If the source or permission has changed on an active worker, it checks the source directory and specifies \`--approve <approvalFingerprint>\`. Calls can be made to refresh the snapshot of inactive workers, but they will not be activated separately until explicitly activated.

`ruca plugin logs <worker-key>\` returns the most recent 200 records in chronological order, including declared command/event names, execution timestamps, and success/failure/inactive results. Passing `--after <cursor>\` in a subsequent query retrieves records after the current ones, and `--clear\` clears all records for the worker. Arguments, return values, error messages, SDK log messages, repository data, and configuration values are not included in these records.

Events declared in the manifest can be delivered via `ruca plugin worker emit <plugin> <event> --payload '<JSON>'`. After a worktree is created, permissions are granted to subscribers who receive `workspace.created` via `ruca worktree create`. Execution time is 2 seconds per call, QuickJS heap is 48 MiB, and each plugin consumes 5 MiB of storage. Methods provided by the headless SDK can be verified via `sdk.host.has`. Plugins requiring Node.js modules, network access, filesystem access, or interactive UI panels require additional portability efforts.

### Static plugin panels

Open an installed worker in **Settings → Plugins → Panel previews** or use
the CLI to list its supported panels and preview one. Local previews work
while the worker is off. The list also reports the installed
`approvalFingerprint` and the number of unsupported entries.

```sh
ruca plugin worker panels sample.tools
ruca plugin worker panel sample.tools review
```

In an existing v2 trusted-worker manifest, add this object to
`contributes.panels`. Use a unique lowercase panel ID with digits and
single dashes between words.

```json
{"id":"review","title":"Build status","ui":"components","entry":"review.mjs"}
```

The entry must be a separate `.js` or `.mjs` module in the installed
snapshot. This example uses Orca's component factory with fixed values.

```js
import { h, Stack, Heading, Text, Badge, List, ListItem, Progress } from "orca"
export default function Panel() {
  return h(Stack, null,
    h(Heading, null, "Release checklist"),
    h(Text, null, "Check the build before publishing."),
    h(Badge, {tone: "warning"}, "Review needed"),
    h(List, {label: "Steps"},
      h(ListItem, {title: "Run tests", description: "Include the desktop suite"}),
      h(ListItem, {title: "Read release notes"})),
    h(Progress, {label: "Checklist", value: 50})
  )
}
```

Ruca parses a single import from `orca` and one default, zero-argument
function returning a literal `h(...)` tree. A direct arrow expression also
works. A `Card` accepts a title, optional description and child components.
Badge tones are `neutral`, `accent`, `success`, `warning` and `danger`.
Progress values are integers from 0 to 100. Text and headings each take
one plain string. No code runs to calculate or refresh these values.

Keep each module and its display data within 32 KiB, with at most 128
components and eight levels. Use up to 64 panel declarations per worker,
256 UTF-8 bytes per label and 2,048 per text block. Unsupported components,
callbacks, other imports, HTML, links, expressions, unsafe text or extra
statements make that panel unavailable. Review the display text before
[sharing one panel with a paired client](../ruca-host/README.md#share-one-static-plugin-panel).

Remote file and terminal use the host's shared options, while chat, reservation, and event triggers use session CLI. [Remote host](../ruca-host/README.md) · [Session and bot](../ruca-sessions/README.md)

## Google Workspace

`ruca google` reads the Google OAuth access token from `GOOGLE_WORKSPACE_ACCESS_TOKEN` for the current process. Other accounts are selected by variable name as `--token-env WORK_GOOGLE_TOKEN`. It grants permission scopes for APIs to be used with existing OAuth clients and provides a new token upon expiration. The result of each command preserves the Google response fields. The list specifies `--limit 1..100` and the next page passes the response's `nextPageToken` to `--cursor`. [Google OAuth scopes](https://developers.google.com/identity/protocols/oauth2/scopes)

| Service | Command | Scope |
| --- | --- | --- |
| Gmail | `list`, `get`, `labels`, `modify`, `draft` | Search, message header or `--full` MIME inspection, label addition/removal, generate draft for RFC 5322 file without sending. Read access broader than `gmail.metadata` is required to use search terms. [Message list](https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.messages/list) · [Draft](https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.drafts/create) |
| Calendar | `calendars`, `events`, `get`, `create`, `rename` | Queries the default or specified calendar. Daily events can be created without attendees, and the end date is not inclusive. A quotation mark including `etag` is required when modifying the event title. [Event list](https://developers.google.com/workspace/calendar/api/v3/reference/events/list) · [Conditional modification](https://developers.google.com/workspace/calendar/api/guides/version-resources) |
| Drive | `list`, `get`, `mkdir` | Search by name and parent folder, excluding the trash, and retrieve metadata. A unique ID is first assigned before folder creation. [file list](https://developers.google.com/workspace/drive/api/reference/rest/v3/files/list) · [ID reservation](https://developers.google.com/workspace/drive/api/guides/create-file) |
| Docs | `get`, `create`, `append`, `replace` | Document retrieval · creation and conditional general text addition · substitution with `revisionId`. The file's text is up to 64 KiB. [Document retrieval](https://developers.google.com/workspace/docs/api/reference/rest/v1/documents/get) · [Batch editing](https://developers.google.com/workspace/docs/api/reference/rest/v1/documents/batchUpdate) |
| Sheets | `get`, `create`, `read`, `write`, `append` | Spreadsheet metadata and A1 range retrieval, creation, overwrite, and row addition. Input is a JSON array of row objects and records in RAW mode. Supports up to 20,000 cells and 1 MiB per request; large integer identifiers are input as strings. [cell retrieval](https://developers.google.com/workspace/sheets/api/reference/rest/v4/spreadsheets.values/get) · [cell update](https://developers.google.com/workspace/sheets/api/reference/rest/v4/spreadsheets.values/update) |
| People | `contacts`, `find` | Retrieves the name, email, and phone number from the contact list of the currently logged-in user. Performs Google's empty search preparation request prior to prefix search. [Contact list](https://developers.google.com/people/api/rest/v1/people.connections/list) · [Search](https://developers.google.com/people/api/rest/v1/people/searchContacts) |

```sh
ruca google gmail list --query 'label:inbox' --limit 10
ruca google gmail draft --message-file draft.eml
ruca google calendar events --calendar primary --from 2026-12-01T00:00:00Z
ruca google calendar create --title 'Planning' --start 2026-12-01 --end 2026-12-02
ruca google drive mkdir 'Meeting notes' --parent root
ruca google docs append DOC_ID --revision REVISION_ID --body-file notes.txt
ruca google sheets read SHEET_ID "'Team notes'!A1:B5"
ruca google sheets append SHEET_ID "'Team notes'!A1:B5" --values-file rows.json
ruca google people find 'Kim'
```

A modification request is submitted only once. If the calendar schedule or Drive folder creation response is unclear, query the same ID to verify the creation result. Requests that cannot verify the result are displayed with an error message; therefore, before retrying, query the target resource. API responses are limited to 8 MiB, and HTTP request duration is capped at 30 seconds.

## Jira Cloud

One process uses one Jira Cloud site. Set the Atlassian account email and API token at `JIRA_SITE`, and at `https://<tenant>.atlassian.net`, `JIRA_EMAIL`, and `JIRA_API_TOKEN`. For a token issued with a specified scope, set `JIRA_CLOUD_ID` as well. After the CLI verifies the Cloud ID from the site, it sends an authentication request to the Atlassian gateway. You can verify that the site configured at `--site` matches the target of the command. [Atlassian API token ](https://support.atlassian.com/atlassian-account/docs/manage-api-tokens-for-your-atlassian-account/)

```sh
ruca jira connection --json
ruca jira list --filter assigned --limit 20 --json
ruca jira search 'project = ENG ORDER BY updated DESC'
ruca jira project list
ruca jira project types --project ENG
ruca jira project fields --project ENG --type 10001
ruca jira create --project ENG --type 10001 --title 'Login error' --body-file details.txt
ruca jira issue ENG-123 --json
ruca jira issue ENG-123 --stream
ruca jira status list ENG-123
ruca jira status set ENG-123 --to 'In Progress'
ruca jira assignee list ENG-123 --query kim
ruca jira assignee set ENG-123 --to-id "$JIRA_ACCOUNT_ID"
ruca jira priority list
ruca jira priority set ENG-123 --to-id 2
ruca jira comment list ENG-123
ruca jira comment list ENG-123 --start 0 --limit 50 --stream
ruca jira comment add ENG-123 --body-file -
ruca jira label add ENG-123 --label backend --label urgent
```

For `jira issue` and `jira comment list`, `--stream` writes one JSON object per line. Concatenate the `content` values of the `chunk` events and parse the resulting JSON after the final `end` event. Comment paging uses `--start` and `--limit`. Each chunk holds up to 256 Ki UTF-16 code units and the Jira HTTP client accepts responses up to 8 MiB. A paired runtime can read the same payloads for issue keys its owner explicitly shares. See the [host Jira guide](../ruca-host/README.md#read-an-approved-jira-issue-over-runtime-pairing).

The list filter is `assigned`, `reported`, `done`, `all`. `all` retrieves unfinished issues from accessible projects. The issue list and JQL search pass the response's `nextPageToken` to `--cursor` to read the next page. Project, metadata, comment, user, and priority lists use `--start` and `--limit`. `--json` contains the Jira response under `result`. [Jira Cloud issue search ](https://developer.atlassian.com/cloud/jira/platform/rest/v3/api-group-issue-search/)

On creation, pass site-specific additional fields as `--fields-json`. Specify the account ID or array of account IDs in `--user-field <field-name>`. The body is limited to a maximum of 64 KiB and stores general text line by line as Atlassian Document Format paragraphs. You can directly select a transition ID in `status set --to-id`. Clear the assignee and priority in `clear`. `label add` and `label rm` modify only the specified items. `label set` replaces the entire list.

Field updates and state transitions in Jira read the updated value back to verify. Issue and comment creation return the assigned ID. If the connection drops during transmission or the response does not confirm the change, the command fails. Before retrying the same write operation, verify the result in Jira. [Jira Cloud Issue API](https://developer.atlassian.com/cloud/jira/platform/rest/v3/api-group-issues/)

You can view favorite JQL, issue summaries, user search, and board display order. Board order is returned when a project has a single board. For attached image retrieval, the CLI first identifies the image ID from the issue metadata and then retrieves up to 8 MiB of content from the content API of the same tenant. `image` specifies a new local file path. The CLI verifies the media type, file signature, and byte count before saving the file. [Jira Attachment API](https://developer.atlassian.com/cloud/jira/platform/rest/v3/api-group-issue-attachments/)

```sh
ruca jira test-connection
ruca jira favourite-filters
ruca jira summary ENG-123
ruca jira users kim
ruca jira project status-order ENG
ruca jira attachment list ENG-123
ruca jira attachment image ENG-123 10021 --output ./screenshot.png
```

## GitLab issue and merge request

`ruca gitlab` reads GitLab group/subgroup and project from the selected registered Git worktree `origin`. The default instance is GitLab.com. The default worktree is the current directory and can be selected as `--worktree PATH`. The public API can be queried anonymously. To query and write private projects, the `GITLAB_TOKEN` environment variable with the appropriate work permission must be used.

```sh
ruca gitlab issue list --state opened --page 1 --limit 20 --json
ruca gitlab issue show '#42'
ruca gitlab issue create --title 'Fix the build' --body-file ./description.md
ruca gitlab issue comment '#42' --body-file -
ruca gitlab issue discussions '#42' --page 1

ruca gitlab mr list --state merged --search release
ruca gitlab mr show '!37'
ruca gitlab mr comment '!37' --body-file ./comment.md
ruca gitlab mr discussions '!37' --page 1
ruca gitlab mr discuss '!37' --body-file ./discussion.md
ruca gitlab mr inline '!37' --base-sha "$base" --start-sha "$start" --head-sha "$head" \
    --path src/lib.rs --line 12 --body-file ./review.md
ruca gitlab mr reply '!37' "$discussion_id" --body-file ./reply.md
ruca gitlab mr resolve '!37' "$discussion_id"
ruca gitlab mr merge '!37' --sha "$head" --squash
```

`ruca gitlab mr pipeline 42 --sha "$MR_HEAD_SHA" --json` returns the results and workflow/triggers status of the pipeline selected in the MR. `mr checks` performs the same action. A forked pipeline executed in the source project is retrieved from the project ID specified in the MR. Merge results or commits generated from merge trains are distinguished by `headSha` and `pipeline.sha`. Workflows include GitLab status and `allowFailure`, while triggers display the subpipeline ID and status. Individual workflow tasks and logs of subpipelines are not retrieved. Up to 1,000 workflows and triggers can be retrieved per request. A new query is required if the MR's head or the selected pipeline changes during retrieval. [GitLab Pipeline API](https://docs.gitlab.com/api/pipelines/) · [GitLab Job API](https://docs.gitlab.com/api/jobs/)

Issues and merge requests are selected under the project's `iid`. HTTPS issue, work_item, and merge request links for the same project are also available. The list and discussion pages return `items`, `nextPage`, and GitLab-provided `totalCount` and `totalPages`. Default 20 items, maximum 100 items. When there is no page header, it returns the next page number for a full page. Discussions include GitLab's original string `id` and individual `notes`. Replies and resolutions use the discussion ID and reopen the discussion with `--unresolve`. [GitLab Discussion API ](https://docs.gitlab.com/api/discussions/)

Line reviews include `mr show`'s `diff_refs.base_sha`, `start_sha`, `head_sha` values and the line number of the new file. For files with renamed names, `--old-path` can be used. Merging requires sending the source commit SHA as a mandatory parameter, and the merge will be terminated if the source branch has moved and GitLab returns a conflict. `--squash` is used to request a squash, and the default merge behavior follows the GitLab project settings. Self-hosted, separate rebases, and scheduled automatic merges are outside the scope of this command. The request body is limited to 64 KiB per item, and the response is limited to 8 MiB; automatic retry of merge requests or redirection to a different URL is not supported. [GitLab merge request API ](https://docs.gitlab.com/api/merge_requests/)

Labels for issues and MRs are added or removed only with specified names. Lists of assignees and reviewers are fully replaced and can be explicitly cleared. Work logs are read up to 8 MiB based on UTF-8. On retry, pipeline IDs, commit hashes, and job names from previous and new work are compared. Tasks are queried across the entire account selected. [GitLab Issues API](https://docs.gitlab.com/api/issues/) · [GitLab Jobs API](https://docs.gitlab.com/api/jobs/)

```sh
ruca gitlab test-connection
ruca gitlab labels
ruca gitlab labels --names
ruca gitlab assignable-users --all
ruca gitlab members
ruca gitlab todos --limit 20
ruca gitlab rate-limit
ruca gitlab issue edit '#42' --add-label backend --assignee 7
ruca gitlab issue edit '#42' --add-assignee alice --remove-assignee former --state closed
ruca gitlab mr edit '!37' --ready-for-review
ruca gitlab mr reviewers '!37' --reviewer 8
ruca gitlab mr edit '!37' --reopen
ruca gitlab job trace 1234
ruca gitlab job retry 1234 --pipeline 23
ruca gitlab work-item list --state opened --limit 20
ruca gitlab work-item count --search 'release'
ruca gitlab work-item show '!37'
ruca gitlab issue attach '#42' ./build.log
```

Issues can have `--add-assignee USERNAME` and `--remove-assignee USERNAME`, which are repeatable, and also receive `@username`. GitLab applies additions and removals from the assignee list, preserving assignees added by other users simultaneously. `--assignee ID` and `--clear-assignees` are used for full replacement. Issue and MR status values use `--state opened|closed`, and `--close` and `--reopen` are also available. MR's `--ready-for-review` removes the draft flag. [GitLab GraphQL change operations](https://docs.gitlab.com/api/graphql/reference/mutations/) · [Draft merge request](https://docs.gitlab.com/user/project/merge_requests/drafts/)

When multiple fields are specified, Ruca first updates the title, body, status, and labels via the REST API, then applies removal or addition of assignees, or reverts a merge request draft via GitLab GraphQL. Finally, it reads the updated values again via the REST API. If any step fails, earlier changes might have already been applied. `issue show`·`mr show` to verify the current state, and then re-request only the necessary updates. [GitLab Issue API](https://docs.gitlab.com/api/issues/#update-an-issue) · [GitLab Merge Request API](https://docs.gitlab.com/api/merge_requests/)

`labels --names` returns the full label name, `assignable-users --all` returns an array containing the project user's ID, username, display name, avatar, and status. Full retrieval reads up to 100 entries per page, with a maximum of 100 pages. For larger projects, `labels` and `assignable-users` can retrieve individual pages using `--page` and `--limit`. `rate-limit` is fetched anew each time from the current worktree account. `rest` contains limits, remaining count, and initialization timestamp (in Unix milliseconds), while `fetchedAt` contains the query timestamp (in Unix milliseconds). If the limits header is absent, `rest` is `null`. Existing `resetEpochSeconds` retains second-level precision. `rate-limit --receipt` returns the original `{ok,snapshot}` format, and the `rest.resetAt` of that format is in seconds. Independent CLI processes fetch the data anew each time. On long-running host, `ruca-remote gitlab-rate-limit --force` bypasses a 30-second cache. [Project user API](https://docs.gitlab.com/api/projects/#list-all-users-of-a-project) · [GitLab quota response header](https://docs.gitlab.com/administration/settings/user_and_ip_rate_limits/)

The corresponding CLI command for the original RPC is as follows table. Project operations use the registered checkout and selected instance. `rate-limit` can be retrieved using the GitLab account selected in the profile even outside the checkout. Ruca's `--json` output encapsulates the result into command-specific keys such as `result.labels`, `result.assignableUsers`, and `result.rateLimit`. The original `projectRef.host` and `projectRef.path` correspond respectively to `--host` and `--project-ref`. [Original RPC input contract ](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/source-control/gitlab-params.ts) · [Original public client format ](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/preload/api/gitlab/gitlab-api.ts)

| original method | Ruca command |
| --- | --- |
| `gitlab.updateIssue` | `gitlab issue edit` Title·Body·Status·Label·Assignee Change |
| `gitlab.updateMR` | `gitlab mr edit` title·body·label·review preparation status |
| `gitlab.mergeMR` | Specify a source commit with `gitlab mr merge !12 --sha SHA [--squash]` for regular·squash merge |
| `gitlab.updateMRState` | `gitlab mr edit --state opened\|closed` |
| `gitlab.listAssignableUsers` | `gitlab assignable-users --inherited` query members up to the upper group |
| `gitlab.listLabels` | `gitlab labels --picker` |
| `gitlab.rateLimit` | `gitlab rate-limit [--force] [--host HOST]` |

Self-hosted GitLab registers environment variable names for a known account, including an HTTPS host and a dedicated token, and then selects accordingly. The registered host and HTTPS port are the target for the API. The SSH port for Git SSH remotes can be used separately. Existing account settings and default environment variables `GITLAB_TOKEN` are used, and GitLab.com is selected. The `/api/v4` and `/api/graphql` provided at the root of the HTTPS instance are used.

```sh
ruca account set gitlab company --gitlab-host git.example.org:8443 --token-env COMPANY_GITLAB_TOKEN
ruca account select gitlab company --repo /work/source
ruca gitlab --worktree /work/source --host git.example.org:8443 --project-ref group/fork issue show '#7'
ruca gitlab --worktree /work/source --host git.example.org:8443 --project-ref 89 mr edit '!3' --ready-for-review
```

`--project-ref` receives the project ID of the same instance, group/project path, URL-encoded path, and HTTPS project URL. Ruca verifies the project's ID, full path, and public URL from GitLab's project lookup result, then uses the numeric ID in REST requests and the verified full path in GraphQL. Inputs with different hosts or ports, path traversal, or external redirection are rejected. [GitLab Project API](https://docs.gitlab.com/api/projects/#retrieve-a-project) · [GitLab REST Path Encoding](https://docs.gitlab.com/api/rest/#namespaced-paths)

`work-item` maintains page and count per issue and MR. If the total count cannot be sent without paging in GitLab, then `countsComplete` is `false`. Attachments involve uploading files under 8 MiB to the project and then posting a link comment to the corresponding issue. If the comment cannot be viewed after upload, an error displays the upload ID and the revised Markdown to be used again. [GitLab Markdown uploads API ](https://docs.gitlab.com/api/project_markdown_uploads/)

## Local diagnosis and cleanup, Git message draft

`ruca cleanup scan` shows the size, changes, and dependency workspace of saved Git worktrees. `ruca cleanup history-usage` separately aggregates the general session and saved session of Codex Home. Size is the sum of file lengths, and if a directory tree exceeds 100,000 items, it is displayed as `truncated`.

`ruca cleanup history-usage --rollouts-only --codex-home PATH` counts only rollout files in the session, archive, and profile-merge directories for the selected home. Hard links to the same file count once. `bytes` is the number of allocated bytes on Unix and the file length on Windows. `rollouts` is the file count. At 4 million entries or 60 seconds, or if a directory cannot be read, the command returns `complete: false` and the size measured so far. To include history directories linked outside the home, select that home directly.

`ruca ports list --worktree <path>` finds user-owned TCP listeners currently running within a workspace using lsof on Unix. `ruca ports check --worktree <path> --pid <PID> --port <port>` sends an HTTP HEAD request to the loopback server belonging to the workspace at the time of inquiry. To shut down a development server on macOS or Linux, use `ruca ports stop --worktree <path> --pid <PID> --port <port>` with the same PID and port. The command acquires the process identifier of the operating system, re-verifies the owner, workspace, and listener, then sends a SIGTERM. The actual shutdown time depends on how the server handles the signal.

You can also use `ruca ports list --worktree <path>` and `ruca ports check --worktree <path> --pid <PID> --port <port>` on Windows. The list is obtained by checking the working directory of processes belonging to the current user SID in the Windows IPv4 and IPv6 TCP tables. It skips unreadable processes, network drives, reanalysis points, and separate registration folders or Git checkouts under subdirectories. After establishing a loopback connection, HTTP verification sends `HEAD /` by rechecking the server-side address pairs, owning PID, and working directory. Windows' `ruca ports stop --worktree <path> --pid <PID> --port <port>` then calls `TerminateProcess` on the verified process handles. If a process has cleanup tasks to perform while running, use the normal termination command provided by the server.

`ruca repo settings --repo <path> hooks` reads the setup·archive scripts and issue commands. The setup and archive scripts are the repository's: a local script set on the project's page of the desktop app runs instead of them. `issue-command --file <file>` specifies the issue commands for the personal profile, and `--clear` restores to the previous `.orca/issue-command` or `orca.yaml` value. The CLI stores and prints an issue command and never runs it. The desktop app does, in a workspace created from a GitHub or GitLab issue, once the user agreed to its exact text.

The owner CLI's `ruca --json repo settings --repo <path> setup-imports` reads the configuration of registered Git projects and returns `result.candidates`. The candidate's `files` is the source, `setup` and the optional `archive` is the command to be reviewed, and `unsupportedFields` is the name of the skipped field. During retrieval, file and hook configurations are opened in read-only mode, and the command is treated solely as output data.

| Candidate priority | configuration file | The retrieved value |
|---|---|---|
| Superset | `.superset/config.json`, `config.local.json` | setup·teardown. Local strings·lists are replaced, and local before·after are appended to the command before and after. |
| Conductor | `.conductor/settings.toml`, `settings.local.toml`, `conductor.json` | scripts.setup·archive. Local TOML takes precedence by key, and it skips the legacy JSON if a valid shared TOML is present. |
| Codex | `.codex/environments/environment.toml` | A valid TOML string for setup.script and cleanup.script. actions are specified in a separate field. |
| cmux | `.cmux/cmux.json`, `cmux.json` | The first command string pointing to a setting operation, specified by name, title, or keyword. |
| Cursor | `.cursor/environment.json` | install string or list. Comments and trailing commas are allowed. |
| Capy | `.capy/setup.json` | scripts.initialize. refresh·startup·commands are listed separately. |
| Package manager | `package.json`, package lock file | npm, pnpm, Yarn, Bun install command. packageManager takes precedence; automatically skips automatic selection if package lock file manager conflicts occur. |
| GitHub Copilot | `.github/workflows/copilot-setup-steps.yml` | Dedicated job's sh·bash run step. Checkout is omitted; other Actions, step-specific environments, runner-exclusive commands, and project-external work directories are separately indicated. |
| Dev Container | `.devcontainer/devcontainer.json`, `.devcontainer.json` | onCreateCommand·updateContentCommand·postCreateCommand order. Read named command, string, shell quoting not needed argv. |

The workspace path and name in Copilot·Dev Container are displayed using the original compatible environment variables `${ORCA_WORKTREE_PATH}` and `${ORCA_WORKSPACE_NAME}`. File size is 256 KiB, command is 64 KiB, command list is 256 entries, and unsupported field list is up to 128 entries. YAML supports data values and limited aliases and merging. User-defined tags, multiple documents, invalid UTF-8, symbolic links, and configuration files within registered sub-projects are skipped.

`ruca doctor --worktree <path> --json`'s workspace.checks finds Rust, Go, Python, Ruby, and JavaScript tools needed for Git and checkout in the PATH and reports missing commands. It also reports available disk space in bytes for a volume with a checkout, failing if less than 1 GiB and warning if less than 5 GiB.

In the local Ollama case, query the installed model with `ruca git models` and create a commit draft for staged changes with `ruca git draft --model <name>`. Adding `--review-base main` generates a PR title and body from the difference between the base branch and HEAD. The response is output as reviewable text, and the current server is at 127.0.0.1 with the default port 11434. [Ollama generation API](https://docs.ollama.com/api/generate) · [Model list](https://docs.ollama.com/api/tags)

## Branch stack and hosting review

`ruca review plan --base main part-one part-two` checks each pair in `main → part-one → part-two` order and shows the commit IDs, ahead and behind counts, and whether the local branches match the last fetched origin refs. `ruca review create --base main --head part-one --title "..." --body-file review.md` publishes both branches and creates a GitHub PR or GitLab MR. [Create a GitLab MR](https://docs.gitlab.com/api/merge_requests/#create-merge-request)

From a registered Git worktree, `ruca review create-stack --base main feature/base feature/api feature/ui --dry-run` retrieves the actual remote commits and open reviews for each published branch. By subtracting `--dry-run` from the same command, the previous step's branch is used as the base for creating a PR or MR. The default title is the branch name. To specify it directly, instead of providing a branch list, pass a JSON in the following format using `--layers-file layers.json` or `--layers-file -`. Supports up to 32 stages and 64 KiB of input.

```json
[
  {"head":"feature/base","title":"Add base types","body":"First step"},
  {"head":"feature/api","title":"Add the query API","draft":true}
]
```

GitHub.com registers adjacent PRs natively within the same repository stack. If a PR is already open on the starting base, it is linked on top of that. To proceed as a regular PR chain in repositories without GitHub Stacks functionality, explicitly specify `--reviews-only`. GitLab.com creates a merge request chain within the same project and fixes the project numeric ID. Select repository accounts and follow each provider's permissions. Forks and self-hosted instances are excluded from the scope. [GitHub Stacks REST API](https://docs.github.com/en/rest/pulls/stacks) · [GitLab Merge Requests API](https://docs.gitlab.com/api/merge_requests/)

On failure, the command exits with a nonzero code. In `--json` output, `result.stack.layers` lists verified reviews and their numbers. The `failure` field shows where work stopped and whether the response might have been lost. Input or preflight errors before the first write return only an error message. A retry reuses open reviews for the same published branches and stacks whose branches are exactly adjacent. Existing review titles and bodies are preserved. The creation API accepts branch names, so a remote change between read and write is still possible. The command rechecks the response, branches, and reviews and stops before the next step if the outcome is uncertain.


`ruca worktree ps --worktree PATH` lists the current user’s process IDs and working directories inside a registered checkout on macOS and Linux with `lsof`. It includes processes in subdirectories. The list is a snapshot.

`ruca worktree prepare-base --repo PATH` prints the effective local ref and its commit before creating a checkout. Use `--base BRANCH --remote NAME` to fetch that branch from a configured Git remote into its remote-tracking ref. Pass the returned commit to `ruca worktree create --base COMMIT` to use the reviewed version.

Use `ruca worktree prepare-base --repo PATH --base origin/main --refresh` to update the selected tracking branch before creating a checkout. It reports `fetched`, `cached` if the update failed but the tracking commit is available locally, or `local` for a local base. With no explicit base, the command checks the saved base, `origin/HEAD`, then `HEAD`. A missing unqualified branch is looked up on `origin`. Pass `--refresh-base` to `ruca worktree create` to create the linked checkout directly at the resolved commit. If the remote is unavailable and the ref is cached, the CLI reports the cached commit on stderr.

To create a checkout for a GitHub pull request or GitLab merge request, run `ruca review --worktree PATH prepare-base pr 17` or `ruca review --worktree PATH prepare-base mr 17 --remote upstream`. The command fetches the review head published by the chosen Git remote and prints its commit. Use that commit with `ruca worktree create --repo PATH --name review-17 --base COMMIT`. A missing review or unavailable remote returns an error. JSON output includes the local ref that retains the fetched commit.



### Composio tool search and user-specific connections

`COMPOSIO_API_KEY` Set the Composio project key you selected, then use the following command. The list contains a maximum of 100 items. The next page passes the response's `next_cursor` to the same command's `--cursor`.

```sh
ruca composio toolkits --search calendar
ruca composio tools --toolkit gmail --query "list drafts" --limit 10
ruca composio tool GMAIL_LIST_DRAFTS
ruca composio connections --user-id user_123
```

`tool` retrieves the latest version of the input/output schema. `connections` returns the ID, user ID, toolkit identifier, and status for a non-shared connection belonging to the specified user. Authentication status or token is excluded from the output, and the request is terminated if the server returns a connection belonging to another user or a shared connection. [Composio v3 Toolkit List ](https://docs.composio.dev/reference/v3/api-reference/toolkits/getToolkits) · [Tool List ](https://docs.composio.dev/reference/v3/api-reference/tools/getTools) · [Tool Details ](https://docs.composio.dev/reference/v3/api-reference/tools/getToolsByToolSlug) · [Connection List ](https://docs.composio.dev/reference/v3/api-reference/connected-accounts/getConnectedAccounts)

After verifying the authentication settings ID in the project dashboard, directly executing the following command will generate a login request for that user.

```sh
ruca composio connect-link --user-id user_123 --auth-config-id ac_example
```

The `redirect_url` is an expiring link for the specified user only. After the user opens it in their browser and signs in, query `connections` again for the same user. Check that the account matching the returned `connected_account_id` is `ACTIVE`. Composio and the provider handle sign-in and consent. [Issue a Composio v3 sign-in link](https://docs.composio.dev/reference/v3/api-reference/connected-accounts/postConnectedAccountsLink) · [Hosted sign-in](https://docs.composio.dev/docs/authentication/manually-authenticating)

To disconnect, specify the user confirmed in `connections` along with the connection ID.

```sh
ruca composio disconnect ca_example --user-id user_123
```

Ruca queries for a user, connection ID, and shared condition, and then deletes the ID if a match is found. The query and deletion are separate API requests. This command removes a connection in Composio and does not request token revocation from the provider. [Composio v3 connection deletion](https://docs.composio.dev/reference/v3/api-reference/connected-accounts/deleteConnectedAccountsByNanoid)


Register an existing directory in a saved project group with `ruca folder create --group "$GROUP_ID" --path "$FOLDER" --name Research --json`. Omit `--path` to register the group’s saved parent directory. The command reports the committed folder record and preserves the directory contents.

`ruca folder list --json` lists registered plain folders, including archived or currently missing entries. Pass an ID to `ruca folder update --id "$FOLDER_ID" --updates '{"comment":"Ready","isUnread":false}'` to edit the saved record. Use `ruca folder delete --id "$FOLDER_ID" --json` to forget the registration, including when the folder is archived or missing. The command preserves files and sessions and reports whether it removed a record. Paired access and supported fields are documented in the [host guide](../ruca-host/README.md).

The owner and pairing CLI's `git stage --scope all|tracked` preserves the index stage of paths in merge with unresolved conflicts. `all` excludes shared symbolic links that are set in the project. It uses the paths saved with `worktree.sharedDirectories` and `ruca repo settings --repo PROJECT shared-links --path NAME` in the main repository's `orca.yaml`. You can iterate `--path` to replace the list and empty it with `--clear`. General files with the same name are staged normally.

`ruca automation list|show|create|edit|run|runs|remove` manages the automations of the profile. What it creates or changes stays off until the user switches it on in the desktop window. The [usage guide](../../docs/usage.md) says how, and which runs the agent of a chat may start.

`ruca agent preferences` queries the terminal agent selection setting. It can be changed to `--default codex`, `--disable aider`, or `--enable aider`. `--default blank` opens a shell, and `--default auto` returns to auto-selection. `ruca agent launch` selects the default agent installed and activated within the registered workspace. If the default agent is unavailable, it follows the catalog order; if no agent is selected, it opens a shell. `--agent ID` explicitly executes the installation.

The hook settings saved in a project group are edited using `ruca project group update GROUP_ID --hook-settings policy.json`. For example, `{"mode":"override","setupRunPolicy":"ask","commandSourcePolicy":"run-both","scripts":{"setup":"echo local setup","archive":""}}` appends local command lines to the end of a shared script. `ruca --json project group check-hooks GROUP_ID --effective` displays the YAML read from the group folder, selected settings, and final commands without executing them.

A Bitbucket Cloud account references environment variables using `ruca account set bitbucket work --token-env WORK_BITBUCKET_TOKEN` and specifies the project using `ruca account select bitbucket work --repo /path/to/repo`. For workspace and repository access tokens, use Bearer authentication; when using Atlassian email and API token, additionally include `--email-env WORK_BITBUCKET_EMAIL`. From the currently checked-out branch, you can execute `ruca review for-branch`, `ruca review eligibility --base main`, and `ruca review create --base main --head feature --title 'Title' --body-file review.md`. To specify a PR to retrieve, use `for-branch --linked 42`. Creation begins from a clean checkout matching the local branch and the origin's published state. [Bitbucket REST authentication ](https://developer.atlassian.com/cloud/bitbucket/rest/intro/)

When using Gitea, specify the HTTPS web root at `WORK_GITEA_SITE`. You may also include the site's port and installation subpath. After running `ruca account set gitea work --site-env WORK_GITEA_SITE --token-env WORK_GITEA_PAT` and `ruca account select gitea work --repo /path/to/project`, use `ruca review for-branch`, `ruca review eligibility`, and `ruca review create --base main --head feature --title 'Title'` from that checkout. A Personal Access Token (PAT) is transmitted only via `Authorization: token` method for `/api/v1` requests on the selected site. [Gitea Authentication and Page Processing ](https://docs.gitea.com/development/api-usage/)

Azure DevOps sets the HTTPS root for an organization or Server collection at `AZURE_SITE` (example: `https://dev.azure.com/acme`, `https://server.example/tfs/DefaultCollection`). Connects to the repository after `ruca account set azure-devops work --site-env AZURE_SITE --token-env AZURE_PAT`, then saves it at `ruca account select azure-devops work --repo /path/to/project`. When using an OAuth access token, append `--azure-bearer` during registration. From registered checkouts, you can use `ruca review for-branch`, `ruca review eligibility`, and `ruca review create --base main --head feature --title 'Title' --draft`. Negotiates version 7.1·6.1·5.1 and preview flags via API. [Azure DevOps PR API ](https://learn.microsoft.com/en-us/rest/api/azure/devops/git/pull-requests/create?view=azure-devops-rest-7.1)

### Import local files or folders

Select an active registered checkout and an existing destination directory within it. Repeat `--source` in drop order for each local file or directory. External sources are selected on the machine running this owner command.

```sh
ruca --json files import --worktree /projects/demo --dest assets \
  --source /home/me/Downloads/mockups --source /home/me/Downloads/brief.pdf
```

The result contains a `results` array with one entry per source. Imported entries contain `sourcePath`, `destPath`, `kind` and `renamed`. Skipped or failed entries identify the source and reason, and later items still run. The command exits with 1 unless every source was imported. A name collision selects the first free sibling, for example `brief copy.pdf`, then `brief copy 2.pdf`. Directories keep their regular contents, nested structure, Unicode names and empty subdirectories. Each item is published with one exclusive rename after a second content and directory check. A changed source or an existing competing destination never overwrites its original.

The local importer accepts up to 256 explicitly selected paths, with at most 4,096 entries, 64 nested levels and 512 MiB per source. Symlinks, hard-linked files, devices, Git administrative directories, protected import stages and other registered projects are excluded. A rejected subtree produces no visible partial destination. Windows uses an owner-private staging directory in the Ruca profile on the destination volume. Unix creates a private staging sibling on that volume. Copying into a descendant of the source is refused.

This is the owner CLI equivalent of the original desktop `fs:importExternalPaths` operation. The original paired `files.copy` remains the exclusive regular-file copy. The original renderer orchestrates a remote folder drop using directory creation and upload operations; this command handles local imports.

See the original card format and details at `ruca gitlab --worktree /checkout work-item by-path --host gitlab.com --path group/project --kind issue 7` and `ruca gitlab --worktree /checkout work-item details --kind mr 12`. A card returns title, status, author, labels, and project information, while the details include the body and conversations. MR details include project pipeline actions such as diff and approval rules. You can reduce the number of selected queries using `--skip-review-details` and `--mark-viewer-comments false`. [GitLab discussions API ](https://docs.gitlab.com/api/discussions/)

You can use the current checkout's `ruca review create` with repository selections such as GitHub Enterprise Server or self-hosted GitLab. The host and origin of the registered account must match, and you should verify the published Git commits on both sides. Existing owner creation commands for public GitHub.com and GitLab.com retain the previous JSON format.

Upon successfully unlocking a card with `work-item by-path` from owner or pairing, the user can then view the most recent 10 projects from `ruca gitlab recent-projects`. Projects on the same host and path are moved to the front, while missing or rejected cards are not recorded.

### Physically archive and restore a managed Git checkout

On macOS and Linux, the owner can reclaim the working files of a clean managed checkout. Select its registered primary repository, original checkout path and full reviewed commit.

```sh
ruca worktree preview-removal --worktree "$WORKTREE"
ruca --json worktree archive-checkout --repo "$REPO" --worktree "$WORKTREE" --expect-head "$HEAD"
ruca --json worktree list --repo "$REPO" --archived
ruca --json worktree archive-status --repo "$REPO" --worktree "$WORKTREE"
ruca --json worktree restore-checkout --repo "$REPO" --worktree "$WORKTREE"
```

The branch, workspace path, annotations and references remain recorded. Restoration uses the current tip of the preserved local branch and keeps another occupant of the original path intact. A branch checked out elsewhere must be released before restoration. The recreated checkout gets a fresh physical instance ID, and its previously recorded relationship to an unchanged parent is kept. The simpler `worktree archive` and `worktree restore` commands control list visibility while retaining the entire on-disk working tree.

A live terminal, pinned or locked checkout, nested project, dependent child, modified index, untracked or ignored files, and commits that only the checkout's own log has prevent physical archive. These commands support regular local Git checkouts. Sparse worktrees, submodules, tracked symbolic links, external filters and partial clones require owner attention. As with an ordinary Git checkout, empty untracked directories have no representation in the branch. Archive and restore disable Git hooks and run no project setup or teardown scripts.

A durable archive record precedes reclamation. Ruca moves the approved directory to a private location and asks Git to remove that checkout without force. Restore stages the kept branch privately and publishes its directory to the original unused name. After an interrupted command, `archive-status` reports the phase and both private paths. Re-run the interrupted command after resolving any reported path or branch conflict. A replacement file or directory at the original path is preserved. Desktop peers can use the same operations with separate host startup approvals for the original checkout UUID and exact branch tip. See the [paired checkout archive and restore guide](../ruca-host/README.md#physically-archive-and-restore-one-shared-checkout). [Orca physical checkout archive and restore](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/runtime/workspaces/archive/runtime-workspace-archive.ts)

You can use your already logged-in account with GitHub CLI as the default account for a specific project or, on `github.com`, for all projects. `--gh` specifies the absolute path of the executable installed by the owner. `--github-host` has a default value of `github.com` and can also specify the host and port of a self-hosted GitHub.

```sh
ruca account set github work --github-login alice --gh /usr/local/bin/gh --github-host github.example.org
ruca account select github work --repo /work/registered-project
ruca account select github --default --repo /work/registered-project
ruca account set github mine --github-login alice --gh /usr/local/bin/gh
ruca account select github mine
```

When selecting, verify the checkout's `origin` and the specified GitHub CLI account. Subsequently, GitHub data commands and pairing queries for the project are executed using the specified host's login. If the host previously granted pairing query permissions under an existing account, the new account must be re-approved. Only the account name, host, and execution file path and fingerprint are stored in Ruca. An upgrade of the GitHub CLI keeps the account: Ruca accepts a changed program at the same path, or at one that differs only in the version, such as Homebrew's `Cellar/gh/2.61.0/bin/gh`. It then has to be outside every registered Git project and linked worktree, and in a place that only you and administrators can change. If the GitHub CLI has moved elsewhere or the login has expired, the account can be re-verified and re-registered. `--token-env`-configured existing accounts can be used together with project-specific selections.

Ruca logs in and verifies the user ID before using a new token from the specified GitHub host `/user`. When a token is replaced, it reperforms this verification. A paired host ignores a GitHub CLI login that is selected for all projects, and uses one that is selected for the project. Without a selected account, this command and the host use `GH_TOKEN` or `GITHUB_TOKEN` and never the active login of the GitHub CLI, which is for the desktop window. A single process caches successful verifications for the same combination of host, login, and token for up to 5 minutes, retaining up to 128 entries in memory. The memory cache stores only the token hash. When a project explicitly selects an account, it re-verifies with the server.

Use `ruca --json worktree reorder --worktree "$FIRST" --worktree "$SECOND"` to save a first-to-last list of active local Git worktrees. A worktree given twice is refused. The returned count is zero when all saved ranks already fit the request. Reapply `worktree metadata --worktree "$FIRST" --order NUMBER` to give a row an explicit ascending manual order. [Paired order and rank rules](../ruca-host/README.md#save-worktree-display-order)

### Jira Data Center

Register the instance's HTTPS URL, including its context path, and name the environment variable containing the personal access token.

```sh
ruca account set jira office --jira-server https://jira.example.com/tracker --token-env OFFICE_JIRA_PAT
ruca account select jira office
ruca jira test-connection
ruca jira project list
```

The owner CLI uses the instance's REST v2 endpoints and bearer authentication. Use a numeric offset for a continued JQL search. Issue descriptions and comments use Jira Server text, and assignee IDs in this mode are usernames. The host can share this selected instance using its full URL in `--share-jira-site` and the same issue, project and account options. Data Center connections require a Jira version with personal access token support. [Atlassian personal access tokens](https://confluence.atlassian.com/enterprise/using-personal-access-tokens-1026032365.html) · [Jira Data Center search](https://developer.atlassian.com/server/jira/platform/rest/v10006/api-group-search/)

The list of workflows for a registered GitLab project is retrieved with `ruca --json gitlab --worktree /checkout work-item browse --kind issue|mr|combined`. You can select `--page`, `--limit`, `--state` for pagination, and specify `--involvement authored|reviewing` for merge requests and `--assignee @me` for issues. The merge request and issue list is obtained with `--query`. The combined results are formed by reading one page from issues and one page from merge requests, then merging them in order of modification time, with total and page counts based on merge request criteria. If one request fails, the items read from the successful side along with the error are returned. The original response from the existing `work-item list` provider can also continue to be used. [GitLab Issues API ](https://docs.gitlab.com/api/issues/) · [GitLab Merge requests API ](https://docs.gitlab.com/api/merge_requests/)

Add `--receipt` to the GitLab issue or MR `comment` command to verify the project, item, and signed-in user before posting and return the comment ID actually created by the provider. For example, run `ruca --json gitlab --worktree /checkout issue comment 7 --body-file note.md --receipt`. The verified receipt includes the author, avatar, timestamp, and body. If the response is lost, reread the discussion to confirm whether it posted. This mode rejects GitLab quick actions when `/` is the first content on a line. [GitLab Notes API](https://docs.gitlab.com/api/notes/)

`ruca --json gitlab --worktree /checkout mr inline 12 --receipt --path src/new.rs --old-path src/old.rs --line 18 --base-sha BASE --start-sha START --head-sha HEAD --body-file review.md` creates a discussion on the lines added in the current MR diff and verifies the discussion and comment IDs, paths, and line numbers. The three SHAs are the commit values read from `diff_refs` in the MR. Lines that were deleted and lines with no changes in the context require alternative field locations in GitLab. [GitLab Discussions API](https://docs.gitlab.com/api/discussions/#create-a-new-thread-in-the-merge-request-diff)

`ruca --json gitlab --worktree /checkout mr edit '!37' --state closed` returns the current MR object after verifying the project and MR numeric IDs and HEAD. When reopening, use `--state opened`. No write operation is performed if the state already matches; if the write response is lost, the current state is queried. Clients using a branch review cache from another host can manually refresh to immediately view changes. [GitLab MR API](https://docs.gitlab.com/api/merge_requests/#update-merge-request)

`ruca --json gitlab --worktree /checkout issue edit '#7' --receipt --body-file issue.md --add-label triage --add-assignee kim` returns an issue object after verifying the project and issue numbers, and checking whether the selected fields and assignee have been applied. `--state closed|opened`, `--title`, `--remove-label`, `--remove-assignee` can also be combined. Responses that are abruptly cut off are not automatically resent. [GitLab Issue API](https://docs.gitlab.com/api/issues/#edit-an-issue)

`ruca --json gitlab --worktree /checkout mr edit '!12' --receipt --ready-for-review --body-file review.md --add-label reviewed` checks the project and global ID, HEAD, and modified fields of a MR as a local owner and returns a success receipt. Draft lifting and title editing are sent as separate requests. [GitLab MR API](https://docs.gitlab.com/api/merge_requests/#update-merge-request)


`ruca gitlab --worktree PROJECT issue create --title TITLE --body-file BODY` returns the entire GitLab issue created. When adding `--receipt`, it checks registered projects, creators, and issues, then returns the original format `{ok,number,url}`. When creating via pairing, record the UUID indicated as a standard error in `ruca-remote gitlab-create-issue`. Use `--request-id UUID` only upon resubmitting the same request.

### Find the connection name in OpenSSH configuration

`ruca environment ssh-config` lists Host names usable for connections in local OpenSSH configuration and Include files. `--query` searches for the name, explicitly specified HostName, or user, and `--json` returns the ruca environment registered under that name. Other configuration files can be specified using `--config PATH`.

```sh
ruca --json environment ssh-config --query build
```

`ruca environment ssh-config --alias build-07` reads the `Host` pattern in order of specification to display the explicitly defined HostName·User·Port for a single connection name. Applies `*`, `?`, `!` exceptions and the Include from active blocks, with the first specified value taking precedence. Tokenization of HostName is displayed in the form specified in the configuration, and OpenSSH extends it at connection time. The Match conditions excluding `Match all` are delegated to OpenSSH at connection time. [OpenSSH configuration rules](https://man.openbsd.org/ssh_config#Host)

A list without a name displays the aliases declared and the explicit values specified in the block. The wildcard default, Match conditions, proxy, and authentication settings are applied by OpenSSH. Relative Includes are resolved based on the directory of the main configuration file. File name patterns and home paths are supported, while Include paths that vary depending on the target are processed by OpenSSH after target selection.

### Project visibility

`ruca repo visibility --repo PATH` reports the catalog flag. Supply `--hide`
or `--show` to change it. Use `ruca repo list --visible-only` for a filtered
list. The ordinary list still includes hidden projects. Hiding a project
preserves its selection and files and does not revoke sharing permissions.
