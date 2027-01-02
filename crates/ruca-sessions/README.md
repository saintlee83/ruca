# Local session and chat

The [backend operations guide](../../docs/backend-operations.md) covers local and paired commands for reviewing a dependent task plan, collecting worker answers, finding text, recovering interrupted queue batches and transferring a bot task to its owner.

From the **New session** page on the desktop, run a shell or installed agent. Each session opens in its own tab, and **Split right** or **Split down** starts another shell in a pane beside it. Closing a tab, or **Stop session** in a pane's bar, terminates its processes. Closing the desktop leaves them running: the next time you open the workspace, its running sessions come back as tabs. **Sessions → Attach** on the **New session** page opens a session started elsewhere, such as from the CLI. You can view the latest output from terminated sessions in **Transcript**. **End** in the session list terminates a session without opening it.

```sh
cargo run -p ruca-sessions -- start --cwd . -- git status
cargo run -p ruca-sessions -- list
cargo run -p ruca-sessions -- read SESSION_UUID
cargo run -p ruca-sessions -- attach SESSION_UUID
cargo run -p ruca-sessions -- send SESSION_UUID 'git status' --enter
cargo run -p ruca-sessions -- stop SESSION_UUID
```

`start --cwd .` opens the default shell. `attach` Pressing **Ctrl+]** detaches it. `read --raw` outputs the original bytes including ANSI control characters. The default read mode is plain text.

In the **Chat** tab of the desktop, select Codex or Claude to send a message. Chats use the installed CLI and login state of each provider. Each turn begins with an explicit transmission, and subsequent turns resume using the stored provider session ID. When the desktop is reopened, you can view conversations and responses per workspace.

```sh
cargo run -p ruca-sessions -- chat new --cwd . --provider codex
cargo run -p ruca-sessions -- chat send CHAT_UUID --prompt 'Explain the failing test' --wait
cargo run -p ruca-sessions -- chat history CHAT_UUID
cargo run -p ruca-sessions -- chat cancel CHAT_UUID
```

If the prompt contains line breaks or shell special characters, pass it as standard input without including `--prompt`. `history` returns the last 25 turns in chronological order. `--before TURN_NUMBER` retrieves the previous turn.

**Account-specific conversations for Codex and Claude**. The local owner can name the provider settings directory, and when creating a new conversation, can select the account to use. You can register the same name with both Codex and Claude.

```sh
ruca-session account add --provider codex work
ruca-session account add --provider claude review --home "$HOME/private-claude-review"
ruca-session account list
ruca-session chat new --provider codex --cwd . --account work
ruca-session chat send CHAT_UUID --prompt 'Explain the test results' --wait
ruca-session account remove --provider codex work
```

`add` typically creates a dedicated directory within the ruca profile and returns the actual path in JSON's `home`. `--home` specifies an already-created dedicated directory. On Unix, it uses a 0700 directory owned by the current user. On Windows, ruca assigns the newly created path a user-specific ACL similar to a session store. The same directory or any of its subdirectories cannot be registered by more than one active account.

Login is performed by the owner via the provider CLI. For example, running `CODEX_HOME="/registered/path" codex login` or `CLAUDE_CONFIG_DIR="/registered/path" claude auth login` on macOS or Linux. ruca registers the name and directory path, while authentication information and the login process are managed by the provider CLI. In a dialog where an account is explicitly selected, it passes only the execution path, system, user home, locale, and temporary directory as base environment settings, along with the provider home variable. API keys and OAuth tokens from the parent environment are excluded.

You can verify the selected account name and active status from `chat list`. To use a different account, create a new conversation. Upon restart, the original account and provider session ID are used together. Removing an account will block the launch of new processes. Ongoing turns can be paused at `chat cancel`, and existing records and provider home files are preserved. Registering with the same name again will be treated as a new account. Conversations, bots, and terminal sessions without specified accounts use the existing provider environment. Automatic login renewal, quarter monitoring, and account auto-switching for admin accounts are not yet implemented.

The CLI supports `chat new`, `bot register`, and also `--provider gemini`. It uses the default approval mode of the installed and authenticated Gemini CLI, and resumes the next turn using the saved Gemini session ID. With Gemini CLI 0.68.0 or later each turn runs over `gemini --acp`, where a message sent from the desktop waits for the user to allow or deny what Gemini asks for. Nobody can answer during a turn started in another way, so Ruca refuses what Gemini asks for in those. Before Ruca sends the message, it checks the version and that Gemini works with the chosen approval mode in a folder it trusts. If one of these is missing, if Gemini is not signed in or has only a key such as `GEMINI_API_KEY` in its environment and no way to sign in chosen in its settings (then it loads no saved session), does not start within a minute, has its sandbox on or has hooks for its tools (`BeforeTool`, `AfterTool`; not those that Ruca or Orca set up for the status), which it would skip over the protocol, or if the message begins with `/` or `$`, the message goes to `gemini --output-format stream-json` instead, where Gemini refuses what needs approval; the chat says so. Once a message was sent, it goes no other way. A file in the workspace that it names with `@` goes along as a link, which Gemini opens as on its own command line. Both ways share the saved Gemini session. Over the protocol Gemini does not run the user's `SessionStart` hooks. Tested with the published Gemini CLI 0.67.0, 0.68.0 and 0.74.1 before a stand-in for the model.

OpenCode is selected with `--provider opencode`, which runs `opencode2` or else `opencode`. Ruca asks the program for its version before each turn. OpenCode 2 runs in its standalone mode, OpenCode 1 with plain `opencode run`. Both read the message from standard input, and later turns continue the stored OpenCode session. If that session is gone, the turn fails and no new conversation is started. With OpenCode 1.4 and later 1.x versions, a message sent from the desktop runs over `opencode serve` instead, and waits there for the user to allow or deny, for this once, what OpenCode's own settings ask about. A denial can say what to do instead. The agent's questions are shown there too, with OpenCode's question tool switched on for that turn only. Ruca starts that server for the one turn, on 127.0.0.1 and with a random password, and ends it with the turn. The commands the agent runs inherit the server's environment and with it the password; if anything but the user allows a request, Ruca ends the turn. OpenCode goes on after a denial. If the same agent has other requests waiting, though, OpenCode withdraws them and ends its turn, also when the denial says what to do instead. Its questions stay. Dismissing a question ends the turn as well, while a skipped one goes back unanswered. The chat says when a turn ended so, and OpenCode reads the denial or the dismissal with the next message. In a turn started in another way nobody can answer, so OpenCode 1 ends it when its settings ask; allow it in OpenCode's own settings. There the agent has no question tool. OpenCode 2 does not ask in Ruca. You can interrupt the currently running turn using `chat cancel`. We verified local model first response, conversation resumption, and cancellation in OpenCode CLI 1.19.6 and 2.2.7.

Copilot is selected with `--provider copilot`. Each turn runs `copilot --acp` with Copilot's own sign-in and continues the saved Copilot session, which `copilot --resume` in a terminal shares. It needs Copilot CLI 1.0.88 or later. The permission modes are `ask` and `full-access`; Copilot has none that accepts edits only. In `ask`, a message sent from the desktop waits there for the user to allow or deny each request. Nobody can answer during a turn started in another way, such as from this command, a bot or an automation, so Ruca refuses what Copilot asks for in those. `full-access` needs 1.0.119 or later. The model is the one Copilot itself is set to. This has been tested against a stand-in for the protocol, not yet with a signed-in Copilot CLI.

Stores session-specific SQLite files and chat databases in the `sessions/` directory of the profile. Operates with a dedicated user directory and OS file locking to verify ownership without a network listener. `RUCA_HOME` allows specification of a separate profile. On Windows, it uses a path within the user profile.

