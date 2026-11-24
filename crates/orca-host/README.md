# Direct runtime host

The host exposes the registered Orca Rust project catalog through the upstream direct v2 WebSocket handshake. Desktop, mobile and CLI clients can read host status, repositories and active worktrees. The host uses the same local profile as the CLI and desktop. Desktop and mobile receive separate credentials. Every RPC is bound to its authenticated connection.

```sh
mkdir -p -m 700 "$HOME/.orca-rust-host"
cd "$HOME/.orca-rust-host"
orca-host --listen 127.0.0.1:47329 --identity-file host.db \
    --pairing-file desktop.link --mobile-pairing-file mobile.link
```

Choose a specific reachable LAN IP instead of loopback to pair a phone. Copy the mobile invite into the app or give the runtime link to the desktop or `orca-remote`. Access files are created exclusively. Use a directory accessible only to the host account. On Windows the files inherit directory ACLs.

With a stable address and identity file, paired mobile clients can reconnect after a host restart. Run `orca-host --listen <same-IP:port> --identity-file host.db` to resume, or supply a new link filename to issue another invite at startup. Omitting the identity file creates a transient host. The desktop bearer link is valid for the process lifetime. The mobile client proposes a replacement credential and retires the invitation on first replacement login. Lost exchange responses can be retried. The database stores the host private seed and hashes of mobile credentials.

```sh
orca-host devices --identity-file host.db
orca-host revoke DEVICE_ID --identity-file host.db
```

Revocation applies to future requests on existing connections as well as new connections. Run `cargo test -p orca-host` for the complete loopback pairing, restart, and revocation flow.

## Mobile relay

A host can publish an Orca v2 mobile invite carrying both its direct endpoint and its assigned relay cell. Initialize the persistent identity first and give the returned `relayHostId` to the trusted identity provider when requesting a host-control JWT.

```sh
cargo run --locked -p orca-host -- --identity-file ./host.db relay-identity
cargo run --locked -p orca-host -- --identity-file ./host.db \
  --relay-director https://director.example.test --relay-token-file ./host.jwt \
  --mobile-pairing-file ./mobile.link
```

The host reads the JWT file at startup and checks for a renewed token while connected. The director assigns the cell over authenticated HTTPS. The host validates the challenge origin, identity, key and expiration before sending its proof. For an installation using a private CA, set `ORCA_RELAY_CA_FILE` to a PEM trust bundle on the host and client. A new control connection establishes a fresh generation. A phone can reconnect with its saved resume credential.

Open the link in the native mobile application to persist a paired profile. The mobile client exchanges its inner device ticket, installs a hash of its separately generated relay resume token, and confirms each resumed session inside the encrypted channel. The fork uses the cell pinned by the invite. After an offline cell evacuation, the saved Rust client can resolve its new cell through the invite’s director and resume with its existing credential. A CLI can also read the catalog during the invite window without storing a profile.

```sh
cargo run --locked -p orca-remote -- repositories --relay-mobile --pairing-file ./mobile.link
cargo test --locked -p orca-host --test relayed
```

The integration test creates a temporary issuer, private CA, TLS cell, host identity and project. It runs the host binary, checks mobile pairing and catalog queries, reopens a persisted mobile profile after a host restart, and verifies that local device revocation blocks further queries.

Start the host with `--share-activity` to let paired devices list terminal states and chat provider names in active, registered workspaces. This is an optional Rust fork RPC (`activity.list`). Its response omits command lines, prompts, answers and transcripts. The normal access-link and revocation checks apply to every activity request.

## Inspect workspace files

Pass `--share-files` once per active worktree or registered folder at host startup. A runtime pairing link can then list directories, inspect metadata and read UTF-8 previews from those roots. Direct and OpenSSH runtime connections support the same commands.

```sh
orca-host --pairing-file /private/host.link --share-files /projects/example
orca-remote read-dir --pairing-file /private/host.link --worktree /projects/example
orca-remote read-file --pairing-file /private/host.link --worktree /projects/example --path src/main.rs
orca-remote stat --pairing-file /private/host.link --worktree /projects/example --path src
```

The selector accepts the absolute catalog path, worktree ID, `id:<ID>` or `path:<path>`. The host implements `files.readDir`, `files.read` and `files.stat`. Use `read-dir --limit 100` to request a page. For the next page pass the previous last entry's `--after-name` and add `--after-directory` if it was a directory. Filenames use English numeric collation with directories first. One directory can have up to 10,000 entries and one reply up to 5,000 entries. A text preview returns up to 512 KiB. Its `byteLength` counts the bounded prefix examined, including one lookahead byte when truncated.

The runtime link grants access to ordinary files and dotfiles in the selected roots, including local configuration. Symlinks are listed and never traversed. Git administrative paths, special files, nested Git checkouts and independently registered nested workspaces are excluded. Archiving or removing a worktree, or replacing its root directory, withdraws access on subsequent requests. Mobile-scoped credentials retain catalog permissions.

