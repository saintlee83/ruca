# Backend implementation plan

Start with the actions an operator needs to run, inspect and recover work. The [RPC inventory](rpc-batches.md) tracks the 12 batches below. Use the [owner CLI guide](../crates/ruca-sessions/README.md) and [host permissions guide](../crates/ruca-host/README.md) for commands and limits.

The [backend operations guide](backend-operations.md) walks through reviewed task plans, recovery and verification from both sides of a runtime pairing.

## Reading progress

The starting Ruca commit was `e9815ad22562` on December 21, 2026. Counting both references against those sources gives these starting points.

| Orca reference | Headless | Shared | App | All routes |
| --- | --- | --- | --- | --- |
| `d0c61eb25f5b` | 525 / 931 | 71 / 414 | 0 / 18 | 596 / 1,363 |
| `5340578cddee` | 529 / 783 | 71 / 367 | 0 / 9 | 600 / 1,159 |

Orca added 209 names and removed five between the references. Four of the removed names already had Ruca routes. The [latest counts and change by batch](rpc-batches.md#batch-progress) compare the same catalog before and after development. Each RPC has one primary batch and one scope. Newly added methods use a planning classification based on where the action runs and whether its result requires a client.

A name counts when the Rust host dispatches it. A provider may support only a subset of operations or use a different wire format. For example, Claude accepts one displayed choice on an opted-in text turn. Gemini exposes one-time permissions on opted-in image turns. The [workflow audit](remaining-features.md) keeps the earlier reference for comparison. Its 90 headless workflows include 17 supported within their documented limits and 73 with known gaps.

## Batch order and dependencies

The first five batches run in parallel when they use independent storage or dispatch paths. A feature that crosses batches is counted under the namespace of its upstream method. A resolved merge belongs to batch 4 even when it ships alongside worker recovery in batch 1.

| Batch | Scope | Work in this cycle | Next dependency or acceptance test |
| --- | --- | --- | --- |
| 1 | Runs, workers and schedules | Concurrent dependency scheduling, worker retention, launch briefs, party location, time-based cancellation, remote dispatch and [worker mailbox relay](backend-operations.md#relay-worker-questions-between-hosts) | Keep the original launch bound to its home, workspace and session. Check ordering, restarts and conflicts with a local reply. |
| 2 | Terminals and worktrees | Terminal recovery inspection, workspace sleep and wake, reviewed automatic branch names | Separate live workers from retained history. Recheck checkout identity and prevent silent process or command replay. |
| 3 | Native agents and conversation tools | One-time permissions, [single-choice Claude questions](backend-operations.md#answer-a-claude-question), transcript search, attachment streaming, reviewed queue batches, exact send receipts, waits and model choices | Pin the account, provider and turn. Test interruption, timeout, simultaneous clients and recovery before expanding provider-specific decisions. |
| 4 | Git, projects and files | Resolved single-step Git operations, local base sync and undo, folder records, member status and diffs, [cancellable approved clones](backend-operations.md#cancel-an-approved-clone), staged binary transfers, scoped path checks, disk usage and cleanup scans | Verify tracked refs, linked checkouts and concurrent writers. A cached review cannot authorize a mutation. |
| 5 | Bot conversations, activity and sidebar | Retry a missed scheduled turn, inspect a bot tree and group replies, rename a discussion, mark chat and task activity, transfer responsibility within a board | Preserve owner visibility and conversation membership. Verify edit revisions, unread cutoffs and new activity across restarts. |
| 6 | Hosting services and connectors | Detect a review provider and select the GitHub issue source on the approved checkout | Check direct fetch URLs, competing remotes and changed configuration locally. Check the selected account and project before any service write. |
| 7 | Host management, pairing and updates | Controller activity before restart, versioned CLI update consent and receipts for an explicitly requested Claude update | Verify the selected installation, release freshness, device scope, identity persistence and restart behavior. The restart diagnostic is specific to Ruca and excluded from upstream route counts. |
| 8 | Accounts, skills, plugins and MCP | [Read-only MCP inventory and paste previews](backend-operations.md#inspect-mcp-configuration) for owner-selected sources | Check redaction and rejection of changed files, replaced worktrees and unapproved sources. Live connectivity needs separate evidence. |
| 9 | Mobile clients and sharing | Mobile delivery, sharing and reconnection | Reuse the pairing and message contracts. Check device authorization, expiry and explicit sharing. |
| 10 | Desktop windows, layout and settings | Window routing and client state | Test persistence and multiple windows separately from backend coverage. See the [desktop plan](orca-ui-plan.md). |
| 11 | Browser integration | Browser lifecycle, navigation and interaction | Establish isolated browser profiles and page ownership before enabling input. Verify real rendering on supported platforms. |
| 12 | Computer, emulator and speech | Platform-specific controls | Test accessibility, permissions and cancellation on the target device. Keep unsupported platforms visible. |

## Next work by track

The first cycle added routes in batches 1–7. Three worker mailbox operations, Claude question responses and three MCP inventory and preview operations extend that work through batch 8. The Ruca-specific question list and local configuration diagnostics are excluded from the upstream count. Use the [remaining method list](rpc-batches.md#outstanding-methods) to select the exact calls for each change.

| Track | First assignment | Evidence needed before marking it supported |
| --- | --- | --- |
| Integration | [Read an active structured reply](backend-operations.md#read-a-running-workers-reply) with `orchestration.federationRead`. Completed answers and worker mail have separate grants. | Keep restart, correction and revocation tests bound to the original host, run, dispatch and session. This operation does not relay a PTY. The remote worker list also supports opening an authorized local structured turn through `orchestration.partyOpen`. |
| Agent sessions and bots | [Watch chat completions](../crates/ruca-host/README.md#watch-future-chat-completions) and [approved launchers](../crates/ruca-host/README.md#watch-approved-chat-programs). Use [a reviewed Codex card](../crates/ruca-host/README.md#skip-a-displayed-asynchronous-codex-question) for `agentSession.skipAsyncQuestions`. | Personal chat review now identifies the native owner and reads separately approved, saved MCP status. A blocking tool request cannot be dismissed as an asynchronous event. The offline fixture exercises the main app-server thread and the journal. Live provider compatibility needs separate verification. Check that a stale dismissal cannot hide a newer question or restore an earlier one. |
| Workers and workspace lifecycle | [Reconnect to a verified pane](../crates/ruca-host/README.md#reconnect-to-an-approved-terminal-pane) through `terminal.recoverPane`. | Test live output, loss of the owner, final output after exit and path reuse. The remote pane view is read-only. A separate control grant supports `terminal.restoreFit` for the current fit owner and generation. External daemon adoption and automatic process recreation remain out of scope. |
| Git and storage | Use the [read-only inventory](usage.md#checking-saved-personal-chats) to check project identity and prior worker ownership. The Ruca-specific count does not issue a deletion preview or implement `workspaceCleanup.oldOrcaChats`. | Distinguish an archived workspace, a moved directory, a detached worker and a genuinely orphaned chat. A missing path alone cannot prove that history is disposable. |

For batch 8, live `mcpServers.problems` requires an approved server connection and evidence of runtime health. The current `ruca.mcpServers.configProblems` checks configuration only. Batch 9 covers [device-specific selection](backend-operations.md#check-paired-document-access) with `artifacts.mobileAvailability` and `artifacts.mobileList`. Keep expired invitations, replacement registrations, withdrawn links, stale revisions and revoked devices in the loopback suite. The static phone preview uses a Ruca extension. Batches 10–12 need direct client tests for layout restoration, isolated browser navigation and platform capability discovery.

## Division of work

| Track | Responsibilities | Checks |
| --- | --- | --- |
| Integration | Run mail and paired replies, activity marks, worktree and folder permissions, shared host and CLI entry points, audit and packaging | Review the same operation through its local, paired and rejected paths. Compare against both upstream pins. |
| Agent sessions and bots | Scheduled retry, group threads, bot trees, queue admission, delivery receipts and task visibility | Confirm that two clients cannot deliver twice or overwrite a later decision. Preserve earlier activity and history. |
| Workers and workspace lifecycle | Worker ownership, search offsets, cancellation, model discovery and branch naming | Preserve original sessions and branch state. Test stale requests and changed accounts, checkouts and models. |
| Git and storage | Conflict completion, base synchronization, disk usage and cleanup review | Exercise ref contention, interrupted writes, revocation, cancellation, paging and cache invalidation. |

## Release checks

1. Pin the upstream method, select an existing user workflow and define its observable result. Include both a successful call and a wrong-target or missing-grant case.
2. Use disposable profiles and local providers. Verify that retries, restarts and concurrent clients preserve the intended side effects. Report live service and platform coverage separately.
3. Run `cargo fmt --all -- --check`, `cargo backend-lint` and `cargo backend-test --offline --no-fail-fast` with the pinned toolchain.
4. Build the headless executables. Run `python3 packaging/smoke-worker-flows.py "$CARGO_TARGET_DIR/debug"` on a POSIX host to exercise the operator, session, host and remote CLIs together.
5. Rebuild both reports and check them from the repository root. Use a checkout that contains both Orca commits and a Ruca checkout with the starting commit for the historical diff.

```sh
python3 docs/runtime-coverage.py ../ref/orca --markdown > docs/remaining-features.md
python3 docs/rpc-batches.py ../ref/orca --markdown > docs/rpc-batches.md
python3 docs/runtime-coverage.py ../ref/orca --check
python3 docs/rpc-batches.py ../ref/orca --check
python3 docs/rpc-batches.py ../ref/orca --changes
python3 docs/rpc-batches.py ../ref/orca --missing --scope headless --batch 1
python3 docs/rpc-batches.py ../ref/orca --html > rpc-report.html
```

The standalone report supports local search, batch and scope filters, a list of newly routed methods and CSV export. It includes only catalog and routing data. Temporary validation builds belong in an isolated Cargo target directory. Preserve existing distribution packages, user profiles and top-level executables. Keep the reports and compressed validation logs when discarding temporary build caches.