Each session retains approximately 4 MiB of recent original output and the last screen frame. That record stays until the desktop app deletes the [workspace](../../docs/usage.md#deleting-a-workspace) of the terminal, whose confirmation names it. Chat history preserves up to 128 KiB of prompt and 1 MiB of response per turn. It keeps up to 2 MiB of each output of a tool, and 256 MiB of all those longer than 4,096 characters, of which the oldest make room. Records can be read after an operating system restart or forced termination, though the currently running local processes will be terminated. The provider CLI must preserve sessions to enable continuity with previous chats. Conversation logs include user messages, agent responses, and completion or failure statuses.

**Start fresh and keep local history**

`ruca-session chat context CHAT_ID` shows the latest turn, the most recent
clear boundary and a version when a reset is available. Use
`ruca-session chat clear-context CHAT_ID --version VERSION --request-id UUID`
to detach the provider thread. The next ordinary send starts fresh. This
keeps local messages, selected account, model, instructions, attachments and
the provider's own history. A running turn, saved prompt or live Continue in
CLI link prevents the change. A retry with the same request UUID returns
the original boundary without clearing a newer thread.

`ruca-session chat close CHAT_ID --turn NUMBER` closes that structured turn.
The number must identify the latest turn. Closing preserves the queue and
history, leaves independent terminals running and never closes bot workers.

**Fetch previous conversation**

`chat import` reads a conversation from a specified file and outputs a local conversation ID. `--cwd` is the workspace to display the fetched conversation, defaulting to the current directory.

```sh
ruca-session chat references "$CHAT" --turn 12
ruca-session chat references "$CHAT" --turn 12 --attach
ruca-session chat import rollout.jsonl --provider codex --cwd .
ruca-session chat import claude-session.jsonl --provider claude
ruca-session chat import gemini-session.jsonl --provider gemini
ruca-session chat import opencode-backup.db --provider opencode --source-session ses_7e6a123456
ruca-session chat import journal-backup.sqlite --journal-session ORIGINAL_ORCA_SESSION_ID
ruca-session chat history CHAT_UUID
```

- Codex supports both the existing message format with session metadata in rollout JSONL and the page-style `item_completed` format. Claude reads the conversation JSONL with identical `sessionId`. Gemini reads the existing `.json` with a `messages` array and records with modifications, reordering, and rollback operations `.jsonl`.
- An OpenCode SQLite backup is read for the single session selected by `--source-session`. Both OpenCode 2.x `session_v2` and `session_message` and the legacy `session`, `message`, and `part` formats are supported. Choose a completed session. For an OpenCode 2.x branch, Ruca checks the order, ID format, types, timestamps, and contents of records copied up to the parent message boundary (`before` or `through`) and imports the selected branch’s text once. Later parent messages are excluded. A delegated child session imports only its own messages. In `chat list`, `imported.lineage` shows the original session ID, relationship, and branch boundary starting with the nearest parent. Separate parent imports are unnecessary. The import stops for rewinds, incomplete or failed turns, mid-turn branches, unverifiable lineage, and legacy child sessions with a parent. Only public user and assistant text is imported. Use a SQLite backup or stop writes and checkpoint the database first. Lineage traversal is limited to 32 levels. Reading the selected session and verifying ancestor copies can read up to 100,000 message and part rows, with JSON limited to 4 MiB per row and 64 MiB in total.
- Orca native chat reads user and assistant text for the specified session and active epoch from the domain SQLite journal. It also restores additional text from `journal_text_tail`. Close the app and use the checkpoint-completed journal or SQLite backup. It does not write to the original file while retrieving the file.
- The retrieved conversation is read-only. Check the original session ID in the `chat list`.`imported` field. Store the text of user and assistant messages in turn-by-turn chronological order. Exclude tool data, attached files, reasoning blocks, and account settings. You can also read OpenCode conversations from Orca journal.
- If the same format and session ID are provided again, the same local ID is returned. A new turn is appended to the existing record. In OpenCode SQLite, turns already retrieved are marked as completed, so modifications to the last response are rejected. For different formats, extensions to the last response are also reflected. If previous content is modified, the file is split, or the file is damaged, the entire retrieval is canceled. Support for JSON and JSONL files, and session text, is up to 64 MiB each, with each JSONL line limited to 4 MiB, and up to 50,000 turns per conversation. Turn-level prompt and response limits match those of local chat.

**Prepare a native CLI resume**

`ruca-session chat prepare-resume CHAT_ID` returns the verified workspace,
provider thread ID and an argument array for an idle native Codex, Claude,
Gemini or Copilot conversation. It starts no process. The command excludes imports,
named accounts, bot work and pending messages. A provider ID found in a
transcript is never used to attach to a native session.

**Remove an imported copy**

Run `ruca-session chat remove-import CHAT_ID` to review the local copy's
identity, number of turns and version. Pass the reviewed value with
`--version VERSION` to remove that copy and its search entries in one
transaction. Changes after review require a new version. The original
provider file, independent handoff exports and other conversations remain.
Importing the original again creates a new Ruca conversation. An earlier
removal receipt cannot remove the new copy.

**Local Bot and Manual Work**

The bot executes a specified provider within a designated workspace. The name, purpose, and selected options `--watches`, `--does`, `--reports` are delivered as the first message in a new conversation. You can also select a registered bot from Chat → New conversation on the desktop. A new conversation is created for each task and can be continued using the conversation ID listed in `bot work`, either through the desktop Chat tab or via CLI.

```sh
ruca-session bot register --name "Release notes" --purpose "Draft release notes from local changes." --cwd . --provider claude
ruca-session bot save-prompt BOT_UUID --name draft --prompt 'Summarize the changes since the last tag.'
ruca-session bot run BOT_UUID --saved draft --wait
ruca-session bot run BOT_UUID --prompt 'Explain the last commit.'
ruca-session bot work BOT_UUID
ruca-session chat history CHAT_UUID
```

`bot list` retrieves registered bots, `bot prompts BOT_UUID` retrieves saved jobs, which are executed via `run`. Schedule-based executions start with local schedules, while normalized event-triggered jobs use event triggers.

**Bot-specific Composio tool selection**

`ruca composio tools` tool identifier found can be stored per registered bot and Composio user, with the selection list maintained in the local profile and readable and modifiable without an API key.

```sh
ruca-session bot composio-tools --bot BOT_UUID --user-id user_123 set GMAIL_LIST_DRAFTS GMAIL_GET_DRAFT
ruca-session bot composio-tools --bot BOT_UUID --user-id user_123 list
ruca-session bot composio-tools --bot BOT_UUID --user-id user_123 clear
```

`set` validates identifier formats and replaces the entire list at once. Up to 100 can be specified, with duplicate names stored only once. The current availability status of the catalog is confirmed via `ruca composio tool SLUG`. The list is a preferred setting, separate from connection permissions and actual tool execution.

**Bot-to-bot task delegation**

The owner of the same profile explicitly registers permission to go from a sending bot to a receiving bot. `bot send --type handoff` requires the conversation ID of the task owned by the sending bot and the prompt name stored in the receiving bot. The receiving bot starts a new conversation using its own workspace, role, and the saved prompt at that time.

```sh
ruca-session bot allow-handoff --from SENDER_BOT_UUID --to TARGET_BOT_UUID
ruca-session bot handoff-targets SENDER_BOT_UUID
ruca-session bot send --type handoff --from SENDER_BOT_UUID --parent PARENT_CHAT_UUID --to TARGET_BOT_UUID --saved draft --request-id REQUEST_UUID --wait
ruca-session bot requests --parent PARENT_CHAT_UUID
ruca-session bot request REQUEST_UUID
ruca-session bot revoke-handoff --from SENDER_BOT_UUID --to TARGET_BOT_UUID
```

`--request-id` assigns a new UUID for each operation and reuses the same UUID upon retrying the same request. Receipts link parent operations, child conversations, and the first turn. Providers start execution only once, even under concurrent requests. If a local process is interrupted before reserving and executing the first turn, the request is marked as `interrupted`. The owner can verify results and re-initiate the operation with a new UUID. Revoking permissions halts execution of the pending first turn; ongoing operations continue and receipts remain accessible even after revocation. To re-register permissions, a new request ID is required.

Local delegation is a one-step process. Circular delegation and child task re-delegation are denied. The owner can read the child's first response from the receipt. The text of the parent conversation and the provider session ID are not included in child input, and the child's results are not automatically transmitted to the parent. The receiving provider uses the locally installed CLI's local configuration and OS user privileges. The delegation execution only passes basic environment settings such as path, home directory, language, and temporary directory. API keys provided via environment variables are not usable within delegation. The CLI path supports only source request type `handoff`.

**Local Recurring Schedule**

```sh
ruca-session bot schedule BOT_UUID --saved draft --every-seconds 3600
ruca-session bot schedule BOT_UUID --saved draft --schedule weekdays --time 09:30 --timezone Asia/Seoul
ruca-session bot schedule BOT_UUID --saved draft --rrule 'FREQ=WEEKLY;BYDAY=TU,TH;BYHOUR=10' --timezone Europe/Paris
ruca-session bot schedule BOT_UUID --saved draft --schedule '15 9 1,15 * *' --timezone UTC
ruca-session scheduler
ruca-session scheduler pause
ruca-session scheduler status
ruca-session scheduler resume
ruca-session bot schedules --bot BOT_UUID
ruca-session bot disable SCHEDULE_UUID
```

`--schedule` accepts `hourly`, `daily`, `weekdays`, `weekly` preset, 5-field cron, or the original's `FREQ=HOURLY|DAILY|WEEKLY` RRULE. Weekly presets allow specifying from Sunday to Saturday using `--day 0..6`. Weekly RRULE uses `BYDAY` list. Cron accepts ranges, lists, intervals, and English month/day designations. When both date and day-of-week fields are restricted, it executes if either matches. Without `--timezone` the schedule follows the host's time zone: after a change of zone it runs at the same time of day there, once a day. Schedules registered before this keep the zone they were saved with.

Daily and weekly RRULEs, and cron expressions with a fixed minute and hour, that fall into a summer time jump are executed later by the amount the clock has advanced. When the clock goes back over such a time, it is executed at the first occurrence. Hourly RRULEs and cron expressions with `*` in the minute or hour go by the clock: skipped times are omitted and repeated ones match twice. Switching on computes the first occurrence after approval.

Schedules preserve the prompt from registration. Every `bot schedule` starts off. In Ruca, open **Automations**, select its name, review the prompt and commands, then choose **Switch on**. Old scripts can still pass `--disabled` or `--start-now`. Neither starts a run. A change with `bot schedule-options` also needs review. Resume paused time schedules in the window. The command `bot enable` is for event triggers only.

In the current terminal, `scheduler` checks for due schedules once a second. The `--once` option processes up to eight due schedules and up to eight queued event jobs, then exits. Closing the scheduler prevents new launches. Conversations already running continue.

`scheduler pause` stops all schedulers in the current profile from fetching new schedules and events. `scheduler status`'s `pausedSinceMs` is a paused timestamp, and when execution is enabled, it becomes `null`. Pausing persists even if the process is reopened. Previously fetched jobs are executed to completion. Events and expiring schedules that arrive during a pause are handled by the currently running scheduler after `scheduler resume`.

When the scheduler is reopened, multiple past cycles are merged into the most recent one. Before a SQLite transaction begins, the cycle and conversation ID are recorded, ensuring that even if two schedulers exist, they do not redundantly execute the same cycle. If a previous operation is still in progress, the schedule stays due and nothing is printed for it. Once that operation has ended, the most recent cycle starts. Cycles of a previously terminated scheduler are not automatically retried before an operation is confirmed. `bot work` allows you to check the cycle, conversation, and status.

**Local Event Trigger**

A chat agent cannot register or enable an event trigger. Run `bot trigger` and `bot enable TRIGGER_UUID` yourself outside the chat.

`bot trigger-options` displays the original Orca's Slack·GitHub·Linear·webhook·Gmail·Calendar event names. When a local producer submits an event via CLI, the host executes the workflow prompt preserved at registration time by the scheduler. Actual service subscriptions and credentials are managed by the producer.

```sh
ruca-session bot trigger BOT_UUID --saved draft --on github.pr_opened --subject owner/repo#42
ruca-session bot triggers --bot BOT_UUID
ruca-session bot event TRIGGER_UUID --source github --event pr_opened --subject owner/repo#42 --key DELIVERY_ID
ruca-session scheduler --once
ruca-session bot work BOT_UUID
```

`--key` is a unique ID assigned by the producer for each event. If the same key is resent for the same trigger, the existing conversation ID is returned. Specifying `--occurred-at-ms` checks whether the event timestamp occurred after trigger registration and before the current time. `--subject` is an exact-match filter selected at registration time. When an operation is pending or in progress, subsequent events on the same topic are merged into the same conversation. Only the topic and key are retained in the execution record.

Events received while the scheduler is terminating are stored in an SQLite queue. If multiple schedulers read the same task, the queue item is removed from the transaction that generates the first turn. If a scheduled turn fails due to abnormal termination before the provider execution, it is recorded as a failure. `bot disable TRIGGER_UUID` terminates tasks currently being received or pending. Tasks already executed and event keys are preserved.

**GitHub Signature Webhook Reception**

You can connect the saved prompts of an already registered bot to a GitHub event. A numeric repository ID and a trigger UUID define the scope of a single receiver. When configuring a GitHub webhook, select JSON transmission and save the secret set in GitHub to a host's private file. Remove one trailing newline at the end of the file.

```sh
ruca-session bot trigger BOT_UUID --saved draft --on github.pr_opened --subject 'owner/repo#42'
ruca-session github-webhook --listen 127.0.0.1:8787 --trigger TRIGGER_UUID \
    --repository-id 123456 --secret-file /private/github-hook.secret
```

Configure the existing HTTPS proxy to forward POST requests to the receiver's loopback address. The proxy must forward the original request body and `/github`, `X-Hub-Signature-256`, `X-GitHub-Event`, `Content-Type` headers. GitHub settings and signature formats are described in the official documentation. [GitHub webhook signature verification ](https://docs.github.com/en/webhooks/using-webhooks/validating-webhook-deliveries)

The receiver accepts bodies up to 1 MiB, verifies HMAC-SHA256, then parses JSON. It allows eight seconds each to read headers and body, 16 seconds for the whole connection, and up to 16 concurrent connections. The verified repository ID and event object supply `owner/repo#number`. It skips actions outside the supported events and events or subjects that do not match the configured trigger. [GitHub events and payloads](https://docs.github.com/en/webhooks/webhook-events-and-payloads)

| GitHub events | Local trigger types |
| --- | --- |
| `issues` | `issue_opened`, `issue_closed`, `assigned`, `labeled` |
| `pull_request` | `pr_opened`, `pr_pushed`(synchronize), `pr_closed`, `pr_merged`, `pr_ready`, `review_requested`, `assigned`, `labeled` |
| `issue_comment` / created | `comment` |
| `pull_request_review` / submitted | `review` |
| `pull_request_review_comment` / created | `review_comment` |

If the same original body is sent to the same trigger, the existing submission is found using the SHA-256 body key. Duplicate processing does not occur even if the delivery ID changes or the receiver restarts. `ruca-session scheduler` handles the queue, and `--once` allows processing only once. Bots receive the prompt saved at trigger registration. The issue body, comments, and PR title are not included in the prompt.

**Let an administrator post a reply and reaction in a Slack thread**

`ruca-session slack` replies only to messages or reactions on the `TEAM:CHANNEL:TIMESTAMP` topic of an active local Slack trigger. A task saved first as `bot save-prompt` is required. The timestamp for message or mention triggers is the Slack `ts` value of the top-level message in the thread. For reaction triggers, since they reference the message that received a reaction, the `react` is used.

```sh
ruca-session bot trigger BOT_UUID --saved draft --on slack.message \
  --subject 'T123ABC:C123ABC:1770000000.000001'
ruca-session slack reply TRIGGER_UUID --text-file response.txt
ruca-session slack react TRIGGER_UUID :eyes:
ruca-session bot disable TRIGGER_UUID
```

`SLACK_BOT_TOKEN` is supplied to the process that executes the command. A Slack app requires either public channel `channels:read` or private channel `groups:read` permissions, or the `chat:write` or `reactions:write` permission for the corresponding action. Slack does not have a procedure to automatically join users or channels. On each execution, the workspace, channel ID, and shared status of the token are verified, and the local trigger is re-read just before transmission. Since existing webhook receivers and scheduler-exclusive processes do not call this command, there is no need to configure a token for those processes. [Token identity verification ](https://docs.slack.dev/reference/methods/auth.test/) · [Channel information ](https://docs.slack.dev/reference/methods/conversations.info/)

Replies accept up to 4,000 characters of plain text through `--text` or `--text-file <path>` and escape mention syntax. Use `--text-file -` to read standard input. The reply does not request channel-wide notifications or link previews. Mentions are plain text. Reactions accept a Slack emoji name, `:shortcode:`, 👀, ✅, or 👍. An existing reaction returns `already_added`. The response contains the target ID and outcome without the message body or token. On HTTP 429, the command shows the retry delay and exits. If delivery is uncertain, check the thread before retrying. [Post a reply](https://docs.slack.dev/reference/methods/chat.postMessage/) · [Add a reaction](https://docs.slack.dev/reference/methods/reactions.add/)

**Slack Events API and Linear Webhook**

Each receiver is connected to one local event trigger. From the HTTPS proxy, Slack sends `POST /slack`, and Linear sends `POST /linear` to the loopback address. Preserve the original JSON bytes and signature headers. Each command's `--secret-file` contains the webhook signature secret from the respective provider. The receiver reads up to 1 MiB, logs it to SQLite, and responds. `ruca-session scheduler` executes the prompt saved by the trigger.

```sh
ruca-session bot trigger BOT_UUID --saved draft --on slack.mentioned
ruca-session slack-webhook --trigger TRIGGER_UUID --listen 127.0.0.1:8788 \
  --team-id T0123 --app-id A0123 --bot-user-id UBOT123 --owner-user-id UOWNER123 \
  --channel-id C0123 --secret-file /private/slack-signing-secret
```

Subscribe to channel message or reaction addition events from a Slack app. Respond with `challenge` if signature verification succeeds. Verify whether `X-Slack-Request-Timestamp` is within 5 minutes of the current time, and compare `X-Slack-Signature` against the original request. Confirm the signed workspace and app ID, and may restrict channels with `--channel-id`. [Slack request validation](https://docs.slack.dev/authentication/verifying-requests-from-slack/) · [Slack Events API](https://docs.slack.dev/apis/events-api/)

| Trigger | Recipient destination |
| --- | --- |
| `slack.message` | General channel message. To receive thread replies, specify `--subject 'TEAM:CHANNEL:THREAD_TS'` when registering a trigger. |
| `slack.mentioned` | When a message directly mentions a user with `--owner-user-id`, skip the message that triggered the bot, the message sent by the bot, edit notifications, and external shared channels. |
| `slack.reaction` | The message has `reaction_added`. The target is the `TEAM:CHANNEL:TS` of a reactive message. |

```sh
ruca-session bot trigger BOT_UUID --saved draft --on linear.issue_moved --subject ENG-123
ruca-session linear-webhook --trigger TRIGGER_UUID --listen 127.0.0.1:8789 \
  --organization-id ORGANIZATION_UUID --owner-user-id OWNER_UUID --team-id TEAM_UUID \
  --webhook-id SUBSCRIPTION_UUID --secret-file /private/linear-webhook-secret
```

Subscribe to issue updates or comment creations in Linear. `Linear-Signature` verify the original body and check if `webhookTimestamp` is within 60 seconds of the current time. `Linear-Event` must match the resource type of the signed body. `--organization-id` is required, while `--team-id` and `--webhook-id` narrow the scope. When team restrictions are set, the system processes only events that match the provided team data. [Linear webhook ](https://linear.app/developers/webhooks)

| Trigger | Recipient destination |
| --- | --- |
| `linear.issue_created` | When another user in the workspace creates an issue |
| `linear.issue_moved` | when the previous state ID and new state ID of the issue are different |
| `linear.assigned` | When another user creates an issue or changes the assignee to `--owner-user-id` |
| `linear.mentioned` | When a profile URL specified with `--owner-profile-url https://linear.app/WORKSPACE/profiles/USERNAME` in a new issue comment appears as ordinary text words |

A user mention in Linear can be represented by a workspace profile URL. This receiver exactly matches the owner's current URL. It skips interpretations required by Markdown elements such as code, citations, links, or comments containing multiple profiles. [Linear's Markdown mention ](https://linear.app/developers/graphql#adding-mentions-in-markdown)

Both receivers skip events that occurred before trigger registration. Slack uses a signed `event_id` to detect duplicates, while Linear uses issue change ID, timestamp, or comment ID. Events are still treated as identical even if the retry header or delivery timestamp changes. SQLite records the event ID but does not pass the message or comment body to the bot.

### External organization's default bot and saved job

`bot external` currently stores organization connections and default bots in the Ruca profile. GitHub distinguishes connections by a combination of organization, app installation, and repository ID, while Linear uses a combination of workspace and team UUID. Webhook secret keys and identifiers are configured by administrators within each service. GitHub's account-level user list or Linear's workspace member lookup and OAuth installation are separate features.

First, register the connection and select an existing bot along with the active event triggers owned by that bot. The trigger in the following example uses a GitHub or Linear event supported by the receiving service.

```sh
ruca-session bot external github --organization-id 100 --installation-id 200 --repository-id 300 link
ruca-session bot external github --organization-id 100 --installation-id 200 --repository-id 300 set-default BOT_UUID GITHUB_TRIGGER_UUID
ruca-session github-webhook --external-default --organization-id 100 --installation-id 200 \
  --repository-id 300 --secret-file /private/github-webhook-secret

ruca-session bot external linear --organization-id ORG_UUID --team-id TEAM_UUID link
ruca-session bot external linear --organization-id ORG_UUID --team-id TEAM_UUID set-default BOT_UUID LINEAR_TRIGGER_UUID
ruca-session linear-webhook --external-default --organization-id ORG_UUID --team-id TEAM_UUID \
  --owner-user-id OWNER_UUID --secret-file /private/linear-webhook-secret
```

When receiving a Linear comment mention, specify `--owner-profile-url` as well. If a signed comment lacks a team ID, the system will not proceed with verifying team membership. GitHub compares the type of signed repository owner, organization ID, installation ID, and repository ID. Both receivers query the current default bot and stored triggers on each request. Even with the same issue number, work items are not merged if they belong to different organizations or teams. [GitHub webhook](https://docs.github.com/en/webhooks/webhook-events-and-payloads) · [Linear webhook](https://linear.app/developers/webhooks)

`bot external list` lets you view all connections. If you replace `link` with `state` in the previous example, it will show the connection and the selected bot or trigger. `clear-default` disables the selection, and `unlink` deletes the organization connection. Selection changes and deactivation also cancel any previously started but not yet started workflows. Workflows that are already in progress can still be viewed in the logs. Even if you restart the receiver or delete the connection and then re-register, previously accepted events will still be processed as duplicates.

### Owner conversation search and handover

`chat search` searches user and assistant text stored in the current profile turn by turn. It includes general conversations, bot actions, and records retrieved via `chat import`. Upon the first search, it builds a SQLite professional index; subsequent searches reflect changes to turns. The input query is searched as a continuous word sequence. It returns excerpts starting from the most recently saved turn.

```sh
ruca-session chat search 'release notes' --provider claude --cwd . --limit 10
ruca-session chat search 'release notes' --before TURN_NUMBER
ruca-session chat search-index
ruca-session chat search-index --clear
ruca-session chat handoff CHAT_UUID --limit 12
ruca-session chat handoff CHAT_UUID --full
```

`--before` contains the `next_before` from the previous result. `--cwd` selects an exact match workspace. `--clear` deletes the search index, but the original turn can still be queried. To search records in another profile's or provider's home directory, switch to that profile or first retrieve the desired conversation.

`chat handoff` creates a JSON file in `sessions/handoffs` in the current profile. It includes completed and imported turns from the selected chat in chronological order. It includes 12 recent turns by default and up to 32, retaining the first 2,048 characters of each message. Check `truncated` and the omitted-turn count for scope. The `--full` option exports the entire chat, including the state and stored text of incomplete and failed turns. Exports over 50,000 turns or 64 MiB of text are rejected. The `snapshot` field is the file path. The `prompt` field is text the owner can send to a follow-up agent that can read the file. The owner invokes the provider or sends the file separately. Review the path and contents before sharing, since the snapshot includes excerpts from the selected chat.

### Personal chat titles

`ruca-session chat title CHAT_UUID` returns the saved label, its revision and
whether the chat can be renamed. A new conversation starts at revision 0.

```sh
ruca-session chat title "$CHAT" --name "Release checklist" --revision 0
ruca-session chat title "$CHAT" --regenerate --revision 1
ruca-session chat title "$CHAT" --clear --revision 2
```

Use the revision returned by each command. A no-op leaves it unchanged.
Regeneration uses the first visible user prompt from up to 16 opening turns
and filters provider context locally. Clearing restores the default preview
and preserves the revision history. Labels can be up to 96 UTF-16 units
on a single line. Renames are reflected in conversation lists, history,
search result titles and handoff previews. They do not change the transcript
or provider thread. Imported archives and bot, group and run conversations
keep their original naming rules.

### Review and update a bot board

```sh
ruca-session bot item --bot "$BOT" board
ruca-session bot item --bot "$BOT" recent 1 --limit 10
ruca-session bot item --bot "$BOT" opened --board-revision 5
ruca-session bot item --bot "$BOT" batch-status --request-id "$REQUEST" \
  --item 1:2 --item 3:1 --status done --note "Verified"
```

Use the current `boardRevision` to acknowledge the whole board, and use
the `review` field on each item for batch changes. Repeat `--item` for
1 to 200 distinct items. Every revision must still match. A retry with
the same UUID and arguments returns the original receipt. The board page
accepts `--closed`, repeated `--chat`, `--before` and `--limit`.

### Review an unused bot registration

Use `ruca-session bot remove-empty BOT_UUID` to check whether a bot can be
removed and read its current role revision. After review, pass that value
to `ruca-session bot remove-empty BOT_UUID --revision REVISION`. Only the
unused registration is removed. The workspace folder and its files stay in
place. A thread, task, prompt, membership, handoff, tool selection, skill,
avatar, memory record or schedule blocks removal. A retry with the same UUID and
revision confirms the earlier removal. Creation receipts remain bound to
the original ID.

### Bot conversations and work items

Use `ruca-session bot thread --bot BOT_UUID new --request-id UUID` to
open a blank session without sending a prompt. Another request reuses an
unused blank chat if one exists. A named thread, pending message, upload,
setting, board item or turn prevents that reuse. Retry the same request UUID
to find the originally selected chat after a restart.

When you specify a name to open a bot's conversation, reopening the same conversation with the same name returns the same conversation ID. Omitting a name opens `home` conversation. `chat send`·`history`·`cancel` represent regular conversations using the bot's provider, workspace, and role.

```sh
ruca-session bot thread --bot BOT_UUID open review
ruca-session bot thread --bot BOT_UUID list
ruca-session bot item --bot BOT_UUID add --title 'Check the release documentation' --chat CHAT_UUID --done-means 'Verify the list of changes'
ruca-session bot item --bot BOT_UUID list --status working
ruca-session bot item --bot BOT_UUID set 1 --status waiting --note 'Waiting for CI' --expected-revision 1
ruca-session bot item --bot BOT_UUID comment 1 --text 'CI passed'
ruca-session bot item --bot BOT_UUID done 1
ruca-session bot item --bot BOT_UUID show 1
```

An item belongs to one bot and one conversation owned by that bot. Omit `--chat` on `add` to register the item in the home conversation. You can also select the conversation ID of an existing manual, scheduled, or event-driven task. Supported statuses are `planned`, `working` (`in-progress`), `waiting`, `needs-you`, `done`, and `canceled`. Moving to waiting requires `--note`, and canceling requires `--reason`. Closed items accept comments and can be reopened with `set --status planned` or `working`.

`list` returns open items in reverse numerical order. `--all` includes closed items, `--before` reads the next page, `show` returns the current state and change history, and `--after` reads the next entry. For retrying writes, pass the same UUID via `--request-id`. Retrying with the same argument will return the original receipt. `--expected-revision` allows you to check for concurrent edit conflicts. Comments and item statuses are not automatically forwarded to bots.

### Bot's local memory

```sh
ruca-session bot memory --bot BOT_UUID edit --text 'Write release notes in Korean.'
ruca-session bot memory --bot BOT_UUID list
ruca-session bot memory --bot BOT_UUID edit --fact 'Write release notes in Korean.' --text 'Write release notes in English.'
ruca-session bot memory --bot BOT_UUID forget --fact 'Write release notes in English.'
ruca-session bot memory --bot BOT_UUID history
ruca-session bot memory --bot BOT_UUID undo CHANGE_SEQUENCE
```

A new provider conversation for the bot receives one-line facts entered by the owner. It includes up to 200 facts totaling 16 KiB, ordered by most recent change. The local database separates facts by bot and profile. Resuming an existing provider conversation uses its previous context. Each fact is limited to 1,000 UTF-16 code units. Ruca rejects common token, password assignment, and credential URL patterns.

Editing and deletion require that the existing content matches, and you can verify the version at the time of retrieval `--expected-revision`. `history` retains the most recent 90 days with a maximum of 1,000 entries. `undo` does not overwrite more recent changes or duplicate current facts. `list` uses the last row's `version`, and `history` passes `seq` to `--before` to retrieve the previous page. This command handles the local memory managed by the host owner. External sharing, publishing, and automatic memory collection are outside the supported scope.

### Group chats and discussion threads

The owner registers 1 to 32 bots with the same profile in a single group. Basic and additional threads each use dedicated member conversations. If the same bot is sent again within the same channel, the existing provider conversation continues. If a retired bot is re-registered, a new member conversation is initiated.

```sh
ruca-session bot group create --name 'Release review' --bot BOT_A --bot BOT_B
ruca-session bot group show GROUP_UUID
ruca-session bot group new-thread GROUP_UUID --title 'Documentation review'
ruca-session bot group send GROUP_UUID --thread THREAD_UUID --revision 1 --request-id REQUEST_UUID --to BOT_A --text 'Review the draft release notes.' --wait
ruca-session bot group send GROUP_UUID --thread THREAD_UUID --revision 1 --request-id NEW_REQUEST_UUID --to BOT_B --reply-to POST_NUMBER --text 'Check what the previous answer missed.' --wait
ruca-session bot group read GROUP_UUID --thread THREAD_UUID
ruca-session bot group stop GROUP_UUID --thread THREAD_UUID --post POST_NUMBER --bot BOT_A
```

Repeat `--to` to select a recipient, and use `--all` to select all current members. `--note` records only the owner's post. `--reply-to` extracts up to 2,048 characters of the owner's post and up to 512 characters of each member's response from a specified post in the same room, then delivers the excerpt along with a new message. Subsequent executions begin with an explicit transmission from the owner. `read` returns the room's post, the actual turn state, and the first 4,096 characters of each response. The full responses can be retrieved via the conversation's `chat history`. Use `--limit` and `--before` to read the previous page.

`ruca-session bot group reorder GROUP_UUID --revision N --sidebar-order 5`
sets a group sort key. The list uses ascending order, then the group UUID.
Unranked groups follow ranked ones. `ruca-session bot group delete-empty
GROUP_UUID --revision N` removes an empty group with no additional rooms,
posts or worker chats. It leaves the member bots in place.

`bot group update GROUP_UUID --revision N --bot BOT_A --bot BOT_C` replaces all members. `show` use the latest version read. If a member to be deleted is running, stop it first. Retries use the same request UUID and parameters, and previously accepted requests will not be re-executed. Reservations that cannot be executed due to host shutdown are marked as paused for that turn. This group is operated by the same host's owner via CLI, and does not provide members from other computers, automatic mention delivery based on bot responses, or image attachments.

### Link and snuz of work item

```sh
ruca-session bot item --bot BOT_UUID link 1 task TASK_CHAT_UUID
ruca-session bot item --bot BOT_UUID link 1 schedule SCHEDULE_UUID
ruca-session bot item --bot BOT_UUID link 1 file docs/release.md
ruca-session bot item --bot BOT_UUID link 1 url https://example.org/release
ruca-session bot item --bot BOT_UUID show 1
ruca-session bot item --bot BOT_UUID snooze 1 --until-ms FUTURE_UNIX_MILLISECONDS --expected-revision REVISION
ruca-session bot item --bot BOT_UUID snooze 1 --clear --expected-revision REVISION
```

Each item can store up to 50 links. `show` displays the task and reservation status of the same bot together. Files point to existing regular files within the bot's workspace, while URLs record only the address. Snoozed items retain their status and are hidden from the default list until the deadline, but can still be checked via `show` and `list --all` before the deadline. Snoozing does not reserve bot execution.

### Start save operation after owner decision

```sh
ruca-session bot gate --bot BOT_UUID create --request-id REQUEST_UUID --question 'Which action should run?' --saved draft --saved verify --parent TASK_CHAT_UUID
ruca-session bot gate --bot BOT_UUID list --status pending
ruca-session bot gate --bot BOT_UUID show REQUEST_UUID
ruca-session bot gate --bot BOT_UUID resolve REQUEST_UUID --saved verify --wait
ruca-session bot gate --bot BOT_UUID resolve ANOTHER_REQUEST_UUID --reject
```

1~8 bot save operations are presented. `show` shows the full prompt for each option. `--parent` is the conversation ID of the prior operation owned by the bot and may be omitted. The operation is not executed before approval. Only one approved operation starts a new conversation, and reconfirming yields the same receipt. Options whose prompts have changed after generation cannot be approved. The question body and original conversation of prior operations are not included in the provider prompt. `--expires-at-ms` specifies the approval deadline. Results are confirmed in `show` and `bot work`. In-progress provider tool permission requests follow the provider's approval procedure.

### Workspace runs and workers

A run aggregates the save operations of bots registered in the same local workspace for a specific purpose. When created, it is selected as the current run for the specified path. Selection of a different path is preserved separately.

```sh
ruca-session run --cwd . create --objective 'Verify the release'
ruca-session run --cwd . current
ruca-session run --cwd . list
ruca-session run --cwd . use RUN_UUID
ruca-session run --cwd . task-add RUN_UUID --bot BOT_UUID --saved draft
ruca-session run --cwd . task-add RUN_UUID --bot BOT_UUID --saved verify --requires FIRST_TASK_UUID
ruca-session run --cwd . tasks RUN_UUID
ruca-session run --cwd . start RUN_UUID FIRST_TASK_UUID --wait
ruca-session run --cwd . workers RUN_UUID
ruca-session run --cwd . worker RUN_UUID FIRST_TASK_UUID
ruca-session run --cwd . worker-stop RUN_UUID TASK_UUID
ruca-session run --cwd . stop RUN_UUID
```

`--requires` specifies up to 32 preceding tasks that are already present in the same run. Once all preceding tasks have completed, the task is marked as `ready`. `--parent` records the parent task of the same run. When executed, the owner specifies the run and task ID together. If `current` is specified at the run ID position, it uses the workspace selection from the time the command was initiated. When restarting the same task, it retrieves the original local session and results. If the registered prompt has changed, the task must be reviewed again. When creating a run and task, specifying `--id UUID` ensures that the task is not recreated upon retry.

When the agent of a chat creates a run during its turn, the run belongs to that chat, and the desktop lists the run's working and failed workers over the end of the chat. Ruca recognizes the turn by itself: the chat cannot be named, and a run created anywhere else belongs to no chat.

`worker` returns the original prompt, answer, state and session ID. `stop` blocks new work and waits for the run's current workers to exit. Repeat it after an interruption. Terminated runs remain available for listing and worker lookup. For `list`, `tasks` and `workers`, pass the last row's `sequence` to `--before` and set the page size with `--limit`. The operations guide covers [dependent tasks](../../docs/backend-operations.md#run-dependent-tasks) and [remote worker dispatch](../../docs/backend-operations.md#start-an-approved-worker-on-a-peer-host).

For a worker launched by an approved peer, the worker host can ask a question through that dispatch's existing run mailbox.

```sh
ruca-session run-mail --cwd "$WORKTREE" --run "$RUN" ask --from "dispatch:$TASK" \
  --question "Which release?" --request-id "$REQUEST"
ruca-session run-mail --cwd "$WORKTREE" --run "$RUN" ask --from "dispatch:$TASK" \
  --resume "$MESSAGE_ID"
```

Use the first call's `messageId` to resume. The home can [pull and answer the question](../../docs/backend-operations.md#relay-worker-questions-between-hosts) with separate grants. Mail delivery preserves the operator's read state. It cannot launch a provider or write to the terminal.

### Export bot settings and retrieve after review

```sh
ruca-session bot config export BOT_UUID --prompt draft --output reviewer.json
ruca-session bot config preview reviewer.json --cwd . --name 'Documentation reviewer'
ruca-session bot config apply reviewer.json --cwd . --name 'Documentation reviewer' --plan PLAN_SHA256
```

By default, exports include the provider name and bot role. Repeat `--prompt <name>` to include selected saved prompts or use `--include-prompts` to include all of them. The `--output` option creates a new file and rejects an existing destination. Exports exclude original profile paths, sign-in data, conversation history, memories, delegation grants, schedules, and event triggers.

`preview` returns the role and prompt entirety, target workspace, and existence of an existing bot with the same name, `plan`. `--omit-prompts` returns only the role and provider. `apply` passes the same options as the reviewed plan. The plan is bound to the exact bytes of the file, the target path, and the applicable settings. Review again if retrieving from a different workspace or different name. Retrying the same plan returns the previously generated bot ID. An existing bot with the same name is preserved and can be reviewed under a new name.

Input is a single JSON file of version 1, `ruca.bot.profile`, up to 1 MiB, supporting up to 64 stored prompts. It rejects unknown fields and standard authentication formats. Importing performs only new local bot registration and copies of stored prompts. To execute imported prompts, the owner must separately initiate the operation.

### Local PTY capacity

`ruca-session capacity` reports starting and running PTYs, lost worker IDs and the number of available slots when a limit is configured. `ruca-session capacity --limit 4` sets a persistent limit for new PTYs in this profile. Starts from the CLI, desktop and local bot tasks share admission. Lowering the limit preserves running workers. `--clear` restores unrestricted local admission.

### Conversation attachments

`ruca-session chat attachment upload CHAT ./notes.txt` imports a file into one local conversation and prints its attachment ID and SHA-256. `list CHAT` shows saved and pending files. `read CHAT ID --offset 0 --length 4096 --text` returns UTF-8 text and the next byte offset. The default read returns hex for arbitrary bytes. `ruca-session chat send CHAT --prompt "Review the changes" --attach-text ID --wait` includes the selected document's text in the provider prompt.

For resumable transfer use `attachment start CHAT --name notes.txt --size BYTES [--sha256 HASH]`, `append CHAT ID --offset BYTES FILE`, then `commit CHAT ID`. The same chunk at the same offset can be retried. `abort` releases a pending upload, and `remove` deletes one saved attachment. Each file is limited to 50 MiB, each upload chunk to 384 KiB and each read range to 256 KiB. There is no limit on all files together: an upload is refused only when it would leave less than 256 MiB free on the disk. Incomplete uploads expire after 24 hours when another upload starts.

#### Send a file of any type

`--attach-file` gives the agent a copy of a completed upload, such as a PDF or an archive. `chat queue add` takes it too.

```sh
ruca-session chat attachment upload "$CHAT" ./report.pdf
ruca-session chat send "$CHAT" --prompt "Sum it up" --attach-file "$FILE_ID" --wait
```

Repeat it for up to 16 different files. Ruca lays a private copy in the profile, under `sessions/chat-files`, and ends the prompt with a line that tells the agent where it is. The agent opens it with its own tools and may read only the files of this chat in addition to what it could read before. The upload and its copy stay when the message is refused, so you can send the same ID again. `attachment remove` deletes both. Removing a queued message deletes the files it had, unless another message has them.

`attachment upload` takes regular files only, and stores nothing when the file changes while it is read.

#### Send selected images with a manual message

Upload a PNG or JPEG to its conversation. Copy the returned attachment UUID and pass it to the next message. The configured provider receives the image bytes for that turn. A later turn can explicitly select the same upload again.

```sh
ruca-session chat attachment upload "$CHAT" ./diagram.png
ruca-session chat send "$CHAT" --prompt "Describe the diagram" --attach-image "$IMAGE_ID" --wait
```

Repeat `--attach-image` in display order for up to ten distinct images totaling 8 MiB. You can combine it with `--attach-text`. Ruca checks the committed bytes and SHA-256, decodes each image, limits each side to 8192 pixels and sets a 64 MiB decoder allocation budget. Pending uploads and attachments belonging to another conversation are rejected before a turn starts. An active turn keeps its selected uploads available. History records their UUIDs after completion.

Opening the chat database upgrades it to schema 8. Older queued text prompts get an empty image list, and existing turn selections are preserved. Older binaries that only understand schema 7 cannot open the upgraded database. Keep a backup before upgrading if you may need to return to an older release.

| Provider | Image input for initial and resumed turns |
| --- | --- |
| Codex CLI | Private files supplied to `codex exec --image` or `codex exec resume --image`, or as `localImage` to `codex app-server`. |
| Claude Code | Structured user message on stdin with ordered base64 image blocks and prompt text. [Claude streaming input](https://code.claude.com/docs/en/agent-sdk/streaming-vs-single-mode) |
| OpenCode | Private files supplied with repeated `opencode run --file` arguments, or by their path to `opencode serve`. [OpenCode attachment support](https://opencode.ai/docs/attachments) |
| Gemini CLI | Ordered inline image blocks and prompt text via the CLI’s Agent Client Protocol. The CLI must advertise image support and session loading for resumed turns. |
| Copilot CLI | The same inline image blocks over the same protocol, if the CLI advertises image support. |

Gemini image turns use `gemini --acp` with the conversation’s existing working directory, also with versions before 0.68.0. Ruca passes the selected bytes directly. By default it cancels permission requests. An owner can opt a single eligible turn into [one-time approvals](../../docs/backend-operations.md#answer-a-one-time-permission) with `--interactive-approvals`. The CLI receives ordinary text, including literal `@file` strings in the prompt: with a link to a file it would drop the pictures. When resuming, Ruca loads the saved native session ID. A CLI missing the required capabilities records a failed turn before Ruca sends its images. [Gemini CLI ACP mode](https://geminicli.com/docs/cli/acp-mode/)

Choose a vision-capable provider model. For file-based adapters, Ruca creates UUID-named files inside the private turn directory and removes them when the provider exits. If the worker is interrupted, the session supervisor or subsequent chat reconciliation also attempts cleanup.

### Review nonblocking Codex questions

When Codex finishes an asynchronous question in a personal app-server
conversation, Ruca can show its latest question card. Read the current
`card` and use its opaque `itemId` to hide it.

```sh
ruca-session chat async-questions "$CHAT"
ruca-session chat skip-async-questions "$CHAT" --item-id "$ITEM"
```

The card is null when no question is waiting. One card can contain several
questions and optional choices. Skip dismisses the whole card. It sends
nothing and leaves the current command, approvals and queue alone. A newer
question replaces the previous one. If a dismissal is stale, read the card
again before deciding.

Only completed `agentMessage` items explicitly marked `delivery: "async"`
on the original Codex thread qualify. Partial text, helper threads and
blocking input requests are separate. The next successful user turn or a
message the running turn confirms it read closes the older card. Waiting
or failed sends and automatic continuations leave it in place.

### Interactive Claude questions

Enable interactive questions for a single personal Claude text turn in default or ask mode. This path requires a Claude CLI that supports duplex stream JSON and the `AskUserQuestion` control request. Imported chats, named account overrides, bot work, image attachments and expanded permission modes are ineligible.

```sh
ruca-session chat send "$CHAT" --interactive-questions --prompt "Ask which language to use."
ruca-session chat questions "$CHAT"
ruca-session chat respond-to-question "$CHAT" --turn-id "$TURN" --item-id "$ITEM" \
  --expected-revision "$REV" --option-id "$OPTION" --request-id "$REQUEST"
```

The provider decides whether to ask. Each card contains one question with 2–4 displayed choices and expires after 60 seconds. Read `turnId`, `itemId`, `revision` and the selected `options[].optionId` from the same card. For example, `q1:choice-2` selects the second displayed choice. Use a fresh UUID for `--request-id`. The original option label and description are sent to Claude. Other tools, subagent requests, free-form answers and multiple selections receive no approval.

Only a matching, successful tool result returns `status: confirmed`. If confirmation is unavailable, retry the identical request to check its receipt. Changing the option or UUID cannot replace the recorded choice. A withdrawn request cannot be revived. The next turn requires a fresh opt-in. See [paired question access](../ruca-host/README.md#answer-one-displayed-claude-question) for the separate host permission.

### Queued chat prompts

Queue a prompt with one or more image attachments from the same chat. Use the completed attachment IDs from the upload step above.

```sh
ruca-session chat queue add "$CHAT" --prompt "Review this diagram" --attach-image "$IMAGE_ID"
ruca-session chat queue list "$CHAT"
```

Editing the prompt text preserves the image selection. A queued image cannot be deleted while the prompt still refers to it. If the chat cannot start the turn, the prompt and its images stay queued.

Save text with `ruca-session chat queue add CHAT --prompt "…"`. The reply includes an ID and revision. Use `queue list CHAT`, `queue edit CHAT ID --revision N --prompt "…"` and `queue remove CHAT ID --revision N` while it is pending. `queue send CHAT ID --revision N` starts the reviewed revision when the chat is idle. If the chat is busy the message stays pending. Retrying a successful send returns the same turn number. While the desktop app runs, it sends the next message itself after each turn that completed, also for a chat it does not show. Pause the queue to keep that from happening.

To keep a pending message from being sent during an edit, run
`ruca-session chat queue hold CHAT ID acquire --revision N --edit-id UUID`
with a fresh v4 UUID. Use `renew` within 45 seconds or `release` to cancel.
Pass the same `--edit-id UUID` to `edit` or `remove` to finish the edit and
release the message together. `queue holds CHAT` lists active deadlines.
Edits after expiry need a fresh review of the current queue.

To pause delivery of every saved prompt in a chat, run
`ruca-session chat queue review CHAT`, then
`ruca-session chat queue pause CHAT --version VERSION` with the returned
`delivery.version`. The pause survives a restart. Editing and adding queued
prompts remain available. The pause does not interrupt a running turn or
block direct local input. To open the queue again, review the pending
messages and use `ruca-session chat queue resume CHAT --version VERSION`.
The version covers ordering, revisions, additions, removals and the pause
generation. A change requires another review. Resuming preserves per-message
edit holds and starts no worker. An open desktop can resume automatic delivery
or display Retry after a previously blocked attempt.

Use `ruca-session chat queue move CHAT ID --revision N --before OTHER_ID` or
`--end` to reorder pending prompts. Read the queue again before sending. All
displaced messages receive new revisions, including the previous first message.
[Paired chat access](../ruca-host/README.md#shared-agent-conversations) uses
the same queue and revision checks.

Set a model and goal with `ruca-session chat options CHAT --model MODEL --goal "Preserve compatibility"`. Codex and Claude receive the model at launch and on resume. The provider receives the goal with each prompt. Run `chat options CHAT` to inspect the saved values or use `--clear-model` and `--clear-goal` to reset them while the conversation is idle.

An explicit `chat references` request extracts canonical issue and review URLs from one completed or imported assistant answer (up to 1 MiB). Add `--attach` to save the URLs and originating conversation in its exact, registered active workspace. Repeating a request deduplicates by canonical URL and chat identity.

### Local user webhook

The owner registers the saved job as a `webhook.call` trigger and connects one signing key. `keygen` creates a 256-bit key file in the owner's dedicated profile and displays the file location and key ID. The process of delivering the signing key file to the sender is managed by the owner.

```sh
ruca-session bot trigger "$BOT" --saved "$TASK" --on webhook.call
ruca-session webhook keygen
ruca-session webhook register --trigger "$TRIGGER" --key "$KEY_ID"
ruca-session webhook serve --hook "$HOOK_ID" --listen 127.0.0.1:8790
ruca-session webhook list --bot "$BOT"
ruca-session webhook card --hook "$HOOK_ID"
ruca-session webhook calls --hook "$HOOK_ID" --limit 20
ruca-session webhook pause --hook "$HOOK_ID"
ruca-session webhook resume --hook "$HOOK_ID"
ruca-session webhook keygen
ruca-session webhook rotate --hook "$HOOK_ID" --key "$NEW_KEY_ID" --expect-generation 1
```

The sender transmits a JSON object up to 64KiB, with a maximum of 64KiB, using `POST /webhooks/HOOK_ID`, and sends the `Content-Type: application/json` and Standard Webhooks' `webhook-id`, `webhook-timestamp`, `webhook-signature` headers. Message IDs may contain alphanumeric characters, hyphens, and underscores, up to 128 characters. The timestamp must be in Unix seconds and within 5 minutes. The sender computes an HMAC-SHA256 signature using the Base64-decoded key following `whsec_` and constructs the `v1,BASE64` signature using the key specified in `messageID.timestamp.rawBody`. The receiver receives only one hook specified on the loopback address. [Standard Webhooks signature convention ](https://github.com/standard-webhooks/standard-webhooks/blob/main/spec/standard-webhooks.md)

If the same ID and body are resubmitted, the same call ID is returned. The timestamp can be updated. If the body of a previously used ID changes, an HTTP 409 error is returned. Up to 200 calls per hook and 300 new calls per profile can be received within one hour. Call records and the existing event queue are saved as a single transaction. The original body, signature key, and sender ID are not stored in call history or bot prompts. The scheduler processes inputs that are existing tasks saved by the owner.

Temporary suspension disables connected triggers and cancels pending tasks that have not yet started. Key replacement is immediately applied to currently running receivers, and previously received tasks continue as before. Previous-generation keys cannot be re-registered. Attempting a replacement with the same generation and a new key will return the previous result. When backing up a profile, also preserve the SQLite data and a separate directory `sessions/webhook-keys`.

Current support scope includes local owner commands, standard signing, approval and duplicate history, and actual local execution state. Pairing queries and temporary suspensions are permitted by host hook ID. The original cloud URL, key nesting period, and other provider adapters fall under separate areas. Signature errors and unauthorized inputs do not generate call logs. [Orca management contract](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/webhooks-params.ts)

#### Call body preservation and recent call inspection

Basic registration records the hash of the signed body and the call history. To inspect the JSON of future received calls, enable preservation within individual hooks.

```sh
ruca-session webhook retain --hook "$HOOK_ID" --seconds 600 --max-bytes 4096
ruca-session webhook call --hook "$HOOK_ID" --call "$CALL_ID"
ruca-session webhook check --hook "$HOOK_ID" --text-contains urgent
ruca-session webhook check --hook "$HOOK_ID" --filters '{"where":[{"path":"body.labels[0]","op":"=","values":["review"]}]}'
ruca-session webhook forget-bodies --hook "$HOOK_ID"
```

Retention period per call ranges from 1 second to 24 hours, with a maximum size of 1 to 4096 bytes. The latest 50 entries per hook and the latest 256 entries per profile are encrypted and retained. HTTP headers are not collected. Calls exceeding limits or containing recognizable signature keys or authentication-related fields are accepted without body. Access to personally identifiable information within work data is determined by the owner. Even when the body is read, execution tasks receive only the existing stored prompt.

After the period expires, reads are immediately invalidated. Active receivers automatically clean up expired ciphertexts every minute. Backup copies stored separately from shut down hosts may still contain ciphertexts. When restoring, manage the owner-specific `sessions/webhook-inspection/encryption.key` separately. `forget-bodies` or limit changes revoke existing and pairing document permissions. Reapplying the same setting retains current permissions. Prior to enabling retention, received calls and duplicate retransmissions do not generate new documents.

`check` computes the count of matches, mismatches, and undetermined calls from the most recent up to 50 calls. It reads original `where` (=, !=, in, contains, exists, !exists), `textContains`, `subjectFrom`, and `subject`. `pick` has no impact on the result match status. For text comparison, it uses the serialization order of the parsed JSON object from the local environment. Expired or non-preserved calls are included in `unknown`. `call` returns the JSON envelope, enclosed by a citation delimiter, excluding the signature and headers of the actual request.


#### Execute approved webhook sample

`ruca-session webhook sample --hook "$HOOK_ID" --operation-id "$OP"` inserts the active hook's save operation into the actual queue. To retry the same attempt, use the same operation ID. Even if the hook is temporarily paused or the receiver is restarted after initial approval, retries return the original call ID. A new operation ID is accepted only when the hook is active and shares the per-minute hook/profile limit. The `sample: true` in the execution record distinguishes samples. The values provided by the caller are the hook and operation ID. The sample content is fixed `{"sample":true}` and is readable only when the owner has explicitly set retention.

Call logs for local receivers are displayed per minute, including accepted calls and rejected calls, overbudget calls, and duplicate calls. Requests with the same hook, minute, and type are aggregated into a single row, and the most recent 100 aggregated rows per hook are retained. The ID and duplicate count for accepted calls maintain the existing format. Requests rejected at the HTTP layer, those with unknown hooks, and samples reattempted by owners are excluded from aggregation. Aggregation begins from the time of schema 7 upgrade, and prior duplicate requests are not carried back to earlier reception minutes due to insufficient knowledge of the original reception time. Owners are identified as `ruca-session webhook calls --hook HOOK_ID`, and runtime instances with read access are identified as `ruca-remote --environment NAME webhook calls --hook HOOK_ID`.

`ruca-session webhook delete --hook HOOK_ID` removes the registration and event trigger, and cancels pending operations that have not yet been executed. It deletes call logs, differential aggregation, and retention records, while preserving bots, shared prompts, and previous chat history. Deleted keys cannot be reused in other hooks. If you attempt to delete a key with the same ID again, it will confirm the deletion status.

### Preview a calendar and inspect run history

```sh
ruca-session bot schedule-preview --schedule 'FREQ=MONTHLY;BYMONTHDAY=-1;BYHOUR=9,17' --timezone Asia/Seoul --count 6
ruca-session bot schedule-runs "$SCHEDULE" --limit 20
```

A preview returns UTC timestamps and Unix milliseconds without changing a
schedule. Use `--after-ms` for a specific starting point. Monthly rules
require `BYMONTHDAY`. Yearly rules also require `BYMONTH`. Negative month
days count back from the end of the month. Positive month days that do not
exist are skipped. For example, `FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=29` selects
leap days. Minute and hour lists are supported where those fields apply.
Day-based rules use the same daylight-saving handling as daily schedules.

Run history lists the first turn's state for each slot, newest first. Pass
`nextBefore` with `--before` to get the previous page.

### Report native chat usage

`ruca-session usage --cwd /projects/demo --days 30 --daily` groups completed
turns in this exact directory by provider and UTC day. Omit `--daily` for
one row per provider. Choose 1 to 366 calendar days. The optional
`--through-ms` is an inclusive upper bound on the turn start time in Unix
milliseconds. Results include local bot work that uses the same native
chat engine. Imported transcripts and other directories are excluded.

The worker records numeric counters only after a successful turn. It uses
Codex completion usage, Claude result usage, Gemini result statistics when
available and identified OpenCode step finishes. Repeated OpenCode step
IDs replace earlier values for that step. Older sessions and providers
that omit counters can have more `completedTurns` than `measuredTurns`.
Input and output sums cover measured turns only. Optional cache and
reasoning sums are null if a measured turn omitted the counter. Providers
differ in what they count as input and output, so retain each provider's
own numbers and avoid adding the optional columns again. This report
does not estimate cost or account quota.

### Exchange quick commands

Use `ruca-session quick list` for global headless templates or
`ruca-session quick --repo PROJECT list` for one project registration.
The `terminal`, `prompt` and `delete` subcommands use the same arguments
as [paired quick commands](../ruca-host/README.md#terminal-command-and-agent-prompt-templates).

To avoid overwriting a running desktop's saved window state, the local
owner can import one selected entry from a JSON array or the
`settings.quick_commands` array in a desktop profile. `--index` starts at
one. A project-specific entry requires its matching `--repo` path. For an
agent prompt supply `--agent` because the desktop format stores the action
type without a provider ID. Export writes a single-entry desktop-format
array to a new file. There is no automatic synchronization.

```sh
ruca-session quick-import build --index 2 --input /path/to/desktop.json
ruca-session quick-export build --output build-template.json
```

### Rename a provider account

`ruca-session account rename --provider codex work new-label` changes the
display name while retaining the same local home and existing conversation
bindings. Use `--provider claude` for Claude. A live host grant bound to the
old label must be reissued for the new name. Removing a named account
disables future use and retains the data on disk.