## Save existing project text

Start the host with `--edit-files <worktree>` to grant read and guarded save access to a specific active worktree. Repeat it for further worktrees. Existing `--share-files` grants stay read-only. A runtime client can use a direct connection or OpenSSH. Keep the host identity, access links and relay token outside editable roots.

```sh
orca-host --pairing-file /private/edit.link --edit-files /projects/example
orca-remote read-file --worktree /projects/example --path src/main.rs --pairing-file /private/edit.link
orca-remote write-file --worktree /projects/example --path src/main.rs \
    --expected-signature "$signature" --input ./edited-main.rs --pairing-file /private/edit.link
```

Use the first reply's `result.diskSignature` for `$signature`. The CLI sends `files.writeIfUnchanged` with the upstream `content` and `diskPrecondition.expectedSignature` fields. The signature uses the upstream two-lane hash over UTF-16 code units. The host also accepts `files.write` with the same required precondition. Plain unconditional writes are rejected. The existing file and its replacement must each be valid UTF-8 text of at most 128 KiB without NUL bytes. `--input -` reads stdin. Empty content saves an empty file and the newlines are stored exactly as submitted.

If another edit changed the content, the CLI exits with status 1 and returns `result.diskConflict` equal to `changed`. Read the latest text before merging and retrying. An identical save succeeds without replacing the file. A missing file returns `missing`, including when the client supplies `allowMissing`. Hard links, special files, unsupported metadata, Git administrative directories and alternate device filenames are excluded. The host rechecks the grant, directory and file identities, takes an OS file lock, syncs the replacement and renames it in the same directory. Cooperating writers serialize. Other local processes can ignore advisory locks and change the namespace during the final rename.

Windows saves require a filesystem that can enumerate data streams and atomically replace an open file. On a Wine 11 Linux-backed C: drive, reading, identical saves and stale-signature detection worked. A changed save returned `file_unavailable` and preserved the original contents and signature. Wine rejected stream enumeration and replacement of an open destination in independent Win32 checks. The backend release workflow runs the packaged host on native Windows and requires both a successful edit and rejection of a stale edit. [Packaged smoke test](../../packaging/smoke-backend.py) · [Backend workflow](../../.github/workflows/backend.yml)

## Inspect terminal sessions

`--share-terminals <worktree>` grants runtime clients read-only access to persisted PTYs started in that worktree, including live output and retained history. Repeat the option to select additional worktrees. The grant is independent of `--share-files` and `--share-activity`. Terminal output can contain any text printed in those sessions.

```sh
orca-host --pairing-file /private/terminal.link --share-terminals /projects/example
orca-remote terminals --worktree /projects/example --pairing-file /private/terminal.link
orca-remote terminal-show SESSION_UUID --pairing-file /private/terminal.link
orca-remote terminal-read SESSION_UUID --limit 40 --pairing-file /private/terminal.link
orca-remote terminal-read SESSION_UUID --cursor 0 --limit 10 --pairing-file /private/terminal.link
orca-remote terminal-read SESSION_UUID --screen --pairing-file /private/terminal.link
```

These commands use `terminal.list`, `terminal.show` and `terminal.read`. The stream tail includes the current partial line. Cursor reads page completed lines and return the next numeric cursor as a string. Screen reads render the saved VT state. Read replies cap lines at 2,000, tail views at 32 KiB and cursor pages at 256 KiB. The host reports history loss when journal retention overtakes a cursor. Sessions created by older workers can still show their retained output. For older journals that already discarded history, the host returns a null cursor and declines absolute cursor requests. Session IDs outside shared worktrees and unknown IDs produce the same denial. The fork exposes one logical pane per persisted PTY. The `writable` field indicates whether the current runtime credential can control that live pane.

## Control an existing terminal

Start the host with `--control-terminals WORKTREE` to grant input, resizing and read access to interactive PTYs launched in that worktree. The option works on its own and can be repeated. The runtime access link grants the holder the authority of the shell running in each selected terminal. Commands entered there run with the shell user's filesystem and process permissions.

```sh
orca-host --pairing-file /private/terminal.link --control-terminals /projects/example
orca-remote terminals --worktree /projects/example --pairing-file /private/terminal.link
orca-remote terminal-resize SESSION_UUID --rows 35 --cols 110 --pairing-file /private/terminal.link
orca-remote terminal-send SESSION_UUID --text 'git status' --enter --request-id REQUEST_UUID --pairing-file /private/terminal.link
orca-remote terminal-read SESSION_UUID --screen --pairing-file /private/terminal.link
orca-remote terminal-send SESSION_UUID --interrupt --pairing-file /private/terminal.link
orca-remote terminal-resize SESSION_UUID --restore --pairing-file /private/terminal.link
```

