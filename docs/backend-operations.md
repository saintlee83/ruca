# Run and recover backend work

Use `ruca-session` on the owner host. Remote examples assume an existing [runtime pairing](../crates/ruca-host/README.md) and use this shell function for brevity.

```sh
remote() { ruca-remote --pairing-file "$LINK" "$@"; }
```

The Linux packages put these programs in `/usr/bin`. In the macOS app and an AppImage they are beside the app's own program, on macOS in `ruca.app/Contents/MacOS`. Start them by that path: Ruca's own terminals find only `ruca` by its name.

Replace the uppercase variables with values returned by the CLI. Use the registered absolute worktree path for `$WORKTREE`. Each retry uses its original request UUID. Each new action gets a fresh UUID. A mobile invitation does not grant these operations.

## Cancel an approved clone

After the owner [approves the exact source and destination](../crates/ruca-host/README.md#clone-into-an-approved-directory), use the approved directory name in place of `tools`.

```sh
remote repo-clone --cancellable --url "$SOURCE" --destination "$PARENT" --folder-name tools
```

Press **Ctrl+C** once in the same terminal. Wait for `cancelled` before starting a new attempt. If `cloned` wins the race, keep the returned project ID. If confirmation is lost, check the destination on the host before retrying. Each attempt gets a fresh operation ID. [Stop and retry behavior](../crates/ruca-host/README.md#stop-a-clone-before-publication)

## Run dependent tasks

Start with saved tasks on bots in one worktree. Review their instructions locally before allowing a client to start the run. A review includes the bot role and the memory used to prepare its prompt. Keep it private.

```sh
ruca-session run --cwd "$WORKTREE" create --objective "Review the branch"
ruca-session run --cwd "$WORKTREE" task-add "$RUN" --bot "$BOT" --saved inspect
ruca-session run --cwd "$WORKTREE" task-add "$RUN" --bot "$BOT" --saved verify --requires "$INSPECT_TASK"
ruca-session run --cwd "$WORKTREE" review "$RUN" --max-concurrent 2
```

Use the `version` from this review. The foreground command waits for the plan to settle. It exits with an error when the run did not complete. Repeating it with the same plan resumes outstanding work.

```sh
ruca-session run --cwd "$WORKTREE" coordinate "$RUN" --version "$VERSION" --max-concurrent 2
ruca-session run --cwd "$WORKTREE" coordinator-status "$RUN"
```

For a paired run, start the host before launching any of its tasks. `$WORKER` is an installed, singly linked `ruca-session` executable outside shared writable directories. The following example includes permission to stop the run. Replace `--stop-runs` with `--share-runs` to grant read access and approved dispatch only.

```sh
ruca-host --pairing-file "$LINK" --stop-runs "$WORKTREE" --run-session-worker "$WORKER" --coordinate-run "$RUN" "$VERSION" 2
```

In the paired client, use the same run ID, exact saved objective and approved concurrency.

```sh
remote run --worktree "$WORKTREE" coordinate "$RUN" --spec "Review the branch" --max-concurrent 2
remote run --worktree "$WORKTREE" coordinator-status "$RUN"
remote run --worktree "$WORKTREE" tasks "$RUN"
remote run --worktree "$WORKTREE" stop "$RUN"
```

- The host returns the run ID immediately. It reserves each ready task once, up to the reviewed limit of 1–8 live workers. A plan contains 1–64 tasks, up to 1 MiB of combined instructions. The default polling interval is 250 ms.
- A failed prerequisite blocks its dependents. Independent tasks can continue. An abandoned provider occupies its slot until it finishes. Stopping the run prevents later admissions.
- A coordinator seals the task list. A changed task, role or workspace pauses new dispatch. Check `reason` and `updatedAtMs`. A paused or stopping run keeps its coordinator slot until explicitly resumed or stopped.
- `run stop` and `run worker-stop` of `ruca-session` also work when the workspace folder was deleted. When another folder took its place they stop nothing and name the chat to cancel first.
- A disconnected client can reattach. A restarted host needs the same approval and an explicit `coordinate` call. `drivingOnThisHost` distinguishes a current local driver from the last recorded state. A resumed plan preserves existing turn IDs.

## Ask a worker question and inspect its output

A structured worker has a dispatch ID equal to its task ID. The coordinator address is `run:RUN_UUID` and a worker address is `dispatch:TASK_UUID`. Run these owner commands from the worktree.

```sh
ruca-session run-mail --run "$RUN" ask --from "dispatch:$TASK" --question "Proceed?" --options yes,no --request-id "$REQUEST"
ruca-session run-mail --run "$RUN" check --peek
ruca-session run-mail --run "$RUN" reply --id "$QUESTION" --body yes
ruca-session run-mail --run "$RUN" ask --from "dispatch:$TASK" --resume "$QUESTION"
ruca-session run brief "$RUN" "$TASK"
ruca-session run party-location "$RUN" "dispatch:$TASK"
```

`inbox`, `check --peek` and `check --all` leave read state intact. Plain `check` consumes the returned unread messages. A question accepts one answer. A repeated identical request returns its original receipt. The mailbox never sends terminal input.

| Host option | Paired operation and limits |
| --- | --- |
| `--share-run-mail WORKTREE RUN` | Read that coordinator mailbox. |
| `--answer-run-mail WORKTREE RUN` | Read, acknowledge and reply as that run's coordinator. |
| `--ask-run-mail WORKTREE RUN TASK` | Ask and retrieve answers from that exact worker session. |
| `--share-runs WORKTREE` | Inspect run metadata and open the original worker chat details. |
| `--share-run-output WORKTREE` | Read worker answers across the workspace. The original prompt needs its own transcript grant. |
| `--share-run-transcript RUN:TASK` | Add to a run-workspace grant to read one original launch brief, prompt and answer. Viewing the brief does not record delivery to the worker. |
| `--keep-run-workers WORKTREE` | Change `worker-keep-open SESSION --keep true` or `--keep false`. User protection prevents a coordinator from stopping or releasing the protected worker. |
| `--manage-run-workers WORKTREE` | Retain, release or abandon a worker by run and dispatch ID. Release removes its live address and dock entry, preserving the original output. Abandonment revokes coordination and cannot satisfy a dependency. |

The paired forms are `remote run-mail --worktree "$WORKTREE" --run "$RUN" check --peek` and `remote run --worktree "$WORKTREE" worker-retain "$RUN" "$TASK"`. Use `worker-auto-close SESSION` to inspect the deadline. Completed or failed workers ordinarily leave the dock after a two-minute grace period on the next reconciliation.

To [open an original worker chat](../crates/ruca-host/README.md#open-a-structured-worker-chat), use **Remote runtime → Worktrees → Workers… → View workers → Open chat** or run `remote run --worktree "$WORKTREE" party-open "$RUN" "dispatch:$TASK"`. Check `location.sessionId` for the conversation and `location.workerSessionId` for the worker. Add `--part answer` for an authorized completed result. Reading it does not acknowledge it.

## Exchange replies between two hosts

Use two persistent identities, reciprocal saved [environments and mailbox grants](../crates/ruca-host/README.md), an existing chat on the asking host, and a bot on the answering host. The answering operator first permits the asking environment through both `introductions allow` and `mail allow`. Ordinary `mail send` messages cannot be converted into questions.

```sh
# Asking host
ruca-host --identity-file "$HOME_DB" mail ask --environment away --bot "$BOT" --conversation "$CHAT" --message-id "$MESSAGE" --subject "Review" --body-file question.txt

# Answering host
ruca-host --identity-file "$AWAY_DB" mail inbox --environment home --bot "$BOT"
ruca-host --identity-file "$AWAY_DB" mail answer --environment home --bot "$BOT" --conversation "$CHAT" --message-id "$MESSAGE" --reply-id "$REPLY" --body-file reply.txt
ruca-host --identity-file "$AWAY_DB" mail return --environment home --bot "$BOT" --conversation "$CHAT" --message-id "$MESSAGE"

# Asking host
ruca-host --identity-file "$HOME_DB" mail response --environment away --bot "$BOT" --conversation "$CHAT" --message-id "$MESSAGE"
```

The asking operator can use `mail pull` with the same selectors to fetch the answer. The receiver stores it before acknowledgment. Retry `pull` if the acknowledgment is lost. Both directions are tied to the same question, conversation, bot and pinned hosts. Answering neither starts a provider nor marks unrelated inbox messages as read. Bodies are bounded to 4,096 bytes. This is a Ruca operator exchange. It does not lease remote workers.

## Start an approved worker on a peer host

Set up persistent identities and reciprocally saved environments. In this example the initiating host calls the worker host `away`, and the worker host calls its peer `home`. The worker operator first creates a local run and its tasks, then obtains the exact plan version at concurrency one. No new checkout or task text is supplied by the caller.

```sh
ruca-session run --cwd "$WORKTREE" review "$RUN" --max-concurrent 1
ruca-host --identity-file "$AWAY_DB" --pairing-file "$AWAY_LINK" \
  --share-runs "$WORKTREE" --run-session-worker "$WORKER" \
  --allow-peer-worker home "$RUN" "$TASK" "$VERSION" \
  --share-peer-worker-output "$TASK" --manage-peer-worker "$TASK"
```

From the initiating host, keep the original request ID for every retry of this launch.

```sh
peer_worker() { ruca-host --identity-file "$HOME_DB" federation --environment away "$@"; }
peer_worker start "$TASK" --request-id "$REQUEST"
peer_worker show "$TASK"
peer_worker fleet "$TASK" "$OTHER_TASK"
peer_worker read-output "$TASK" --offset 0
peer_worker retain "$TASK"
peer_worker release "$TASK"
```

The launch grant admits one structured worker and permits inspection of that exact attachment. The host checks the source identity, workspace registration, task dependencies and saved instructions. Locally started workers cannot be adopted. An unrecognized dispatch in a fleet of up to 16 returns `unverifiable`.

If the worker host restarts after a launch, use the original version and grant to recover the existing dispatch. A later prompt edit or a new task in the plan does not replace that worker. New launches still require a review matching the current inputs.

Omit `--share-peer-worker-output` to withhold the completed answer. Follow the byte offset in `next` while `more` is true. Omit `--manage-peer-worker` to withhold retention, release and `peer_worker stop "$TASK"`. Owner keep-open protection still applies. Release preserves the original result. Reusing a different launch ID for the same dispatch is refused.

## Read a running worker’s reply

On the worker host, grant live answer access to exactly the reviewed task. The initiating host can see provisional assistant text that the provider might revise. A worker can stream the entire answer before it exits, even without the completed-answer grant. Only share it with a trusted operator.

```sh
ruca-host --identity-file "$AWAY_DB" --pairing-file "$AWAY_LINK" \
  --share-runs "$WORKTREE" --run-session-worker "$WORKER" \
  --allow-peer-worker home "$RUN" "$TASK" "$VERSION" \
  --share-peer-worker-live "$TASK"
```

On the initiating host, use the [peer_worker function](#start-an-approved-worker-on-a-peer-host) above. Start the reviewed task once. For an existing dispatch, use `show` to recover its `sessionId`. Put that value in `$SESSION` and wait for `state` to be `running`.

```sh
peer_worker show "$TASK"
peer_worker read "$TASK" --run "$RUN" --session "$SESSION" --limit 256
# Set CURSOR to nextCursor from the previous page.
peer_worker read "$TASK" --run "$RUN" --session "$SESSION" --cursor "$CURSOR"
```

Each page includes `text`, its UTF-8 byte `offset`, and an opaque `nextCursor`. The limit is 1–61,440 Unicode characters, default 61,440. A page can end earlier to fit 60 KiB of JSON-escaped text. Read another page immediately while `more` is true. At the current end, keep the cursor and use it again later. An empty page means no new text yet. Some providers only publish whole messages. If the worker publishes a message during the read and asks you to retry, repeat the same page. If earlier text changes, discard the assembled preview and read again without `--cursor`.

After reconnecting, use the same saved hosts, original grant, run, dispatch and session. A host restart can resume a still-running worker under its original persistent identity. Workers launched before the host recorded that identity cannot share live text. Revoking the grant, abandoning the dispatch or ending the worker blocks further reads, even with a saved cursor. To read the completed answer use the separate `--share-peer-worker-output` grant and `read-output`.

Ruca reads the structured assistant reply. The operation does not return a raw terminal stream, the saved prompt, reasoning, tool records or worker mail. An assistant may quote sensitive information in its answer.

## Relay worker questions between hosts

To exchange [run mailbox questions](#ask-a-worker-question-and-inspect-its-output), add the mail grant to the worker host's launch command. Reply permission is optional. This example gives the home permission to retrieve, acknowledge and answer questions from one dispatch. It keeps the completed provider output and worker controls private.

```sh
# Worker host, using the plan reviewed at concurrency one
ruca-host --identity-file "$AWAY_DB" --pairing-file "$AWAY_LINK" \
  --share-runs "$WORKTREE" --run-session-worker "$WORKER" \
  --allow-peer-worker home "$RUN" "$TASK" "$VERSION" \
  --share-peer-worker-mail "$TASK" --allow-peer-worker-replies "$TASK"
```

On the initiating host, use the [peer_worker function](#start-an-approved-worker-on-a-peer-host) above to start the task or recover its original launch. Set `$SESSION` to the worker's `sessionId` from `start` or `show`. Keep the same run, task and session for each call.

```sh
peer_worker pull "$TASK" --run "$RUN" --session "$SESSION" --replay-unacknowledged --limit 8
```

Each item contains a `messageId`, `sequence`, question body and options. The home stores questions before returning the page. `stored` counts new rows. A replay can return the same questions with `stored: 0`. Set `--limit` to 1–16 entries. A page may stop earlier at the 64 KiB payload limit. When `hasMore` is true, use the last item's sequence as `--after-sequence` in place of `--replay-unacknowledged`. To rebuild a missing local prefix, start with `--after-sequence 0`.

Set `$THROUGH` to the last contiguous sequence stored at home. An acknowledgment records delivery and leaves the operator's inbox unread. To answer, use the question's `messageId` and a fresh reply UUID while the original worker mailbox is live.

```sh
peer_worker ack "$TASK" --run "$RUN" --session "$SESSION" --through-sequence "$THROUGH"
peer_worker import "$TASK" --run "$RUN" --session "$SESSION" \
  --question "$MESSAGE_ID" --request-id "$REPLY_ID" --body-file answer.txt
```

An answer is nonempty UTF-8 text up to 8,192 bytes. Use `--body "yes"` for a short answer. If the reply is lost, repeat `import` with the same IDs and omit the body. The home retains the original text until it can resolve the request. Resolve a pending answer before sending another for that dispatch. A matching retry returns `imported: 0`. A conflicting local answer stays in place. The receiving operator can read the answer with `ruca-session run-mail --cwd "$WORKTREE" --run "$RUN" ask --from "dispatch:$TASK" --resume "$MESSAGE_ID"`. Relay messages remain in the mailbox and never execute as terminal input.

## Search, send and wait

`--share-agent-chat CHAT` gives read access. `--control-agent-chat CHAT --chat-session-worker WORKER` also permits sending to the exact chat and editing its queue. A chat creation slot or read-only grant cannot send agent messages. Use a persistent host identity to resume across host restarts.

```sh
ruca-session chat find "$CHAT" "release notes" --range 1:30
remote chat "$CHAT" find "release notes" --first-only
remote agent send "$CHAT" --text "Check the build output" --request-id "$REQUEST"
remote agent wait "$REQUEST" --timeout-ms 60000
remote agent read "$CHAT"
```

Find searches settled native messages since the last clear. Results identify the matched item and include source and rendered offsets. `--fold-search-variants` normalizes additional quote and Greek sigma forms. Use `--before` with `nextBefore` to page through counts.

Send accepts plain text for a controlled independent chat. A busy or paused queue may need explicit submission. Wait reports the exact request's outcome, including whether it shared a combined turn. It returns no answer body. A timeout or disconnect leaves the original turn running. Each connection permits four concurrent waits, each up to ten minutes.

### Send the whole reviewed queue

```sh
ruca-session chat queue review "$CHAT"
ruca-session chat queue send-all "$CHAT" --version "$BATCH_VERSION" --request-id "$REQUEST" --item "$FIRST:1" --item "$SECOND:2"
remote chat "$CHAT" queue
remote chat "$CHAT" send-all --version "$BATCH_VERSION" --request-id "$REQUEST" --item "$FIRST:1" --item "$SECOND:2"
```

Choose either the owner or paired path. Read all pages with the same `batchVersion` and supply each ID and revision once in exact order. The host sends 2–128 ordinary text messages as one turn, subject to the combined prompt limit. A changed queue, model, account, active turn, paused delivery, edit hold, command or image prevents admission. `delivery.version` remains the separate pause, resume and recovery version.

A failed or interrupted turn restores the original text under fresh IDs with delivery paused. If the queue lacks room, `pendingRecoveries` lists the retained batches. After making room, run `ruca-session chat queue recover-batch "$CHAT" --request-id "$REQUEST" --version "$DELIVERY_VERSION"`. Review the restored messages individually. The original receipt cannot dispatch twice.

### Answer a one-time permission

The owner can opt one personal Gemini image turn into interactive approval in ask mode. Read the actual offered choices before choosing one.

```sh
ruca-session chat send "$CHAT" --prompt "Inspect this image" --attach-image "$IMAGE" --interactive-approvals
ruca-session chat approvals "$CHAT"
ruca-session chat respond-to-approval "$CHAT" --turn-id "$TURN" --item-id "$ITEM" --expected-revision "$REV" --option-id "$OPTION" --request-id "$REQUEST"
```

Only `--answer-agent-approval CHAT` permits `remote chat CHAT approvals` and `remote chat CHAT respond-to-approval`. It grants no independent history access. Choices are one-time and expire after 60 seconds. The receipt distinguishes a stored answer, a written provider response and an unconfirmed delivery. Timeouts, withdrawal and unsupported choices never grant permission. The local command refuses the agent of a chat, as far as that does not hide its variables.

### Answer a Claude question

The owner starts one [interactive Claude text turn](../crates/ruca-sessions/README.md#interactive-claude-questions). Use an independent personal conversation with default or ask permissions and no named account override. To let a paired runtime answer, start the host with `--answer-agent-question "$CHAT"` for that exact registered chat.

```sh
# On the owner host
ruca-session chat send "$CHAT" --interactive-questions --prompt "Ask which language to use."

# On the approved runtime
remote chat "$CHAT" questions
remote chat "$CHAT" respond-to-question --turn-id "$TURN" --item-id "$ITEM" \
  --expected-revision "$REV" --option-id "$OPTION" --request-id "$REQUEST"
```

Copy `turnId`, `itemId`, `revision` and the selected `optionId` from the same card. Claude must issue a root `AskUserQuestion` with one question and 2–4 choices. The card expires after 60 seconds. A matching successful tool result returns `status: confirmed`. On `question_unconfirmed`, retry with the same option and request UUID to check the original decision. A withdrawal, unrelated result or failed tool cannot confirm it. Free text, multiple selections, persistent tool approvals and asynchronous dismissal are outside this path.

## Review an optional Codex question

In an owner-selected personal chat, read the [latest nonblocking card](../crates/ruca-sessions/README.md#review-nonblocking-codex-questions). A separate [host grant](../crates/ruca-host/README.md#skip-a-displayed-asynchronous-codex-question) allows a runtime client to do the same. Check the turn number before skipping. If a newer card arrives or the context changes, review again. Blocking tools, permissions and ordinary messages never authorize a skip.

Use the disposable app-server fixture with `cargo test -p ruca-sessions --test codex_asks asynchronous::`. It exercises receipt of the provider event, the stored question and the owner CLI without using a live account.

## Inspect MCP configuration

The host owner can share metadata from a registered worktree's `.mcp.json`. Adding `--share-user-mcp-servers` includes the selected Ruca profile's `mcp-servers/.orca/bot-tools.json`. Add `--allow-mcp-paste-preview` only when the client may send configuration text to this host for preview.

```sh
ruca-host --pairing-file "$LINK" --share-mcp-servers "$WORKTREE" --allow-mcp-paste-preview
remote mcp-servers list
remote mcp-servers details "$SERVER_ID"
remote mcp-servers config-problems
printf '%s\n' '{"mcpServers":{"example":{"command":"example-tool"}}}' | remote mcp-servers preview-paste --stdin
```

Use a `servers[].id` from this host's list. If `complete` is false, review the configuration problems first. Resolve errors locally, renew the grant and list again. A preview checks proposed names against the approved sources and leaves both files unchanged. The client sends up to 6 KiB of UTF-8 text to the host, so remove secrets before piping input. [MCP inventory limits](../crates/ruca-host/README.md#read-only-mcp-configuration) apply. Configuration checks never contact a server or establish live health.

## Recover scheduled work and inspect bot activity

- A New run automation records its slot, chat and planned worktree before Git runs. If Ruca stops between that record and the agent's start, the run becomes `interrupted` after ten minutes. That slot is not claimed again, so it creates no second worktree and starts no second agent. The next slot makes its own worktree. A worktree already made stays in place. A Ruca version without this mode lists the automation as disabled and cannot enable or run it.
- `ruca-session bot schedule` accepts `--missed-run-grace-minutes`, `--precheck`, `--precheck-timeout` and `--extra-agent-args`. `ruca-session bot schedule-options SCHEDULE` changes them later: an omitted option stays, and an empty precheck or empty arguments remove it. A new time schedule or a change to its options waits for the user to switch it on under **Automations** in Ruca. This includes bots and applies even with `--start-now`. Only event triggers can be enabled with `bot enable`, outside a chat. `bot schedule`, `bot trigger` and `bot enable` refuse those of a workspace: see `ruca automation` in the [usage guide](usage.md). Only this computer's owner can see or set them. After approval a paired client can pause, resume or run an automation if you granted that, and its Run now skips the precheck.
- A precheck runs once for its slot. If Ruca stops before the precheck ends or before its run starts, the run becomes `interrupted` and the slot is not tried again. Pausing or editing the automation stops a running precheck and cancels its run. `scheduler --once` waits for the prechecks it started. A Ruca version without these options lists an automation with a precheck or extra arguments as disabled and cannot enable or run it.
- **Setup** in the desktop's editor makes an automation run the project's setup script in each new worktree before its agent. `ruca automation create` and `edit` can propose it, and nothing runs before the user switches the automation on in the window. No `ruca-session` command turns it on or changes it: `bot schedules` shows the allowed text as `setup.script`, and `bot schedule-options` keeps it. The script ends with the scheduler process that started it, or after 30 minutes, and `scheduler --once` waits for it. A run that finds another script is recorded as `skipped_missed` with the reason, which `scheduler --once` reports as an error. A run whose script fails, or is cut short as by a restart, is `failed`. `ruca worktree archive-checkout` and a paired client's changes to a checkout treat a running script like an active terminal. A paired client's Run now runs the script too. A Ruca version without this option lists the automation as disabled and cannot enable or run it.
- `--reuse-session` on `bot schedule` or `bot schedule-options` sends each run to the conversation of the automation's last run, and `--fresh-session` turns that off. A run starts a new conversation if the last one is gone, its context was cleared, or the automation now names another agent, bot or workspace. While another turn runs in that conversation, the run waits and starts once the turn is over, unless its missed-run grace has passed. A precheck that already passed is not run again. Extra arguments and New run always need a fresh session. A run sent to an earlier conversation keeps an ID of its own, so use `runId` to cancel its tracking and `chat` to open it. A Ruca version without this option starts a new conversation for each run. An automation that runs in a terminal goes on in the last run's terminal instead: if the agent there works or waits for an answer, the run is recorded as `skipped_missed` with the error `Session busy`, and `scheduler --once` reports that error.
- `ruca-session bot schedule-cancel-run SCHEDULE RUN` cancels completion tracking on one reviewed time-based execution. Its chat and agent continue and the next slot is preserved. Pair with `--cancel-schedule-run SCHEDULE RUN` and `remote schedule cancel-run SCHEDULE RUN`.
- `ruca-session bot send-run-again BOT --session-id CHAT --run-id RUN` restarts a missed time slot only if no turn was admitted. Pair with `--send-bot-run-again BOT CHAT RUN --bot-run-worker WORKER` and `remote bot send-run-again --bot BOT --session-id CHAT --run-id RUN`. A changed task, checkout, account or prior provider turn blocks dispatch.
- `--share-bot-tree BOT` permits `remote bot chat-tree --bot BOT`. Both bots must be shared to show a handoff. The tree exposes no message bodies.
- `--share-bot-group-turns GROUP` with group read access permits `remote bot turn-rows --group GROUP --operation-id OPERATION [--thread THREAD]`. A separate `--annotate-bot-group GROUP --rename-bot-group-thread GROUP THREAD` permits `remote bot rename-thread --group GROUP --thread THREAD --title TITLE --expected-revision REV`. The original room cannot be renamed.
- `--mark-bot-items BOT` with board read or edit access permits event-specific read and clear marks. Use the displayed event number. A later event can bring a task back into view. The task revision stays unchanged.
- `--edit-bot-board BOT --reassign-bot-items BOT` permits ownership transfer within the same board. Moving an item to another bot needs both grants for both bots. A human-owned task no longer receives automatic bot suggestions. Returning it to the original bot does not revive old suggestions or launch work.

```sh
remote bot board --bot "$BOT"
remote bot owner-mark --bot "$BOT" --marks '{"3":{"seen":18}}'
remote bot owner-reassign --bot "$BOT" --item 3 --revision "$REV" --request-id "$REQUEST" --to owner
ruca-session bot item --bot "$BOT" reassign 3 --expected-revision "$NEW_REV" --request-id "$NEXT_REQUEST" --to "bot:$BOT"
```

## Workspace activity and recovery

`--share-activity-marks WORKTREE` shares read and clear cutoffs. `--edit-activity-marks WORKTREE` allows updates. Add `--share-worktree-ps WORKTREE` for `unread` and `activityCleared` on native chat rows, and `--share-activity-context WORKTREE` for run and dispatch IDs. These grants expose no prompts.

```sh
remote agent-activity --worktree "$WORKTREE" marks
remote agent-activity --worktree "$WORKTREE" set-read --pane-key "chat:$CHAT" --read true --up-to-timestamp "$DISPLAYED_MS"
remote agent-activity --worktree "$WORKTREE" clear --pane-key "chat:$CHAT" --up-to-timestamp "$DISPLAYED_MS"
remote agent-activity --worktree "$WORKTREE" orchestration
```

`marks --epoch EPOCH --since-revision REV` can return a delta for the previous revision. Honor a reset by replacing the client snapshot. `mark --patch JSON` applies a validated batch atomically. Unknown panes or stale turn identities invalidate the update.

- `--inspect-terminal-recovery WORKTREE TERMINAL` permits `remote terminal-recovery WORKTREE TERMINAL`. The owner command is `ruca-session terminal-recovery --worktree WORKTREE TERMINAL`. The result describes recoverable ranges and liveness without disclosing output or replaying commands.
- With `--control-terminals WORKTREE`, use `remote terminal-resize "$TERMINAL" --rows 35 --cols 110 --guarded`. Save the two UUIDs from `result.terminal` for `remote terminal-restore-fit "$TERMINAL" --owner "$OWNER" --generation "$GENERATION"`. An outdated fit leaves the newer grid in place. [Guarded terminal sizes and retries](../crates/ruca-host/README.md#restore-a-specific-terminal-size)
- For [read-only pane recovery](../crates/ruca-host/README.md#reconnect-to-an-approved-terminal-pane), select a terminal with `--allow-terminal-recovery WORKTREE TERMINAL` in a worktree already shared for terminal output. Use `remote terminal-recover-pane "$WORKTREE_ID" "$TERMINAL" --follow` with the original `worktreeId` from `terminal-show`. Check the first event's `terminal.connected` before treating output as live. A lost worker can supply only the saved recording.
- `--sleep-worktree WORKTREE` with one or more `--sleep-worktree-chat CHAT` grants permits a preview of idle personal chats. Run `remote worktree-sleep WORKTREE --mark-chats-asleep`, review the exact selection, then repeat with `--approval UUID` to apply or add `--cancel` to discard. An approval belongs to that running host. Use `ruca-session chat sleeping` and `ruca-session chat wake CHAT` to restore visibility. Wake retains history.
- `--share-host-diagnostics --diagnose-workspace WORKTREE` enables `remote agent-models codex --worktree-id ID` for an installed, enabled local agent. The host returns built-in model options, including supported Codex effort levels. This does not query a live provider account. Prefix a folder ID with `folder:`.

## Files and disk usage

| Grant | Command | What to expect |
| --- | --- | --- |
| `--share-folder PATH` | `remote folder-show ID` | The saved record by ID, with the same visibility as `folder-workspaces`. |
| `--share-host-paths WORKTREE` | `remote host-paths-exist --worktree WORKTREE --files-only PATH...` | Check up to 128 absolute paths in explicitly approved roots. Unshared entries return an unavailable result. No file body is returned. |
| `--share-workspace-space WORKTREE` | `remote workspace-space analyze` or `stream --scan-id ID` | Read-only measurement, per-worktree progress and completion. Examine exclusions and skipped entries before relying on totals. |
| `--share-cleanup-worktree WORKTREE` | `remote cleanup-scan-stream --all` and `remote cleanup-cached` | Read-only cleanup candidates. Cached full scans recheck current evidence and may cost as much as a new scan. Archive execution still requires its own permission and fresh review. |
| `--share-chat-history-usage` | `remote cleanup-chat-history-usage` | Logical bytes of the shared SQLite chat database and WAL, including bot, run, automation and imported history. Reclaimable space cannot be inferred from this number. |
| `--share-old-chat-inventory` | `remote cleanup-old-chats` | Counts of unregistered, protected and unknown personal chats across the host profile. Only the owner’s local `ruca cleanup old-chats` report includes reasons and managed location hints. |

The storage scan uses allocated blocks on Unix and logical lengths on Windows. It skips Git administration data, other registered workspaces, links and private directories. The host keeps one name-free summary for up to five minutes. A large stream returns `result-ready` with an analysis ID. Fetch `workspace-space page --analysis-id ID` and use both returned offsets on subsequent pages. Live pages expire after two minutes of inactivity or after the last page. `workspace-space cancel` can cancel only scans on its own open connection. Starting a new CLI process cannot cancel another client's scans.

Staged binary uploads use a private file bound to the current connection. With `--upload-files WORKTREE`, the new-file path checks ordered chunks, the final size and the digest before exclusive publication. An existing destination is never replaced by this path. The attachment stream uses separate chat-specific grants, bounded binary frames and a separate final commit.

## Check paired document access

A desktop needs an approved worktree. A [phone needs its own approval](../crates/ruca-host/README.md#select-existing-links-for-a-phone) for a link that already exists. Use the same identity and address after restart. Verify that an unselected phone sees no list and that a runtime credential cannot call the mobile methods.

Open **Artifacts** on the selected phone and check the title, revision and expiry. Updating the document should reject an old preview request. Revoking the link removes it from later list reads. Reissuing a link for the same document requires a new selection. Removing a phone cannot invalidate previously delivered public URLs. Revoke those separately where necessary.

## Git recovery and naming

Use the original branch and full commit IDs. Keep the pairing file, identity database and worker outside any shared writable worktree.

| Host option | Paired operation |
| --- | --- |
| `--recover-git-operation WORKTREE BRANCH HEAD complete-merge SOURCE_OID` | `remote git-complete-merge --worktree WORKTREE` |
| `--recover-git-operation WORKTREE BRANCH HEAD continue-cherry-pick SOURCE_OID` | `remote git-sequencer-continue --worktree WORKTREE --operation cherry-pick` |
| `--recover-git-operation WORKTREE BRANCH HEAD continue-revert SOURCE_OID` | `remote git-sequencer-continue --worktree WORKTREE --operation revert` |
| `--recover-git-operation WORKTREE BRANCH HEAD abort-merge SOURCE_OID` | `remote git-abort-merge --worktree WORKTREE` |
| `--recover-git-operation WORKTREE BRANCH HEAD abort-cherry-pick SOURCE_OID` | `remote git-sequencer-abort --worktree WORKTREE --operation cherry-pick` |
| `--recover-git-operation WORKTREE BRANCH HEAD abort-revert SOURCE_OID` | `remote git-sequencer-abort --worktree WORKTREE --operation revert` |
| `--recover-git-operation WORKTREE BRANCH HEAD abort-rebase REBASE_HEAD` | `remote git-abort-rebase --worktree WORKTREE` |
| `--recover-git-operation WORKTREE BRANCH HEAD continue-rebase REBASE_HEAD` | `remote git-continue-rebase --worktree WORKTREE --inspect`, then the same command with the returned `--head`, `--step` and `--incarnation` |
| `--allow-local-base-sync WORKTREE BRANCH LOCAL_OID REMOTE_OID REF OPERATION_ID` with `--identity-file PATH` | Review an unused base and move it to an already present origin tracking ref, keeping a backup for undo. |
| `--allow-auto-name WORKTREE PORT MODEL REVIEWED_TASK` | Use `remote auto-name availability ID`, `retry ID`, `wait ID ATTEMPT_ID` or `dismiss ID`. Only a newly recorded, automatically named local linked branch is eligible. |
| `--share-review-provider REPO` | `remote detect-review-provider REPO` uses approved fetch URLs without contacting a service. |
| `--share-github-issue-source REPO` | `remote github-repo-issue-source REPO --preference auto` selects a GitHub issue repository from approved local configuration. |

Merge and sequencer recovery require a resolved, unchanged single operation. Multi-step sequences and unsupported index changes require local review.

An abort discards conflict resolutions, so its approval binds the exact run, the index and every changed tracked file. Any later edit returns `git_sequence_changed` and nothing is aborted. Add `--expected-run-identity` with `operationRunIdentity` from `git.status` to bind the request to the run the client displayed. The abort is also refused while an agent works in the checkout or when it would replace a file the index does not track.

For a rebase, `BRANCH` is the branch being rebased, and `HEAD` and `REBASE_HEAD` are the full IDs `git rev-parse` prints at the stop. One `continue-rebase` approval covers every stop of that rebase, and each step must name the stop that `--inspect` returned. The reply's `outcome` is `completed`, `conflicted` at the next stop, `stale` if the rebase moved on, `failed` with a message (for example while files are unresolved) or `not_rebasing`. Only `pick` steps of an ordinary `git rebase` without autostash are supported. Hooks, signing, custom merge drivers and filters, and the `--apply` backend need local Git.

```sh
remote local-base-sync --worktree "$WORKTREE" --repo-id "$REPO_ID" --operation-id "$OPERATION_ID" sync --local-branch "$BRANCH" --local-oid "$LOCAL_OID" --remote-oid "$REMOTE_OID" --remote-tracking-ref "$REF"
remote local-base-sync --worktree "$WORKTREE" --repo-id "$REPO_ID" --operation-id "$OPERATION_ID" status
remote local-base-sync --worktree "$WORKTREE" --repo-id "$REPO_ID" --operation-id "$OPERATION_ID" undo
```

Local base synchronization uses the files ref backend on supported native repositories. The tracking ref must already exist under `refs/remotes/origin/`. The operation ID is 16–64 ASCII letters, digits or hyphens. Status reports the reviewed sync. Undo rechecks occupancy and tips and keeps the backup.

Automatic naming uses only the short approved task title and local model on the selected loopback port. No chat history or Git diff is collected. The owner can dismiss an attempt. A changed checkout, competing ref, configured upstream or ambiguous publication prevents another automatic rename. The worktree folder does not move.

### Inspect attached Git repositories

For a registered folder with attached Git worktrees, approve each folder and member pair separately. Status can reveal file names. A diff can also reveal file contents.

```sh
ruca-host --pairing-file "$LINK" --share-task-folder-status "$FOLDER" "$MEMBER" --share-task-folder-diff "$FOLDER" "$MEMBER"
remote task-folder-status "$FOLDER"
remote task-folder-member-diff "$FOLDER" "$MEMBER" "$FILE" --expected-status "$TOKEN"
```

Read `rootPath` and `statusToken` from the selected row in `repositories`. Use a file path relative to the member and include `--old-path` for a staged rename or `--untracked` for a new file. A changed token requires a fresh inspection. Links and nested repositories are excluded. Unmerged files have status only. These grants do not permit commit or push.

## Review restart impact and CLI updates

With `--share-restart-impact`, run `remote restart-impact` before a planned host restart. This Ruca diagnostic reports aggregate counts only. It distinguishes open connections, in-flight handlers, active coordinators, unsaved editor reports, pending transfers and retained staging receipts. A null count is unknown. A zero count cannot guarantee safe shutdown. Save work, confirm transfers and review service supervision before restarting. Use `coordinator-status` and the original approval to resume a run.

For a selected Claude installation, `--allow-agent-cli-consent` enables versioned consent management. Writing a consent setting never installs software. A supervised request additionally needs `--allow-agent-cli-update claude=ABSOLUTE_PATH` and `--allow-agent-cli-auto-update VERSION`. The manual update grant retains its existing meaning. Only use it for an installation whose owner accepts manual updates as well.

```sh
remote agent-cli-update consent-get
remote agent-cli-update consent-set auto --expected-revision "$REVISION"
remote agent-cli-update auto-plan
remote agent-cli-update auto-run --request-id "$REQUEST" --expected-revision "$PLAN_REVISION" --target-version "$VERSION"
remote agent-cli-update auto-result "$REQUEST"
remote agent-cli-update auto-receipts
```

The supervised path is request-driven and limited to a verified native Claude installation on macOS or Linux. Use the revision and version returned by a current plan. A stale release check, active local work or changed approval can prevent a plan. The provider's `claude update` command chooses its release and cannot be forced to install a specific version. Ruca checks the version after the command and records a mismatch as failure. It does not roll the installation back. Inspect the receipt before any retry.