`terminal.send` accepts literal UTF-8 text, Enter and Ctrl+C in that order, up to 128 KiB in total. The terminal worker acknowledges input when its PTY writer accepts it. `terminal.resizeForClient` applies a size and reports the previous geometry. Its `mobile-fit` and `restore` wire modes are available to runtime credentials. The CLI accepts 8–200 rows and 20–400 columns. Repeated fits retain the original size. The client named by `--client-id` (default `orca-remote`) can restore its active fit.

Supply the same `--request-id` UUID and arguments when retrying an interrupted send or resize. The terminal's SQLite receipt prevents a second write, including after the host restarts and publishes a fresh link. Requests without the option use a fresh UUID. `terminal_delivery_unconfirmed` means the worker did not acknowledge before disconnection or timeout. Read the terminal or retry with the original ID. Poll `terminal-read --cursor` or `--screen` for subsequent output.

Control requires a runtime credential and a live interactive session whose worker recorded the launch directory's filesystem identity. Archiving or removing the worktree, or replacing its directory at the same path, removes access. Earlier workers and provider chat turns can be inspected through `--share-terminals`. Start a fresh interactive PTY with the current worker to enable control.

## Look up registered projects and worktrees

`orca-remote projects` lists local logical projects and `orca-remote project-setups` lists their host registrations. `sourceRepoIds`, `projectId`, and `repoId` link the records. The fork uses the host-local identity of each registration and reports unknown catalog timestamps as zero.

```sh
orca-remote repository name:engine --pairing-file /private/host.link
orca-remote worktree branch:release --pairing-file /private/host.link
orca-remote git-available --pairing-file /private/host.link
```

Use `id:` or `path:` to distinguish entries with the same name. The worktree command selects active entries and includes registered folders. The corresponding RPCs are `repo.show`, `worktree.show`, `repo.gitAvailable`, `project.list`, and `projectHostSetup.list`. These CLI commands accept direct runtime links and OpenSSH connections.

## Inspect a Git worktree

Start the host with `--share-git WORKTREE` for each registered active Git worktree that a runtime client may inspect. This grants access to **the repository’s entire local object database**, including history from other branches, plus the selected working tree’s status. A separate worktree requires its own grant to inspect its status. Direct and OpenSSH runtime clients share the same RPCs.

```sh
orca-host --pairing-file /private/git.link --share-git /projects/example
orca-remote git-status --worktree /projects/example --pairing-file /private/git.link
orca-remote git-history --worktree /projects/example --limit 20 --pairing-file /private/git.link
orca-remote git-branches --worktree /projects/example --pairing-file /private/git.link
orca-remote git-commit-diff --worktree /projects/example --commit "$commit" --parent "$parent" \
    --path src/main.rs --pairing-file /private/git.link
orca-remote git-blame --worktree /projects/example --path src/main.rs --pairing-file /private/git.link
```

| Upstream RPC | Rust host contract |
| --- | --- |
| `git.status` | Returns staged, unstaged, untracked and unresolved conflict entries, branch/HEAD, and counts against the locally known upstream. `--ignored` adds ignored paths. The limit is 2,000 rows. Line statistics and submodule-internal changes are outside this view. |
| `git.history` | Returns commit IDs, parents, author, message, timestamp and pagination fields. Select HEAD, `--all`, or repeat `--ref` with a full local/remote/tag ref, simple local branch or SHA-1. Use `--skip` and the previous `--token` to keep the original commit tips as branches move. Each grant retains 32 snapshots. Unknown tokens return `historyChanged`. Pages contain 1–200 commits with a maximum skip of 10,000. Branch-only/base comparisons and per-commit statistics are outside this view. |
| `git.localBranches` | Returns the current branch, local names and commit times in epoch milliseconds. The current branch is listed first. The optional map of other worktree paths is omitted. Up to 1,000 refs. |
| `git.commitDiff` | Compares the committed blob at `--path` with the same path or `--old-path` in an explicit parent commit. Omit the parent for an empty original side. Returns UTF-8 content or binary/size flags. Binary previews and text conversion are excluded. |
| `git.blame` | Returns the committed HEAD text, attribution commits and flat line-range triples. `--known-head` supports unchanged replies, including shallow HEAD markers. Large blobs or more than 2,000 attribution hunks return `too-large`. |

Git data is read in-process through libgit2. The host registers no external diff drivers or filters and never fetches on behalf of a reader. Each blob is limited to 256 KiB and each response to 1 MiB of JSON. The grant supports SHA-1 repositories with a local `.git` directory, including normal linked worktrees, and requires a self-contained object database. The host pins the filesystem identities of the worktree and its Git directories and rechecks registration, archive state and repository identity. Mobile pairings keep their existing permissions.
