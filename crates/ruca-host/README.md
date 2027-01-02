# Direct runtime host

See the [backend operations guide](../../docs/backend-operations.md) for per-workspace and per-chat grants, complete run and peer-mail examples, task activity, streaming storage reviews, reviewed Git recovery and the corresponding remote CLI commands.

The host exposes the registered ruca project catalog through the upstream direct v2 WebSocket handshake. Desktop, mobile and CLI clients can read host status, repositories and active worktrees. The host uses the same local profile as the CLI and desktop. New invitations use `ruca://pair`. ruca clients also accept existing `orca://pair` links. Desktop and mobile receive separate credentials. Every RPC is bound to its authenticated connection.

```sh
mkdir -p -m 700 "$HOME/.ruca-host"
cd "$HOME/.ruca-host"
ruca-host --listen 127.0.0.1:47329 --identity-file host.db \
    --pairing-file desktop.link --mobile-pairing-file mobile.link
```

Choose a specific reachable LAN IP instead of loopback to pair a phone. Copy the mobile invite into the app or give the runtime link to the desktop or `ruca-remote`. Access files are created exclusively. Use a directory accessible only to the host account. On Windows the files inherit directory ACLs.

### Check a clone target on the destination host

Grant one existing canonical parent on the computer that owns the files. Desktop runtime pairings can check public direct child names under that parent. A configured environment selects the destination via its saved pairing and SSH identity.

```sh
ruca-host --identity-file host.db --pairing-file runtime.link --share-clone-parent /srv/projects
ruca-remote --environment buildbox repo-check-clone-target --destination /srv/projects --url https://git.example/group/tools.git
```

Use `--folder-name NAME` to check a different child. The `repo.checkCloneTarget` reply contains `target.folderName` and `target.status`. A missing or empty directory is `free`. A file, link or nonempty unregistered directory is `taken` with reason `not-empty`. A registered Git project needs a matching primary checkout with one origin and a resolved HEAD or a matching unborn tracking branch. An unverifiable or missing saved Git checkout returns `other-repository`. Suggestions try the URL owner suffix followed by numbers 2 through 21. Exhaustion returns `null`.

The result describes the current directory. The check never contacts the Git URL, reserves a destination or changes a project. The local owner command `ruca repo clone` preserves existing directories, including empty ones. Destination checks accept HTTP(S), SSH, Git and SCP-style network URLs with no password, query or fragment. Local source paths, checkout links, configuration includes and alternate Git storage cannot establish a saved match. Nondefault network ports distinguish origins. The current catalog can confirm an origin only from a present checkout. Mobile credentials cannot perform these checks. [Pinned Orca clone target contract](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/git/repositories/cloning/clone-target-check.ts)

### Register a project on the destination host

On the computer that owns the existing directory, grant the desktop credential one exact path and kind at host startup. A primary checkout uses `git`. A plain directory uses `folder`.

```sh
ruca-host --identity-file host.db --pairing-file runtime.link \
  --allow-add-repo git /srv/projects/tools --allow-add-repo folder /srv/notes
ruca-remote --environment buildbox repo-add /srv/projects/tools --display-name Tools
ruca-remote --environment buildbox repo-add /srv/notes --kind folder
```

A saved SSH environment authenticates the SSH server and paired runtime before sending `repo.add`. A direct runtime uses `--pairing-file`. The destination alone persists the registration. Identical retries and reconnections return its original ID and display name. Removing or replacing the registration or its directory invalidates the running grant. Restart the destination host with the selected grant to approve the replacement. For local owner registration use `ruca repo add --path PATH`.

The upstream compatibility call `repo.addRemote` on an intermediate server returns `runtime_error` with guidance to connect to the target. The active registration call accepts a canonical absolute primary checkout or plain directory, up to eight exact destinations, an optional display name of up to 128 characters, and defaults to Git. Linked checkouts, symlink paths, overlapping registered projects, mobile credentials, the host profile and directories enclosing pairing credentials are outside this approval.

### Create a project on its destination

Approve one existing canonical parent, one directory name, and a kind on the destination. The host accepts up to eight approvals. Git is the default kind in the request.

```sh
ruca-host --identity-file host.db --pairing-file runtime.link \
  --allow-create-repo git /srv/projects tools --allow-create-repo folder /srv/projects notes
ruca-remote --environment buildbox repo-create /srv/projects tools
ruca-remote --pairing-file runtime.link repo-create /srv/projects notes --kind folder
```

Git uses the destination author's configured name and email to create an empty initial commit. An existing empty directory retains its inode and permissions; Git receives only a new `.git` entry. Project preparation keeps templates, hooks, signing programs and filesystem monitors disabled for the paired operation. New files and links from other writers retain their names. A collision or missing author identity returns an upstream-style `errorCode` in the JSON result and a nonzero exit from `ruca-remote`.

Replaying a completed request returns the registered project. Removing or replacing it invalidates the current approval. If the host stops after publication and before its catalog commit, inspect the preserved target on the destination and register a complete project with the owner's `ruca repo add --path PATH --kind git|folder`. A private staging directory in the destination's ruca profile must be on the same filesystem as the approved parent for exclusive publication. The parent must already exist. The supported names are single public directory components.

Add `--share-folder /registered/plain/folder` for each local folder whose saved name, notes, group, ordering, flags and current directory status a paired desktop credential may read. Archived or missing folders keep their saved catalog rows. This grant follows the registered pathname. Dereferencing links and reading folder contents require separate operations. The owner can inspect the same rows with `ruca folder list --json`.

To let runtime pairings change a folder's saved metadata, start the host with `--edit-folder /registered/plain/folder` for that folder. This grant also permits its catalog and path-status reads. A folder shared with `--share-folder` by itself remains read-only. Use the saved ID from `ruca-remote folder-workspaces`.

```sh
ruca-remote --pairing-file runtime.link folder-update --id "$FOLDER_ID" \
  --updates '{"name":"Research","comment":"Review scheduled","isPinned":true,"manualOrder":1.5}'
ruca folder update --id "$FOLDER_ID" --updates '{"isArchived":true}'
```

The wire request `folderWorkspace.update` takes `folderWorkspaceId`, optional `requireUniqueId`, and an `updates` object. Valid updates cover `name`, `comment`, `workspaceStatus`, `isArchived`, `isUnread`, `isPinned`, `sortOrder`, `manualOrder` and `lastActivityAt`. An empty comment clears the note. Set `linkedTask` to a primary issue or review, or pass `null` to clear it. A primary item stores its provider (GitHub, GitLab, Linear or Jira in lowercase), type (`issue`, `pr` or `mr`), number, title, HTTP(S) URL and optional `repoId`, `linearIdentifier` and `jiraIdentifier`. These fields are catalog metadata. Ordering and activity fields accept finite numbers, including fractions. Each call checks one unique saved folder ID and commits the supplied fields together. Archiving clears the active selection if it names this folder. Updates work while a registered directory is missing. The reply contains the committed `folderWorkspace`; the peer also reads it through `folderWorkspace.list` after restart.

To attach several issues or reviews, pass an ordered JSON array to `folder create --linked-items` or `folder-create --linked-items`. Use `folder update --updates` or `folder-update --updates` to replace `linkedItems`. An editor can keep the `linkedItems` array read before editing and send that original array as `linkedItemsBase` alongside its new list. The host commits the changes to individual items and fields under the catalog lock, retaining concurrent additions and edits to other fields. Omitting the base explicitly replaces the entire list. A creation retry returns the initial result and respects the approved directory and group.

Each item takes `provider`, `type` and a nonnegative safe-integer `number`, with optional `title`, HTTP(S) `url`, `repoId`, `identifier`, `jiraIdentifier`, `linearIdentifier`, `linearWorkspaceId` and `linearOrganizationUrlKey`. Linear and Jira can use zero with an issue identifier. The list also accepts Bitbucket, Gitea and Azure DevOps items. A recognized provider URL must match the supplied item. The GitHub, GitLab, Linear and Jira items supported by `linkedTask` can be primary when they have a title and URL. The persisted primary stays selected while present. Removing it selects the first eligible issue. Select a specific review by sending its `linkedTask` with the list. The original folder update accepts `linkedItemsSelectionChanged` without using its numeric review slots. The Rust host follows this folder selection behavior. [Pinned Orca folder persistence](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/persistence/restoring-sessions/folder-workspace-operations.ts)

Folder lists accept up to 128 items and 128 KiB serialized. Equal numbers from different repository URLs remain distinct. Sparse input keeps its own identity when multiple directories or repositories could match. Host credentials and external services are unnecessary. Account-bound `taskSourceContext`, reported conversation `origins`, and unknown fields are rejected on this path. Session observation retains its separate source-based recording path.


Each runtime pairing inherits the host's explicit edit list. Mobile credentials cannot change folder metadata. This grant changes the catalog only. Folder relocation has a separate grant. Requests to change agent, attachment or diff-review state are rejected in full. Supported runtime hosts advertise `ruca.folderMetadataUpdate.v1`.

After moving a registered plain folder on disk, reconnect its saved ID to the new directory. The owner selects the destination explicitly. For a direct or OpenSSH runtime connection, start the host after the move and approve the exact ID and canonical destination. The host advertises `ruca.folderRelink.v1` to runtime credentials with this grant.

```sh
ruca folder update --id "$FOLDER_ID" --folder-path "$NEW_FOLDER"
# Or grant a paired runtime the operation after moving the folder.
ruca-host --pairing-file ./runtime.link --allow-relink-folder "$FOLDER_ID" "$NEW_FOLDER"
ruca-remote --pairing-file ./runtime.link folder-update --id "$FOLDER_ID" --folder-path "$NEW_FOLDER"
```

Send `folderWorkspace.update` with `updates.folderPath` on its own. The original registration must be missing and the destination must be an existing local plain directory. A group with a parent directory keeps its scope. Existing project roots, the host profile, credential-containing directories, links, Git checkouts and private staging directories are protected. Windows destinations require a local drive. The operator identifies the moved folder from its old catalog path and new location. The host pins the destination selected at approval and rejects later replacement or re-registration.

The catalog commits the original folder ID, saved name, group position, selection, archived state, issue links and annotations together at the new path. Re-registering a new folder at the former path gives it a separate folder ID. Retrying a paired request returns its original receipt. File and terminal permissions remain scoped to their approved locations. Existing terminal sessions keep their original working directories. [Pinned Orca folder update contract](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/runtime/repositories/runtime-project-group-controller.ts)

To let a runtime register an existing directory, pass `--allow-create-folder GROUP_ID EXISTING_PATH`. Each pair selects one directory and its project group. Supply the saved absolute path, with no symbolic links or junctions. A group with a saved parent directory restricts registration to that parent or its descendants. A group without a parent requires an explicit folder path. The runtime advertises `ruca.folderCreation.v1`.

```sh
ruca-remote --pairing-file runtime.link folder-create --group "$GROUP_ID" --path "$FOLDER" --name Research
ruca folder create --group "$GROUP_ID" --path "$FOLDER" --name Research --json
```

`folderWorkspace.create` accepts `projectGroupId`, an optional `name` and `folderPath`, and an optional primary `linkedTask` with the same fields as folder updates. An omitted, null or whitespace-only `folderPath` selects the group's saved parent if that exact directory was approved. The reply contains the saved `folderWorkspace`, including its ID, group, path, name, primary task, timestamps and initial ordering. To set a primary task from the CLI, pass its JSON object to `--linked-task`.

Concurrent identical requests create one record. A retry returns the original creation response even after an owner edits the record. A conflicting registration, changed request, replaced directory, removed or renamed group, and a previously consumed grant for an owner-removed record all fail. The files and their contents stay in place. Catalog listing, metadata updates and removal each require their own grant. Mobile credentials cannot register folders. This operation supports local connections and skipped setup. Directory allocation, archive/setup or plugin hook execution, agent startup, multiple attachments and source-context fields are outside this implementation.

To authorize unregistering one saved plain folder, start the host with `--allow-remove-folder /registered/plain/folder`. Repeat the option to select more records. The owner can obtain the exact ID with `ruca folder list --json`. To let a peer discover that ID, also pass `--share-folder` for the same folder.

```sh
ruca-remote --pairing-file runtime.link folder-delete --id "$FOLDER_ID"
ruca folder delete --id "$FOLDER_ID" --json
```

The `folderWorkspace.delete` request accepts `folderWorkspaceId` and optional boolean `requireUniqueId`, `runHooks` and `allowFailedArchiveHook`. Every removal requires one unique record. A successful removal returns `{"deleted":true}`. A repeat for the same approved, absent record returns `{"deleted":false}`. If the owner registers the path again, start a host with a fresh approval for the new registration. The runtime advertises `ruca.folderRemoval.v1`. Mobile credentials and read or metadata-edit grants cannot authorize removal. Requests to run or override an archive hook return `unsupported_hooks` before any catalog change.

The catalog clears the removed record's group membership, active selection, metadata, references and repository-specific settings. Archived and missing folders can be forgotten. Local files, running terminal sessions, chat records and pending drafts stay in their existing storage.

```sh
ruca-remote --pairing-file desktop.link folder-workspaces
ruca-remote --pairing-file desktop.link folder-path-status --id "$FOLDER_ID"
ruca-remote --pairing-file desktop.link folder-path-status --path /registered/plain/folder
```

The peer methods are `folderWorkspace.list` and `folderWorkspace.getPathStatus`. A project-group query (`--group "$GROUP_ID"`) requires a shared member and an explicitly shared folder at the group's exact base path. A foreign connection, a redirected path, or unavailable filesystem metadata yields `unavailable`. The path and ID checks run before probing the filesystem. Mobile credentials and hosts without the folder grant receive `permission_denied`. The local catalog represents an ungrouped folder with `projectGroupId: null`, an unknown historical timestamp with zero, and an unset primary linked task with `null`. [Pinned RPC contract](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/runtime/rpc/methods/workspaces/folder-workspace.ts)

With a stable address and identity file, paired mobile clients can reconnect after a host restart. Run `ruca-host --listen <same-IP:port> --identity-file host.db` to resume, or supply a new link filename to issue another invite at startup. Omitting the identity file creates a transient host. The desktop bearer link is valid for the process lifetime. The mobile client proposes a replacement credential and retires the invitation on first replacement login. Lost exchange responses can be retried. The database stores the host private seed and hashes of mobile credentials.

```sh
ruca-host devices --identity-file host.db
ruca-host revoke DEVICE_ID --identity-file host.db
```

Revocation applies to future requests on existing connections as well as new connections. Run `cargo test -p ruca-host` for the complete loopback pairing, restart, and revocation flow.

## Hosted organization accounts

The owner of a host identity can sign in to an organization issuer from a headless shell. Configure an OIDC public client on your Keycloak realm, enable the device authorization grant, select **ES256** as its ID token signature algorithm, and enable **Add organization id** in the Organization Membership mapper for ID tokens. The client requests `openid organization:*`. Set `$ISSUER` to the exact realm issuer and `$CLIENT_ID` to the client you registered. Ruca uses the issuer's discovery document and requires HTTPS endpoints on that same origin. For a private CA, pass `--ca-file /private/issuer-ca.pem` to `login`. [Keycloak device authorization](https://www.keycloak.org/securing-apps/oidc-layers) · [Keycloak organization claims](https://www.keycloak.org/docs/latest/server_admin/#_mapping_organization_claims) · [RFC 8628](https://www.rfc-editor.org/rfc/rfc8628.html)

```sh
ruca-host --identity-file host.db relay-identity
ruca-host --identity-file host.db auth login work --issuer "$ISSUER" --client-id "$CLIENT_ID"
ruca-host --identity-file host.db auth status
ruca-host --identity-file host.db auth select work
ruca-host --identity-file host.db auth select-org work "$ORG_ID"
ruca-host --identity-file host.db auth watch --timeout 60
ruca-host --identity-file host.db auth cancel work
ruca-host --identity-file host.db auth logout work
```

`login` prints a verification address and one-time user code to stderr. Open the address in your own browser, confirm the account and code, and return to the host. The command waits for approval and prints session JSON on stdout. Use `cancel` from another shell to invalidate a pending login. Use separate names for separate accounts. Reauthenticating an existing name checks its issuer, client and subject. `select-org` accepts IDs in that account's verified membership. `watch` writes the current state, then emits changed states as JSON lines until interrupted or its optional timeout expires.

The private host database retains the issuer, client ID, subject, membership, expiry and local selections. Device codes and OAuth tokens are used during sign-in and discarded. Membership stays valid locally until ID token expiry. Sign in again to renew it or obtain updated membership. `logout` forgets the local session. The issuer controls its browser session. This workflow requires an operator-registered issuer and client. Orca Cloud account registration, upstream account RPC subscriptions and hosted connector credentials require separate service integration.

## Paired server introductions

Two ruca hosts can ask for an introduction to a bot registered on the receiving host. Start each host with its own private `--identity-file` and runtime pairing file. Privately exchange the runtime links and use `ruca environment add` on each side to save the other host. A saved SSH alias is honored. When a host restarts, update the saved environment's runtime link; the private identity file keeps its host key stable.

On the sending host, choose an existing local chat and a bot UUID supplied by the receiving owner. Choose a request UUID and keep it for retries. The sender transmits the subject, optional body, chat UUID and target bot UUID. Chat history stays on its originating host.

```sh
ruca environment add reviewer --pairing-file /private/reviewer.link
ruca-host --identity-file host.db introductions introduce --environment reviewer \
  --root-session "$CHAT_UUID" --bot "$REVIEWER_BOT" --request-id "$REQUEST_UUID" \
  --subject 'Review the design' --body 'Can we arrange a review?'
```

On the receiving host, save the sender's runtime link and inspect the inbox. Each request has a receiver-issued `messageId`, the verified sender's public key, the local environment name at receipt, and the request fields. The most recent 50 requests appear by default. Use `--bot` to filter and `--before CURSOR` to read older requests.

```sh
ruca environment add origin --pairing-file /private/origin.link
ruca-host --identity-file host.db introductions list
ruca-host --identity-file host.db introductions decide "$MESSAGE_ID" once
ruca-host --identity-file host.db introductions allowances --bot "$REVIEWER_BOT"
ruca-host --identity-file host.db introductions allow --bot "$REVIEWER_BOT" --environment origin
ruca-host --identity-file host.db introductions disallow --bot "$REVIEWER_BOT" --server-key "$ORIGIN_PUBLIC_KEY"
```

`once` approves one card. `always` also authorizes future introductions to that bot from the same host key. `deny` rejects that card. `disallow` removes future approval, including after the environment is removed. Existing decisions remain in the receiving identity database. Removing the sender's environment also stops delivery. Retrying the original sender command with the same fields returns its current decision. Reusing its ID with changed fields fails. Each sender can have up to 128 pending requests.

Each introduction travels over the existing encrypted runtime connection with an additional authenticated box bound to both stable keys, their direction, and the introduction protocol. Both owners must pin their peer, and the receiver must already own the target bot. The approval covers recording the introduction. Sending a provider prompt, delegating a task and reading remote chat content require separate workflows. The wire envelope is specific to this Rust implementation. Inbox and allowance management run locally on the receiving host.

An owner can share waiting cards for a local bot with `--share-server-asks BOT_ID`. Use `--decide-server-asks BOT_ID` to permit the first decision on a waiting card. The `always` decision also grants the verified sending host future access to this bot. Requests for other bots inherit their own grants. The local owner command retains its full history and pagination.

```sh
ruca-remote --environment build server-asks --bot "$BOT_ID"
ruca-remote --environment build server-ask-decide "$MESSAGE_ID" once
```

To accept a first request only from an introduced root chat, start the receiving host with `--require-server-introductions BOT_ID` and grant `--edit-server-allowance BOT_ID ENVIRONMENT` for the selected peer. Both hosts need a persistent identity. An operator can introduce the root using the peer's saved registration. The receiving host contacts the peer over its configured transport and checks the pinned key before saving the introduction. Repeating the command is safe. A newly introduced chat still needs a decision on its request. A peer whose standing approval was withdrawn can submit a new request for manual review.

```sh
ruca-remote --environment build server-introduce-chat --bot "$BOT_ID" --peer origin --root-session "$ROOT_CHAT_ID"
```

Use `--share-server-allowances BOT_ID` to share current approvals. Use `--edit-server-allowance BOT_ID ENVIRONMENT` to let a runtime grant or revoke one bot and peer pair. The host pins the saved registration and peer key. Revoking the old key still works after a registration moves. An older approval can have an unknown environment name until the owner reselects it.

```sh
ruca-remote --environment build server-allowances --bot "$BOT_ID"
ruca-remote --environment build server-allow --bot "$BOT_ID" --peer origin
ruca-remote --environment build server-disallow --bot "$BOT_ID" --server-key "$ORIGIN_PUBLIC_KEY"
```

## Mobile relay

A host can publish an Orca v2 mobile invite carrying both its direct endpoint and its assigned relay cell. Initialize the persistent identity first and give the returned `relayHostId` to the trusted identity provider when requesting a host-control JWT.

```sh
cargo run --locked -p ruca-host -- --identity-file ./host.db relay-identity
cargo run --locked -p ruca-host -- --identity-file ./host.db \
  --relay-director https://director.example.test --relay-token-file ./host.jwt \
  --mobile-pairing-file ./mobile.link
```

The host reads the JWT file at startup and checks for a renewed token while connected. The director assigns the cell over authenticated HTTPS. The host validates the challenge origin, identity, key and expiration before sending its proof. For an installation using a private CA, set `RUCA_RELAY_CA_FILE` to a PEM trust bundle on the host and client. A new control connection establishes a fresh generation. A phone can reconnect with its saved resume credential.

Open the link in the native mobile application to persist a paired profile. The mobile client exchanges its inner device ticket, installs a hash of its separately generated relay resume token, and confirms each resumed session inside the encrypted channel. The fork uses the cell pinned by the invite. After an offline cell evacuation, the saved Rust client can resolve its new cell through the invite’s director and resume with its existing credential. A CLI can also read the catalog during the invite window without storing a profile.

```sh
cargo run --locked -p ruca-remote -- repositories --relay-mobile --pairing-file ./mobile.link
cargo test --locked -p ruca-host --test relayed
```

The integration test creates a temporary issuer, private CA, TLS cell, host identity and project. It runs the host binary, checks mobile pairing and catalog queries, reopens a persisted mobile profile after a host restart, and verifies that local device revocation blocks further queries.

Start the host with `--share-activity` to let paired devices list terminal states and chat provider names in active, registered workspaces. This is an optional Rust fork RPC (`activity.list`). Its response omits command lines, prompts, answers and transcripts. The normal access-link and revocation checks apply to every activity request.

## Inspect workspace files

Pass `--share-files` once per active worktree or registered folder at host startup. A runtime pairing link can then list directories, inspect metadata and read UTF-8 previews from those roots. Direct and OpenSSH runtime connections support the same commands.

```sh
ruca-host --pairing-file /private/host.link --share-files /projects/example
ruca-remote read-dir --pairing-file /private/host.link --worktree /projects/example
ruca-remote read-file --pairing-file /private/host.link --worktree /projects/example --path src/main.rs
ruca-remote stat --pairing-file /private/host.link --worktree /projects/example --path src
```

The selector accepts the absolute catalog path, worktree ID, `id:<ID>` or `path:<path>`. The host implements `files.readDir`, `files.read` and `files.stat`. Use `read-dir --limit 100` to request a page. For the next page pass the previous last entry's `--after-name` and add `--after-directory` if it was a directory. Filenames use English numeric collation with directories first. Request a page when the folder contains more than 5,000 visible entries. One page can return up to 5,000 entries. A stat reply includes size, directory kind, modification time and, when the filesystem supplies it, metadata change time (`ctime`) in milliseconds since the Unix epoch. A text preview returns up to 512 KiB. Its `byteLength` counts the bounded prefix examined, including one lookahead byte when truncated.

A paired runtime advertises `files.readDir.paged.v1` when the owner shares files. A persistent client starts a listing with `limit` and continues on the same encrypted connection using the last entry’s `name` and `isDirectory` in `after`. Page one always refreshes the listing. During the next 30 seconds the same folder and selector can supply the remaining pages from that snapshot even if ordinary files change. A delivered workspace watch change invalidates its snapshots across connections. Folder replacement, a newly protected or nested directory, and grant revocation are checked before returning each page.

A new `ruca-remote read-dir` process opens a new connection and lists the current folder strictly after the supplied cursor. Closing a connection, reading the final page, expiry or eviction releases its snapshot. The host retains up to eight listings across all connections with a combined 16 MiB entry-storage limit. A folder that exceeds the snapshot memory budget is scanned again for each cursor. The scan counts every visible entry and retains only candidates for the requested page. The response reports the current total and whether more entries follow. The Rust host enforces a byte budget for stored entries where the desktop uses an entry-count cache. Both paged and plain results must fit the 4 MiB JSON frame after reserving space for the escaped request ID and envelope. [Pinned Orca directory paging contract](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/runtime/rpc/methods/files/files-read-dir-page.ts)

Use `ruca-remote read-dir --follow-symlinks` to group links to directories with other directories. This sends `followSymlinks: true` on `files.readDir`. The host resolves each link from the shared folder and returns only its existing `isSymlink` and `isDirectory` fields. A link can point to a directory inside the same approved worktree via a relative path, an absolute path or another link. Protected, nested, missing, external and unrecognized targets keep `isDirectory: false`. The host checks saved positive classifications again before returning later pages. Classification requires a share approved for recursive inspection. The CLI defaults to reporting every symlink as file-like and reads no desktop preference. [Pinned Orca link classification](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/filesystem/local-file-io/filesystem-symlink-directory-entries.ts)

To open a path that passes through a link, add `--share-file-links WORKTREE` to the host's existing `--share-files WORKTREE` or `--edit-files WORKTREE` grant. The runtime client then opts in for each read.

```sh
ruca-remote read-file --pairing-file /private/host.link --worktree /projects/example --path docs-link/guide.md --through-links
ruca-remote stat --pairing-file /private/host.link --worktree /projects/example --path docs-link/guide.md --through-links
ruca-remote read-dir --pairing-file /private/host.link --worktree /projects/example --path docs-link --through-links --follow-symlinks
```

`--through-links` sends the Ruca extension `resolveSymlinks: true` on `files.read`, `files.stat` and `files.readDir`. These requests use the same workspace ID or path with paired and SSH connections. All resolved components must stay in that exact active worktree. Text preview limits still apply. The host checks the registration, directory and file identity, timestamps and link count before returning the result. Nested worktrees, external targets, special files, multi-link files, protected paths and unsupported Windows reparse tags are denied. A linked read returns no edit signature. The grant ends when the registration is removed, and the owner can restart the host without the grant to withdraw it. Orca authorizes the path before reading the local file or listing its directory. [Orca file reads](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/runtime/files/file-reads.ts) · [Orca local filesystem provider](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/providers/filesystem/local-provider.ts)


Individual links can use up to 16 hops, 64 path components at a time and 4,096 bytes per target. A classified listing allows 16,384 component inspections in total. If that limit is reached the host returns `directory_link_limit`. Request the listing without the flag to obtain ordinary entry types.

The runtime link grants access to ordinary files and dotfiles in the selected roots, including local configuration. File reads, stat and directory navigation require paths without symlinks. Git administrative paths, special files, nested Git checkouts and independently registered nested workspaces are excluded. Archiving or removing a worktree, or replacing its root directory, withdraws access on subsequent requests. Mobile-scoped credentials retain catalog permissions.

## Save existing project text

Start the host with `--edit-files <worktree>` to grant read and guarded save access to a specific active worktree. Repeat it for further worktrees. Existing `--share-files` grants stay read-only. A runtime client can use a direct connection or OpenSSH. Keep the host identity, access links and relay token outside editable roots.

```sh
ruca-host --pairing-file /private/edit.link --edit-files /projects/example
ruca-remote read-file --worktree /projects/example --path src/main.rs --pairing-file /private/edit.link
ruca-remote write-file --worktree /projects/example --path src/main.rs \
    --expected-signature "$signature" --input ./edited-main.rs --pairing-file /private/edit.link
```

Use the first reply's `result.diskSignature` for `$signature`. The CLI sends `files.writeIfUnchanged` with the upstream `content` and `diskPrecondition.expectedSignature` fields. The signature uses the upstream two-lane hash over UTF-16 code units. The host also accepts that explicit precondition on `files.write`. Inline saves accept existing and replacement UTF-8 text up to 128 KiB each, without NUL bytes. `--input -` reads stdin. Empty content saves an empty file and the newlines are stored exactly as submitted.

An editor using the original `files.write` method can send `files.read` and then `files.write` with `worktree`, `relativePath` and `content` on the same authenticated runtime socket. A complete editable read records the file identity and a SHA-256 digest of the bytes for up to two minutes. One write attempt consumes that observation. Read again before the next save or after reconnecting. A socket can retain up to 16 such reads. A missing observation returns `disk_precondition_required`. If the file was replaced or changed between the read and write, the host returns `diskConflict: changed`. This path requires the selected registration to remain active. Separate CLI invocations can carry the explicit disk signature shown above.

If another edit changed the content, the CLI exits with status 1 and returns `result.diskConflict` equal to `changed`. Read the latest text before merging and retrying. An identical save succeeds without replacing the file. A missing file normally returns `missing`. Hard links, special files, unsupported metadata, Git administrative directories and alternate device filenames are excluded. The host rechecks the grant, directory and file identities, takes an OS file lock and syncs the replacement before publishing it. Cooperating writers serialize. Other local processes can ignore advisory locks and change the namespace during the final rename.

Windows hosts keep the original locked and pin the staged file by identity.
If a regular rename returns access denied, the host rechecks both paths
and uses [ReplaceFileW](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-replacefilew)
with a backup in a reserved `.orca-create-stage-*` directory. A successful
save verifies the new contents, the replacement identity and any backup
before cleanup. After `file_save_unverified`, inspect the destination and
the retained staging directory locally before retrying. The backup, when
present, is named `original`.

To restore a file removed since its last read, the owner can also pass `--create-files /projects/example` on the host. Use `write-file --allow-missing` with the original signature and the desired input. This sets `diskPrecondition.allowMissing: true` on `files.writeIfUnchanged`. Both grants must identify the same active registration. The parent directory must already exist. The host stages and syncs the complete UTF-8 text before publishing it at the missing name. If another creator wins, its file stays intact. An existing file still receives the usual signature and identical-content checks. Removing and registering the project again requires new restore authorization on the host. [Pinned Orca disk precondition](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/file-write/file-write-disk-precondition.ts)

### Save larger text files

An existing `--edit-files WORKTREE` grant supports guarded, chunked text saves up to 50 MiB. Use `file-signature` to obtain the baseline of the original file **before editing it**. It reads and validates the entire file and returns `diskSignature` and `byteLength`. A preview of a large file can be truncated.

```sh
ruca-remote --environment lab file-signature --worktree /projects/example --path Cargo.lock
ruca-remote --environment lab write-file --worktree /projects/example --path Cargo.lock \
    --expected-signature "$original_signature" --input ./edited.lock --staged
```

A regular input file over 128 KiB selects staged saving automatically. When replacing a large original with a smaller file, pass `--staged`. Stdin remains available for inline edits. The client and host validate lossless UTF-8 across chunk boundaries. The host takes the same OS file lock and performs the same metadata-preserving atomic replacement as an inline save. It checks the active workspace registration, parent and original file identity and rechecks the bytes controlling replacement. An identical retry succeeds, a differing baseline returns `diskConflict: changed`, and missing-file restoration additionally requires both the create grant and `--allow-missing`. A create-only upload grant cannot replace an existing file.

The client negotiates the original `files.write.staged.v1` capability and sends `files.saveBegin`, ordered `files.saveChunk` records of up to 384 KiB, then `files.saveCommit` carrying `diskPrecondition`. Data stays private to that runtime connection until commit. One connection can hold one transfer, with eight total per host and a 60-second idle timeout. Abort or disconnect drops incomplete stages. The owner can withdraw authorization by removing the project registration. [Orca staged save contract](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/file-write/staged-file-save.ts) · [Orca commit parameters](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/filesystem/files-staged-save-params.ts)

A changed Windows save holds the original file handle and lock through the final rename. It checks the original bytes, file identity, owner, group, DACL, link count and available streams before publishing the staged file. On a volume that explicitly lacks named streams, an unsupported stream query can pass this check.

The host closes read and upload receipts for the displaced file only after it verifies the new bytes and backup and requests removal of the backup by handle. Other readers can delay cleanup of the staging directory. The host never recursively deletes a recovery directory. [Windows file disposition](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntddk/ns-ntddk-_file_disposition_information_ex)

The former rename-only implementation failed on some Wine filesystems when the target was still open. Wine can move the old name to the backup before publishing a replacement. Programs watching the directory can briefly see the original name absent. An interrupted replacement may require local recovery. Native NTFS behavior should also be tested on Windows. [Wine replacement behavior](https://github.com/wine-mirror/wine/blob/wine-11.0/dlls/kernelbase/file.c#L2776-L2806) · [Packaged smoke test](../../packaging/smoke-backend.py)

## Read worktree PTY and agent summaries

Start the host with one `--share-worktree-ps WORKTREE` per registered Git checkout or folder. A paired runtime client can read the selected worktrees with `worktree.ps` through its normal direct connection or saved SSH environment. The owner command `ruca worktree ps` continues to show local OS processes.

```sh
ruca-host --pairing-file /private/team.link --share-worktree-ps /projects/one --share-worktree-ps /projects/two
ruca-remote --pairing-file /private/team.link worktree-ps --limit 10 --snapshot
ruca-remote --environment build worktree-ps --after-snapshot-id "$snapshot_id" --accept-row-delta
```

Each row includes its registered path, repository, branch, display metadata and owner notes. Parent and child IDs appear only for other granted, active rows. The owner-selected issue, PR or MR of each supported kind supplies its scalar link. With several of one kind, it is the one selected first. The host checks the directory identity and current registration on every request. The grant accepts runtime credentials and grants no terminal read or control methods.

`liveTerminalCount` and `hasAttachedPty` count running interactive Ruca PTYs launched in the actual directory. A bound worker whose owner has disappeared counts as unverifiable. Legacy interactive sessions can contribute when their original control binding proves the directory; older sessions recorded by pathname alone are omitted. `lastOutputAt` is the most recent observed journal-write time in milliseconds. Terminal output, command lines, prompts, answers and provider tool arguments stay private.

`agents` reports the newest directory-bound structured provider turn in each conversation. It identifies the chat and provider and distinguishes running, completed and interrupted work. The clocks use turn creation and observed output, so a silent provider may retain its initial timestamp. TUI screen inference, interactive wait decisions, subagent trees, and provider-side idle/permission state are unavailable. Structured provider workers do not count as interactive terminals.

The first page defaults to 200 rows, with the discovered total and a truncation flag. The host also bounds serialized pages to 4 MiB. A snapshot request can return a full page, an unchanged response, or a delta against one of the 16 most recent page IDs. A delta contains the new page order with each entry either a row or the zero-based index of an unchanged row in the named base. An unknown base receives the full page.

## Inspect terminal sessions

`--share-terminals <worktree>` grants runtime clients read-only access to persisted PTYs started in that worktree, including live output and retained history. Repeat the option to select additional worktrees. The grant is independent of `--share-files` and `--share-activity`. Terminal output can contain any text printed in those sessions.

```sh
ruca-host --pairing-file /private/terminal.link --share-terminals /projects/example
ruca-remote terminals --worktree /projects/example --pairing-file /private/terminal.link
ruca-remote terminal-show SESSION_UUID --pairing-file /private/terminal.link
ruca-remote terminal-resolve-identity SESSION_UUID --pairing-file /private/terminal.link
ruca-remote terminal-read SESSION_UUID --limit 40 --pairing-file /private/terminal.link
ruca-remote terminal-read SESSION_UUID --cursor 0 --limit 10 --pairing-file /private/terminal.link
ruca-remote terminal-read SESSION_UUID --screen --pairing-file /private/terminal.link
```

Under a terminal read or control grant, `terminal.resolveIdentity` returns the shared interactive PTY handle and its `live` boolean. Finished sessions return `false` while their registration remains valid. The host requires the recorded checkout identity and registration. Unknown handles, other worktrees, structured workers and old sessions without sufficient identity data are outside this lookup.

The list, show and read commands use `terminal.list`, `terminal.show` and `terminal.read`. The stream tail includes the current partial line. Cursor reads page completed lines and return the next numeric cursor as a string. Screen reads render the saved VT state. Read replies cap lines at 2,000, tail views at 32 KiB and cursor pages at 256 KiB. The host reports history loss when journal retention overtakes a cursor. Sessions created by older workers can still show their retained output. For older journals that already discarded history, the host returns a null cursor and declines absolute cursor requests. Session IDs outside shared worktrees and unknown IDs produce the same denial. The fork exposes one logical pane per persisted PTY. The `writable` field indicates whether the current runtime credential can control that live pane.

### Reconnect to an approved terminal pane

Choose an existing interactive terminal UUID from `ruca-session list`. Start the host with a terminal output grant and a separate selection for recovery. The output grant exposes the terminals in the whole worktree. Add it only if that level of sharing is appropriate. The recovery selection can be repeated for up to 32 distinct terminals.

```sh
ruca-host --pairing-file "$LINK" --share-terminals "$WORKTREE" \
  --allow-terminal-recovery "$WORKTREE" "$TERMINAL"
```

On the paired desktop, use the same runtime link and the original terminal UUID. Save the exact `result.terminal.worktreeId` from `terminal-show` as `WORKTREE_ID`. This ID includes the registered project identity and the workspace path. A path alone is insufficient.

```sh
ruca-remote --pairing-file "$LINK" terminal-show "$TERMINAL"
ruca-remote --pairing-file "$LINK" terminal-recover-pane "$WORKTREE_ID" "$TERMINAL"
ruca-remote --pairing-file "$LINK" terminal-recover-pane "$WORKTREE_ID" "$TERMINAL" --follow
```

The second command reports the original pane's state and retained byte range without returning terminal text. With `--follow`, the first JSON event has type `pane`. Check `terminal.connected` and `terminal.state` before displaying the following events.

- When `connected` is true, the host verified the running worker and PTY. Replace the previous display with the `scrollback` snapshot, then append `data` until `end`.
- When `connected` is false, `ptyId` is null. A state of `exited`, `stopped`, `failed` or `lost` means only retained output is available. A lost owner cannot confirm whether the original command completed. Check its effects locally before deciding what to do next.

To continue a byte recording after a disconnect, use the last fully consumed `nextOffset` with the same worktree ID and terminal. The stream sends a `cursor`, base64 `bytes` and a final `end`. A `cursor_expired` error means the host has already discarded earlier output. Start a fresh screen view or explicitly choose the retained `history.firstByte` and record the gap. For `cursor_ahead`, check the saved offset and terminal identity.

The desktop command `terminal.clear` clears the display without erasing retained raw bytes. If byte zero is still available, `--after-byte 0` can reveal output from before the clear. Review the sensitivity of the entire recording before sharing terminal output.

```sh
ruca-remote --pairing-file "$LINK" terminal-recover-pane "$WORKTREE_ID" "$TERMINAL" \
  --follow --after-byte "$NEXT_OFFSET"
```

The client calls `terminal.recoverPane` with `paneKey` (`tabId:leafId`), `worktreeId` and `expectedTerminal`. Ruca uses the session UUID for the tab, leaf, handle and incarnation. The client subscribes on the same connection. Each page checks the approved registration, original workspace, session journal and worker lifetime. If a check fails, inspect the original terminal on the host. A new host needs its own selection. Use `--environment NAME` for a saved connection or add `--ssh HOST` or `--wsl DISTRO` to a loopback pairing.

The remote desktop requests `capabilities.recoveryScreen: 1` on its recovered JSON subscription. A new `scrollback` frame replaces the whole screen after an owner resize, even at the same byte position. A snapshot carries `nextOffset` and may include `utf8Prefix`, up to three unfinished UTF-8 bytes in standard Base64 already counted at that offset. Each data frame includes `offset`, `nextOffset` and `base64` for the original journal bytes. The viewer can finish a character split by a resize. This mode cannot be combined with `outputAck`. A permission check cannot advance this delivery cursor. The desktop needs a host that returns these positions. Ordinary subscriptions and byte replay retain their existing format.

New interactive sessions save a resize counter with each published screen. Older journals remain readable without migration. For a worker started with an older build, two opposite resizes between successive screen publications can go undetected when output arrives in the same interval. If that screen looks wrong, disconnect the viewer and choose **Retry** to get a fresh snapshot. The underlying command continues running.

Recovery never creates a PTY, replays a command, sends input or changes the terminal size. An existing `--control-terminals` grant also satisfies the output requirement and keeps its independent input permissions. `--inspect-terminal-recovery` alone provides diagnostics only. Mobile invitations, structured workers, unverified live processes, replacement sessions and expired external SSH leases cannot be used to create or adopt a pane.

## Control an existing terminal

A host started with `--stop-terminals WORKTREE` allows a paired desktop runtime to stop one known interactive PTY in that registered worktree. Start and list terminals with the existing local tools. Stop requests compare the PTY UUID and the identity of its launch directory, wait for the worker to exit, and retain its transcript. The default requires the selected PTY to be the only live interactive PTY there. An older running session without a recorded directory identity prevents a singleton check. Use `--target-only` to leave other PTYs running. Read, input, resize and mobile grants do not grant stop access.

```sh
ruca-session stop-exact SESSION_UUID --cwd /projects/example
ruca-remote terminal-stop-exact /projects/example SESSION_UUID --target-only --pairing-file /private/stop.link
```

Check `postStopVerified` in the result. A new PTY can start after the stop request, and an inventory change can prevent verification. A retry with the same UUID cannot stop a replacement session.

### Stop the reviewed group of terminals

Use `--stop-terminal-set WORKTREE` to approve one group of up to 64 live interactive PTYs in a registered worktree. Start the host while those terminals are running. Only a runtime pairing receives this capability. This grant excludes structured chat workers and terminals from earlier registrations. An unverifiable launch or an empty group prevents approval.

```sh
ruca-host --pairing-file /private/group.link --stop-terminal-set /projects/example
ruca-remote --pairing-file /private/group.link terminal-stop /projects/example
# Review livePtyIds, then supply the approval UUID from that response.
ruca-remote --pairing-file /private/group.link terminal-stop /projects/example --approval "$approval"
```

The preview makes no changes. The CLI checks `ruca.terminal.stopSet.v1` before calling `ruca.terminal.stopPreview` or `terminal.stop`. The host holds the launch reservation and the current project registration while comparing the directory, session IDs and creation times. A change to the live group rejects the request. A host restart invalidates the previous approval. The option grants neither terminal input nor access to transcripts.

Each PTY owns a separate SQLite database. The host prepares all stop requests before committing the first one. A preparation failure cancels all prepared requests. A commit failure or an exit timeout can leave some stops unconfirmed. Check `requestedPtyIds`, `stoppedPtyIds`, `unconfirmedPtyIds` and `postStopVerified` in the receipt. Verification covers the reviewed PTYs. New arrivals can start while those workers exit. The same approval returns the saved receipt for the rest of the host process without selecting more terminals. History is retained.

### Send input and resize terminals

Start the host with `--control-terminals WORKTREE` to grant input, resizing and read access to interactive PTYs launched in that worktree. The option works on its own and can be repeated. The runtime access link grants the holder the authority of the shell running in each selected terminal. Commands entered there run with the shell user's filesystem and process permissions.

```sh
ruca-host --pairing-file /private/terminal.link --control-terminals /projects/example
ruca-remote terminals --worktree /projects/example --pairing-file /private/terminal.link
ruca-remote terminal-resize SESSION_UUID --rows 35 --cols 110 --pairing-file /private/terminal.link
ruca-remote terminal-send SESSION_UUID --text 'git status' --enter --request-id REQUEST_UUID --pairing-file /private/terminal.link
ruca-remote terminal-read SESSION_UUID --screen --pairing-file /private/terminal.link
ruca-remote terminal-send SESSION_UUID --interrupt --pairing-file /private/terminal.link
ruca-remote terminal-resize SESSION_UUID --restore --pairing-file /private/terminal.link
```

`terminal.send` accepts literal UTF-8 text, Enter and Ctrl+C in that order, up to 128 KiB in total. The terminal worker acknowledges input when its PTY writer accepts it. `terminal.resizeForClient` applies a size and reports the previous geometry. Its `mobile-fit` and `restore` wire modes are available to runtime credentials. The CLI accepts 8–200 rows and 20–400 columns. Repeated fits retain the original size. The client named by `--client-id` (default `ruca-remote`) can restore its active fit.

Supply the same `--request-id` UUID and arguments when retrying an interrupted send or resize. The terminal's SQLite receipt prevents a second write, including after the host restarts and publishes a fresh link. Requests without the option use a fresh UUID. `terminal_delivery_unconfirmed` means the worker did not acknowledge before disconnection or timeout. Read the terminal or retry with the original ID. Poll `terminal-read --cursor` or `--screen` for subsequent output.

Control requires a runtime credential and a live interactive session whose worker recorded the launch directory's filesystem identity. Archiving or removing the worktree, or replacing its directory at the same path, removes access. Earlier workers and provider chat turns can be inspected through `--share-terminals`. Start a fresh interactive PTY with the current worker to enable control.

### Restore a specific terminal size

Use a guarded resize when more than one viewer might resize the same terminal. Keep the `owner` and `generation` UUIDs from `result.terminal`. The restore command takes both values and requires the same live terminal and a current `--control-terminals` runtime grant.

```sh
ruca-remote --pairing-file /private/terminal.link terminal-resize SESSION_UUID --rows 35 --cols 110 --guarded
ruca-remote --pairing-file /private/terminal.link terminal-restore-fit SESSION_UUID --owner OWNER_UUID --generation GENERATION_UUID
```

A successful restore returns `{"restored":true}` and reinstates the grid that preceded the first override. Another fit or a different local window size supersedes the earlier owner. An outdated selection returns `{"restored":false}` and leaves the current size alone. Redrawing the same grid preserves ownership. Ordinary `terminal-resize --restore` continues to restore its own unguarded resizes. A delayed stream disconnect cannot clear a guarded resize.

To retry a resize after a lost response, choose fresh UUIDs before the first call and pass `--guarded --owner OWNER_UUID --request-id GENERATION_UUID`. Reuse both UUIDs and the exact dimensions on retry. Give the restore its own `--request-id` and reuse that ID only for the same restore. A replay reports the original outcome without applying another resize.

Direct and SSH clients check `ruca.terminal.guardedFit.v1`. Send `terminal.resizeForClient` with `mode` set to `mobile-fit`, `rucaGuarded` set to true, the owner UUID as `clientId`, the request UUID as the RPC ID and the chosen `terminal`, `rows` and `cols`. On that same connection, `terminal.restoreFit` accepts `terminal` and an optional matching `expectedIncarnationId`. A new connection also needs the saved `owner` and `generation`. The host tracks up to 256 terminal selections and 1,024 handle-only restore requests per connection. These identifiers never authenticate a connection. Mobile credentials and read-only terminal grants cannot resize a PTY.

This is a manual restore of a saved grid. A new guarded resize can supersede a stream’s viewport while the stream and its input session stay open. Closing the CLI leaves the guarded fit in place until it is restored or superseded. Display modes and auto-restore timers are outside this command.

## Look up registered projects and worktrees

`ruca-remote projects` lists local logical projects and `ruca-remote project-setups` lists their host registrations. `sourceRepoIds`, `projectId`, and `repoId` link the records. The fork uses the host-local identity of each registration and reports unknown catalog timestamps as zero.

```sh
ruca-remote repository name:engine --pairing-file /private/host.link
ruca-remote worktree branch:release --pairing-file /private/host.link
ruca-remote git-available --pairing-file /private/host.link
```

Use `id:` or `path:` to distinguish entries with the same name. The worktree command selects active entries and includes registered folders. The corresponding RPCs are `repo.show`, `worktree.show`, `repo.gitAvailable`, `project.list`, and `projectHostSetup.list`. These CLI commands accept direct runtime links and OpenSSH connections.

Paired worktree lists and detail reads include the owner’s saved display name, comment, workspace status, pinned and unread flags, sort order, and IDs of active parents and children in the same project. The list follows the local sort order. Use `name:DISPLAY_NAME` to select a renamed checkout or `branch:BRANCH` to select it by branch.

## Read a project’s issue command

The owner can grant a runtime credential access to the issue command for one registered project with `--share-issue-command PROJECT`. Use `ruca-remote --environment build repo-issue-command --repo name:example` to see the private, shared and effective text. The host checks the profile override, the legacy `.orca/issue-command` and the shared `orca.yaml` in that order. A profile override includes `localStorage: "profile"`. The command text stays inert. A stopped WSL distribution returns its name and an error status. Sharing other project settings requires its own grant.

## Search stored conversations

`ruca-session chat search-consent --enable` builds the conversation index and records the owner's consent. Run the command with no flag to inspect indexed sessions, messages, pending work, and the index generation. Passing `--disable` clears the derived index and preserves conversation history.

Start the host with `--share-session-search` to let paired runtimes search the entire consented profile. `ruca-remote --environment lab search-sessions "build error" --agent codex --limit 10` returns one hit per conversation. Use `--path`, `--workspace`, or `--project` to narrow the search. `--cursor` continues a page. A stale cursor requires restarting from the first page. Search covers the user and assistant text recorded in ruca for Claude, Codex, Gemini, and OpenCode. It uses literal FTS phrases and examines up to 600 matching turns plus one overflow row.

`ruca-remote --environment lab session-search-status` reads index status. Grant `--manage-session-search` separately when the paired runtime may change consent with `session-search-status --enable` or `--disable`.

## List saved session history

`ruca-session chat vault-list` lists native chats and previously imported transcripts in this profile. Pass `--share-session-history CHAT_ID` to `ruca-host` for each chat whose workspace path and five most recent visible messages may be disclosed. A paired client uses `ruca-remote --environment lab history-sessions` on a direct or SSH route. This read permission is independent from title sharing, search and index management.

Use `--path /absolute/workspace --scope-only` for a directory and its children. Supply the previous `--after-fingerprint` to retrieve only changes, or add `--force` to refresh the full body. Rows identify a stored chat with `ruca-session://chat/UUID`. Times and message counts follow the stored turns. The store currently records no provider token totals or child transcript counts.

## Prepare a native session or remove an imported history copy

Grant `--prepare-session-resume CHAT_ID` only for a specific idle native
Codex, Claude or Gemini conversation. The runtime may retrieve its workspace
path, provider thread UUID and the same argument list used by Continue in
CLI. The host checks the original workspace registration, last turn,
provider and thread. No provider is started. Named accounts, queued work,
bot chats, imports, home overrides and fork requests are excluded.

```sh
ruca-remote --environment lab session-resume "ruca-session://chat/$CHAT" --agent codex
```

For a read-only import the owner can run
`ruca-session chat remove-import CHAT_ID` to inspect the exact local copy
and obtain its version. The separate host grant
`--delete-imported-session CHAT_ID VERSION` allows removal of that reviewed
copy from the Ruca chat database and search index. Only the logical file ID
is accepted. The provider transcript and exported snapshots are preserved.

```sh
ruca-remote --environment lab session-remove-import "ruca-session://chat/$CHAT" --agent claude --version "$VERSION"
```

A new import or an extension to the reviewed copy cannot be removed with
a stale version. Both commands require a runtime credential. History,
search and handoff privileges do not grant these operations.

## Prepare a saved conversation for handoff

Grant `--prepare-session-handoff CHAT_ID` to let a paired client prepare a full transcript on the host. Use the logical `filePath` from a shared history row with `ruca-remote --environment lab session-handoff ruca-session://chat/CHAT_ID --agent claude`. Add `--prompts` for focused and full continuation text. The host uses the stored title, directory and conversation, and checks any supplied native session ID. A handoff grant is independent from listing and searching chats.

Owners can run `ruca-session chat prepare-handoff CHAT_ID --prompts`. Each chat has one atomically refreshed JSON file in the profile's private `shared-handoffs` directory. Full captures support 50,000 turns and 64 MiB of stored text. Over-limit records support focused prompts from the five visible preview messages. A later publication removes other snapshots older than seven days and reclaims snapshots over an hour old if the folder exceeds 1 GiB. The owner command `chat handoff --full` still produces an independent export.

## Read session titles

Use `ruca-session chat titles --agent claude SESSION_ID` to read names from the owner's stored history. The same command accepts Codex and batches of up to 64 IDs. A result includes the session ID, the title, and a `kind` of `named` or `fallback`. A fallback uses a short excerpt from the first visible user prompt.

Start the host with `--share-session-title CHAT_ID` for each chat whose title other paired runtimes may read. Use `ruca-remote --environment lab session-titles --agent codex SESSION_ID` over the saved direct or SSH route. The host resolves IDs in its own chat database. Reimporting a provider transcript updates its saved name.

## Receive attachments for a chat

Start the host with `--receive-chat-attachments CHAT_ID` for each local conversation that may receive uploads. Send a file with `ruca-remote --environment build chat-upload --chat "$chat_id" --input photo.png`. The returned attachment ID can be selected by the owner in a later message. The host keeps each upload on one authenticated connection, verifies the digest before commit and discards incomplete bytes after disconnect. The limit is 50 MiB per file in 384 KiB chunks. No message is sent by uploading a file.

To read committed attachments, grant `--share-chat-attachments CHAT_ID` and use the `path` returned in the receipt:

```sh
ruca-remote --environment build chat-attachment-range "$path" --offset 0 --length 4096
ruca-remote --environment build chat-attachment-preview "$path"
```

A range contains the base64 bytes, file size, EOF flag, and SHA-256 snapshot. Add `--snapshot SHA256` to pin later reads. Preview accepts PNG and JPEG up to 256 KiB and verifies the image before returning it. The host resolves the reference inside the granted chat's attachment store.

## Measure Codex rollout disk usage

Choose one local Codex home on the machine that holds the history. The host returns aggregate `bytes`, `rollouts`, and `complete`. A partial measurement is a lower bound. Names, transcripts, homes for other accounts, and individual file sizes stay on the host.

```sh
ruca-host --listen 127.0.0.1:0 --pairing-file ./runtime.link --share-codex-history-usage "$HOME/.codex"
ruca-remote --pairing-file ./runtime.link codex-history-usage --consumer-id settings
```

A client can use the usual `--ssh ALIAS` route to the same runtime. Runtime access requires the explicit host grant. The host checks the selected directory identity before returning cached or fresh data. The cache lifetime is five minutes. Concurrent reads share a single walk. Mobile credentials cannot request these aggregates.

`workspaceCleanup.codexHistoryDiskUsage` accepts `{}` or `{"consumerId":"settings"}`. A consumer ID contains 1 to 128 UTF-16 code units. On the same authenticated socket, `workspaceCleanup.releaseCodexHistoryDiskUsage` with that ID returns `{"released":true}`. Ctrl-C sends this release from the CLI. Disconnecting releases all readers on that socket, including anonymous reads. When the final reader leaves, the host stops the walk and discards its result. Rollout files remain on disk.

## Inspect or resume automatic dispatch

The owner can pause new schedule and event claims with `ruca-session scheduler pause`. A host started with `--share-automatic-work` reports that profile's pause timestamp to `ruca-remote automatic-work-status`. Grant `--allow-resume-automatic-work` to also permit `ruca-remote automatic-work-resume`. Resume clears the pause in SQLite and returns the timestamp it cleared. Pending work remains available to the owner's scheduler. The response identifies the scope as `schedules-and-events`.

On macOS and Linux, the scheduler registers its first admitted automatic provider turn and an ownership record in one SQLite transaction before starting the worker. A separate OS lock identifies each live scheduler that admitted work. If an armed scheduler dies in the same OS boot, the next scheduler tick, status query or resume records `unclean_host_death`. New schedule and event claims wait for explicit resume. Running provider workers keep their existing lifetime. An idle scheduler, a completed `scheduler --once`, and a scheduler that exits normally after SIGINT or SIGTERM leave no crash pause. Multiple active schedulers can share one profile. An operator pause retains its original timestamp through another scheduler's crash and survives restarts. The owner CLI prints a `reason` alongside `pausedSinceMs` while paused. The runtime reply retains the same `mode` and `cleared` fields.

The crash check uses the Linux kernel boot UUID or macOS boot session UUID. A new boot, an unavailable boot identifier, and Windows leave unclean-exit detection inactive. Existing recorded pauses still apply. This scheduler handles scheduled and event-triggered provider turns. The long-running scheduler also samples the process trees of its own active automatic provider workers. High steady counts and a single burst do not pause work. Growth of at least 40 descendants per second sustained over at least three rising samples and ten seconds, on one worker or across its active trees, records a `pressure` pause. The interval is five seconds during recent work or rising growth and thirty seconds when idle. The runtime status exposes only the reason and timestamp. During active critical pressure it also reports `rucaPressureCritical: true`. The owner CLI's `scheduler status` reports the same flag.

A runtime resume clears the pressure latch. New schedule and event claims still wait while a live dispatcher reports critical pressure. Pending work can run after sampling cools. An explicit operator pause or a same-boot crash pause takes precedence. An orderly dispatcher exit removes its own pressure state. Other dispatchers' pressure decisions and manual pauses survive. Use `ruca-session scheduler --observe-pressure` to report sustained growth to that dispatcher's standard error without applying its own pressure gate. Idle observe-only dispatchers skip process inventories after ten minutes without work or rising growth. The runtime's `admission` field describes the profile's enforced scheduling gate. Each dispatcher's observation setting applies only to its own pressure samples. Existing manual and peer-dispatcher gates still apply.

Linux and macOS inspect descendants of the identified workers. Windows uses an available native process snapshot for parent/child IDs. Unavailable samples do not create a new pressure pause. The gate never terminates a provider or enumerates external accounts. A one-shot dispatcher exits after its batch and has no residency to monitor later growth. A native inventory above 65,536 entries reports unknown. Legacy terminal restore decisions have a separate Orca contract. [Pinned Orca growth breaker](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/daemon/admission/process-growth-breaker.ts) · [Pinned Orca monitor](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/daemon/admission/daemon-process-growth-monitor.ts) · [Pinned Orca automatic-work run marker](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/terminal/pty/admission/automatic-work-run-marker.ts)


To change only the private override, the owner grants `--edit-issue-command PROJECT`. Run `ruca-remote --environment build repo-write-issue-command --repo name:example --input command.txt`, or use `--clear` to select the shared command from `orca.yaml`. Edits change the ruca profile. Clearing preserves any existing legacy file. The owner can restore legacy lookup with `ruca repo settings --repo PATH issue-command --clear`. Reading command text requires its own grant.

### Retry a refused provider terminal

A terminal that previously ran an approved `codex resume UUID` or `claude --resume UUID` command can be selected for recovery after it exits or is stopped. The selected executable, arguments, worktree and directory identity must match the stored launch fingerprint. The provider UUID must be canonical. The operator selects the original ruca PTY UUID separately. Each restore grant permits one source. It replaces ordinary terminal creation on that host.

The following commands assume that the original approved PTY used the fixed program and thread shown. The remote host uses an existing identity and a private directory for the pairing file.

```sh
grant=(--identity-file "$IDENTITY" --start-terminal "$WORKTREE"
       --terminal-program "$CODEX" --terminal-arg resume --terminal-arg "$THREAD"
       --restore-terminal-source "$PREVIOUS_PTY")
ruca-host "${grant[@]}" --pairing-file "$LINK" --allow-resume-automatic-work
```

The operator can inspect the selected runtime's record locally and explicitly retry it. A runtime pairing can do the same over direct or pinned SSH transport.

```sh
ruca-host "${grant[@]}" legacy-terminal-restore --status
ruca-host "${grant[@]}" legacy-terminal-restore
ruca-remote --pairing-file "$LINK" automatic-work-status
ruca-remote --pairing-file "$LINK" --ssh "$SSH_URI" terminal-restore "$WORKTREE" "$PREVIOUS_PTY"
```

A full terminal capacity or active critical scheduler pressure records the refusal under `legacyRestores`. The row identifies the previous terminal, reason, time, agent, directory, worktree, fixed provider command and approval fingerprint. Its `rucaRecoveryPty` UUID identifies the target journal if the runtime exits during a retry. An ambiguous or failed target preserves the prior record for inspection. The runtime needs the selected restore grant and automatic-work status access to read the row. A pairing with resume permission may clear the scheduling pause. Retrying the selected terminal is a separate action. Caller-supplied commands, environments, executable paths and provider thread IDs are never accepted over the wire.

Ruca keeps up to 256 refused provider claims per persistent runtime identity for 14 days. An unrelated runtime or a host sharing only scheduler status cannot list the row. Equivalent approved provider claims from different historical terminals share a recovery PTY. The most recent refusal for that claim retains its selected source. A confirmed launch clears the record for the runtime that started or reconciled it. The old terminal and journal remain available. To recover a later generation, select the most recent finished recovery PTY as the source.

Orca records undecorated legacy daemon create-or-attach requests based on the agent claim or resume command and binds records to its protocol-specific marker. Ruca exposes an explicitly approved extension to `terminal.create` and uses its existing terminal launch records and runtime identities. A current critical state refuses immediately. Operator and crash pauses defer retry without inventing a new pressure observation. This implementation does not import Orca marker files or saved environments. [Pinned Orca admission](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/daemon/admission/legacy-restore-admission.ts) · [Pinned Orca records](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/daemon/admission/legacy-restore-records.ts)


## Set the base for new worktrees

With `ruca-host --edit-repo-base PROJECT`, a paired runtime can run `ruca-remote --environment build repo-set-base-ref --repo name:example refs/heads/release`. The response reports the stored `repo.worktreeBaseRef`. The host stores the fully qualified name of a selected branch or tag, so adding a same-named tag or branch later preserves the original choice. Future worktrees use this ref when the owner omits an explicit base. Existing branches keep their current commits. Select a local branch, remote-tracking branch, tag, HEAD or full commit ID. When a tag and branch share a short name, pass the fully qualified ref. Both SHA-1 and SHA-256 IDs follow the selected repository's object format.

## Edit saved sparse checkout presets

Grant `--edit-sparse-presets PROJECT` on the host to manage the directory presets in one registered Git project's ruca profile. To list presets as well, enable `--share-repo-settings PROJECT`. The active checkout keeps its current sparse configuration.

```sh
ruca-remote --environment build repo-save-sparse-preset --repo name:example --name backend crates docs
ruca-remote --environment build repo-save-sparse-preset --repo name:example --id "$preset_id" --name server crates/server
ruca-remote --environment build repo-remove-sparse-preset --repo name:example --id "$preset_id"
```

Use the ID returned in `result.preset.id` for edits and removal. A rename retains the ID and creation time. Names are unique within a ruca project. Repeating the same create returns the existing preset, and repeating a removal succeeds. The host verifies the project registration again when it commits the catalog change.

## Read settings for a paired project

Pass `--share-repo-settings PROJECT` for each registered primary project a desktop runtime credential may inspect. The same commands work with direct pairing, a registered SSH environment or a local WSL runtime connection.

```sh
ruca-host --pairing-file /private/settings.link --share-repo-settings /projects/example
ruca-remote --pairing-file /private/settings.link repo-setup-script-imports --repo name:example
ruca-remote --pairing-file /private/settings.link repo-base-ref-default --repo path:/projects/example
ruca-remote --pairing-file /private/settings.link repo-sparse-presets --repo name:example
```

All three RPCs take `{"repo":"SELECTOR"}`. Choose the registered name, path or ID. Explicit `name:`, `path:` and `id:` prefixes are supported.

| RPC | Result |
| --- | --- |
| `repo.setupScriptImports` | Ordered array of setup suggestions, including source paths, proposed setup/archive command text and unsupported fields. The host reads the same fixed-size, link-checked input files as the owner CLI. Commands and hooks stay inert. |
| `repo.baseRefDefault` | `{"defaultBaseRef":"origin/main","remoteCount":1}`. Reads local Git references in order of symbolic `origin/HEAD`, then `origin/main`, `origin/master`, `main`, `master`. Returns null when all are absent. The count includes fetch-only remotes in the project’s own config. External includes and global settings stay private. Packed refs up to 4 MiB and project config up to 1 MiB are supported. The owner’s saved base override is independent of this inference. |
| `repo.sparsePresets` | `{"presets":[...]}` containing entries sorted by name, each with `id`, `repoId`, `name`, `directories`, `createdAt` and `updatedAt` (milliseconds since Unix epoch). Old profiles have stable derived IDs and zero for unknown timestamps. |

Plain folders return empty lists, a null base and zero remotes. On Windows, share a WSL UNC project while its distribution is running. If it later stops or Windows cannot verify its running state, setup inspection returns an empty list and the Git base result includes `refusedWslDistro`. Preset reads require successful root identity verification.

The host records a private identifier for the current registration when the owner starts it with this flag. Reading settings leaves the profile untouched. Archiving a project or replacing its directory blocks access. Removing and re-registering the same path requires a new host grant. Linked checkouts, unshared projects and mobile devices have no access through this grant. File reads, Git history and changes to owner settings have separate permissions.

## Read a paired project's PR merge queue

Enable `--share-github-merge-queue PROJECT` for each registered primary Git checkout. A paired desktop with the host's runtime credential can then read the selected PR's branch queue policy and current entry. Check listings and check details have separate grants. The host verifies the active registration, checkout, Git origin and bound GitHub account before and after each provider call sequence.

```sh
ruca-host --pairing-file /private/queue.link --share-github-merge-queue /work/example
ruca-remote --pairing-file /private/queue.link github-pr-merge-queue --repo name:example --pr-number 42
ruca-remote --environment build github-pr-merge-queue --repo name:example --pr-number 42 --head-sha "$PR_HEAD_SHA" --pr-repo git.example.org:8443/owner/example
```

`github.prMergeQueueStatus` is a Ruca read-only extension advertised as `github.prMergeQueueStatus.v1`. It takes `repo` and `prNumber`, plus optional `headSha` and `prRepo`. It reads the selected PR from its registered GitHub repository and queries its current base branch. Desktop direct and SSH routes use the same grant. Signed-in mobile devices and the check-only grants have no access. The host allows one queue request at a time per approved project and bounds the provider operation to 25 seconds. The CLI guide describes the returned branch policy, nullable queue entry and incomplete rule coverage. [Owner queue command](../ruca-cli/README.md)

## List GitHub PR checks for a paired project

Use `--share-github-checks PROJECT` to let a paired desktop read PR check rows for one registered primary checkout. Repeat the flag for each project you choose. Checking annotations or logs requires its own `--share-github-check-details PROJECT` grant. Each grant binds the project's registration, root, direct GitHub origin and selected account. GitHub Enterprise grants also bind the account’s HTTPS instance and optional log storage authority, including their ports. The host verifies that binding again before returning data. Mobile credentials cannot use either grant.

```sh
ruca-host --pairing-file /private/checks.link --share-github-checks /work/example
ruca-remote --pairing-file /private/checks.link github-pr-checks --repo name:example --pr-number 42
ruca-remote --environment build github-pr-checks --repo name:example --pr-number 42 --head-sha "$PR_HEAD_SHA" --pr-repo owner/example
```

The direct and registered SSH routes send `github.prChecks` with `repo` and `prNumber`. Optional `headSha` pins a full 40- or 64-character current PR head. Optional `prRepo` accepts the approved origin. The CLI accepts `--pr-repo OWNER/REPO` or `--pr-repo HOST[:PORT]/OWNER/REPO` for either check operation. The host reads the PR head before and after collecting results. Foreground reads and requests with `noCache` or `userRefresh` request fresh provider data. The latter two bypass in-flight reads. The host admits up to four list calls per approved project and gives each provider operation 25 seconds.

The host accepts `--github-check-refresh default|reduced|minimal|off` at startup. The profile owner can change the cadence of a running host with `ruca profile github-check-refresh --cadence reduced`. Use the same command without flags to inspect the current policy. The saved cadence overrides the startup flag. With the default reuse window of zero, every list call checks the current PR head and provider access. Timer calls (`reason: "swr"`) can revalidate individual pages using ETags. Reduced and minimal allow validators from the last five and ten minutes respectively. Off keeps validators until replacement, eviction or host shutdown. Foreground reads, `noCache` and `userRefresh` request live data. Each grant keeps up to 128 page validators and 1 MiB of validated data in memory. [GitHub conditional request guidance](https://docs.github.com/en/rest/using-the-rest-api/best-practices-for-using-the-rest-api#use-conditional-requests-if-appropriate)

To let a matching timer skip GitHub entirely, the owner can run `ruca profile github-check-refresh --cadence reduced --reuse-seconds 30`. Choose a window from zero to 60 seconds. Reduced, minimal and off can reuse a complete list within that window. A miss fetches a new observation and checks the provider's response headers. A shorter provider max-age limits reuse. Responses requiring revalidation or forbidding storage cannot seed a timer hit. Up to 32 lists of 128 KiB each can be retained in memory per project grant. Details and signed log access always recheck provider authorization.

During an enabled window, a check update, force-push or authorization withdrawal visible only at GitHub can take up to the selected number of seconds to appear. A new head hint, local account setting, project registration change or a policy update invalidates reuse immediately. Each request rechecks its project grant and selected host and credential. A manual refresh always contacts GitHub. If overlapping requests succeed at the same head, an older completion yields the newer complete result. A later observed denial or head change suppresses earlier rows. Configure `--reuse-seconds 0` to restore live checks immediately. The pinned Orca implementation also uses a disk cache for fallback REST pages. Ruca stores these results only in host memory. [Pinned Orca check refresh behavior](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/github/client/check/pr-checks-last-outcome.ts)

The result is an array of check runs, legacy statuses with distinct names and approval-blocked suites without a listed run. Each row contains `observedHeadSha`, `name`, `status`, `conclusion` and `url`. Available run IDs and start/completion times appear on the corresponding rows. Some tokens permit Actions job reads in place of the Checks API. When optional status or suite reads are unavailable, the result can contain the other verified rows. The owner command and provider limits are documented in the CLI guide. [GitHub check commands](../ruca-cli/README.md)

## Read GitHub check details for a paired project

For each primary registered Git checkout, `--share-github-check-details PROJECT` lets desktop runtime credentials inspect check metadata, annotations and failed-job log excerpts for its GitHub.com or Enterprise Server origin. The host binds the direct local `remote.origin.url` and repository-specific GitHub account (or the selected default) at startup. Replacing or removing the project, changing the origin or changing the account binding denies the request. Additions from external Git config includes do not select credentials or repositories. Mobile devices, other projects and review comments have separate access rules.

```sh
ruca-host --pairing-file /private/checks.link --share-github-check-details /work/example
ruca-remote --pairing-file /private/checks.link github-pr-check-details --repo name:example --check-run 123
ruca-remote --environment build github-pr-check-details --repo name:example --workflow-run 456 --check-name build --pr-repo owner/example
```

The RPC `github.prCheckDetails` accepts `repo`, optional `checkRunId`, `workflowRunId`, `checkName`, `url`, and `prRepo` (owner, repo and optional host). A supplied `prRepo` must match the approved origin. `url` is only a display fallback. The paired contract selects immutable provider run IDs, checks their repository and head SHA, and verifies that requested jobs belong to that workflow. The owner CLI also supports pinning a pull request's current head. The host permits up to four simultaneous details reads per selected project, bounds each provider operation to 25 seconds, and revalidates the grant before returning results. Metadata, annotations and workflow steps are fetched on each call. Failed-log excerpts for completed jobs with a provider completion timestamp can be reused after conditional validation. A signed download gets fresh API authorization on every call, and the blob receives only its own URL and optional validator. Changes in job, head or completion time select a different cache entry. GitHub permissions and log limits are described in the CLI guide. [GitHub checks](../ruca-cli/README.md)

## Search branches in a paired project

Enable `--share-repo-refs PROJECT` on the host for a registered primary project. A desktop runtime credential can then search its local and remote-tracking branch names with a direct pairing file or a registered SSH or WSL route.

```sh
ruca-host --pairing-file /private/refs.link --share-repo-refs /projects/example
ruca-remote --pairing-file /private/refs.link repo-search-refs --repo name:example --query feature
ruca-remote --environment build repo-search-refs --repo path:/projects/example --namespace remote --limit 20
```

`repo.searchRefs` takes `repo`, `query`, an optional positive safe-integer `limit`, and optional `namespace` of `"remote"`. The default page size is 25 and the maximum is 1,000. Git results include `refs`, `refDetails` with each selector and its local branch name, and `truncated`. A remote-only page also includes `"namespace":"remote"`. The CLI uses full ref names, sorts by committer date newest first with a ref-name tiebreaker, and searches case-insensitively. The host supports older clients that expect Git-short names or omit ambiguous selectors. Tags participate in name disambiguation. Remote HEAD aliases are hidden, and configured remote names may contain slashes. Searching reads the current local refs without fetching.

Plain registered folders return `{"refs":[],"truncated":false}`. Git grants require a primary checkout with its own object database. Mobile credentials, separate linked checkouts, revoked or replaced roots and stopped WSL distributions cannot use this grant. Git history, file contents and project settings have separate grants. Loose refs and packed refs up to 4 MiB are supported. The host bounds scans to 65,536 ref entries, 16,384 unique matching commits or objects, and 64 MiB of commit payload. Unsupported or oversized storage returns an RPC error.

## Inspect a Git worktree

Use `ruca-host --share-git-links WORKTREE` to let a paired desktop resolve GitHub, GitLab and Bitbucket source links. The host builds the HTTPS URL using direct local fetch origins and local Git references. Unrecognized forges and missing targets return JSON null. Git credentials, includes and global remote settings stay private. These methods work over direct pairing and OpenSSH.

```sh
ruca-remote --pairing-file LINK git-remote-commit-url --worktree WORKTREE FULL_SHA
ruca-remote --ssh HOST --pairing-file LINK git-remote-file-url --worktree WORKTREE --line 2 --end-line 7 'src/main.rs'
```

`git.remoteCommitUrl` uses the selected checkout's origin. `git.remoteFileUrl` links to the checked-out commit when a locally known, uniquely mapped fetch ref contains it. Otherwise it uses the tracked or default branch. The lookup supports up to 64 remotes, 5,000 refs and 50,000 history visits per request. It checks the supplied path and formats the URL without reading the file contents or contacting a forge.

Start the host with `--share-git WORKTREE` for each registered active Git worktree that a runtime client may inspect. This grants access to **the repository’s entire local object database**, including history from other branches, plus the selected worktree’s index and status. To read working file contents through `git.diff`, also grant `--share-files WORKTREE` or `--edit-files WORKTREE` on the same worktree. A separate worktree requires its own grant to inspect its status. Direct and OpenSSH runtime clients share the same RPCs.

```sh
ruca-host --pairing-file /private/git.link --share-git /projects/example --share-files /projects/example
ruca-remote git-status --worktree /projects/example --pairing-file /private/git.link
ruca-remote git-mutation-in-flight --worktree /projects/example --pairing-file /private/git.link
ruca-remote git-conflict-operation --worktree /projects/example --pairing-file /private/git.link
ruca-remote git-upstream-status --worktree /projects/example --push-remote origin --push-branch main --pairing-file /private/git.link
ruca-remote git-check-ignored --worktree /projects/example --path target/cache.bin --path src/main.rs --pairing-file /private/git.link
ruca-remote git-history --worktree /projects/example --limit 20 --pairing-file /private/git.link
ruca-remote git-history --worktree /projects/example --base-ref refs/heads/main --branch-only --pairing-file /private/git.link
ruca-remote git-branches --worktree /projects/example --pairing-file /private/git.link
ruca-remote git-refs --worktree /projects/example --query origin --pairing-file /private/git.link
ruca-remote git-branch-compare --worktree /projects/example --base-ref origin/main --pairing-file /private/git.link
ruca-remote git-commit-compare --worktree /projects/example --commit "$commit" --pairing-file /private/git.link
ruca-remote git-diff --worktree /projects/example --path src/main.rs --pairing-file /private/git.link
ruca-remote git-diff --worktree /projects/example --path src/main.rs --compare-against-head --pairing-file /private/git.link
ruca-remote git-diff --worktree /projects/example --path src/new.rs --old-path src/old.rs --staged --pairing-file /private/git.link
ruca-remote git-branch-diff --worktree /projects/example --merge-base "$merge_base" --head "$head_oid" \
    --path src/main.rs --pairing-file /private/git.link
ruca-remote git-commit-diff --worktree /projects/example --commit "$commit" --parent "$parent" \
    --path src/main.rs --pairing-file /private/git.link
ruca-remote git-blame --worktree /projects/example --path src/main.rs --pairing-file /private/git.link
```

| Upstream RPC | Rust host contract |
| --- | --- |
| `git.mutationInFlight` | Returns `{"inFlight":true}` while a Ruca process in this host profile is changing the selected worktree. The host probes existing profile records read-only. External Git commands do not register here. |
| `git.atRiskLocalFiles` | Returns the count, up to three sample paths, up to 200 sorted paths, and whether the ignored-file comparison completed. The worktree and its registered primary checkout each need a recursive file read grant. |
| `git.submoduleStatus` | Returns child-relative working entries with HEAD, branch and upstream metadata when available. Pass `area: "staged"` for the parent's HEAD-to-index gitlink range. The owner must also pin the exact initialized submodule. |
| `git.conflictOperation` | Returns the same raw operation string as the `conflictOperation` field in status. Possible values are `merge`, `rebase`, `cherry-pick`, `revert` and `unknown`. |
| `git.status` | Returns staged, unstaged, untracked and unresolved conflict entries, branch/HEAD, and counts against the locally known upstream. `--ignored` adds ignored paths. The limit is 2,000 rows. Optional line statistics and base totals are described below. An individually approved, initialized gitlink can also report its child commit and working changes. |
| `git.upstreamStatus` | Returns ahead/behind counts for the configured upstream or explicit `pushTarget` (`--push-remote` and `--push-branch`). Resolves local upstream branches, the same-name origin publish branch, URL-mapped remotes and configured push targets without a tracking ref. Diverged histories may include `behindCommitsArePatchEquivalent` for up to 32 commits, 64 paths per commit and 4 MiB of ordinary text blobs. Merges, binary content and larger histories omit that optional field. |
| `git.checkIgnored` | Returns the ignored members of up to 2,000 relative paths in input order. Repeat `--path` for each name. Tracked files and directories, submodule contents and paths inside other registered projects are excluded. |
| `git.history` | Returns commit IDs, parents, author, message, timestamp and pagination fields. Select HEAD, `--all`, or repeat `--ref` with a full local/remote/tag ref, simple local branch or a full SHA-1 or SHA-256 commit ID. Use `--skip` and the previous `--token` to keep the original commit tips as branches move. Each grant retains 32 snapshots. Unknown tokens return `historyChanged`. Pages contain 1–200 commits with a maximum skip of 10,000. Use `--base-ref refs/heads/main --branch-only` to page through commits that the base lacks, see ahead/behind counts and identify commits still to push. Branch-only pages resolve current tips on each call. Non-merge commits include file and line counts within an 8 MiB page budget and a 256 KiB per-blob limit. An unknown or current branch base falls back to HEAD history. |
| `git.localBranches` | Returns the current branch, local names and commit times in epoch milliseconds. The current branch is listed first. `worktreePaths` maps checked-out branches to active worktrees shared with `--share-git` in this repository. Detached worktrees have no entry. An unborn branch can occupy a worktree before it has a commit. Up to 1,000 refs. |
| `git.refs` | Searches branch, remote-tracking and tag names case-insensitively. Returns the full ref, short name, category and peeled commit. Symbolic refs and tags pointing at non-commit objects are omitted. The host examines up to 1,000 refs and omits private checkout paths. |
| `git.branchCompare`, `git.commitCompare` | Returns merge base, ahead/behind counts and changed paths for a branch, or changes against a commit’s first parent (empty tree for the initial commit). Up to 2,000 changed paths. Text line counts are optional for blobs above 256 KiB or a comparison above 8 MiB. Those larger comparisons detect exact-content renames.  `--admission-tier interactive|status|background` sets scheduling priority in the same worktree queue as optional status statistics. Branch comparisons default to interactive. |
| `git.diff` | Takes `worktree`, `filePath`, required `staged`, optional `compareAgainstHead` and `oldPath`. For staged changes the result contains the HEAD and index sides, including staged renames. The default live comparison returns the index and working file, falling back to HEAD when the index has no entry. `--compare-against-head` selects HEAD and the working file. A missing side and an unresolved index side have empty content. Binary and oversize sides have flags, and a proven binary deletion sets `modifiedDeleted`. More than 120,000 lines on a side returns upstream render-limit metadata. An encoded reply over 1 MiB returns `diff_too_large`. |
| `git.branchDiff` | Reads before/after contents using the merge-base and HEAD IDs returned by `git.branchCompare`. Both revisions are pinned even if a branch subsequently moves. Supply `--old-path` for renames. |
| `git.commitDiff` | Compares the committed blob at `--path` with the same path or `--old-path` in an explicit parent commit. Omit the parent for an empty original side. Returns UTF-8 content or binary/size flags. Binary previews and text conversion are excluded. |
| `git.blame` | Returns the committed HEAD text, attribution commits and flat line-range triples. `--known-head` supports unchanged replies, including shallow HEAD markers. Large blobs or more than 2,000 attribution hunks return `too-large`. An unborn HEAD, unavailable history or binary content returns `unavailable`. A missing path at an existing HEAD returns `untracked`. A result exceeding the serialized reply budget returns `too-large`. |

`ruca-remote git-status --worktree WORKTREE --line-stats` adds `added` and `removed` to supported staged and unstaged rows. Untracked text has only `added`. Staged counts compare HEAD with the index using indexed Git attributes. Unstaged counts compare the index with the worktree. Working and untracked bytes require a recursive `--share-files` or `--edit-files` grant on the same worktree. Nested projects, protected directories and hard-linked working files are excluded. Binary files, oversized files, custom Git transforms and conflicts may have no counts. Untracked symlinks count as one line without reading the target.

`--branch-line-total-merge-base OID` compares a local base commit with the final state once per visible file. The reply includes total, test and generated line counts, with generated files taking precedence when both classifications apply. An unavailable base or incomplete comparison yields `branchLineTotalUnavailable`. A truncated status has no statistics. Each statistics request uses a two-MiB limit per input and a 32-MiB aggregate input budget, and checks for changes to HEAD and the index. `--reuse-line-stats` reuses up to 256 previously calculated numeric results for identical checked contents inside this host grant. `--admission-tier interactive|status|background` selects priority for the per-worktree statistics queue. `--bypass-effective-upstream-negative-cache` refreshes tracking from local refs and configuration. The ordinary status command performs the existing lightweight status read.

If Git cannot complete a status scan, `readError` reports the failure category alongside the visible entries already collected. A failure before libgit2 returns its list leaves an empty array. A visible path that cannot be represented on the UTF-8 wire preserves the previous entries in Git order. A partial reply omits line statistics, base totals and upstream metadata. Errors are bounded, omit private paths, and never turn denied access into a status reply.

For example, a host can share a linked checkout's ignored-file summary and a primary checkout's `modules/tools` submodule as follows.

```sh
ruca-host --pairing-file /private/git.link --share-git /projects/example --share-git /projects/topic \
  --share-files /projects/example --share-files /projects/topic --share-git-submodule /projects/example/modules/tools
ruca-remote --pairing-file /private/git.link git-at-risk-local-files --worktree /projects/topic
ruca-remote --environment my-ssh git-submodule-status --worktree /projects/example --path modules/tools --area staged
```

The risk scan compares ignored files against the approved primary checkout and returns names only. It excludes regenerable output, symlinks in the selected tree, and separately registered or protected directories. A primary checkout link into the removed worktree counts as at risk. A direct link to a regular file inside the approved primary checkout can provide a surviving copy. External targets, further link chains, read failures and comparison limits produce `complete: false`. Comparisons allow up to 4 MiB per file and 32 MiB overall, with a budget of 1,000 visited entries. `--edit-files` also grants the required reads. Mobile credentials cannot invoke either method.

Submodule inspection checks a tracked gitlink, the child directory, its Git metadata, and its object database before and after reading. It reads local objects and the selected child's worktree with libgit2. Committed range rows take precedence over working rows at the same path. Results are limited to 1,000 rows. Oversized object comparisons can return a size error. A missing, relocated or separately registered child or an alternate object database is refused. No submodule update or network transport is involved.

The parent `git.status` includes `submodule.commitChanged`, `trackedChanges` and `untrackedChanges` on rows for each `--share-git-submodule` grant. It reads the selected checkout and applies the submodule ignore settings. With a present gitlink change and the effective parent `submodule.recurse=true` setting, the rows also have `restoreRecurses: true`. These flags describe Git's restore behavior. The RPC only reads status. A Git-only grant on the parent keeps child activity private. Protected and separately registered child paths remain outside the summary. A requested base line total counts an approved gitlink by comparing its base commit pointer directly with the final child HEAD. A changed pointer contributes one added and one removed line, an added pointer contributes one addition, and a staged deletion contributes one removal. Child file edits with the same pointer contribute zero. The parent applies gitlink ignore rules and the same test/generated path buckets as ordinary files. A uniquely paired rename between two approved paths contributes zero when the deleted, staged and final checkout pointers match. Distinct additions and deletions are counted separately. Mixed file/gitlink types, unresolved stages and ambiguous or unapproved rename paths can yield `branchLineTotalUnavailable`.

Current Ruca runtime clients advertise `git.conflict-operation.revert.v1` in the encrypted handshake. During an actual revert conflict they receive `revert` from `git.conflictOperation`, `git.status` and `git.submoduleStatus` when their existing grants allow that read. Clients without the capability receive `unknown` for that value.

Working-file comparisons read regular files through pinned directory handles, including untracked files. The host checks nested project registrations, Git administrative directories and the active file grant on each read. Working files with a binary/media extension retain the file grant’s binary classification. Worktree paths must use literal forward-slash components. Symlinks, submodule recursion, Windows special names, external checkout/text conversion and binary previews are outside the supported diff modes.

Git data is read in-process through libgit2. The host registers no external diff drivers or filters and never fetches on behalf of a reader. Each blob is limited to 256 KiB and each response to 1 MiB of JSON. The grant supports SHA-1 and SHA-256 repositories using the pinned vendored libgit2 build with its experimental SHA-256 feature. Object selectors require the full 40 or 64 hexadecimal digits of the repository format. Normal linked worktrees are supported. The registered project needs its own `.git` directory and a self-contained object database. The host pins the filesystem identities of the worktree and its Git directories and rechecks registration, archive state and repository identity. Mobile pairings keep their existing permissions.

## Stage and unstage Git changes

The owner can grant a desktop pairing permission to create new local branches. Select the registered worktree at host startup. The new branch is visible throughout that repository, including its linked checkouts. The selected checkout keeps its symbolic HEAD, staged changes and working files. Creating the branch named by an unborn HEAD gives that branch its first tip.

```sh
ruca-host --pairing-file /private/branches.link --create-git-branches /projects/example
ruca-remote git-create-branch --pairing-file /private/branches.link --worktree /projects/example --name review/topic --start "$FULL_COMMIT_ID"
```

A saved SSH environment accepts the same request with `--environment NAME`. The request takes a full SHA-1 or SHA-256 object ID. An annotated tag may point to the commit. A successful response contains `outcome: "landed"`, the branch name and the lowercase input ID. Creation assigns no upstream tracking and preserves existing Git configuration. An existing branch returns `error.data.existingBranch` with its name. Packed-ref prefix conflicts, lock contention, redirected Git metadata, mobile credentials and inactive grants fail. Removing and registering the same project requires a fresh grant. Separately registered folders and credential directories stay protected inside linked-worktree ref storage. The operation publishes through Git's local files ref backend, supports loose and packed refs, and uses bounded local object verification. Reftable repositories use the owner's native Git CLI. Branch creation does not execute hooks on the paired host. On repositories with branch reflogs, the initial entry identifies the writer as `ruca <ruca@localhost>`. After a process interruption, the owner can use Git's normal stale lock recovery and retry the same object and branch. The host preserves existing reflogs and recognizes its matching initial entry.

The host owner can grant `--edit-git-index WORKTREE` for an active registered checkout. A desktop runtime pairing can then edit the checkout’s index over direct, SSH or WSL connections. Read access to history and write access to working files each require their own grant.

```sh
ruca-host --pairing-file /private/index.link --edit-git-index /projects/example
ruca-remote git-stage --worktree /projects/example --scope tracked --pairing-file /private/index.link
ruca-remote git-stage --worktree /projects/example --scope all --pairing-file /private/index.link
ruca-remote git-stage --worktree /projects/example --path src/main.rs --path NOTES --pairing-file /private/index.link
ruca-remote git-unstage --worktree /projects/example --path NOTES --pairing-file /private/index.link
```

`git-stage --scope tracked` stages tracked working changes and deletions. `--scope all` includes unignored, untracked regular files. Both preserve unresolved index entries and require a matching `stagedScope` receipt. Direct, pinned SSH and WSL connections use the same permission. The host walks the pinned checkout independently of the displayed status page. It rejects a scan above 100,000 entries, a scope above 16,384 changes, and any unsupported or private path. The index is published once after all selected files pass the existing file, byte and grant checks. For example, an unignored nested private project or an unapproved symlink stops a whole-worktree stage.

An untracked symlink configured by the owner in the project's `symlinkPaths` or `orca.yaml` under `worktree.sharedDirectories` is omitted. The host never reads the target. A regular file with the same name is staged normally. The owner can replace the catalog list with `ruca repo settings --repo PROJECT shared-links --path NAME` (repeat the flag), or empty it with `--clear`.

One path calls `git.stage` or `git.unstage`. Repeated paths call `git.bulkStage` or `git.bulkUnstage` with an explicit list. All changes in a request share one Git index transaction. Staging takes the current contents of each regular file or records a tracked deletion. Unstaging restores its HEAD index entry, or removes a new entry before the first commit. Both leave the working files intact. On a busy index the host returns `git_index_locked`.

Use up to 128 literal file names, 4 MiB per file and 16 MiB of file content per request. The index limit is 64 MiB. Directories, links, nested projects, ignored new files, external clean filters, and custom working-tree encodings require the owner’s local Git CLI. Mobile credentials cannot use this grant.

## Discard reviewed working changes

Choose the exact current file versions at host startup. Each approval
requires an active registered checkout, a literal relative path, and
either `tracked` or `untracked`. Repeat for up to 16 files.

```sh
ruca-host --pairing-file "$LINK" \
  --allow-git-discard "$WORKTREE" src/report.rs tracked \
  --allow-git-discard "$WORKTREE" scratch.txt untracked
ruca-remote --pairing-file "$LINK" git-discard --worktree "$WORKTREE" \
  --path src/report.rs --path scratch.txt
```

A tracked working change is restored from its current index blob. A
selected untracked file is moved into private recovery. The index, HEAD
and unselected files stay intact. The response contains a `recoveryId`.
Find `origin.json` and the original entries under
`RUCA_HOME/git-discard-recovery/RECOVERY_ID`. To recover, inspect that map
and copy the original to an unused name. Recovery requires the same volume
as the working files. Restored files use private read/write permissions on
Unix, with the executable bit set for an executable index entry.

The host checks every selected file before moving any of them. A changed
working file, staged version, branch, registration, parent directory or
Git lock invalidates the operation. It excludes conflicts, ignored files,
symlinks, hard links, filters, working-tree encodings, line-ending
conversions and files over 4 MiB. The containing directory must exist.
A retry of the exact set returns its receipt during this host process.
A later attempt to reuse only some of a consumed set fails.

File changes are individually published without overwriting another
writer. A batch has no filesystem-wide atomic rename. On an interruption
or a recovery error, check the journal before retrying. Originals that
could not be restored without hiding another edit stay there. Review and
remove recovery files locally when no longer needed.

## Commit the approved staged tree

Inspect the staged changes with `git diff --cached`. On the host, select the active registered worktree. This captures its attached local branch, current parent (or initial branch) and exact staged tree for one commit. The paired desktop supplies the message, using its runtime offer directly or over OpenSSH.

```sh
ruca-host --allow-git-commit /projects/example --pairing-file /private/commit.link
ruca-remote --pairing-file /private/commit.link git-commit --worktree /projects/example --message 'Document the release'
```

`git.commit` takes `worktree` and `message` and returns `{"success":true}` or `{"success":false,"error":"…"}` for an ineligible Git operation. The CLI exits unsuccessfully on refusal. Unstaged files remain untouched. Staging another change, changing the branch, advancing its parent or replacing the registration invalidates the approval. Identical simultaneous requests or a replay after a lost reply return the same success while that commit remains at the selected branch tip. The owner must start a new grant for a further commit. A transient ref or reflog failure can be retried with the same message.

The host consults its installed Git for effective configuration, including conditional and system settings. It requires an explicit UTF-8 user name and email and the files ref backend. The paired path supports ordinary initial and single-parent commits with UTF-8 messages up to 64 KiB. For signing, custom hook paths, relevant named/installed hooks, author/committer overrides, unresolved or in-progress merges, detached HEAD, group-shared repository permissions and nonstandard cleanup or encoding, use the owner's local `ruca git commit`. The local command continues to use Git's own hooks and signing behavior. Mobile credentials cannot use this capability. [Git commit hooks](https://git-scm.com/docs/githooks) and [configuration-based hooks](https://git-scm.com/docs/git-hook).

## Resolve one Git conflict

The host owner can approve one current unmerged path and one decision. First finish any manual edits in the working file. Start the host with the exact checkout, relative path and decision. The paired desktop can then run the matching command directly or over its configured OpenSSH connection.

```sh
ruca-host --pairing-file /private/git.link --resolve-git-conflict /projects/example src/model.rs mark_resolved
ruca-remote --pairing-file /private/git.link git-resolve-conflict --worktree /projects/example --path src/model.rs --resolution mark_resolved
```

`git.resolveConflict` takes `worktree`, `filePath` and `resolution`, returning `{"ok":true}` on success. `mark_resolved` stages the merged working file for content or addition conflicts. For modify/delete conflicts choose `keep_file` to stage the working version or `keep_deletion` to record removal. Already-absent files and both-deleted conflicts can use `keep_deletion` when Git reports the corresponding unmerged stages.

Each approval applies once, to the captured Git stages and current regular file (up to 4 MiB). The host rejects changed bytes, a new file at the same name, a different decision or a changed registration. Mobile invitations cannot use this operation. Git's existing index lock takes precedence. External filters, symlinks, hard links, submodules and nested projects are excluded. Other staged edits and unresolved paths stay in the index. Removing an existing working file saves the original as `RUCA_HOME/git-conflict-recovery/<id>/entry` with its path in `origin.json`; this requires the profile and working file to share a volume. Inspect that journal after a crash or a failed restoration. To recover a saved file, copy it to a fresh name and inspect it before editing the checkout.

## Switch an approved Git worktree to a local branch

The owner starts a runtime host for the exact registered checkout. A paired desktop can then switch it directly or over its saved SSH environment.

```sh
ruca-host --pairing-file /private/switch.link --switch-git-branches /projects/checkout
ruca-remote --pairing-file /private/switch.link git-switch-branch --worktree /projects/checkout --name feature/review
ruca-remote --environment lab git-switch-branch --worktree /projects/checkout --name main
ruca-remote --environment lab git-checkout --worktree /projects/checkout --branch feature/review
```

The same grant permits `git.checkout` with `worktree` and an existing local `branch`. Detached checkout is excluded. The RPC accepts `git.switchBranch` with `{"worktree":"…","target":{"kind":"local","name":"feature/review"}}`. A successful response contains `{"ok":true,"branch":"feature/review","head":"…"}` and the full commit ID. Selecting the current branch returns its current head even with edits. An actual switch requires a clean attached branch. It refuses staged, unstaged and untracked changes, an ignored file that the target would overwrite, a branch checked out by another registered Git worktree, a pending Git operation, and Ruca terminal or agent workers recorded as starting, running or lost anywhere beneath the checkout. The grant is tied to the owner's registration and excludes mobile credentials. Remove or archive the registration to stop new switches.

Ruca opens the selected branch's local objects and verifies both snapshots. The installed Git executable checks out regular files with standard file and executable modes using a temporary private Git directory and an empty hooks directory. Registered nested projects, detached or unborn HEADs, submodules, symlinks, hard-linked files, sparse or split indexes, reftable storage, custom content filters or encodings, and file names with ambiguous case or Unicode spellings or unsupported characters require the local owner CLI. File names may contain ordinary Unicode letters, numbers and common combining accents, including Hangul. The bounded remote operation accepts up to 64,000 tree entries across the two snapshots, 16 MiB per stored blob and 128 MiB of unique blob data. Target kinds `remote` and `new` remain local-owner operations.

If the filesystem fails or another local writer forcibly recovers a lock during checkout, the host reports an unverified result. Inspect `git status`, the current branch and its reflog in that checkout before retrying. A standalone Git process starting simultaneously in another worktree has the same branch-reservation race as two local Git switches.

## Live terminal output

Start the host with `--share-terminals WORKTREE` (or the existing `--control-terminals` permission) and take the terminal ID from `ruca-remote terminals`. The following command prints one JSON object per line until the PTY exits. It emits an initial screen and scrollback, raw output chunks and a final `end` event. JSON encoding preserves terminal control bytes as data. Direct, SSH and WSL connections use the same protocol.

```sh
ruca-remote terminal-follow TERMINAL_UUID --pairing-file /private/runtime.link
ruca-remote terminal-follow TERMINAL_UUID --environment lab --after-byte 0 --reconnect 3
```

For a byte-exact recording, pass `--after-byte OFFSET` to start at a known journal position. The host first acknowledges the offset, then sends base64-encoded raw PTY bytes with `offset` and `nextOffset`. Save `nextOffset` after consuming each complete event. With `--reconnect`, the same process reauthenticates and continues from its last delivered byte. A later invocation can use the saved offset for the same host and terminal UUID. If retention has removed the requested bytes, the host returns `cursor_expired`. A position past the end returns `cursor_ahead`. The usual scrollback mode is available for a fresh visual snapshot.


Use `--reconnect 3` to reopen a lost live subscription up to three times using the original pairing and route. The default is zero, and the maximum is eight over the life of the command. Attempts wait 250 ms, 500 ms, 1 second, and then 2 seconds each. A reconnected scrollback includes `"reconnectAttempt": 1` (or the later attempt number). Replace the displayed screen and history with this snapshot before applying subsequent live data. Output beyond the host’s retained history can be lost. A new subscription sends no terminal input.

Initial connection errors, authentication and permission failures, malformed replies and output errors terminate the command. During recovery the direct route also retries transient network dial errors within the same budget. Failed SSH and WSL tunnel handshakes end recovery, including SSH host-key or login failures.

`terminal.subscribe` and `terminal.unsubscribe` use request IDs scoped to their authenticated connection. Up to four desktop JSON subscriptions share a socket. Output is paged at 32 KiB. A subscriber that falls behind the retained journal gets a fresh snapshot. The host rechecks the active worktree and terminal's launch directory on every read. Closing the client releases its subscriptions. Binary multiplexing, mobile leases, viewport claims and resuming from an exact byte position across connections require further protocol support.

## Local WSL distributions

On Windows, `ruca-remote wsl-list` reads the current user's WSL registrations from `HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss`. It prints each user distribution's name, registration UUID, and WSL version if recorded. Listing starts no distribution. An explicit `--wsl <name>` query can start the selected distribution. Docker Desktop's internal distributions are excluded.

To prepare a registered guest from Windows, obtain its signed Linux backend manifest, its sibling package, and the publisher's public key through a trusted channel. The guest must support GUID selection in the Microsoft Store version of WSL, GNU core utilities, and the Linux package's architecture and libc. This owner command can start the selected distribution.

```powershell
ruca-remote.exe wsl-prepare --distro Ubuntu --feed C:\ruca-release\release.json --public-key C:\ruca-keys\publisher.pub
```

The command checks the archive signature, size, checksum, package entries and Linux architecture on Windows. The guest verifies the signed release again and installs all ten binaries in its default user's `~/.ruca-wsl-runtime/versions/<slot>`. The returned JSON identifies the installed bridge. To install a newer signed release, run the command again with its manifest and `--update`. Repeating the same installation is safe. Subsequent `--wsl Ubuntu` queries check the registration UUID, guest user, home, and bridge digest. The command uses the current user's permissions, a short-lived private Linux `/tmp` directory and direct executable arguments. Starting a host and creating a pairing remain explicit guest operations.

Distributions with a manually installed `/usr/local/bin/ruca-remote` can also be used. Register projects and start the paired host in the guest, for example:

```sh
sudo install -m 0755 ./ruca-remote /usr/local/bin/ruca-remote
mkdir -p -m 700 "$HOME/.ruca-host"
ruca repo add --path "$HOME/projects/demo"
ruca-host --listen 127.0.0.1:47329 --identity-file "$HOME/.ruca-host/host.db" \
  --pairing-file "$HOME/.ruca-host/desktop.link" --share-files "$HOME/projects/demo"
```

If the guest already has an owner-installed `/usr/local/bin/orca-remote` from the Rust fork with `wsl-stdio` support, `sudo ln -s /usr/local/bin/orca-remote /usr/local/bin/ruca-remote` makes the existing bridge available to the renamed client.

In PowerShell, choose a Windows file containing the desktop/runtime link or provide its explicit guest UNC path. The following example uses a distribution named `Ubuntu` and a Linux user named `alex`:

```powershell
ruca-remote.exe wsl-list
$link = '\\wsl.localhost\Ubuntu\home\alex\.ruca-host\desktop.link'
ruca-remote.exe --wsl Ubuntu --pairing-file $link status
ruca-remote.exe --wsl Ubuntu --pairing-file $link read-file --worktree '/home/alex/projects/demo' --path 'docs/design notes.md'
```

A redirected stdin stream is also accepted. Interactive terminal input is refused for this route. The Windows client uses the system `wsl.exe` to launch the selected bridge with `wsl-stdio <loopback socket>`. It addresses prepared guests by their registered UUID. Manually installed bridges use the registered distribution name and the fixed `/usr/local/bin/ruca-remote` path. The Windows client authenticates the host's pinned key before sending its credential through the encrypted connection. The executable arguments contain only the distribution, fixed guest command, and loopback socket. Use Linux catalog paths for worktrees and project files. A local `write-file --input` path is read by the Windows client. Direct runtime scopes, per-worktree grants, conflict checks and terminal permissions apply inside the guest.

After the access link is read, a one-shot query has a 20-second deadline. The guest bridge handles one loopback connection, with a one-hour lifetime and a 512 MiB limit per direction. The query requires a prepared or manually installed guest client and an active host listener. Upstream unattended first-connect provisioning, daemon supervision, account routing, UNC project migration and distribution lifecycle management remain separate features. The Linux guest bridge was tested over real binary pipes. Paired protocol tests used a substitute for `wsl.exe`. The Windows x64 binary under Wine also read an isolated Lxss registry and invoked a System32 test executable with the expected six arguments. A native Windows installation with WSL was unavailable for an end-to-end test.

## Create project files and directories

Repeat `--create-files WORKTREE` for each active, registered workspace where runtime clients may create entries. This is a create-only grant. Add `--share-files` for reading or `--edit-files` for guarded editing. A mobile pairing cannot create entries. Direct, OpenSSH and Windows WSL runtime clients use the same methods.

```sh
ruca-host --pairing-file /private/runtime.link --create-files /projects/demo
ruca-remote --pairing-file /private/runtime.link create-file --worktree /projects/demo --path 'notes/new/analysis.ipynb'
ruca-remote --pairing-file /private/runtime.link create-dir --worktree /projects/demo --path 'notes/review'
ruca-remote --pairing-file /private/runtime.link create-dir --no-clobber --worktree /projects/demo --path 'notes/review/drafts'
```

| RPC | New entry | Missing parents |
| --- | --- | --- |
| `files.createFile` | Empty file, or the upstream single-code-cell nbformat 4.5 notebook for a case-insensitive `.ipynb` suffix | Creates each missing parent under the grant |
| `files.createDir` | One new directory | Parent must already exist |
| `files.createDirNoClobber` | One new directory | Parent must already exist |

All three take `worktree` and `relativePath` and return `{"ok":true}` in the RPC result on success. They refuse an existing file, directory or symbolic link. The local execution target accepts an optional `expectedExecutionHostId` of `local`. SSH target or generation preconditions are rejected. Paths support up to 32 components and 4,096 UTF-8 bytes. Git administrative paths, nested checkouts, private profile and credential directories, traversal, symlink components and Windows device aliases are protected. The host rechecks the active registered root, parent handles and path bindings during creation.

A notebook becomes visible at its requested name only after the host has written and synced the full template in a private staging path under that same parent directory. An exclusive hard link publishes the completed inode. This works on separate project volumes that support regular-file hard links. A filesystem that lacks hard links (such as FAT32 or exFAT), or a policy denying their creation, returns an error without publishing a new notebook. Ordinary empty files and directories use direct exclusive creation. Unix notebooks receive the normal new-file permissions under the host process umask.

The remote file API reserves the `.orca-create-stage-` prefix and excludes staging paths from directory listings and access. Staging directories use mode 0700 on Unix. On Windows they inherit the workspace ACL and the host keeps the staged file open to deny other writers. The host removes its staging file and empty holding directory after ordinary success or failure. A host crash can leave a reserved staging directory. Recursive parent directories created before a failure can also remain. After an ambiguous response, inspect the workspace before retrying.

### File inventories, search and range reads

A runtime pairing can search a registered, active worktree shared with `--share-files WORKTREE` or `--edit-files WORKTREE`. Recursive inspection is disabled for a grant that contains the host profile or configured identity, pairing or relay credential directory. These operations skip nested projects and Git metadata. Mobile credentials cannot invoke them.

| Runtime method | Example after `ruca-remote --pairing-file LINK` |
| --- | --- |
| `files.list` | `list-files --worktree ROOT` |
| `files.listAll` | `list-all-files --worktree ROOT --max-results 100 --candidate src/lib.rs` |
| `files.listMarkdownDocuments` | `list-markdown-documents --worktree ROOT` |
| `files.pathsExist` | `paths-exist --worktree ROOT src/lib.rs README.md` |
| `files.searchPaths` | `search-paths --worktree ROOT README --limit 8` |
| `files.search` | `search-files --worktree ROOT needle --whole-word --include '*.rs' --max-results 50` |
| `files.readChunk` | `read-chunk --worktree ROOT --path assets/photo.png --offset 1024 --length 4096` |
| `files.readPreview` | `read-preview --worktree ROOT --path docs/diagram.svg` |
| `files.readChatImage` | `read-chat-image --worktree ROOT --path assets/diagram` |
| `files.readDocPreview` | `read-doc-preview --worktree ROOT --entry docs/index.md --path docs/index.md` |
| `files.readDocPreviewChunk` | `read-doc-preview-chunk --worktree ROOT --entry docs/index.md --implicit-root docs/assets --path docs/assets/figure.png --offset 0 --length 65536` |

Explorer previews use the same `--share-binary-files WORKTREE` grant. On a direct pairing or through `--ssh HOST`, `read-preview` returns image files and PDFs as base64 with their MIME type and `isImage: true`. It preserves their original bytes. Other files up to 512 KiB return UTF-8 text with replacement characters for invalid encoding, or an empty binary result when the first 8 KiB contains a NUL byte. Oversized previews return `file_too_large`. For a large file, use `read-chunk` to read a bounded range. The response budget allows about 3 MiB of image or PDF data per preview.

Range reads require a separate `ruca-host --share-binary-files WORKTREE` grant. Each `files.readChunk` response contains `contentBase64`, `bytesRead` and `eof`. Page size is 1 byte through 512 KiB. A read at or past the end returns an empty page. Both the offset and final byte position must be JavaScript-safe integers. Range reads and recursive content search reject symlinks, Windows reparse points, files with multiple hard links and special files.

Search honors local `.gitignore`, `.ignore` and `.rgignore` files opened through the worktree capability. The host skips symbolic links and prevents traversing nested repositories and other registered roots. Path inventory skips generated cache directories such as `node_modules`. Use `search-paths --quick-open --include-ignored` or `list-all-files --include-ignored` to include otherwise ignored paths. The Rust path ranker supports case-insensitive, multi-term subsequence matching and favors basename matches. It reports quick-open search version 0 because its Unicode normalization, separator handling and ordering differ from the desktop v3 ranker. The host does not read external Git exclude files.

Content search accepts Unicode regular expressions via `--regex`, plus `--case-sensitive`, `--whole-word`, comma-separated include/exclude globs, and up to 2,000 matches. Match lines and UTF-16 columns are one-based. Each search inspects at most 8,192 entries, 512 directories and 64 directory levels with a three-second walk budget. Content search limits each UTF-8 file to 512 KiB, total content to 8 MiB and retained JSON to 384 KiB. Search and typed listings report `truncated` when these budgets stop a walk. Bare array listings return a capacity error if an incomplete walk cannot satisfy the requested limit. Path-existence batches accept up to 128 paths, preserve argument order, and return a per-item error for inaccessible entries.

#### Chat image reads

Start the host with `--share-binary-files WORKTREE`. Read an image using `ruca-remote --pairing-file LINK read-chat-image --worktree WORKTREE --path PATH`. Add `--ssh HOST` before the subcommand to read the same paired runtime through OpenSSH. The worktree selector accepts its published ID or path. The file path can be relative to that worktree or absolute inside its granted root. Successful replies contain base64 `content`, `isBinary: true`, `isImage: true` and `mimeType`.

Named PNG, JPEG, GIF, WebP, SVG, BMP, ICO and AVIF files use their extension, including uppercase spellings. Extensionless files and bare dotfiles require a PNG, JPEG, GIF or WebP header. This identifies a MIME type without decoding the image. Other formats return `not_an_image`. Images must fit the 4 MiB JSON response after reserving room for the envelope, escaped request ID and base64 fields (just under 3 MiB of file data). Larger files return `file_too_large`.

The headless grant covers regular single-link files in one active workspace. Nested projects, protected directories, private staging data, symbolic links and reparse points are excluded. A stopped or unverifiable WSL workspace is unavailable. Desktop-wide chat scratch paths, user profile image access and mobile pairing are outside this grant. [Pinned Orca file read contract](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/runtime/files/file-reads.ts)

#### Document preview

Start the host with `--share-binary-files WORKTREE` for each registered workspace that runtime clients may preview. Use either a direct runtime pairing or the same pairing through OpenSSH with `ruca-remote --ssh HOST --pairing-file LINK`. The entry and target must be regular files in that workspace. The entry itself can always be previewed. For assets, use a narrower `--implicit-root` or repeat `--authorized-root` for each permitted file or directory. An explicit `--authorized-root .` covers the workspace. Both kinds of root are relative to the shared workspace. A request accepts at most 64 explicit roots. Nested registered projects, protected directories, links and reparse points are excluded. Mobile clients and text-only shares have no preview grant.

Whole previews return `content` and `isBinary`. Recognized images, fonts and PDFs include `mimeType` and base64 content. Other files containing a NUL among their first 8192 bytes return an empty binary preview. The whole-read limit is 512 KiB for text and approximately 3 MiB for recognized binary types, allowing for base64, the request ID and the reply envelope. The page command reads 1 byte through 512 KiB and returns `contentBase64`, `bytesRead`, `eof`, `size`, `mtimeMs`, `ctimeMs` and the optional MIME type. Its ordinary file-size limits are 10 MiB for text and 50 MiB for recognized binary types. `--media` enables paged reads of larger recognized audio and video files.

The host checks the entry, target and authorized roots again before returning a response. When assembling a sequence of pages, compare size, modification time and change time on every page and restart the preview if any field differs. Each request opens its own snapshot.

## Workspace TCP listeners

Start `ruca-host --share-ports WORKTREE` with the exact registered checkout that may expose listener observations. Repeat the option for additional checkouts. A runtime pairing can use either command directly or via `ruca-remote --ssh HOST --pairing-file LINK`.

| After `ruca-remote --pairing-file LINK` | Result |
| --- | --- |
| `workspace-host-ports --worktree WORKTREE` | `workspacePorts.scanHost` returns `platform`, `scannedAt`, `ports` and the execution host ID `local` relative to this server. |
| `workspace-ports [--repo REPO_ID]` | `workspacePorts.scan` returns rows across the owner's port grants. The optional catalog repo ID restricts the result. |

Rows identify the listening PID, port, bound and connect addresses, and the selected worktree. Wildcard binds use `localhost` as their connect host. The protocol hint comes from the port number. The host compares two OS snapshots, filters by its own account and visible worktree cwd, and verifies the catalog registration, checkout identity and protected directories before returning results. Empty successful scans return `ports: []`. An unavailable OS observer adds `unavailableReason`. Limits are 16 worktree grants, one active scan and 512 response rows. Re-registering a removed project requires a new grant.

On macOS and Linux the observer uses `lsof`. On Windows it uses the IPv4/IPv6 TCP owner tables and checks the Windows user and process cwd on local disks. Mobile credentials have no port scan grant. This read-only scan omits external and container rows, process command lines and terminal-advertised URLs. The local owner CLI retains its `ruca ports list` and loopback HTTP check.

To stop a development server, start the host with `--stop-worktree-port WORKTREE PID PORT` while that process owns the listener. Use `ruca-remote workspace-port-stop PID PORT --repo REPO_ID` or `ruca-remote workspace-host-port-stop WORKTREE local PID PORT`. The host binds the grant to the running process, checks its current user, worktree and TCP port, then sends SIGTERM on macOS/Linux or calls TerminateProcess on Windows. Replacing the process or re-registering the checkout requires a new grant. A successful response means the operating system accepted the stop request. Use a fresh port scan to observe the result.

### Probe a development server's page

Start the development server first. Record its PID and listening port with `ruca ports list --worktree WORKTREE`, then start the host with a separate page grant.

```sh
ruca-host --pairing-file /private/run/runtime.link \
  --probe-port-page /projects/demo 12345 http://127.0.0.1:3000/ \
  --probe-port-page /projects/demo 12345 http://127.0.0.1:3000/docs
ruca-remote --pairing-file /private/run/runtime.link \
  probe-port-page --host 127.0.0.1 --port 3000 --protocol http
```

`workspacePorts.probePage` accepts exactly `host`, `port` and `protocol`. It returns `{"kind":"page","title":…,"faviconDataUrl":…}` for a successful HTML page, or `{"kind":"not-page"}` for an unavailable or unsuitable response. Both metadata fields can be null. Use `ruca-remote --ssh HOST --pairing-file LINK probe-port-page …` to probe on the paired host over SSH. Listing ports and probing pages require independent host grants. The host rejects mobile pairings for either operation. Restart the host with the new PID to authorize a replacement server.

Approve the root URL for each origin, including its address family. Bracketed IPv6 URLs use `http://[::1]:PORT/`. The host permits only loopback and maps wildcard address aliases to the corresponding loopback address. It verifies the current user's process, exact registered checkout, listening port and ownership of both ends' address tuple before sending HTTP or TLS. The host sends GETs for the root and the default `/favicon.ico`. Repeat the page grant with an exact public path to permit a same-origin redirect or linked icon. Query strings, fragments, hidden path components, alternative origins and unapproved paths are excluded. The request has no cookie, authorization header or proxy route.

For HTTPS, pass a root `https://…` page grant and `--probe-port-cert PID PORT SHA256` where the digest is the 64 hexadecimal digits of the server's DER-encoded leaf certificate. A pinned self-signed certificate is supported. A server that hands its accepted socket to another process requires a different process ownership model. Each connection has a 1.5-second deadline. Local ownership checks before opening and after closing the connection have separate 1.5-second limits. The host allows up to three same-origin redirects, reads a 256 KiB HTML prefix and limits icons to 64 KiB. Titles are capped at 120 UTF-16 units. Recognized PNG, JPEG, GIF, WebP and ICO raster images can be returned as data URLs. Scripts, active SVG and remote image URLs are excluded.

## Saved runtime environments and workspace references

Save the runtime pairing file with `ruca environment add lab --pairing-file /private/lab.link --ssh lab-host`. Use `ruca-remote status --environment lab` or `ruca-remote worktrees --environment lab`. The saved host public key is checked every time. Inspect the configuration with `ruca environment show lab` and update it with `ruca environment edit lab --ssh new-alias` or `--direct`. Replacing a pairing file requires the same host key.

Use `--share-references` at host startup to allow runtime clients to read manually attached review and issue links across the registered catalog. `ruca-remote references --environment lab --worktree path:/projects/demo` lists one workspace. `ruca-remote find-references QA-19 --environment lab` searches the saved references. By default the search visits active workspaces and returns at most 50 matching workspaces. Mobile credentials have no reference grant.

## Published documents

Pass `--share-artifacts WORKTREE` for each active registered worktree whose published HTML and Markdown snapshots a paired runtime can read. The grant exposes `artifacts.list`, `artifacts.show` and `artifacts.readChunk`. A revoked document, stale revision, retired credential or inactive worktree prevents subsequent reads. The local administrator publishes, updates and revokes documents with `ruca artifact`. [Commands and access model](../ruca-artifacts/README.md)

In the desktop **Remote runtime** window, choose **Worktrees**, then **Artifacts…** on the approved row. In narrow windows use **Actions… → Artifacts…**. The host binds the grant to this directory and project registration. Removing and re-adding the same folder requires a fresh grant.

### Select existing links for a phone

Finish pairing first. Tap **Status** once to sign in with the new device credential. With the original host identity, find the device whose `ticket` is `false`. The artifact ID is the published `slug`. Only choose documents whose existing public links you intend to give this phone.

```sh
ruca-host devices --identity-file "$IDENTITY"
ruca artifact --worktree "$WORKTREE" lookup --source-key "$SOURCE"
ruca-host --identity-file "$IDENTITY" --listen "$SAME_ADDRESS" \
  --share-mobile-artifact "$DEVICE_ID" "$WORKTREE" "$ARTIFACT_ID"
```

Restart with the same reachable address and any other required connection options. Repeat `--share-mobile-artifact` for up to 32 device and artifact pairs. The selection requires a current project registration and an existing, unexpired link. This command cannot create a public link or start a public listener. Desktop workspace access, mobile document access and publishing each have independent permissions.

**A recipient can use the public URL independently.** Revoking a phone blocks later paired requests, including on an existing connection. To retire a URL the phone has received, also [withdraw that public link](../ruca-artifacts/README.md). Downloaded content can survive revocation. Updating the same link publishes the new revision to selected phones. A link issued after revocation or expiry requires a new host selection.

The capability is `ruca.mobile-artifacts.v1`. Only a fully paired mobile credential may call the following methods.

- `artifacts.mobileAvailability` accepts an empty object and returns whether this phone has a selection on the host. The selection can have zero active links.
- `artifacts.mobileList` accepts `{}` or `{"cursor":"…"}`. A phone without a selection gets `status: "disabled"`. Otherwise `value.artifacts` contains up to eight entries ordered by UUID. Each has `shareUrl` and `artifact` metadata including `slug`, `shareId`, `revision` and `expiresAt`. Pass `value.nextCursor` until it is null. Refresh from the first page after a change.
- `ruca.artifacts.mobilePreview` takes exactly `slug`, `revision` and `shareId` from the selected row. It checks the link before and after reading up to 64 KiB of UTF-8 source, then returns metadata, static text and `truncated`. The client renders the text with HTML escaping. It never opens the public URL.

See [the mobile guide](../ruca-mobile/README.md#read-a-shared-artifact) for screen behavior.

To select a port directly, use `--ssh ssh://user@hostname:2222` or save the same destination in `ruca environment add` or `edit`. Bracket IPv6 literals, for example `ssh://user@[::1]:2222`. OpenSSH loads the configured identity and requires a trusted host key for that host and port.

### Prepare the saved SSH login's Linux tools

```sh
ruca-remote --environment lab ssh-prepare --feed ./release.json --public-key ./publisher.pub
ruca-remote --environment lab ssh-prepare --feed ./next/release.json --public-key ./publisher.pub --update
```

Select an existing SSH environment whose runtime pairing file still matches its registered host key. Obtain the publisher's key separately and put the signed Linux backend tarball next to its local release manifest. The owner command uses the saved OpenSSH address, the login's configured authentication and strict known-host checking. It also works before the runtime listener is started. The pairing credential stays local.

The command verifies the appropriate x86-64 or ARM64 package and its ten executables. One SSH connection carries the architecture probe, four bounded files and a final installation confirmation. Changing the registration or its pairing credential before that confirmation cancels the installation. GNU/Linux core utilities, `getent`, `flock`, executable private staging in `/tmp` and a shell-compatible OpenSSH login are required. The SSH server receives a fixed bootstrap program. Release files, local paths and remote replies remain separate from its command text.

The login's owner-private `~/.ruca-ssh-runtime` pins the first approved publisher before running its updater. Repeating the same release is safe. Use `--update` for a later version from that publisher. The result includes the version directory and the exact host and client executable paths. Use the reported host binary to start the guest's paired listener when needed.

To start that release immediately, the saved login needs an existing private `~/.ruca-host/host.db` with the host identity pinned at enrollment. Its parent directory must have mode 0700. Use a signed release that supports foreground startup and choose an unused local pairing filename.

```sh
mkdir -m 700 ./lab-links
ruca-remote --environment lab ssh-prepare --feed ./release.json --public-key ./publisher.pub --start --pairing-out ./lab-links/current.link
# In another terminal, use the OpenSSH login saved for lab.
ruca-remote --ssh lab-login --pairing-file ./lab-links/current.link status
```

The first command stays in the foreground after printing its selected address and pairing filename. The guest binds only the registered loopback address, starts with default host permissions and issues a fresh runtime link. Ctrl+C, closing the controlling SSH connection, or removing or replacing the saved registration stops this host. The local pairing file remains for the owner to remove after the session. The saved enrollment credential continues to identify the selected host for future starts. A listener already using the port stays in place.

### Read the paired host's registered targets

Start `ruca-host --pairing-file /private/path/runtime.link --share-host-targets` on the host, then use a runtime pairing link with the read-only queries below.

```sh
ruca-remote --pairing-file /private/path/runtime.link ssh-targets
ruca-remote --pairing-file /private/path/runtime.link ssh-target-summaries
ruca-remote --pairing-file /private/path/runtime.link ssh-removed-target-labels
ruca-remote --pairing-file /private/path/runtime.link host-wsl-available
ruca-remote --pairing-file /private/path/runtime.link host-wsl-distros
```

The `ssh-targets` CLI reads `ssh.listEditableTargets` for environments saved with `ruca environment add --ssh`. Each environment name is its selector and label. Rows include the saved host or OpenSSH alias, the explicit port or default 22, and the saved username, if specified. OpenSSH can override defaults when it subsequently connects. The original `ssh.listTargets` and `ssh.listTargetSummaries` wire methods return display IDs, labels and connection state. One-shot commands start OpenSSH for their request. For targets approved with `--connect-ssh-target`, these lists also report the host-maintained connection and remote platform. `ssh.listRemovedTargetLabels` retains the latest 50 removed SSH selectors and their last display names, including renames and switches to direct transport. Restoring the same SSH selector clears its removed label. Profiles created before this feature collect labels from their next edit or removal. The queries read the current registry without contacting any SSH server.

`host.wsl.isAvailable` returns a boolean from the Windows system WSL status command. `host.wsl.listDistros` reads the current user's registered distribution names, filtering internal Docker entries. On macOS and Linux the responses are `false` and `[]`. The existing `ruca-remote wsl-list` command reads registrations on the Windows client itself. Mobile credentials and hosts started without the sharing option cannot list these targets.

The paired integration test exercises target and WSL queries, live catalog edits, disabled sharing and mobile credential scope. The Windows registry and status functions also ran under Wine against an isolated Lxss registry and a System32 test executable. That fixture covered distribution filtering, a missing executable, successful and failed status, and timeout. Native WSL service behavior still needs verification on Windows.

## Paired host mail

The sender's operator can deliver a subject and up to 4,096 bytes of UTF-8 text to a bot on another Ruca host. The receiver's operator reads the private inbox and acknowledges messages in order. A conversation uses an existing chat UUID on the sending host. Each message gets a sender-chosen UUID and a receiver-assigned sequence number within that sender, conversation and destination bot.

First save each host's runtime environment on its peer, as described in the introductions section. On the receiving host, authorize the sender for this bot and explicitly enable the mailbox.

```sh
ruca-host --identity-file host.db introductions allow --environment origin --bot "$BOT"
ruca-host --identity-file host.db mail allow --environment origin --bot "$BOT"
ruca-host --identity-file host.db mail grants --bot "$BOT"
```

On the sending host, retain the conversation and message IDs for retries and receipt lookup. Use `--body-file` to keep the text out of the process argument list.

```sh
ruca-host --identity-file host.db mail send --environment destination --bot "$BOT" \
  --conversation "$CHAT" --message-id "$MESSAGE" --subject 'Review notes' --body-file notes.txt
ruca-host --identity-file host.db mail status --environment destination --bot "$BOT" \
  --conversation "$CHAT" --message-id "$MESSAGE"
```

On the receiving host, read the inbox and acknowledge through a sequence that was actually delivered. `inbox` supports `--unacknowledged`, `--before CURSOR` and `--limit 1..200`. Reading the list leaves acknowledgment to the operator.

```sh
ruca-host --identity-file host.db mail inbox --bot "$BOT" --environment origin --conversation "$CHAT"
ruca-host --identity-file host.db mail ack --bot "$BOT" --environment origin \
  --conversation "$CHAT" --through-sequence 1
ruca-host --identity-file host.db mail revoke --bot "$BOT" --server-key "$ORIGIN_PUBLIC_KEY"
```

A retry with identical contents returns the existing receipt. Changing the contents for the same message ID fails. Receipts expose the sequence, the acknowledged position and the delivery status. The sender can only look up its own messages for the authorized bot. The receiver can hold 128 unacknowledged messages per sending host and bot. Acknowledging opens space for subsequent deliveries. Inbox contents and acknowledgment positions survive a restart.

Removing either mailbox permission or the underlying introduction allowance stops new deliveries and remote receipt lookups. Restoring an introduction allowance requires a fresh mailbox opt-in. Removing the saved sender environment also stops incoming access. The receiver keeps its local history, including after revocation.

Mail content is stored in the private host identity database. Only the local operator's inbox command reads the text. The protocol authenticates the sending host's stable key with a mail-specific encrypted envelope inside the paired runtime connection. This Rust protocol implements text delivery and through-sequence acknowledgment. Upstream attachments, pull-based agent replies, worker dispatch and lifecycle settlements are separate capabilities. [Upstream peer-mail contract](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/orchestration/orchestration-peer-mail-params.ts)

### Copy and rename files in a paired worktree

Grant `--transfer-files WORKTREE` when launching the host. Use paths relative to that single registered worktree. Both parent directories must already exist.

```sh
ruca-host --pairing-file /private/runtime.link --transfer-files /projects/demo
ruca-remote --pairing-file /private/runtime.link copy-file --worktree /projects/demo --from notes.txt --to drafts/notes.txt
ruca-remote --pairing-file /private/runtime.link rename-file --worktree /projects/demo --from drafts/notes.txt --to drafts/final.txt
```

The RPCs accept the original `files.copy` sourceRelativePath/destinationRelativePath and `files.rename` oldRelativePath/newRelativePath. For an earlier observed revision, provide `--expected-signature` with the text `diskSignature` returned by `read-file` on an edit grant, or `sha256:<64 lowercase hex digits>` for any file. This optional wire extension is `diskPrecondition.expectedSignature`. A stale source reports `disk_conflict`. A destination that already exists, including one concurrently created, reports `already_exists` and keeps its contents. A retry after a lost reply can inspect the two paths before repeating the operation.

Copies stream regular files into private staging, preserve supported metadata and publish complete content with an exclusive hard link. Renames use the filesystem's exclusive same-volume rename on Linux, macOS and Windows. The host rechecks the active root, both parents, source identity and content before publication. Symlinks, reparse points, multiply linked files, nested worktrees, protected host directories and Git administration are excluded. Mobile credentials cannot transfer files. On Unix, local writers can ignore advisory locks. A local process racing the final source-name lookup in a rename can still change which inode the kernel moves, and the host checks the published name for a conflict afterward.

If the kernel rename succeeds and the final destination identity has changed, the RPC returns `rename_identity_changed`. Inspect the requested destination (`newRelativePath`) and source (`oldRelativePath`) before retrying. The destination can contain a locally replaced source, while the originally opened file remains wherever the concurrent editor moved it. The host leaves both names and any local copies intact.

A macOS paired-host test covers concurrent creators, stale signatures, nested roots, symlinks, hard links and credential scope. A synchronized Unix race test verifies both surviving file contents after `rename_identity_changed`. The Win64 host and CLI also copied UTF-8 and binary data, renamed across directories and rejected an occupied destination and a stale SHA-256 under Wine. Native Windows filesystem behavior remains a separate check.

### Copy an approved directory within a shared worktree

The host owner selects an existing source directory and an unused destination under the same active registered worktree. Both parent directories must exist. Start the host and then use its desktop runtime link or saved SSH environment.

```sh
ruca-host --pairing-file /private/runtime.link --allow-copy-directory /projects/demo templates docs/starter
ruca-remote --pairing-file /private/runtime.link copy-directory --worktree /projects/demo --from templates --to docs/starter
```

A granted host advertises `ruca.files.copyDirectory.v1` to desktop runtime clients. The Ruca RPC is `ruca.files.copyDirectory`. It accepts `worktree`, `sourceRelativePath` and `destinationRelativePath` and returns `{"ok":true}` on publication. Orca's `files.copy` uses exclusive regular-file copying in its local provider. Its local folder-drop workflow chooses sibling names for collisions. This command uses the exact destination chosen at host startup. [Orca local provider](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/providers/filesystem/local-provider.ts) · [Orca directory imports](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/ipc/filesystem/imports/filesystem-import-local-tree-copy.ts)

The host records directory identities, relative names, file lengths, modification times and SHA-256 digests at startup. It copies the complete tree, including empty directories and ordinary dotfiles, to owner-private staging and rechecks the source and registration before exclusive publication. Symlinks, reparse points, multiply linked files, special entries, protected directories, nested registrations and Git administration cause the operation to fail. Limits are four grants, 4,096 entries per tree including its root, 64 nested levels and 512 MiB of file content. Unix copies have private permissions and retain each file's owner-executable bit. Windows copies inherit the private profile staging permissions and require that staging and destination share a volume. Directory timestamps, extended attributes and original ACLs are outside this content-copy operation.

A changed source reports `disk_conflict` or a permission denial. A volume mismatch reports `cross_device`. Other filesystem failures report `copy_failed`. An occupied destination reports `already_exists` and stays intact. A concurrent request can report `busy`. Once the host publishes a copy it consumes the approval, including when a reply is lost. A retry on this host reports `copy_already_published` and leaves later local edits alone. If a local process moves a selected path after publication, the host reports `copy_published_paths_changed` and leaves both paths for inspection. Removing and re-registering a project requires a new approval. Mobile links cannot use this operation.

If the host process dies before publication, the destination remains unused and an owner-private staging directory can remain. On Unix the stage is a reserved `.orca-create-stage-*` sibling of the destination. On Windows it is under the private profile's `folder-upload-staging` directory. Inspect any retained stage under the owner's account. Starting a new host and approving the same source and still-unused destination captures a fresh snapshot. If the host died after publication, inspect the complete tree at the destination.

### Move an approved directory within a shared worktree

Select the source and an unused destination with existing parents in the same registered worktree. The move retains the directory and file identities, file bytes, empty directories, and filesystem permissions.

```sh
ruca-host --pairing-file /private/runtime.link --allow-rename-directory /projects/demo drafts guides/old-drafts
ruca-remote --pairing-file /private/runtime.link rename-directory --worktree /projects/demo --from drafts --to guides/old-drafts
```

The runtime accepts Orca’s `files.rename` with `worktree`, `oldRelativePath`, `newRelativePath` and optional `expectedExecutionHostId: "local"`. It returns `{"ok":true}` after verifying the moved tree. The CLI uses the directory-specific `ruca.files.renameDirectory` method, so it requires this exact approval even on hosts that also offer regular-file transfers. Saved SSH connections support the same command. [Orca rename method](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/runtime/files/file-mutations.ts)

The host verifies the registered worktree, both parents, every approved entry and its contents, then asks the filesystem to move the directory into the unused name on the same volume. The source tree has the same entry, size and protected-path restrictions as approved directory copies. Four directory moves may be approved per host. The destination must be outside the source tree. A case-only change on a case-insensitive volume needs a separate intermediate name and a new approval. A destination collision leaves both trees intact. The host creates no upload or copy stage for the move.

An occupied destination can be retried after its owner frees that name. A successful move consumes its approval. Retries return `rename_already_applied` and preserve later edits or new occupants. Simultaneous callers may receive `busy`. If another local process changes a path or the contents during the kernel rename, the host reports `rename_identity_changed` after publication and preserves both paths for inspection. Unix looks up the source name during the syscall. Windows uses the captured source handle. If the host or connection stops without a reply, inspect both names before granting a fresh move. Mobile links cannot move directories.

### Permanently delete an approved directory

The owner selects one existing directory in a registered worktree. A desktop runtime or saved SSH client confirms recursive deletion. The host accepts up to four exact approvals and applies the directory-copy limits and exclusions to each tree.

```sh
ruca-host --pairing-file /private/runtime.link --allow-delete-directory /projects/demo scratch/old-run
ruca-remote --pairing-file /private/runtime.link delete-directory --worktree /projects/demo --path scratch/old-run --recursive
```

The original `files.delete` method accepts `worktree`, `relativePath`, `recursive: true` and optional `expectedExecutionHostId: "local"`. The CLI uses the directory-specific `ruca.files.deleteDirectory` method. Both return `{"ok":true}` after deleting the approved tree. A repeat while the name is absent succeeds. Reusing the name for a different directory requires a fresh owner approval. A changed tree returns `disk_conflict` or a permission denial. Mobile links cannot use this operation. [Orca runtime deletion contract](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/runtime/files/file-mutations.ts)

The host records each original relative path before moving the tree into `RUCA_HOME/directory-delete-recovery` on the same volume. It verifies the directory identities and SHA-256 contents again after the move. An exact snapshot of the approved entries is moved one item at a time to private numbered slots. The host verifies all slots before the first unlink and checks each again immediately before removing it. Directories must be empty when removed. A file that another program already has open is subject to the local filesystem's open-file rules.

If the host cannot write or synchronize the origin record, it leaves the source intact and removes the partial record when its identity still matches. A retry preserves an occupied journal and chooses a fresh journal name. After a crash or a `delete_recovery_required` response, inspect the owner's recovery directory. Each `*.journal/origin.json` identifies the original worktree and directory and maps numbered slots to their original relative paths. Entries still in the directory named by the manifest’s `tree` field keep their original relative names. Entries in slots retain their recorded names in the manifest. During the final removal phase, slots already deleted have no recoverable contents in this journal. Recover remaining entries into a fresh unused directory so that subsequent worktree edits are preserved. The host keeps an interrupted operation for inspection across restarts.

### Keep an approved SSH runtime connected

On the host, register the remote ruca runtime with its pairing file and known SSH host key. Approve that saved name at startup. From a runtime client paired to the host, open or inspect that destination.

```sh
ruca environment add build --ssh my-build-alias --pairing-file /private/build.link
ruca-host --pairing-file /private/hub.link --connect-ssh-target build
ruca-remote --pairing-file /private/hub.link ssh-connect build
ruca-remote --pairing-file /private/hub.link ssh-state build
```

The host authenticates OpenSSH and the pinned runtime and reports its OS. Concurrent calls for one target reuse its tunnel. The host checks a connected target every 20 seconds. After a broken connection, a new `ssh-connect` request retries. Editing, renaming or removing the registration revokes the grant, including when the same name is added again. Restart the host to approve its replacement. Each grant accepts runtime credentials and up to eight names per host. Add `--share-host-targets` to expose the saved target list with its last observed connection status. Other CLI operations continue to use their selected transport. The remote runtime must already be running.

When `ssh-connect build` reports `SSH authentication failed`, check the SSH login credentials on the gateway and explicitly retry. Both `ssh-state build` and the shared `ssh-target-summaries` report `auth-failed` after OpenSSH confirms it exhausted the available methods. A successful retry clears the error. Host-key verification, networking, runtime pairing, and clients without the local OpenSSH diagnostic produce the generic connection error. The gateway returns fixed public messages and keeps SSH login names, filesystem paths and server messages private. [Orca public SSH states](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/runtime/hosts/platform-probe/public-ssh-state.ts) · [OpenSSH diagnostic controls](https://man.openbsd.org/ssh_config#LogVerbose)

A paired client can browse the host directly before registering a project. Start that host with `--share-browse-root /srv/projects`, then use its runtime pairing or saved environment.

```sh
ruca-remote --environment build browse-server-dir
ruca-remote --environment build browse-server-dir "team/research"
```

The `files.browseServerDir` reply contains the resolved host path, path flavor and naturally sorted directory entries. Empty, relative and tilde paths start at the approved root. Absolute paths must be inside it. Only regular files and ordinary directories are listed. The host omits private staging and Git administration directories and permits up to 4,096 entries.

To browse a remote folder before registering it as a project, start the destination host with `--share-browse-root /srv/projects` and start the gateway with `--connect-ssh-target build --allow-browse-ssh-target build`. Connect once, then list directory names and types on the same authenticated SSH connection.

```sh
ruca-remote --pairing-file /private/hub.link ssh-connect build
ruca-remote --pairing-file /private/hub.link ssh-browse-dir build '~'
ruca-remote --pairing-file /private/hub.link ssh-browse-dir build '~/my-project'
```

The destination resolves `~` to the shared root and also accepts absolute paths within it. Directory names are limited to 4,096 entries per listing. Browsing requires a runtime credential and a current grant on each host.

To let a paired runtime forget one saved registration, specify `--allow-remove-ssh-target build` when starting the host and run `ruca-remote --pairing-file /private/hub.link ssh-remove build`. The destination can be offline. Removing it drops the saved registration and the host's retained connection. Its pairing file, data and remote machine stay intact. A repeated removal succeeds while the name is absent. Reusing the name requires a new grant. This permission is independent of `--connect-ssh-target`.

To inspect installed launchers over the retained connection, enable `--share-host-diagnostics` on both hosts and run `ruca-remote --pairing-file /private/hub.link ssh-agents build`. The destination checks its own search path and returns agent IDs. An inventory request requires a live connection and never initiates an SSH login.

With both `--share-host-targets` and `--share-host-diagnostics` on each host, `ruca-remote --pairing-file /private/hub.link ssh-terminal-capabilities build` reports the connected runtime OS, PowerShell and Git Bash availability, WSL availability and registered distribution names. The destination uses its local probes. Reading registrations does not launch a distribution.

### Check the agent tools on a paired host

Start the host with `--diagnose-workspace /absolute/path` to share tool and disk checks for that active worktree. Run `ruca-remote --environment lab environment-doctor --path /absolute/path`. The report lists required commands, their availability and free space on the workspace volume. It only inspects fixed manifest files and the host’s executable search path. Removing the worktree from the catalog withdraws access.

Start the host with `--share-host-diagnostics` to share the IDs of supported agent launchers found on its executable search path. Run `ruca-remote host-agents --environment lab` from a paired runtime, or add `--refresh` after installing a tool. For a registered workspace, use `host-agents --worktree-id ID` or `--repo-id ID` and grant `--diagnose-workspace PATH` on the host. The host checks installed launchers on each request. It does not start them or return their paths. `ruca-remote host-platform --environment lab` reports the operating system. These commands use the saved direct or SSH connection to the selected runtime. Project-specific launch overrides and inventories inside another SSH or WSL guest are separate.

An owner can also start the host with `--share-host-diagnostics --agent-login-shell /bin/zsh`. Then `ruca-remote --environment lab refresh-agents` reloads the login shell's executable search path and shows the newly discovered directories, installed agent IDs, and any probe failure. A scoped request can include `--worktree-id` or `--repo-id`. Shell startup runs under the host owner's account. It reads the owner's shell configuration, so the executable and startup files should be under the owner's control. The host applies new directories to subsequent launcher inventory requests. Failed probes fall back to the host's original search path.


The same diagnostics grant enables `ruca-remote host-pwsh-available --environment lab` and `ruca-remote host-git-bash-available --environment lab`. Each returns a boolean for the host on which `ruca-host` runs. Linux and macOS report false. On Windows the PowerShell 7 probe checks an absolute `pwsh.exe` found on the host's PATH and requires a successful `-Version` exit. The host shares concurrent probes, remembers success for its lifetime and retries an ordinary negative result after 30 seconds. A request waits up to five seconds. A timeout permits another probe after the pending worker finishes.

Git Bash detection checks the `Git` and `Programs/Git` layouts under Program Files and Local AppData, and `Git` or `PortableGit` installations identified by their PATH entries. Both probes require a Windows executable. Git Bash detection reads the executable type without starting Bash. Relative entries, UNC paths and a standalone Cygwin/MSYS Bash do not select a candidate. Paired mobile credentials cannot access these probes. [Pinned shell-capability contract](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/runtime/rpc/methods/host-management/host-capabilities.ts) · [Windows executable-type API](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getbinarytypew)

## Upload a new binary file

Register the worktree with `ruca repo add` and start a host with an explicit upload grant. The parent directory of the destination must already exist.

```sh
ruca-host --pairing-file /private/runtime.link --upload-files /projects/demo
ruca-remote --pairing-file /private/runtime.link upload-file \
  --worktree /projects/demo --path assets/photo.png --input ./photo.png
```

The CLI prints the accepted byte count and SHA-256 after the host publishes the complete file. Supply `--sha256 HEX` to also check a known digest of the local input. Empty files and arbitrary byte values are supported. Each file can hold up to 50 MiB. The host accepts a maximum of eight simultaneous uploads, with one per authenticated runtime connection. The same command supports the existing SSH and WSL runtime routes. Files go beneath the registered root. Dot-prefixed path components, nested projects, links and protected host paths are excluded. A name already in use, including a broken symlink, wins over an upload racing to publish at that name.

The client requires the `files.upload.new.v1` capability. On a host advertising
`files.writeBase64.createOnly.v1`, files up to 384 KiB use one
`files.writeBase64` request. This includes empty files. The host still checks
the destination, owner grant, digest and exclusive publication. An existing
file is never replaced. Check the destination after a lost response.

For larger files and older hosts, `files.saveBegin` accepts `worktree`, `relativePath` and `totalBytes`, returning a connection-bound `saveId`. Send up to 384 KiB of bytes per `files.saveChunk` using `contentBase64` and the exact next byte `offset`. An out-of-order or repeated chunk returns `upload_offset` without appending bytes. `files.saveCommit` checks the total length and accepts an optional lowercase `expectedSha256`; the ruca CLI always sends it. A mismatch leaves the destination untouched. Commit returns `ok`, `bytesWritten` and `sha256`. The create-only upload accepts binary data. An editable worktree can use the same staged methods to replace existing text with a disk precondition as described in [Save larger text files](#save-larger-text-files). [Pinned staged-save parameters](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/filesystem/files-staged-save-params.ts)

Call `files.saveAbort` with the ID to discard accepted bytes. Before commit, disconnection or a host restart discards the private stage. An upload that receives no valid chunk for 60 seconds expires. Restart a transfer from byte zero on a new connection. A disconnect after sending commit may lose the receipt for an already published file. Compare the destination's size and SHA-256 with the source before retrying. A subsequent upload to an existing name returns `already_exists`. If a local process moves the parent during publication, `upload_location_changed` means the host created the file in the opened directory and could no longer verify its original location. Inspect that directory before retrying. An operating-system crash or forced process kill during final publication can leave a private `.orca-create-stage-*` directory beside the destination. The destination becomes visible only after the complete payload has been synced.

### Read an approved Jira issue over runtime pairing

Use a host-local Jira Cloud account configured for the canonical tenant. The host can use its named Jira account selection or the documented `JIRA_SITE`, `JIRA_EMAIL`, `JIRA_API_TOKEN` and optional `JIRA_CLOUD_ID` environment variables.

```sh
ruca-host --pairing-file /private/owner/runtime.link \
  --share-jira-site https://example.atlassian.net \
  --share-jira-issue ENG-123 --share-jira-issue OPS-9
ruca-remote --pairing-file /private/client/runtime.link jira-stream issue \
  --site https://example.atlassian.net --key ENG-123
ruca-remote --pairing-file /private/client/runtime.link jira-stream comments \
  --site https://example.atlassian.net --key ENG-123 --start 0 --limit 50
```

All runtime pairings for this host share this allowlist. The default grants no Jira access. Mobile credentials cannot read the resources. Restart the host with the desired issue keys to replace the grant. The remote client can use the same direct, SSH or WSL routes as terminal follow. It needs only the runtime pairing. Jira credentials stay with the host.

`jira.getIssueStream` and `jira.issueCommentsStream` take `key` and optionally `siteId` and `strict`. The single shared site is used when `siteId` is absent. A different site always fails. The comments method accepts the Ruca pagination parameters `startAt` and `maxResults` (1–100, default 50). The host checks the current issue key before sending data. It reads comments by the confirmed numeric issue ID. Provider errors and redirected responses end the request with an RPC error.

Each encrypted reply has the original request ID and an ordered `chunk` or `end` event. The CLI writes the events as JSON lines, with the same REST issue object or comment page and UTF-16 boundaries as local `ruca jira --stream`. Treat the text as incomplete until `end` arrives. This interface returns the Ruca CLI payload. Upstream renderer-specific issue models and attachment media references require additional mapping.

The same approved keys support `ruca-remote jira-issue summary --site https://example.atlassian.net --key ENG-123` and `jira-issue transitions` with the same arguments. Both accept a named SSH environment. A summary includes the issue title, project, type, status and timestamps. The site hostname is the display name when using environment credentials. Available transitions include the destination status, required fields and allowed values when supplied by Jira. The host verifies the current issue key before requesting transitions by numeric ID.

With `--share-jira-site https://example.atlassian.net`, enable `--share-jira-projects` to list visible projects across pages and available priorities, `--share-jira-favourites` to share the selected account's saved filters and JQL, or `--share-jira-users` to share directory IDs, display names, visible email addresses and avatars. These permissions work independently of shared issues. Use `ruca-remote jira-site --site https://example.atlassian.net projects`, `priorities`, `favourite-filters`, or `users "Alice"`. Add `--issue ENG-123` to the user search for assignees of an explicitly shared issue. The same commands work through `--environment` or `--ssh`.

Use `--share-jira-project-metadata ENG=10001` to share issue types, required create fields, allowed values and board columns for one project. The preflight checks the selected site, project key and numeric ID. After a project rename, the owner can approve the new key and the same ID. With `ruca-remote jira-project --site https://example.atlassian.net --project ENG`, select `types`, `fields 10002`, or `status-order`. An ambiguous board selection yields an empty status order. The project catalog and member directory have their own permissions.

With `--share-jira-connection ACCOUNT_ID` and `--share-jira-site`, `ruca-remote jira-connection status` and `read-status` display the approved Jira identity. The first lookup checks Jira and the host caches that viewer in memory. Use `ruca-remote jira-connection test --site https://example.atlassian.net` for a live check. A changed or inaccessible identity clears the cached viewer. Status includes the email when Jira makes it available.

Closing the connection, including stopping the remote CLI, cancels the active Jira fetch. A runtime using a persistent connection may send `ruca.jira.cancelStream` with its own active `requestId`. Its acknowledgement is `{"cancelled":true}` and it does not mark partial data complete. Each connection can have one Jira stream, with four concurrent across the host. Each provider response is bounded to 8 MiB.

### Files printed by a live terminal

The host owner can share an exact file with a running PTY in a registered worktree. Provide its UUID and file path with `--share-terminal-file`. Repeat the option for additional files. Paths relative to the worktree and absolute local paths are accepted. The approval binds the physical file and its directory. Use a canonical path with no symlink components.

```sh
ruca-host --share-terminals /projects/demo \
  --share-terminal-file /projects/demo "$PTY" /exports/report.pdf \
  --pairing-file /private/runtime.link
ruca-remote --pairing-file /private/runtime.link --ssh dev-host terminal-file \
  --worktree /projects/demo --terminal "$PTY" --path /exports/report.pdf --view preview
```

Use the path as printed by the terminal. Ruca checks the last 128 KiB of that PTY's output for the complete link when resolving it. The default `resolve` view returns the upstream terminal path and open target. For a file outside the worktree, `text`, `preview`, `stat` and `chunk` resolve and read on the same authenticated connection. A chunk accepts `--offset` and `--length`, with up to 512 KiB per request. A grant expires after 10 minutes of inactivity. Closing the connection, stopping the PTY, replacing the file or re-registering the worktree invalidates it. A content change requires a fresh grant even if the path still identifies the same file.

A selected file inside the worktree returns a `worktree-file` target. Its subsequent read uses the corresponding ordinary file sharing permission. Add `--share-files /projects/demo` for text or stat and `--share-binary-files /projects/demo` for preview or chunk. The host never issues a write grant here. At most sixteen exact approvals are allowed, with a 10 MiB limit for each selected file. Text and preview keep their respective 512 KiB and Base64 transport limits. Desktop and SSH runtime pairings are supported. Mobile pairing, automatic cross-workspace lookup and native-chat selectors have no terminal file grant.

### Save a selected terminal text file

Use `--edit-terminal-file WORKTREE PTY FILE` in place of the read-only
`--share-terminal-file` for that one file. The owner also shares this
running terminal's worktree with `--share-terminals`. A separate editor
grant over the whole folder is unnecessary. The selected file is accessible
only after the live PTY has printed the complete path. The connection gets
a short-lived grant to a single physical file, including for a selected
path inside the checkout. Use UTF-8 text of at most 128 KiB without NULs.

```sh
ruca-remote --pairing-file "$LINK" terminal-file --worktree "$ROOT"   --terminal "$PTY" --path "$PRINTED"
ruca-remote --pairing-file "$LINK" terminal-file-write --worktree "$ROOT"   --terminal "$PTY" --path "$PRINTED" --expected-sha256 "$ORIGINAL" --input edited.txt
```

Review the original content and use its `openTarget.sha256`. The client
resolves the link again on its authenticated connection. The host checks
the terminal incarnation, checkout registration, file identity, version
and digest before publishing. A successful replacement retires the original
physical file grant. Reapprove the replacement for a later edit. If a
response is lost, check the saved file before granting access again.

### File change subscriptions

Start the host with `--watch-files /registered/worktree src` to watch the visible tree under `src`. Select `.` explicitly to watch the whole registered worktree. Each worktree accepts one directory. Open a runtime pairing and run the following command.

```sh
ruca-remote --pairing-file runtime.link file-watch --worktree /registered/worktree
```

The command prints one JSON object per line. Ctrl-C or `--batches N` unsubscribes on the same connection. `files.watch({worktree,batchCadence?})` emits `starting` and `ready` with its subscription ID, then `changed` with the submitted worktree selector and an events array. Events report `kind`, `absolutePath` and, when known, `isDirectory`. `files.unwatch({subscriptionId})` sends `end` on the original request before acknowledging `{unsubscribed:true}`. Disconnecting releases the watch. Reconnect or restart with a new subscription and baseline. Mobile credentials, unrelated worktrees and other connections cannot use or cancel the grant.

The host attaches nonrecursive native notifications to up to 128 directories whose identities passed the watch grant, and validates the visible tree every 750 ms. A write to an approved file can emit an update even when its size and modification time return to their original values. If a short-lived entry disappears between scans, the host sends an overflow for the selected directory. A client can refresh its view without receiving an unverified name. Host filesystems that provide no native events and directories over the native watch limit continue to use metadata scans. Interval cadence delivers changes at the next sample. The default waits for a quiet sample, with at most three deferred samples. A rename across samples appears as deletion and creation. A change that happens and reverts between samples can be missed. A lost selection or an incomplete scan produces `error` then `end`. The watch skips hidden names, build/cache directories named `target`, `node_modules` and `__pycache__`, symlinks, files with multiple hard links, nested worktrees, and protected host directories. It does not read file contents. A scan visits up to 4,096 entries and retains at most 512 KiB of path names. More than 128 changes or 32 KiB of path data per batch produces an `overflow` for the selected directory, which tells consumers to refresh their view. Each connection can own one watch, with four active watches per host.

## Start an approved local PTY from a paired runtime

The host operator can approve one registered worktree and one installed executable, with a fixed argument list, for the lifetime of the host. For example, the following host lets a paired user start `/bin/pwd -P` in `/projects/demo`. The separate read grant allows the user to follow its output.

```sh
ruca repo add --kind folder --path /projects/demo
ruca-session capacity --limit 4
ruca-host --pairing-file /private/runtime.link \
  --start-terminal /projects/demo --terminal-program /bin/pwd --terminal-arg=-P \
  --share-terminals /projects/demo
```

On the paired client, generate one UUID per intended launch. Keep it for retries, including after a disconnect. The successful reply supplies the PTY UUID and current state. A duplicate recovers the same session even after the process exits or the host restarts with the same approval. Refresh the runtime link after a host restart. A failed or lost worker retains its request UUID. An unrelated session, a changed command, or a different registered worktree cannot reuse it.

```sh
REQUEST_ID=$(uuidgen)
ruca-remote --pairing-file /private/runtime.link terminal-create /projects/demo --request-id "$REQUEST_ID"
ruca-remote --pairing-file /private/runtime.link terminal-follow "$REQUEST_ID" --after-byte 0

# Use a saved SSH environment for the same host and worktree.
ruca-remote --environment build terminal-create /projects/demo --request-id "$REQUEST_ID"
```

Retry the follow command with the last observed byte position to continue from the retained journal. The normal profile-wide terminal capacity includes these workers. The operator may set or change it with `ruca-session capacity`. Input, output and stop access each require a separate grant. The process runs with the host OS account’s filesystem and environment access. Use an installed program outside the worktrees granted terminal start or file mutation, and approve its arguments and any scripts or configuration it loads as part of the command. A changed executable requires restarting the host to approve the new file. Host and worker verify the executable identity and SHA-256 and the identity of the active launch directory. On Windows the operator supplies an absolute path to a native `.exe`.

The runtime CLI checks `terminal.create.approved.v1` on the authenticated destination for direct, OpenSSH and WSL routes before sending `terminal.create`. This implements the `worktree` and UUID `clientMutationId` subset. A raw request containing any other field is rejected, including command text, arguments, environment changes, shell, working directory overrides, SSH execution targets, agent launch or layout options. The reply identifies the local Rust PTY. Windows saves the child’s system ConPTY output to the same terminal journal. The detached worker opens a fresh console. Its child runs in the worker’s Windows job. [Pinned terminal-create parameters](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/terminal/terminal-unary-params.ts)

## Inspect the installed checkout’s shared hooks

Grant `--share-repo-hooks PROJECT` for each registered primary Git or folder project whose shared setup and archive configuration a paired runtime credential may inspect. Use the same environment or pairing file as other runtime queries.

```sh
ruca-host --pairing-file /private/hooks.link --share-repo-hooks /projects/example
ruca-remote --pairing-file /private/hooks.link repo-hooks --repo name:example
ruca-remote --pairing-file /private/hooks.link repo-hooks-check --repo name:example
ruca --json repo settings --repo /projects/example hooks-read
ruca --json repo settings --repo /projects/example hooks-check
```

| Request | Result |
| --- | --- |
| `repo.hooks` | `hasHooksFile`, effective checkout `hooks.scripts`, `source`, and `setupConfig` for the shared setup text and executable default-tab entries. Shared commands include the exact review text and its UTF-8 SHA-256 in `setupTrust` or `archiveTrust`. Ruca reports `setupRunPolicy: "ask"`. A read records no approval and runs no commands. |
| `repo.hooksCheck` | `status`, `hasHooks`, the projected YAML `hooks`, and `mayNeedUpdate` for an unrecognized top-level key when there are no supported hooks. Git checkouts include normalized default tabs and a recognized setup agent startup policy. Folder projects omit default tabs. |

The grant reads the fixed `orca.yaml` in the installed primary checkout, including uncommitted changes. A missing file returns an empty result. A present file whose YAML cannot be parsed has `hasHooks: true` and `hooks: null` in a check. Reads require a regular single-link file of at most 256 KiB. The host checks the registered project and pinned root before and after reading it. A moved or replaced checkout loses access. Removing and re-registering the project requires granting it again.

Both commands require the authenticated host to advertise `repo.hooks.checkout.v1` for a runtime credential. Mobile credentials and other repository grants do not grant this access. The projection excludes issue command text, VM recipes and worktree defaults. Private issue commands have a separate owner grant. The checkout-only grant returns `hook_source_unavailable` for a raw request containing `createSource`. Legacy local hook overrides and saved trust decisions are outside this inspection. A stopped or unverifiable WSL distribution returns `status: "error"`, its name in `refusedWslDistro`, and `unavailable` set to `wsl-distro-stopped` or `wsl-distro-unverifiable`. The host keeps the distribution stopped even when `wakeWslDistro` is supplied. Start it locally before sharing a new WSL project. [Pinned Orca RPC contract](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/projects/repo-params.ts)

## Preview shared hooks at a local commit

The owner can inspect committed hooks directly. To share that history with a paired runtime client, start the host with `--share-repo-hook-sources PROJECT` for the registered primary Git repository. The grant includes checkout inspection and advertises `repo.hooks.local-source.v1`.

```sh
ruca --json repo settings --repo /projects/example hooks-read --create-base main
ruca-host --pairing-file /private/hooks.link --share-repo-hook-sources /projects/example
ruca-remote --pairing-file /private/hooks.link repo-hooks --repo name:example --default-base
ruca-remote --pairing-file /private/hooks.link repo-hooks-check --repo name:example --create-branch review --create-base refs/heads/main
```

Both CLIs accept the same source flags. `--create-branch` selects the exact local branch. If the branch is absent, `--create-base` supplies the fallback. A base may be a local head, `HEAD`, or a full SHA-1 or SHA-256 commit ID in that repository, including a locally retained commit without a branch. The default base uses the registered base setting, then local `main`, local `master`, or `HEAD` when there is no setting. For a short base shared by a branch and tag or remote-tracking name, use `refs/heads/BRANCH`. An unknown, unborn, unreadable or unsupported base returns an error. Remote-tracking branches, tags, revision expressions, external object stores and network fetching are outside this scope.

The paired wire shapes are `{"kind":"base","baseBranch":"main"}` and `{"kind":"branch","ref":"review","baseBranch":"main"}` inside `createSource`. Both permit omission of `baseBranch`. A successful source result includes `resolvedCommit`, the full ID used. In `repo.hooks`, `hooks`, `source` and `hasHooksFile` describe the installed checkout. The setup configuration, setup and archive review hashes come from the selected commit. When its tree has no `orca.yaml`, the preview contains no setup or archive trust. A foreground `repo.hooksCheck` returns the selected commit’s projected hooks. As on the pinned RPC, checks without `wakeWslDistro: true` or with `background: true` inspect the checkout. The CLI sets the foreground flag when a source is selected. The host keeps stopped WSL distributions stopped.

Only a regular UTF-8 `orca.yaml` of at most 256 KiB is eligible. Loose refs and packed-refs are supported. Object reads use libgit2 with private bounded copies of local regular single-link storage. Maximum sizes per request are 1 MiB for the commit, 8 MiB for the root tree, 4 MiB for packed refs, and 8 GiB across up to 256 pack-directory entries when packed objects are needed. macOS and Linux use a file-descriptor-based copy-on-write snapshot on supporting filesystems. The total ordinary data-copy budget for packs and indexes is 128 MiB, including on Windows and across volumes. Private issue commands, setup execution, hook approval and Git filters are outside the projection. [Pinned Orca create-source implementation](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/workspace-hooks/create-source-setup-hooks.ts)

When the owner attaches links from a structured chat, `--share-references` shares their canonical URLs and selection state. Add `--share-reference-origins` to also include the recorded provider and conversation ID in `reference.list` and `reference.find`. For up to 128 distinct authorized conversations per search, the host checks the most recent local turn against the same checkout, provider and PTY. Running workers report `live` and an owner-confirmed exit or stop reports `exited`. Imported history, lost workers, unavailable evidence and additional conversations report `unverifiable`.

A `reference.find` across all projects lists each project it could not search in `leftOut`, by `repo` and `name`. When `repo` or `worktree` selects such a project, the search fails with `workspace_unavailable`.

Start the host with `--share-runtime-memory` and run `ruca-remote --pairing-file /private/runtime.link host-memory` to inspect the headless process. The original `diagnostics.memory` reply includes OS physical memory, CPU count and one-minute load, the host process's current CPU and resident bytes, and up to 60 recent in-memory observations. Calls within a second reuse one sample. Linux reports available memory from the OS, while macOS and Windows use free memory. Process memory is RSS on Unix and working set on Windows. The scope field is `host-process`.

Add `--share-worktree-memory WORKTREE` to include live terminal process trees in that registered worktree. Repeat the flag to select additional worktrees. It also enables host statistics. The paired command remains `ruca-remote --pairing-file /private/runtime.link host-memory` and supports the same SSH forwarding as other runtime reads. It reports terminal session UUIDs, root PIDs, CPU as a percentage of one core, resident bytes and the last 60 on-demand samples. Paired totals and histories use only the host and visible terminals. A removed registration or replaced directory invalidates the grant, including cached replies.

Run `ruca-host memory --worktree WORKTREE` locally to include live structured agent sessions in the selected worktrees. This one-shot command measures its own host process for the app row and needs no identity or pairing file. An agent row contains the conversation UUID, provider, CPU and bytes. Conversation text, paths, commands and environment variables are excluded. The agent summary covers only those selected worktrees.

The scope field for both forms is `host-and-selected-worktrees`. Each process is matched by PID and kernel creation time. CPU samples span about 200 ms, count processes present at both observations and can exceed 100%. Byte totals sum the currently observed readable descendants, so shared pages can be counted more than once. Nested managed PTYs contribute to their own rows. The collector uses RSS on Linux and macOS and working set on Windows. Every measured session must still match its launch-directory identity. Older running workers without a process identity increase `rucaUnmeasuredTerminals` or, for the owner, `rucaUnmeasuredChats`. A new worker records its identity at launch.

A registered SSH environment has a stable name and an optional display label. Use `ruca environment label NAME [LABEL]` to read or change the label. Starting a host with `--allow-label-ssh-target NAME` grants that operation on the same registration through `ssh.updateTarget`. Run `ruca-remote --pairing-file LINK ssh-update-label NAME LABEL --address SSH_ADDRESS` with the saved alias or URI. The peer must supply the existing host, port, username and configuration alias. Changing a label preserves the open connection, key and credential. The display label is retained in the last 50 removed registrations. Re-registering the name creates a new approval boundary.

Start the host with `--share-worktree-removal-preview LINKED_CHECKOUT` to let a runtime inspect physically nested linked checkouts of the same Git project. Use `ruca-remote --pairing-file LINK worktree-preview-nested-removal --worktree LINKED_CHECKOUT`. The owner can use `ruca --json worktree preview-removal --nested --worktree LINKED_CHECKOUT`. The result lists up to 256 existing checkouts deepest first with their branches and full HEADs. Locked entries and the primary checkout are refused. The preview reads Git registrations and leaves all files and refs in place. The existing owner removal command still checks tracked, untracked and ignored files and requires its own exact HEAD.

## Register an approved SSH destination from a paired client

The owner chooses the new registration ID, OpenSSH destination and existing destination runtime pairing file when starting the hub. The registration ID is also its initial display label. The paired user supplies that ID and address.

```sh
ruca-host --pairing-file /private/hub.link \
  --allow-add-ssh-target staging ssh://ops@staging.example:2222 /private/staging.link
ruca-remote --pairing-file /private/hub.link ssh-add-target staging --address ssh://ops@staging.example:2222
ruca --json environment show staging
```

The source link must be a regular, single-link runtime credential outside shared file and Git roots, separate from the hub’s own credentials. Up to eight grants may be specified. Before registration the hub checks the current credential bytes and pinned runtime identity. Normal subsequent connections use the saved runtime host key and OpenSSH strict host-key checking. Only registering the address is authorized. Connection, remote browsing and inventory use their existing separate grants.

The paired wire call is `ssh.addTarget` with `target.label`, `host`, `username`, `port`, and `configHost` when addressing an OpenSSH alias. `allowRemoteCliControl` may be omitted or false. Other fields, including proxy commands, agent settings and key paths, are rejected. The runtime capability is `ssh.addTarget.approved.v1`. The reply returns the supplied editable identity, initial disconnected state, manual source, and an empty `repoReadoptions` array. Existing repositories are never reassigned. The response omits credential paths, tokens, runtime keys and other registrations.

A retry after a lost response or host restart returns the same registration when the same grant remains active. Pre-existing owner registrations stay private. An owner edit, removal, replacement or changed pairing file prevents a stale request from overwriting the new state. The owner may also cancel an unused approval with `ruca environment remove ID`. Restarting the host with a new explicit approval can authorize that vacant ID again. [Pinned Orca SSH parameters](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/ssh/ssh-params.ts)


### Detected checkouts

Start the host with `--share-detected-worktrees PROJECT` to share the registered project's current local checkout inventory, including paths, names, comments, lineage and logical archive state. Run `ruca-remote worktree-detected-list --repo PROJECT --pairing-file LINK` directly or with the existing SSH transport. A successful scan includes primary and linked checkouts. A scan overlapping an observed ruca mutation on the project root sets `authoritative` to false. The primary checkout has `selectedCheckout: true`. Archived rows have `visible: false`. A failed scan returns an error, and removing and registering the project again requires a new grant. Custom visibility rules, cached offline rows and checkout creator classification are pending.

## Move a registered SSH address

To change the address of an existing SSH registration, the owner selects the target ID and exact new destination when starting the hub. The paired client supplies the matching address and current display label. The label defaults to the registration ID in the CLI.

```sh
ruca-host --pairing-file /private/hub.link --allow-move-ssh-target staging ssh://ops@new.example:2222
ruca-remote --pairing-file /private/hub.link ssh-update-address staging --address ssh://ops@new.example:2222 --label "Staging build"
```

The `ssh.updateTarget` request preserves the registration ID, label, runtime credential file and pinned runtime public key. The host rechecks the credential bytes before the catalog transaction. A new registration generation invalidates prior connection, browsing, removal and label grants. The host performing the move closes its stale tunnel before replying. An independently running host refuses further requests on its stale registration and drops an idle tunnel at its next maintenance check, normally within 20 seconds. The move does not dial the new address. To permit a paired connection there, restart a host with a fresh `--connect-ssh-target ID` grant and the operator’s trusted OpenSSH host key for that address.

An identical move can be retried after a lost reply or restart with the same approval. An intervening local edit, removal and re-registration, or changed credential requires fresh owner authorization. Up to eight explicit moves are supported. Address changes use the dedicated `ssh.updateTarget.approvedAddress.v1` capability. Label edits have their own grant. The request permits the same fixed editable address fields as registration, with `allowRemoteCliControl` omitted or false. It cannot replace credentials, issue commands, change labels or select an unapproved destination. [Pinned Orca SSH update contract](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/runtime/rpc/methods/ssh/ssh.ts)

## Read installed agent choices

Start the host with `--share-host-diagnostics` to share detected launcher IDs and the profile's agent picker settings. Add `--diagnose-workspace PATH` to allow queries qualified by that local checkout, repository or folder ID. A workspace on another execution host must be queried through its own runtime.

```sh
ruca agent preferences --default codex --disable aider
ruca-remote --environment build installed-agents
ruca-remote --environment build installed-agents --worktree-id "$WORKTREE_ID" --worktree-host-id local
ruca-remote --environment build project-launch-context "name:demo"
```

Discovery checks the host's executable search path. The reply lists installed IDs, including hidden choices, plus the separate `defaultTuiAgent` and `disabledTuiAgents` settings. The owner can change those settings while the host is running. For an approved primary checkout, `project-launch-context` returns the detected agent IDs, the folder or Git worktree kind, and the current native runtime identity.

## Record a desktop's declared account

Use `ruca-host --identity-file /private/host.db --record-desktop-accounts` to accept a desktop's own account label. The paired CLI sends it with `ruca-remote --environment lab declare-account --client-instance-id office_A --account-id ACCOUNT --name NAME --computer COMPUTER`. Send `--clear` instead of the account fields to sign that installation out. A connection can also use its previous installation declaration. The server retains up to 1,024 recent installation records.

Read the saved labels on the owner machine with `ruca-host --identity-file /private/host.db desktop-account-claims`. A label records what the desktop has reported. Authentication and permissions continue to use the pairing credential. Mobile declarations leave desktop state unchanged.

## Show other connected desktops

Start the host with `--share-peer-desktops`. A desktop declares its installation ID on a long-lived runtime connection. Multiple connections from the same installation appear once. The host keeps its name visible for 60 seconds after its last connection closes.

```sh
ruca-host --pairing-file /private/build.link --peer-desktop-label office-01 "Office"
ruca-remote --environment build declare-client office-01
ruca-remote --environment build peer-desktops --client-instance-id laptop-02
```

The declaration command prints an acknowledgement and stays connected until Ctrl-C. The query returns names and omits the supplied installation ID. Owners may set labels with `--peer-desktop-label ID LABEL`, which also enables presence. Other installations appear as `another ruca`.

## Share GitHub Project views

Use a registered primary checkout to select the GitHub account and instance, then name one Projects v2 owner and number. GitHub Projects can span repositories. Repeat the option to approve another individual project.

```sh
ruca-host --listen 127.0.0.1:8414 --pairing-file /private/host.link --share-github-project-views /projects/example organization Acme 7
ruca-remote --pairing-file /private/host.link github-project-views --owner Acme --owner-type organization --project-number 7
ruca-remote --environment build github-project-resolve-ref 'https://github.com/orgs/Acme/projects/7/views/2'
ruca-remote --environment enterprise github-project-resolve-ref 'Acme/7' --host github.example:8443
ruca --json pr --worktree /projects/example project list-views --owner Acme --owner-type organization 7
ruca --json pr --worktree /projects/example project resolve-ref 'Acme/7'
```

`github.project.listViews` takes `{owner,ownerType,projectNumber,host?}` and returns `{ok:true,views:[{id,number,name,layout}]}` in provider order. `github.project.resolveRef` takes `{input,host?}`, accepts `owner/number` and project URLs under `/orgs/` or `/users/`, and includes `viewNumber` when present in the link. Supply the optional `host` on enterprise requests to the paired host. The owner CLI uses the checkout's selected instance. The existing `project views NUMBER` command provides cursor-based pages.

The host records the viewer, owner and project node IDs at approval. Each page revalidates these IDs, the local checkout and the selected account. A failed page discards the accumulated summaries. Reads are bounded to 200 pages of 20 views and a 4 MiB paired response. This desktop grant shares the project title and view summaries. [GitHub Projects GraphQL reference](https://docs.github.com/en/graphql/reference/projects#projectv2view)

### Discover the selected account's projects

`ruca --json pr --worktree /projects/example project list-accessible` opens a picker of visible personal and organization projects on the selected GitHub instance. Each result contains its node ID, owner, owner type, number, title, URL, host and source.

```sh
ruca-host --listen 127.0.0.1:8414 --pairing-file /private/host.link --share-github-project-discovery /projects/example
ruca-remote --environment build github-projects-accessible --host github.example:8443
```

The host option shares account-wide **project names, IDs and links**, including private projects visible to the named GitHub account selected for the checkout. Approve the project table and view metadata separately when their contents should also be available. `github.project.listAccessible` accepts `{host?}` and returns `{ok:true,projects,partialFailures?}`. Each personal summary has source `viewer`; organization summaries use `org:LOGIN`. The picker reads up to 40 personal entries followed by up to 20 projects in each of the first 20 organizations. A failure on the organization query rechecks the personal list and returns `partialFailures` when the same account can still read it. Viewer changes and inactive checkouts end the request. If multiple instances are approved, supply an explicit host.

### Read the items in a saved project view

`--share-github-project-table CHECKOUT OWNER_TYPE OWNER PROJECT_NUMBER` grants a desktop peer access to the selected project's item content, including drafts and issues from other repositories that the selected GitHub account can see in this project. Select this grant independently from view summaries. Project membership, the account's access and the active local registration are rechecked on each provider page.

```sh
ruca-host --listen 127.0.0.1:8414 --pairing-file /private/host.link --share-github-project-table /projects/example organization Acme 7
ruca-remote --environment build github-project-table --owner Acme --owner-type organization --project-number 7 --view-number 3
ruca --json pr --worktree /projects/example project view-table --owner Acme --owner-type organization 7 --view-name 'In progress' --query-override ''
```

`github.project.viewTable` takes `{owner,ownerType,projectNumber,host?,viewId?,viewNumber?,viewName?,queryOverride?}` and returns `{ok:true,data:{project,selectedView,rows,totalCount,parentFieldDropped}}`. The CLI's explicit empty filter override clears the saved filter for that read. Existing RPC clients sending an empty optional string retain the saved filter. A single space expresses the explicit unfiltered request on the wire. On each view page an ID outranks a number and a name. With no selector, the default is the first table, followed by the first roadmap and then the first board. The API returns up to 500 items in GitHub position order, across pages. Larger views report `too_large` and the provider's count. An unfamiliar layout reports `unsupported_layout` with a count when available. Item access includes available field values, assignees, labels, issue types, linked pull requests and hierarchy. Restricted rows carry a placeholder. GitHub Enterprise Server 3.19 supports unfiltered items. A nonempty saved or explicit filter requires a server version exposing the GraphQL `ProjectV2.items(query:)` argument. Use an explicit empty override to request all items on such a server. Queries on older versions can omit unavailable vertical groups, parent links, sub-issue summaries or linked PRs. Changes to page cursors, the selected account, project identity or item count during retrieval can require a fresh read.

### Edit project item fields

Approve a primary checkout, its selected named GitHub account, the project owner and the project number. A desktop peer with this grant can set or clear writable fields on any item in that project, including items from other repositories. The grant is independent of table reads, view summaries, account discovery and issue-type edits.

```sh
ruca-host --listen 127.0.0.1:8414 --pairing-file /private/host.link --edit-github-project-fields /projects/example organization Acme 7
ruca-remote --environment build github-project-update-item-field --project-id PVT_7 --item-id PVTI_2 --field-id PVTF_3 --value '{"kind":"number","number":3.5}'
ruca-remote --environment build github-project-clear-item-field --project-id PVT_7 --item-id PVTI_2 --field-id PVTF_3
```

`github.project.updateItemField` takes `{projectId,itemId,fieldId,host?,value}`. Pass a typed value as `{"kind":"text","text":"Ready"}`, `{"kind":"number","number":3.5}`, `{"kind":"date","date":"2026-11-25"}`, `{"kind":"single-select","optionId":"OPTION"}` or `{"kind":"iteration","iterationId":"ITERATION"}`. Clearing uses the same selectors with `github.project.clearItemField`. Both return `{ok:true}` on success. Use `--host` to disambiguate an opaque project ID present on two instances. The existing owner commands remain `ruca pr --worktree CHECKOUT project set-field NUMBER ITEM FIELD --value '{"number":3.5}'` and `clear-field NUMBER ITEM FIELD`.

Before changing a field, the host verifies the approved viewer and project, current write permission, item and field membership, field type, and any selected option or iteration. It reads up to 1,000 current field values and checks the item’s update time across pages. A value already in the requested state succeeds without a write. After a successful or interrupted write the host checks the resulting cell. A failed confirmation requires a fresh read before another edit. A GitHub actor can still change the value between the host's final read and the mutation because the API accepts no prior-value or revision precondition. One paired edit runs at a time per approved project in each host process. [GitHub Projects mutations](https://docs.github.com/en/graphql/reference/mutations#updateprojectv2itemfieldvalue)

## Share GitHub issue types

Start the paired host with `--share-github-issue-types /projects/example` for each registered primary Git checkout. The approved direct origin must match the GitHub instance selected for its account. Runtime credentials can use the repository slug to list up to 50 visible types through a direct or saved SSH environment.

```sh
ruca-remote --pairing-file /private/host.link github-issue-types --owner my-org --repo example
ruca-remote --environment build github-issue-types --owner my-org --repo example --host git.company.example:8443
```

The RPC is `github.project.listIssueTypesBySlug`. An optional host disambiguates identical slugs on different instances. Ambiguous approvals fail closed. Ruca verifies the account, checkout and origin again before returning results. Raw tokens, other GitHub read grants and issue edits stay outside this grant. The local owner CLI can assign and clear issue types.

Approve the desktop peer to change the issue type from a registered GitHub repository with `--edit-github-issue-types PROJECT`, designate it with `ruca-remote --environment my-ssh github-update-issue-type --owner Acme --repo Project --number 3 --type-id TYPE_NODE_ID` and disable it with `--clear`. For self-hosted GitHub, you can specify `--host HOST[:PORT]`. Permission to manage the list of types is selected separately with `--share-github-issue-types`.

The host checks the GitHub user at approval time, the repository node, the specified issue node, and `viewerCanType`, and verifies the active type within the repository. If the current type already matches, it skips the request. If the response is lost, it re-reads the issue to confirm the result. If the response and current state differ, re-query the issue. The GitHub type change API does not require atomic consistency with the previous type and may experience conflicts with concurrent edits by other users. GitHub Enterprise Server requires a schema that supports issue types. [GitHub GraphQL issue type ](https://docs.github.com/en/graphql/reference/issues#updateissueissuetype)

The original `github.project.updateIssueTypeBySlug` receives `owner`, `repo`, `number`, `issueTypeId`, and optionally `host`. It is released upon sending `null` to `issueTypeId`, and returns `{ "ok": true }` when the requested state is verified.

## Share repository labels and assignees

Start the host with `--share-github-field-options /projects/example` to share label names and assignable logins for that checkout. An assignee suggestion includes the avatar URL supplied by GitHub. Repeat `--seed-login` to include current assignees missing from the provider list. Both commands accept `--host` to select an instance and run over direct pairing or a saved SSH environment.

```sh
ruca-remote --pairing-file /private/host.link github-labels --owner my-org --repo example
ruca-remote --environment build github-assignees --owner my-org --repo example --seed-login current-assignee
```

Ruca requests up to 100 pages of 100 entries and reports an error when the provider list exceeds the page, time or response-size limit. It checks the approved repository and account before each page and before returning suggestions.

### Formatting unsaved text

Select a dedicated stdin/stdout formatter installed outside all shared or editable worktrees. The local profile records the absolute executable, its digest, the exact argument list and project-relative include patterns. This Unix example wraps paragraphs using the system fmt executable.

```sh
ruca repo settings --repo /work/sample formatter \
  --program /usr/bin/fmt --include '**/*.txt'
ruca-host --listen 127.0.0.1:7700 --pairing-file /private/runtime.link --format-files /work/sample
ruca-remote --pairing-file /private/runtime.link format-text --worktree /work/sample \
  --path notes.txt --input draft.txt
```

Include patterns support `*`, `?`, character classes, brace alternatives within a component and recursive `**`. Spell hidden path components with a leading dot.

The authenticated runtime method `files.formatText` takes `worktree`, `relativePath` and `content`. It returns `{"kind":"skipped"}` for an unconfigured project or unmatched path, or `{"kind":"formatted","text":"…"}`. A matching path can name an unsaved file in an existing, shared parent. Mobile credentials cannot invoke it. Specify `--input -` for stdin. Input is bounded to 2 Mi UTF-16 units and must fit the paired transport's 4 MiB JSON payload. Stdout and stderr share a 512 KiB budget, and the process tree has ten seconds. Errors omit the formatter's stderr.

The host checks the selected executable's digest when starting. On macOS it runs programs in the read-only system /bin and /usr/bin in place, rechecking the open file identity and mount on each request. Other installations execute from a verified private copy and must support running from that copy. Each request gets a private working directory and a clean environment. Fixed arguments may contain `${file}` and `${relativeFile}`, which expand to a path hint in this directory and its relative spelling. The host sends only the unsaved buffer to stdin. It does not write the project file or load per-checkout plugins or configuration by changing into the worktree. Use fixed arguments for trusted configuration outside shared worktrees. Formatters still execute with the host owner's OS permissions, so select one intended for untrusted text.

Omit the selection flags to inspect the private configuration. Use `formatter --clear` to disable it immediately, including results in flight. After changing the executable or its settings, restart the host to approve the new selection. Removing and re-registering a project also requires a new host grant.

### Checking retained personal chats

The owner can open **Review workspaces → Check saved personal chats…** or run `ruca cleanup old-chats`. To share just the three counts for the host profile with paired runtime clients, start the host with a separate grant.

```sh
ruca-host --listen 127.0.0.1:7700 --pairing-file /private/runtime.link --share-old-chat-inventory
ruca-remote --pairing-file /private/runtime.link cleanup-old-chats
```

The Ruca extension `ruca.cleanup.oldChats` takes no options. A sample result is `{"unregistered":1,"protected":7,"unknown":2}`. The host checks the original profile, session directory and chat database before and after the scan. Starting the host without the flag withdraws access. Mobile pairings, worktree cleanup grants and the chat disk-usage grant confer no access. Paths, chat IDs, reasons and chat text stay on the host.

Only older personal chats in the default managed worktree folder can count as unregistered. The scan checks workspace registrations, archive and recovery records, physical directory IDs, a one-hour grace period and worker ownership. A moved folder can still be outside the scan. The counts give no estimate of reclaimable bytes and confer no permission to remove chats. This command is separate from Orca’s deletion preview.

### Inspecting workspace cleanup

Choose every registered checkout that can appear in a cleanup scan or rule preview. A grant can name an archived linked checkout whose directory still exists. The owner can review it locally or publish the same read-only view to a paired runtime.

```sh
ruca-host --share-cleanup-worktree /work/project --share-cleanup-worktree /work/topic cleanup scan --all
ruca-host --share-cleanup-worktree /work/topic cleanup preview --rules review-rules.json
ruca-host --listen 127.0.0.1:7700 --pairing-file /private/runtime.link --share-cleanup-worktree /work/topic
ruca-remote --pairing-file /private/runtime.link cleanup-scan --all
ruca-remote --pairing-file /private/runtime.link cleanup-preview --rules review-rules.json
```

`workspaceCleanup.scan` returns `scannedAt`, `candidates` and `errors`. A broad suggestion scan considers archived checkouts idle for seven days and checkouts idle for thirty days. Use `--all` for the whole approved selection or `--worktree-id ID` for fresh Git evidence of a particular checkout. A targeted request overrides the broad scan's `--skip-git ID` hint. Primary checkouts and plain folders remain protected. Each query refreshes Ruca's recorded terminal and agent activity. Git activity uses the checkout's HEAD reflog and directory timestamps. Scan results include bounded, local Git and ignored-file evidence. The host compares ignored files against the primary checkout only when the primary is also shared. With a single grant it conservatively counts unique-looking ignored files in that checkout.

`workspaceCleanup.preview` returns `evaluatedAt` and `rows` with the applicable action or keep cause. Rules start disabled. A one-hour activity grace period follows a rule match. Current selection, pinned worktrees, live PTYs and agents, unsaved editor reports, dirty or ignored files, missing Git evidence and unpushed work can keep a checkout. A returned `delete` describes the rule decision. No files, branches or sessions are deleted. The read-only policy reports inactive archival as unavailable unless a matching archive grant is supplied. The headless classifier has local ancestry and identical-tree evidence. For rewritten branches it compares the current blob identities and modes at up to 64 changed paths. Provider-confirmed merges, automation and worker provenance, and detached GUI tab activity require separate data sources. Submodules or nested registrations that prevent complete inspection produce an unknown Git verdict.

The local owner can inspect the full rules JSON with `ruca --json cleanup rules`, set a complete rules object with `--file FILE`, or use `--repo PROJECT --file FILE` for a project override. `--repo PROJECT --off` disables that project. `--repo PROJECT --reset` restores inheritance. A preview's `--rules` overrides the global policy for that request only. Project overrides retain precedence.

`workspaceCleanup.reportUnsavedEditors` replaces the reporter's set of worktree IDs on its authenticated connection. Other reporters and sockets retain their own sets. An empty list clears that reporter, and disconnecting clears everything submitted on that socket. Pass `cleanup-preview --unsaved-worktree ID` to exercise this protection from the CLI. Mobile credentials cannot inspect or report cleanup state. Removing and re-registering the project invalidates its grant. The owner command checks the original catalog snapshot without modifying it.

### Archive inactive workspaces without removing files

Set the saved inactive rule to `enabled: true`, choose `action: "archive"` and
set `afterDays` in the owner policy. Each linked checkout needs both a
review grant and a separate approval for its exact current commit.

```sh
ruca-host --share-cleanup-worktree "$W" --allow-cleanup-archive "$W" "$HEAD" cleanup preview
ruca-host --share-cleanup-worktree "$W" --allow-cleanup-archive "$W" "$HEAD" cleanup run
```

A local run prints its result and exits. For remote operation, use the
same flags on a serving host. The built-in preview lists all shared
worktrees. Runs apply the saved policy to approved targets only.

```sh
ruca-host --pairing-file "$LINK" --share-cleanup-worktree "$W" --allow-cleanup-archive "$W" "$HEAD"
ruca-remote --pairing-file "$LINK" cleanup-preview
ruca-remote --pairing-file "$LINK" cleanup-run --request-id "$REQUEST"
ruca-remote --pairing-file "$LINK" cleanup-report
```

Use a new UUID for each run, reusing it only to recover the same result.
Pass `--unsaved-worktree ID` for any local editor buffers the host cannot
observe. A busy checkout, changed branch, uncommitted or at-risk files,
an active selection, a pin, a nested project or incomplete evidence prevents
archival. A delete decision appears as `deletion-not-authorized`. The host
rechecks the reviewed catalog and editor reports before saving all changes
together. Each successful grant can hide its worktree once per host process.
The process retains up to 128 run receipts and exposes its most recent one.
A restart requires new approvals. To restore visibility, use
`ruca worktree restore --worktree "$W"`. The branch and checkout stay on disk.

### Resuming an interrupted binary upload

Grant resumable creation on each active checkout that may receive a new file. The parent directory must already exist. The peer names a regular destination with visible path components. A separate virtual temporary name identifies the incoming bytes.

```sh
ruca-host --listen 127.0.0.1:7700 --pairing-file /private/runtime.link --resumable-upload-files /work/demo
ruca-remote --pairing-file /private/runtime.link upload-file --resumable --worktree /work/demo --path builds/report.bin --input ./report.bin
```

Repeat the same command after disconnecting. The CLI hashes the local input, authenticates the accepted prefix and continues at its verified offset. Its receipt includes the starting offset, final byte count and SHA-256. Use `--stage-bytes 65536` to send through that absolute offset and disconnect before publication. Remove that option to finish. An optional `--sha256` checks a known source digest. The usual `--ssh ssh://HOST` transport works with the destination's runtime offer.

The host implements `files.writeBase64Chunk` and `files.commitUpload`. Original calls identify a hidden sibling using the form `builds/.report.bin.orca-upload-NONCE`; the host allocates a private unnamed spool. A legacy stage belongs to its encrypted socket. The Ruca CLI uses `ruca.files.uploadProgress` and a separate proof derived locally from the pairing and exact source/destination. The host keeps a private stage or completed receipt for ten minutes after last use. Restarting the host discards these records. There are at most eight incoming files, 128 total records and 50 MiB per file; chunks carry up to 384 KiB of decoded bytes. An active checkout registration, its original directory and its parent must still match when the full verified payload is published exclusively. An existing destination is preserved. The replay of a prior commit checks the same published file identity and bytes. Mobile credentials cannot use this grant. Socket-only text edits and their disk-signature checks keep their own upload protocol.

To replace an existing binary, grant `--replace-upload-files /work/demo` on the host. Supply the SHA-256 of the destination as you last read it. The candidate input may have a different hash.

```sh
ruca-remote --pairing-file /private/runtime.link upload-file --resumable --worktree /work/demo --path builds/report.bin --input ./new-report.bin --replace-sha256 "$ORIGINAL_SHA256"
```

The original replacement temporary name is `builds/.report.bin.orca-save-NONCE`. The runtime RPC `files.replaceWithUpload` requires `bytesPrecondition.expectedSha256`. The host pins the original file at the first chunk and checks its identity, bytes and version during the guarded save. A changed or missing destination yields `diskConflict`. To restore a missing destination, the host must also grant `--resumable-upload-files` on that checkout and the client must specify `--allow-missing`. Regular-file, metadata-preservation and exclusive-creation checks apply to the final publication. On a Windows publication error, check the destination and any retained `.orca-create-stage-*` recovery directory before retrying.

## Project groups

Pass `--share-project-group GROUP_ID` to share a group's metadata and setup preview with paired desktops. Use `--edit-project-group GROUP_ID` to also allow changes to its name, color, collapsed state, ordering and hook settings. A group grant is tied to its catalog identity. The hook preview also pins the backing directory, so replacing it suspends hook reads. The host omits membership paths and parent IDs outside the selection.

```sh
ruca-remote --pairing-file LINK project-groups
ruca-remote --pairing-file LINK project-group-hooks GROUP_ID
ruca-remote --ssh HOST --pairing-file LINK project-group-update GROUP_ID --updates '{"isCollapsed":true}'
ruca-remote --pairing-file LINK project-group-update-many --mutations '[{"groupId":"GROUP_ID","updates":{"color":null}}]'
```

The original `projectGroup.list`, `projectGroup.checkHooks`, `projectGroup.update` and `projectGroup.updateMany` methods share the owner's catalog with the CLI. The entire batch is committed together. Hook inspection shows the effective YAML or locally configured setup command and the setup decision. Inspecting or editing a policy executes no script.

Use `--manage-project-group-tree GROUP_ID` to let a paired desktop list, create, update and delete groups in that subtree. New groups require a managed parent. An optional backing folder must already exist beneath the selected physical root, reached without symbolic links. Hook previews require a group selected when the host started. Deleting a subtree ungroups its projects and preserves their files. Repeating a deletion or selecting a group outside the managed tree returns `{"deleted":false}`.

```sh
ruca-remote --ssh HOST --pairing-file LINK project-group-create "Design" --parent-group-id GROUP_ID
ruca-remote --ssh HOST --pairing-file LINK project-group-delete CHILD_GROUP_ID
```

To move a project between editable groups or back to the root, select its registration with `--move-group-project PROJECT`. The move checks both the current group and the destination, and persists an optional fractional sidebar order. On this runtime pairing, `repo.show` and `repo.list` reflect the selected project's visible placement. Removing and re-registering a project expires that grant.

```sh
ruca-remote --ssh HOST --pairing-file LINK project-group-move PROJECT --group-id GROUP_ID --order 1.5
ruca-remote --ssh HOST --pairing-file LINK project-group-move PROJECT --ungroup
```

### Finding and registering nested Git checkouts over pairing or SSH

Grant `--scan-project-root /srv/projects` to expose checkout names. Grant `--import-project-root /srv/projects` to allow registration and grouping there. A runtime pairing can use either the direct connection or the destination's pinned OpenSSH connection.

```sh
ruca-remote --pairing-file ./destination.link --ssh ssh://builder project-group-scan-nested --path /srv/projects
ruca-remote --pairing-file ./destination.link --ssh ssh://builder project-group-import-nested --parent-path /srv/projects --mode group --group-name "Tools" --project-path /srv/projects/tools/editor --project-path /srv/projects/tools/parser
```

`projectGroup.scanNested` accepts `{path}` and reports `selectedPath`, `selectedPathKind`, candidates in `repos` with `path`, `displayName`, and `depth`, plus timing and truncation. The scan follows the original breadth-first depth-three traversal and 100-repository, 15-second limits. It reads directory-local `.gitignore` files, skips dependency/build and private credential directories, and stops at checkouts. A 20,000-entry and 512-pending-directory budget bounds wide trees. An unreadable, linked, or oversized ignore file excludes its subtree. A root accepts one scan or import at a time.

`projectGroup.importNested` accepts `{parentPath, groupName, projectPaths, mode}`. Use absolute paths from the current scan. The destination re-scans, validates each checkout through its directory handles, and records the accepted candidates in one catalog transaction. Results contain the original per-project statuses and counts. Repeating an import returns `already-known`. Group mode reuses folder-backed groups and groups siblings under their shared folder. Separate mode preserves existing memberships. Choosing a checkout whose primary working tree appears in the same scan resolves its primary project. External Git metadata, bare administrative stores, private profiles, and credential roots cannot authorize a registration. Existing memberships outside the granted hierarchy stay protected. Mobile credentials have no access.

### Managed worktree names

Run `ruca worktree create --repo /path/to/repo` to allocate a new linked Git checkout and branch under the profile's managed worktree directory, or in the folder chosen for the project with `ruca repo settings --repo /path/to/repo worktree-folder FOLDER`. An explicit `--name BRANCH` keeps the existing manual workflow, including `--path`, base and sparse preset selection. Manual names and workspace identity records keep their existing meaning.

Read reservations with `ruca worktree retired-names --repo /path/to/repo`. To share this list with a paired runtime, start the host with `--share-retired-worktree-names PROJECT` and use `ruca-remote --pairing-file /private/runtime.link worktree-retired-names --repo PROJECT`. The same command supports a configured SSH transport. The original `worktree.listRetiredNames` reply maps the project ID to explicit names and the number of fully exhausted consecutive tiers. The 552 normalized public name identifiers determine when a tier is exhausted. Tier two uses names such as `nautilus-2`; older compound retry names stay explicit.

Generated names are reserved before Git runs. Clean failures that leave neither a branch nor a destination release the name. A created or partially created checkout spends its name even after removal or a later project re-registration. If the creator dies unexpectedly, the reservation survives. Inspect the candidate branch and managed directory before retrying. A new automatic request uses another name. Projects sharing one managed parent also share reservations. Existing Git refs, current checkout basenames, managed directory entries and matching cwd records from this ruca profile inform selection. External provider home directories, other hosts, and old Orca catalogs require separate migration.

### Profile activity totals

`ruca --json stats` reports observed provider process launches, their completed runtime in milliseconds, confirmed pull or merge request creations, and the first recorded event. Start the host with `--share-activity-stats` to expose the four counters through `stats.summary` to paired desktops. Read them with `ruca-remote --pairing-file LINK --ssh HOST stats`. The profile stores hashes of the most recent 2,000 review URLs for deduplication. A provider still running contributes its duration when its supervisor exits normally. Recording begins when this version observes a provider start or review creation.

### Add a child PR to a GitHub stack via pairing

`ruca-host --pairing-file runtime.link --create-hosted-review-stacks /path/to/checkout` grants desktop-credential clients `hostedReview.createStacked` write access for that checkout. Repeat the flag for each worktree. At startup, the host verifies the configured direct GitHub.com origin, the repository-specific account, and the numeric repository ID. This flag requires GitHub access and a token for the selected account at startup. Mobile invitations and existing GitHub read access do not grant this write permission.

```sh
ruca-remote --pairing-file runtime.link hosted-review-create-stacked \
  --repo 'name:Project' --worktree /path/to/checkout \
  --base feature/base --head feature/api --title 'Add the query API' --use-template
```

You can continue to use the existing direct connection and fixed SSH options. A pull request must be open in the parent branch. The child must be on the currently checked-out branch of an approved checkout and must set up an upstream with the same name and publish it. A clean worktree is required when creating a new pull request. If any separate workspaces or Git submodules are registered under the chosen checkout, local state validation will be restricted. `--use-template` If the body is omitted, the existing GitHub template paths are verified from the published child commit. Links and private files in the work directory are not read as templates.

On success, you receive `number`, `url`, `stackNumber`, or `parentReview`. If registration is interrupted, `reason` and previously confirmed `createdReview` may be provided. If a response is lost, retry the same request to verify the existing PR or stack. After account changes, unregistration, or checkout replacement, you must reconfigure host permissions. Multi-step creation and GitLab MR chains are managed via the owner command `ruca review create-stack`. [GitHub Stacks API](https://docs.github.com/en/rest/pulls/stacks)

### Linear saved views

Start the host with `--share-linear-context WORKTREE` to let a paired desktop read the selected Linear issue in that registered checkout or folder. Run `ruca-remote linear-issues current --cwd /absolute/host/worktree/subdir` over direct or SSH transport. Use `--remote --terminal-handle UUID --worktree-id ID` when the caller’s working directory belongs to a different machine. A terminal must be running and bound to the approved checkout. A worktree ID alone cannot select an issue. A local directory fallback is available for a missing terminal only when no worktree ID was supplied.

The result contains the normalized issue identifier, organization URL key, worktree ID and worktree path. Folder results use the persistent `folder:ID` workspace key. A folder can also supply a Linear workspace UUID through a matching saved attachment. The host omits that UUID if absent or inconsistent. With several selected Linear issues, the one selected first is used until the owner deselects or removes it. The read uses the local catalog without contacting Linear, saving account backfills or granting issue, terminal or filesystem access.

Register a Linear account with `ruca account set linear team --token-env TEAM_LINEAR_KEY`. Start `ruca-host` with `--share-linear-views team` to let paired desktops read saved issue and project views and their contents. At startup the host verifies the viewer and organization at the Linear API. Each page must identify the same viewer and organization. Changing the account's credential variable or removing the named account revokes the grant.

Use `ruca-remote linear-views list issue --environment lab` for summaries. Each row includes its organization UUID in `workspaceId`. Use `linear-views show issue VIEW_UUID --workspace ORGANIZATION_UUID`, `linear-views issues VIEW_UUID --workspace ORGANIZATION_UUID` or `linear-views projects VIEW_UUID --workspace ORGANIZATION_UUID` for a specific view. Issue reads follow cursors in pages of 50, up to 216 issues. Project and view lists return up to 50 rows per organization. With multiple shared accounts, `--workspace all` lists results for every shared organization and reports individual provider failures. Omitting the selector uses the shared account selected in the profile, or the only shared account. Mobile credentials have no access to these methods.

The separate `--share-linear-status ACCOUNT` grant shares the cached viewer display name, organization name and UUID. `ruca-remote linear-status` lists those organizations. `ruca-remote linear-test-connection --workspace ORGANIZATION_UUID` checks the live viewer with the named credential and refreshes its display metadata. These commands omit email addresses and environment variable names. If the provider returns a different viewer or organization, the host rejects the check.

Use `--select-linear-workspace ACCOUNT` to permit selecting that account as the active Linear workspace in this profile. The grant includes its status. `ruca-remote linear-select-workspace ORGANIZATION_UUID` selects it, and `linear-select-workspace all` selects the aggregate view while retaining the active account. The latter requires approval for every named Linear account in the profile. The owner can use `ruca account select linear --all` locally. Removing and re-registering a name or changing its credential reference invalidates existing grants.

Grant `--share-linear-issues ACCOUNT` to allow desktop reads of the organization's issue directory. Run `ruca-remote linear-issues show TEAM-42 --workspace ORG_UUID` for the issue details and up to 25 children. Use `linear-issues search TERM --workspace all` for results across shared organizations, or add `--agent` for a compact response with totals when available. A search in one organization preserves its relevance ranking. Aggregate and agent searches return the most recently updated matches first. Description text is returned as stored in Linear. List assigned, created, completed or all issues with `linear-issues list --filter assigned --workspace ORG_UUID`. Use `--attribute-filter` for workflow states, priorities, labels and assignees in one organization. Use `linear-issues list --agent --team KEY` to return compact summaries for a team, with an optional `--limit`. Omitting the agent limit follows pages until the directory or the host's response budget is reached. Use `linear-issues query --team APP --state open --assignee me --limit 10` for `linear.mcpListIssues`: filter by cycle, label, project, release, parent, priority, creation or modification date, and optionally include archived issues. To continue a single-organization result, pass the returned `meta.nextCursor` through `--cursor`. A cursor carries its original workspace and is rejected against a different or aggregate workspace. The host also accepts this filter shape on the original `linear.listIssues` method.

To share comment text, start the host with `--share-linear-comments ACCOUNT` and run `ruca-remote linear-issues comments TEAM-42 --workspace ORG_UUID`. The original `linear.issueComments` response includes the latest 50 comments in chronological order, with author display names and avatar URLs when available. Linear can supply one-hour URLs for embedded files. A missing issue produces an empty list. A provider failure or changed account identity produces an error.

Grant `--share-linear-projects ACCOUNT` to let a paired desktop browse projects and their issues in one organization. Run `ruca-remote linear-projects list --query TERM --workspace all` to search the shared organizations. Use `linear-projects show PROJECT_ID --workspace ORG_UUID` for milestones, resources and the latest update, or `linear-projects issues PROJECT_ID --workspace ORG_UUID --limit 100` for issue pages. Both commands accept the project UUID or slug ID. The host verifies the organization, viewer and selected project on each page.

The independent `--share-linear-teams ACCOUNT` grant exposes the organization's teams, workflow states, issue labels and member directory, including members' email addresses. List teams with `ruca-remote linear-teams list --workspace all` or choose one organization by UUID. Use `linear-teams states TEAM_UUID`, `labels TEAM_UUID` or `members TEAM_UUID` with the same workspace selector for a specific team. The host follows pagination, verifies the selected viewer and team on each page, sorts states by position and omits label groups. A directory larger than the RPC size limit returns an error.

For agent-facing results, use `linear-teams --agent list --workspace all` or `linear-teams --agent members TEAM_KEY --workspace ORG_UUID`. A lookup by ID or key searches the approved organizations when the workspace is omitted and reports an ambiguous key. Member summaries contain the display name and avatar. Use `linear-projects list --agent` to read project summaries across pages. An explicit limit applies to the combined result. The response includes per-organization errors, a returned count and a truncation flag.

### Update an owner's installed agent CLI

Start the host with one flag per installation. A check runs the selected executable's version probe and compares it with the provider's public release metadata. The update grant also permits a paired desktop to request that installation's fixed self-update command.

```sh
ruca-host --identity-file /private/ruca/host.db --pairing-file /private/ruca/runtime.link \
  --share-agent-cli hermes=/home/me/.local/bin/hermes \
  --allow-agent-cli-update codex=/home/me/.local/bin/codex
ruca-remote --pairing-file /private/ruca/runtime.link agent-cli-update check --agent codex --agent hermes
ruca-remote --pairing-file /private/ruca/runtime.link agent-cli-update subscribe
ruca-remote --pairing-file /private/ruca/runtime.link agent-cli-update run codex
```

Use the normal `--ssh ALIAS` or `--wsl DISTRO` route to reach another paired runtime. A subscription emits `{"agent":null}` on connection, then `{"agent":"codex"}` or another selected provider when its request finishes. Use `--events N` to exit after N completions. Checks without a provider list cover Claude and Codex. The host ignores unknown providers in checks. Mobile credentials receive a permission error.

Supported providers are Claude, Codex, Grok, OpenCode, OpenCode 2, OMP, Copilot, Kimi, Cursor, Hermes, Goose, Auggie, Kilo, MiMo Code, Qwen Code, Devin and CodeBuddy. The host reads npm, GitHub Releases, the ACP Registry or Claude's configured stable/latest channel. It caches release responses for one hour and returns model version requirements for Claude and Codex when applicable. Hermes, Devin and Auggie require a manual update. Older Codex (before 0.126.0), Qwen (before 0.20.0) and Kimi (before 2.0.0) also return manual instructions. Recognized provider-managed Homebrew and WinGet installations can report the package manager's command.

Choose an absolute installed executable outside the Ruca profile and worktrees enabled for file writes or branch switching. The installation and ancestors must be protected from writes by other accounts. Windows requires an executable inside the owner's user profile. Ruca invokes only the provider's built-in update arguments and verifies the resulting version. Failed commands return a bounded diagnostic. The provider's raw console output stays on the host. The child receives its owner home and a search path containing its installation directory and system utilities. An updater that needs another helper on PATH may need to be run manually. Restart with a fresh explicit grant if the program moves, is replaced externally or exits unsuccessfully. Stopping the host retires its grants. A provider release lookup must succeed before the host starts a self-update.

### Read a Git worktree's parent and children

Set a parent on the host with `ruca worktree set-parent --worktree /checkouts/child --parent /checkouts/main`. The existing `ruca worktree lineage --repo /checkouts/main` shows child and parent paths. Use `ruca --json worktree lineage-list --repo /checkouts/main` for the runtime's instance IDs, recording time in Unix milliseconds and the explicit CLI selection that created the relationship. Setting the same parent again preserves these values. Use `--clear` in place of `--parent PATH` to remove the relationship.

```sh
ruca-host --pairing-file /private/hub.link --share-worktree-lineage /checkouts/main --share-worktree-lineage /checkouts/child
ruca-remote --pairing-file /private/hub.link worktree-lineage-list
ruca-remote --environment my-ssh-gateway worktree-lineage-list
```

The parameterless `worktree.lineageList` returns two maps for the same edges. Look up a child by its `worktree.show` ID in `lineage`, or by `worktree:<id>` in `workspaceLineage`. Each end has an instance ID that matches the corresponding catalog row. The host includes an edge when both Git worktrees are active and granted. Archiving a checkout hides the edge. Replacing a checkout or its Git administration directory invalidates its recorded instance. Removing and adding the same repository revokes the old grant.

An older profile can contain only parent paths. Those paths remain available in the owner's existing command. Run `set-parent` again to bind both current checkouts and record when you confirmed them. This operation uses the primary repository's ordinary `.git` directory, Git's linked-checkout pointer and backpointer, and filesystem creation times and identities. Checkouts with a separately located primary Git directory or unsupported filesystem creation times retain the path-only relationship. The installation ID identifies this Ruca profile and persists across host restarts. Cross-store lineage remains empty. Folder ancestry, external stores and caller-parent inference use separate Orca contracts. [Orca workspace RPC](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/runtime/rpc/methods/workspaces/worktree.ts) · [Orca lineage records](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/worktree/lineage-types.ts)

### Pairing a single PR/MR creation and preview

After selecting a GitHub or GitLab account for the same registration check-out, assign the required permissions to each host. If a connected worktree instead of the remote repository path has been approved, specify that worktree in remote commands as well.

```sh
ruca-host --listen 127.0.0.1:47651 --pairing-file runtime.link \
  --share-hosted-review-eligibility /work/topic --create-hosted-reviews /work/topic
ruca-remote --pairing-file runtime.link hosted-review-eligibility \
  --repo /work/project --worktree /work/topic --branch feature
ruca-remote --environment my-ssh hosted-review-create \
  --repo /work/project --worktree /work/topic --provider gitlab --base main \
  --title 'Add a feature' --draft --use-template
```

`hostedReview.getCreationEligibility` returns the branch and base target, existing review summary, creation eligibility, reason for interruption, and next action. It retains `reviewLookupOutcome: unavailable` if remote branch retrieval fails. A new PR/MR must be created only when the checkout is clean and the current branch is published on the same repository's `origin`. Owners of GitHub Enterprise Server and GitLab Self-Managed are queried within the same instance scope. The integration API is limited to the two providers.

`hostedReview.create` returns `already_exists` along with the number and URL if an existing review exists. If the result after a POST request cannot be confirmed, it returns `unknown_completion` and does not automatically retry. Subsequently, upon re-request, it first checks the provider's current status. The body can be specified as `--body-file` or `--body`, and `--use-template` reads only regular files from approved HEAD commits. Desktop credentials bind to selected repository, account, origin, and checkout permissions, while mobile credentials and stack creation permissions for multiple PRs are separate.

### Resolve a caller's Git parent

Publish the actual checkout once with `ruca worktree publish-caller-identity --worktree /checkouts/main`. From a directory in that worktree, run `ruca --json worktree resolve-caller-parent --repo /checkouts/main`. The owner command uses the active registered Git root, the optional `RUCA_WORKSPACE_ID` or `RUCA_WORKTREE_ID`, and the optional `RUCA_TERMINAL_HANDLE`. It reports the confirmed parent and how it was inferred, or a reason when it cannot confirm one.

```sh
ruca-host --pairing-file /private/hub.link --resolve-worktree-parent /checkouts/main --share-terminals /checkouts/main
ruca-remote --pairing-file /private/hub.link worktree-resolve-caller-parent --env-parent-workspace /checkouts/main
ruca-remote --environment my-ssh-gateway worktree-resolve-caller-parent --caller-terminal-handle SESSION_UUID
```

Each `--resolve-worktree-parent` publishes and grants one active Git checkout. `worktree.resolveCallerParent` reads those published identities. The paired command takes explicit caller-host selectors. Use an exact path, `path:<path>`, worktree ID, `id:<id>` or `worktree:<id>`. An environment workspace takes precedence when it agrees with a live terminal. Conflicting strong contexts produce a reason. A valid cwd selector is the fallback, and an ambiguous cwd produces a reason if the fallback would be used. The peer needs `--share-terminals` on the same checkout to use a terminal handle. Terminal inference requires an interactive session launched in the published checkout after publication. Its recorded Git instance and launch directory must still match. New interactive sessions set `RUCA_TERMINAL_HANDLE` for their children.

The returned parent reference contains the local profile's published `installationId`, `workspaceKey` and physical checkout's `instanceId`. This lookup leaves the catalog and ancestry unchanged. Ruca supports Git worktrees and local interactive terminal records here. GUI windows, folder parents, orchestration task lookup and recording a child in another store require separate contracts. Notes containing an orchestration task reference produce a reason because a task could identify a different parent. Read a captured environment or cwd hint as evidence for selecting an already authorized checkout. The SSH and direct peer control the hints sent to their selected runtime. [Orca caller-parent RPC](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/runtime/rpc/methods/workspaces/worktree.ts) · [Orca parent resolution](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/runtime/workspaces/lineage/runtime-worktree-lineage-resolution.ts)

### Hosting review connected to branch

```sh
ruca-host --listen 127.0.0.1:47651 --pairing-file runtime.link \
  --share-hosted-review-branches /work/project
ruca-remote --environment my-ssh hosted-review-for-branch \
  --repo /work/project --branch feature --report-read-outcome
```

`hostedReview.forBranch`'s default result is either a review detail or JSON `null`. `--report-read-outcome` returns `readOutcome` indicating whether the actual provider is queried, which is based on `review`. This query only includes local branches of the owner's allowed primary projects. GitHub uses the check aggregates from the PR's HEAD, GitLab uses the pipeline and merge status of the MR, and a selected self-hosted instance is handled similarly.

To read a PR·MR directly set in a registered fork with `upstream`, specify both the original project and the fork in `--share-hosted-review-branches` and select the same provider account name for both. Verify the parent project number reported by the provider, the original and target project numbers of the review, and the branch. The response does not include the review body or comments from other projects.

Basic queries only share results when requests overlap. The owner may reuse a successful query up to 900 seconds, unless a review or active branch is present, in which case the limit is reduced to 60 seconds. During this period, external state changes may be delayed in display. Project access is revalidated whenever reading from cache. `--hosted-review-branch-cache-seconds N` bypasses expiration waiting, while `--force` initiates a new request after an ongoing query, and `--user-refresh` submits a new request after an ongoing query. Unverified provider errors are returned as errors.

When GitHub exposes its merge-policy GraphQL fields, the response also includes review decisions and auto-merge settings. GitLab distinguishes pending manual pipelines from manual pipelines that already permit merging. If an implicitly resolved merged review differs from the local HEAD, Ruca checks whether the commit is in that PR or MR. The query returns an error when the GitHub PR commit limit prevents it from confirming absence. To inspect a detached HEAD review by explicit number, the approved primary checkout commit must match the review HEAD. [GitHub PR commits](https://docs.github.com/en/rest/pulls/pulls#list-commits-on-a-pull-request) · [GitLab MR API](https://docs.gitlab.com/api/merge_requests/)

### GitHub CLI account binding

Start the host with `--share-github-accounts PROJECT HOST GH_EXECUTABLE` to share login metadata for the GitHub host used by a registered project's direct `origin`. Supply the absolute path to the installed `gh` executable. Run `ruca-remote github-bindable-accounts PROJECT` to see logins, the active account and token scopes. `--refresh-capability` probes the installed CLI's support for per-user credentials again.

`ruca-remote github-validate-account PROJECT HOST USER` checks that a stored login is available to that CLI. The response contains the host and login. The host discards the token command's output. Environment-token accounts appear in the inventory with `source` set to `env`. Changing the registered origin, replacing the executable or re-registering the project requires a new grant.

### Create a Git worktree with a parent

From a registered checkout, `ruca worktree create --name topic` creates the usual branch and records the enclosing checkout as the parent. An environment workspace or an independently confirmed interactive terminal can also supply the parent. `ruca --json worktree lineage-list --repo /checkouts/main` shows the child and parent instance IDs, source and confidence. The owner can select either `--parent-worktree /checkouts/main` for an explicit parent or `--no-parent` for an independent checkout. Omit `--name` to use the existing automatic name allocator. Explicit destinations, base refs and sparse presets retain their normal CLI options.

Only an active Git parent in the target repository qualifies. A conflicting environment and live terminal produce a warning and an independent checkout. When cwd is the remaining candidate and is ambiguous, choose an explicit parent before creating the checkout. A previously unbound, verifiable owner checkout is published during preparation. Separately stored primary Git directories or filesystems without the required physical identity can still create ordinary checkouts using `--no-parent`.

Git and the profile catalog commit independently. Ruca checks the original destination directory handle, new branch, starting commit and the parent's original Git instance before recording the edge and its metadata together. If a Git hook leaves a checkout or the parent changes during Git creation, inspect the branch and path identified in the error. A retry using that name or destination refuses to adopt the existing checkout. After inspection use `ruca worktree set-parent --worktree /existing/checkout --parent /confirmed/parent` to record your explicit decision. An automatic-name retry is a new allocation. A sparse-checkout error can follow Git creation and lineage recording. [Orca create inputs](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/workspaces/worktree-create-params.ts) · [Orca CLI creation](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/cli/workspaces/worktree.ts)

### A dedicated tmux team on macOS or Linux

Use an existing owner-controlled tmux installation (3.3 or newer) and one registered, active checkout. Create a private directory outside shared worktrees and a dedicated tmux server with no user configuration. Run the following in the selected checkout. The first command prints the real leader pane ID.

```sh
team_dir=$(mktemp -d)
tmux -f /dev/null -S "$team_dir/team.sock" new-session -d -P -F '#{pane_id}' -c "$PWD"
ruca-host --share-agent-team "$PWD" --agent-team-tmux /absolute/path/to/tmux \
  --agent-team-socket "$team_dir/team.sock" --agent-team-leader '%0' \
  --allow-agent-team-panes --pairing-file "$team_dir/runtime"
```

Replace `%0` with the printed pane ID. The chosen executable and its ancestors must be protected from other users' writes. With only the read grant, a runtime client can prepare a team and query its pane layout. The pane grant supports up to 15 additional panes. A separate `--agent-team-worker /absolute/path/to/claude` permits starting that executable with `--teammate-mode auto`. Text input goes to passive, team-created `cat` panes. Teammate pane capture returns at most 64 KiB of visible screen text. The existing leader’s input and transcript stay private.

Run the client from its own private directory. Add `--ssh ALIAS` before `agent-teams prepare` for a pinned OpenSSH route. The client remembers the host key and pairing-file path. Each later shim call authenticates with the saved route.

```sh
client_dir=$(mktemp -d)
ruca-remote --pairing-file /path/to/runtime agent-teams prepare --pane-key '%0' --directory "$client_dir"
ruca-remote agent-teams install-shim --directory "$client_dir"
ruca-remote agent-teams tmux --directory "$client_dir" -- list-panes -F '#{pane_id}'
ruca-remote agent-teams launch --directory "$client_dir" --claude /absolute/path/to/claude
```

The shim installs inside that directory. Keep its private `team.json` and pairing file owner-readable. A server restart, a foreign pane or a removed/re-registered checkout invalidates the team. Start a fresh host and prepare a new client directory after replacing the tmux server. Mobile and native Windows hosts do not expose this grant. The headless launcher uses the selected client installation's existing authentication. Arbitrary worker startup commands, credential provisioning and Electron pane layout are outside its scope.

### Let a paired desktop create one approved local Git checkout

On macOS or Linux, the owner can grant a specific project, branch name and complete local commit ID. The destination is the managed checkout directory selected by the host profile, or the folder chosen for the project. If the owner chooses another folder while the host runs, creation fails with `worktree_folder_changed` until the host is started again. For example, with `BASE` set to the full commit ID:

```sh
ruca-host --pairing-file /private/hub.link --allow-create-worktree /checkouts/main topic "$BASE" --resolve-worktree-parent /checkouts/main
ruca-remote --pairing-file /private/hub.link worktree-create --repo /checkouts/main --name topic --base-branch "$BASE" --parent-worktree /checkouts/main
```

Use the same subcommand with `--environment my-ssh-gateway` for an SSH host. Choose `--no-parent` to create an independent checkout. The existing caller-parent grant controls any environment, cwd or terminal parent selected on this runtime. A terminal additionally requires `--share-terminals`. File or lineage read grants alone cannot create a checkout. The result includes the worktree and any saved same-repository lineage in both runtime formats.

This headless `worktree.create` accepts ordinary local files, up to 128 MiB of expanded checkout contents and 16 MiB per blob. It checks the approved local commit and uses private Git configuration for checkout. A symlink, submodule, external filter or unsupported attribute setup requires the owner CLI. The peer cannot supply a destination, fetch, run a hook or agent, auto-activate, or select an existing branch. An approved creation can populate the branch once. A concurrent or later request that encounters an existing branch or destination returns an error and preserves it. If the host stops between publishing Git metadata and recording lineage, inspect the exact approved branch and managed directory before retrying. External orchestration, mobile mutation IDs and descriptive upstream CLI provenance are outside this contract. A basic original desktop CLI provenance request receives a warning in the result. [Orca worktree-create RPC](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/runtime/rpc/methods/workspaces/worktree.ts) · [Orca create result](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/worktree/catalog/runtime-worktree-contracts.ts)

### Permanently delete an explicitly selected file

The owner can grant a paired runtime one deletion of a regular file in an active registered checkout. Repeat the flag to approve up to sixteen files. At startup the host pins the directory, file identity, catalog registration and contents. The file may contain text or binary data, up to 50 MiB.

```sh
ruca-host --allow-delete-file /projects/demo build/example.bin --pairing-file /private/runtime
ruca-remote --pairing-file /private/runtime delete-file --worktree /projects/demo --path build/example.bin
```

Add `--ssh ALIAS` before `delete-file` for an OpenSSH-backed runtime. Add `--expected-signature sha256:HEX` to require a caller-selected SHA-256, or supply a text disk signature obtained from a read. A successful `files.delete` returns `{"ok":true}`. Repeating it while the name is absent also succeeds. The host rejects changed contents, replacements, nested registrations, hard links, symlinks and stale checkout registrations. Mobile pairings and directory trees cannot use this grant. The request's optional `recursive` boolean has no effect on an approved regular file.

On macOS and Linux, the private Ruca profile must be on the file's volume. The host moves the entry into an owner-only journal, verifies its identity and contents there, and unlinks the verified entry. After a conflict it attempts to put the entry back under the original name without replacing anything. An interrupted or conflicting restoration may leave `file-delete-recovery/OPERATION/entry` in the profile; `origin.json` identifies its original worktree and relative path. Inspect and recover that entry under an available name. Windows requests deletion on the verified open file handle. An existing external handle may delay physical removal until the last reader closes. The runtime operation is permanent.

A single PR in Bitbucket Cloud can be shared with three separate permissions. If you assign `--share-hosted-review-branches` to a registered project, you get `hosted-review-for-branch`; if you assign `--share-hosted-review-eligibility` or `--create-hosted-reviews` to checkout, you can use condition-based queries or creation commands. Direct pairing and SSH use the same parameter. `--linked-bitbucket-pr 42` explicitly verifies a specified PR. When searching by name, the most recently updated PR is selected, while merged PRs are omitted and closed PRs on the default branch are also omitted. If additional build status pages are unavailable or inaccessible, the total check count is omitted.

Fixes the API path to use Bitbucket project and workspace UUIDs. Verify the full Git commit IDs of source and destination branches published before and after creation, as well as the repository UUID of the newly created PR. The draft field is not sent in Bitbucket Cloud create requests. If the creation status is unclear after submitting a request to the provider, it can be rechecked. [Bitbucket PR API](https://developer.atlassian.com/cloud/bitbucket/rest/api-group-pullrequests/) · [Git refs](https://developer.atlassian.com/cloud/bitbucket/rest/api-group-refs/) · [Commit status](https://developer.atlassian.com/cloud/bitbucket/rest/api-group-commit-statuses/)

### Detach one clean managed checkout and keep recovery copies

The macOS or Linux owner first checks `ruca worktree preview-removal --worktree PATH`, then obtains the worktree's full HEAD and published instance UUID. To publish a previously unbound checkout use `ruca --json worktree publish-caller-identity --worktree PATH`. Start a removal grant with those exact values.

```sh
ruca-host --pairing-file /private/hub.link --allow-remove-worktree "$WORKTREE" "$HEAD" "$INSTANCE"
ruca-remote --pairing-file /private/hub.link worktree-rm --worktree "$WORKTREE"
ruca --json worktree removal-recovery --instance "$INSTANCE"
```

A named SSH environment accepts the same remote command. The `worktree.rm` response reports completion, the preserved branch and commit, and the recovery UUID. The original managed path and Git's active worktree registration are removed. Ruca keeps the working directory under the profile's `worktree-removals/INSTANCE/checkout` and the Git administration directory under the primary checkout's `.git/ruca-removed-worktrees/INSTANCE`. This operation retains disk usage. The inspection command shows their actual paths. A successfully completed grant can replay its original outcome while that host remains active.

The checkout must be a direct child of the profile's managed project directory or of a folder chosen for the project's worktrees, now or earlier, on the same disk as the profile. The registration, Git instance, branch and HEAD must still match. Ruca checks the index, tracked content, mode, staged changes, untracked and ignored files with isolated Git settings. An active or unresolved terminal, pinned or locked checkout, nested registration, dependent child or unsupported Git snapshot requires owner attention. Mobile credentials, force removal, branch deletion, nested removal, archive hooks and external Git filters are outside this path.

If the host stops after the recovery record is written, inspect it on the owner host. When the catalog still owns this exact instance, `ruca worktree removal-recovery --instance "$INSTANCE" --restore-interrupted` returns retained directories to their original free names. Another occupant at either path blocks restoration and both copies are retained. Inspect that occupant before retrying. Ruca journals its branch, HEAD and index locks before publishing them as hard links. The owner recovery command releases matching locks left by the stopped host, including a stop before the first directory move. A live removal blocks recovery. A lock acquired later by another Git writer stays in place. The owner report identifies each conventional lock as clear, held by this removal, or belonging to another writer. An interrupted record from an older host can lack witnesses and requires owner inspection before clearing any Git lock. When the catalog shows completion, the branch and both recovery directories are available for owner inspection. [Orca removal RPC](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/runtime/rpc/methods/workspaces/worktree.ts) · [Orca CLI removal request](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/cli/workspaces/worktree-removal-request.ts)

Gitea's single PR permissions and direct/SSH commands are the same as Bitbucket. `--linked-gitea-pr 42` is the connection number after finding the current branch in descending order of recent updates. If results cannot be confirmed within Gitea's maximum 5 pages (250 PRs), the pre-creation status check fails. The status uses Gitea's aggregated commit status and the PR's `merged`, `state`, `draft`, `mergeable` responses. If `--draft` is specified as in the original, a POST request sends `draft: true`. Depending on the Gitea version, this field may be ignored, so the actual displayed status follows the query result. Since the provider's PR write API uses repository names, verify the write-before numeric ID, both repository IDs, branch, commit, and the queried PR number prior to writing. [Gitea PR API type ](https://github.com/go-gitea/gitea/blob/main/modules/structs/pull.go)

1. Azure DevOps allows querying a single PR by repository and worktree, with conditional queries and creation permissions approved separately. Each command fixes the project and repository GUID returned by the server from the specified HTTPS organization or Server collection. It retrieves the most recent 10 PRs from the full branch state, prioritizing statuses other than abandoned, and displays closed PRs on the default branch by specifying a connection number; `--linked-azure-devops-pr 42` can be used. If the PR status is empty, it queries the exact head commit's status. If a continuous token exists or if one query fails, the full check is omitted. Since POST creation requests are not resent, when a response is lost, the next request first queries the existing PR. [Azure Git refs](https://learn.microsoft.com/en-us/rest/api/azure/devops/git/refs/list?view=azure-devops-rest-7.1)

Approve `--share-gitlab-work-items PROJECT` for the registered primary checkout to share GitLab issue and MR cards. `ruca-remote --environment my-ssh gitlab-work-item-by-path --repo PROJECT --host gitlab.com --path group/project --kind issue --iid 7` returns cards from the specified project only. To expose bodies, comments, diffs, and pipelines, grant `--share-gitlab-work-item-details PROJECT`. Read them with `gitlab-work-item-details --repo PROJECT --kind mr --iid 12`. Use `--skip-review-details` to omit diffs, reviewers, and approval rules. The `--mark-viewer-comments false` option skips looking up the current user. The supplied host and project path must match the registered origin and account. Requests use the project ID returned by the server and do not follow child pipelines in other projects. A successful read verifies web URLs and IIDs for the selected project’s reviews and issues.

### Upload a local folder through a runtime pairing

On the host, grant directory creation and resumable file uploads to the same registered worktree. On the client, select a local source folder and an exact new destination under an existing parent in that worktree.

```sh
ruca-host --pairing-file /private/runtime.link \
  --create-files /projects/app --resumable-upload-files /projects/app
ruca-remote --pairing-file /private/client.link upload-folder \
  --worktree /projects/app --path assets/mockups --input /home/me/mockups
```

The same command accepts the usual global `--ssh` or saved `--environment` option. It uses an encrypted runtime connection for directory creation, chunk uploads and exclusive publication of each file. Local paths and pairing credentials stay on the client. Directory names, file names, lengths, digests and content of the selected folder go to the host. The capability is `ruca.files.folderUpload.v1`.

If a connection drops, repeat the command with the same pairing, local source and destination. To split an import intentionally, add `--stop-after N` for the first invocation and omit it on retry. The client binds the operation to the source directory and its manifest. The host remembers the identity of each directory it actually created and compares the accepted prefix or the published file with the client digest. A pre-existing root, changed source, replaced directory or conflicting file stops the transfer. Output identifies acknowledged entries and the path at which a partial transfer stopped. A lost reply can leave one additional acknowledged-on-retry entry on disk. On a partial transfer the host keeps the files it published. There is no automatic recursive deletion.

A final pass rechecks the local tree and every remote directory and file. Restarting the host or allowing its ten-minute receipts to expire ends the resume window. Choose a fresh destination or inspect previously published data. This command selects one exact destination without automatic sibling renaming. It accepts 120 entries including the root, up to 30 nested local levels and 32 levels at the destination, 50 MiB per file and 512 MiB total. Hidden files, links, special files, protected paths and multiple-link files are refused before uploading. On Windows the protected Ruca profile and the destination must be on the same volume. Mobile pairings cannot upload folders.

Assigns `--resolve-gitlab-discussions PROJECT` to the host-registered primary checkout to resolve or reopen a GitLab MR discussion. This can be used with both GitLab.com and self-hosted GitLab under the same account.

```sh
ruca-remote --environment my-ssh gitlab-resolve-mr-discussion --repo PROJECT --iid 12 --discussion-id THREAD_ID --resolved true
ruca-remote --pairing-file runtime.json gitlab-resolve-mr-discussion --repo PROJECT --iid 12 --discussion-id THREAD_ID --resolved false
```

This permission is usable only with desktop authentication and does not return comment bodies. The owner CLI returns `ruca gitlab --worktree PROJECT mr resolve 12 THREAD_ID` for confirmed discussion objects. When reopening, append `--unresolve`. GitLab verifies the project, MR, HEAD, and note identifier along with the resolution status of the discussion. If the desired state is already achieved, omit the write operation; if the write response is lost, verify the read state instead. The GitLab API does not provide a feature to bundle discussion updates and MR HEAD verification into a single atomic operation. When modifications are made in GitLab, the latest state must be read again. [GitLab Discussions API](https://docs.gitlab.com/api/discussions/#resolve-a-merge-request-thread)

The GitLab editor's selection list is approved based on purpose.

| Host options | Remote command | Return value |
|---|---|---|
| `--share-gitlab-labels PROJECT` | `gitlab-list-labels --repo PROJECT` | Label name of the selected project |
| `--share-gitlab-assignable-users PROJECT` | `gitlab-list-assignable-users --repo PROJECT` | Direct and inherited member's ID, username, display name, avatar, status |

Both commands can be used in desktop pairing and SSH environments. The host verifies the same account, origin, and project ID, and returns only the results after fully inspecting the page. In case of provider lookup failures or incomplete pages, the result is an empty array, similar to the original RPC. Each query processes up to 1,000 items and 4 MiB of original JSON. Owners can verify the list using `ruca gitlab --worktree PROJECT labels --picker` and `ruca gitlab --worktree PROJECT assignable-users --inherited`.

To change the reviewer on a GitLab MR, you must approve it from the host using `--update-gitlab-mr-reviewers PROJECT`. The same command is used for direct connections and SSH environments.

```sh
ruca-remote --environment my-ssh gitlab-update-mr-reviewers --repo PROJECT --iid 12 --reviewer 31 --reviewer 44
ruca-remote --environment my-ssh gitlab-update-mr-reviewers --repo PROJECT --iid 12 --clear
```

This operation replaces the entire reviewer list. It reads the MR HEAD and current reviewers using the approved account and numeric project ID, then verifies that each newly added ID is a direct or inherited member of that project. An identical list is not resubmitted. If the write response is interrupted, Ruca reads the MR again to check whether the change took effect. A successful response includes only the verified reviewer display fields. Reload the list if the current reviewers or MR state changes during preflight. The GitLab reviewer assignment API has no atomic conditional update on the HEAD or reviewers. Owners can use the same checks with `ruca gitlab --worktree PROJECT mr reviewers 12 --reviewer 31` or `--clear`. [GitLab merge requests API](https://docs.gitlab.com/api/merge_requests/#update-mr)

### Physically archive and restore one shared checkout

On macOS and Linux the host owner can permit each action for one managed Git checkout. Obtain the original checkout UUID with `ruca --json worktree publish-caller-identity --worktree "$WORKTREE"` before archiving. Use the registered primary project path, the managed checkout path and the full current commit of its local branch.

```sh
ruca-host --identity-file "$IDENTITY" --pairing-file "$LINK" \
  --allow-archive-worktree "$REPO" "$WORKTREE" "$HEAD" "$INSTANCE" \
  --allow-restore-worktree "$REPO" "$WORKTREE" "$HEAD" "$INSTANCE"
ruca-remote --pairing-file "$LINK" worktree-archive --worktree "$WORKTREE"
ruca-remote --pairing-file "$LINK" worktree-restore --worktree "$WORKTREE"
```

A desktop peer can use either command over a direct connection or the configured `--ssh` route. Each startup option grants only its own action. The original `worktree.archive` reply identifies the preserved branch and path. The `worktree.restore` reply contains the recreated worktree, its selected metadata and its new physical UUID. It omits relationships to other checkouts. Requests select the exact path or runtime worktree ID and can include `hostId: "local"`. Restoration accepts an omitted setup decision or `setupDecision: "skip"`. Project scripts are disabled.

Archiving requires a clean, idle checkout. A changed branch tip, occupied destination or another checkout holding the branch blocks the relevant operation. The owner can examine `ruca --json worktree archive-status --repo "$REPO" --worktree "$WORKTREE"`. After restarting the host, the restore option accepts the missing original path and original UUID. If the preserved branch moved, review and grant its new full commit. After successful restoration a new archive requires approval of the new UUID. Repeating the same restore returns the existing approved checkout while its identity and branch still match.

The login verified with `github.listBindableAccounts` and `github.validateAccountBinding` is linked to the project's owner's `ruca account set github NAME --github-login LOGIN --gh /absolute/path/to/gh --github-host HOST` and `ruca account select github NAME --repo PROJECT` as a project default account. Newly approved GitHub RPCs such as checks, issues, and project fields for that project are requested under the same account. A GitHub CLI login that is selected for all projects, or only active in the GitHub CLI, is not used for paired devices. The bound GitHub CLI queries the credentials of the explicitly specified host and login each time, thus does not transition to tokens of other active accounts or surrounding environments.

### Save worktree display order

On the host, repeat `--allow-order-worktree WORKTREE_PATH` for each active Git worktree that a paired desktop can reorder. Run `ruca-remote --pairing-file "$LINK" worktree-order --id "$FIRST_ID" --id "$SECOND_ID"`, optionally adding the usual `--ssh` connection option before the command. Use the complete runtime IDs from `worktree.list` in the desired first-to-last order. The owner can run `ruca --json worktree reorder --worktree "$FIRST_PATH" --worktree "$SECOND_PATH"`.

The original `worktree.persistSortOrder` accepts `orderedIds` and optionally a parallel `hostIds` array. Ruca serves the current local host. Foreign host IDs, unshared or archived rows, replaced checkouts and obsolete registrations are skipped. IDs are considered only on first occurrence. A mismatched host array length uses the local registration, as in Orca's unique-owner fallback. Requests and grants are limited to 256 entries. The response is `{"updated": N}`, counting changed rows. Replaying an unchanged order returns zero.

One catalog commit saves the approved ranks together, including when the list spans local Git projects. Larger runtime ranks appear first. Existing compatible ranks remain fixed where possible. A tight gap triggers new integral ranks. Owner numeric `worktree metadata --order` continues to sort smaller manual numbers first. A first bulk save gives each selected row a runtime rank; setting an explicit numeric order on a row returns it to manual ordering. The local profile stores the result across restarts. Cross-machine duplicate registrations, WSL project moves and Electron change notifications are outside this headless contract. [Original worktree order RPC](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/runtime/workspaces/workspace-metadata.ts)

Allow repeating `--edit-github-login PROJECT ACCOUNT_PROFILE` to approve an account for changing the default GitHub login for a project. Each profile must be pre-registered with the GitHub host and installed `gh` of the project's owner.

```sh
ruca-host --edit-github-login /work/project alice --edit-github-login /work/project builder
ruca-remote --environment my-ssh repo-github-login --repo /work/project --host github.com --user Builder
ruca-remote --environment my-ssh repo-github-login --repo /work/project --clear
```

This permission allows only the original `repo.update`'s `updates.ghAccount`. Upon revocation, the project's explicit login is removed and it inherits the owner's default credentials. You cannot assign this permission to any other project, mobile, environment variable credentials, or project-specific accounts outside of the approval list. The request is rejected if the owner changes their selection or profile during validation. To share GitHub data with a new login, you must re-enable the data permission for that account.

### Edit a selected Git checkout's annotations

Start `ruca-host` with `--edit-worktree-metadata WORKTREE_PATH` for each active Git checkout an authenticated desktop can annotate. The owner can already read and edit the same fields with `ruca worktree metadata`. A paired client can use a registered worktree ID or the exact shared path.

```sh
ruca-remote --pairing-file "$LINK" worktree-set --worktree "$WORKTREE" \
  --display-name "Review" --comment "Ready for review" --pinned true --unread false
ruca-remote --pairing-file "$LINK" --ssh "$TARGET" worktree-set \
  --worktree "$WORKTREE" --display-name "" --comment ""
```

Omit a field to retain it. The original `worktree.set` parameters supported here are `displayName`, `comment`, `isPinned` and `isUnread`. An empty label restores the checkout's automatic name, and an empty comment clears its note. Pinning a worktree in the sidebar is independent of naming it. Marking it read changes the unread flag only. Names are limited to 128 single-line characters and comments to 64 KiB. A request with only a selector returns the current row. Its `worktree` result includes the selected row's annotations and omits other checkouts' relationships.

All fields in a request commit together. Concurrent edits to different fields merge, and the last committed write to the same field wins. Replaying unchanged values leaves the catalog untouched. An archived, replaced or re-registered checkout loses its original grant while unavailable. Fields for provider links, parent changes, physical archive, sparse checkout, activity clocks and notification acknowledgements have separate contracts and are refused by this endpoint. Plain-folder metadata uses the folder workspace API. [Orca worktree metadata handler](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/runtime/rpc/methods/workspaces/worktree-set-method.ts)

`--share-gitlab-issue-list PROJECT`, `--share-gitlab-mr-list PROJECT`, `--share-gitlab-work-item-list PROJECT` grant access to the original `gitlab.listIssues`, `gitlab.listMRs`, `gitlab.listWorkItems` respectively based on the desktop credentials of the project. For example, you can read review requests for the selected account using `ruca-remote --environment my-ssh gitlab-list-mrs --repo PROJECT --involvement reviewing --page 2 --per-page 10`. `gitlab-list-issues --repo PROJECT --assignee @me --limit 10` returns the locally registered repository ID, while `gitlab-list-work-items --repo PROJECT --query '#7'` returns a fixed GitLab project path and item ID. The search term in the integration list, `#7`, applies as an IID filter to issues and as plain text to merge requests. All three lists return only work cards, excluding the body and comments. A new host approval is required after changing project registration, remote settings, or account selection.

### Change a Linear issue's workflow state

Start the host with `--allow-linear-state ACCOUNT ISSUE_UUID`. A paired desktop can run `ruca-remote linear-issues set-state ISSUE_UUID --workspace ORGANIZATION_UUID --to "In Review"` over a direct or SSH connection. Use a state ID, its name, or a lifecycle type such as `started`. Matching is case-insensitive. Exact IDs and names take precedence. When several states have the requested type, ruca uses the first in the team's workflow order. The host checks the selected organization, viewer, issue and team, returns the previous state and avoids writing when the issue is already in the target state. If the update response is lost, it reads the issue again to confirm the change. Concurrent changes follow Linear's ordering.

### Post a Linear issue comment

Grant `--allow-linear-comment ACCOUNT ISSUE_UUID` for one issue using the host's named Linear account. A paired desktop can post with `ruca-remote linear-issues add-comment ISSUE_UUID --workspace ORGANIZATION_UUID --body "Ready for review" --write-id COMMENT_UUID`. Supply a new version 4 UUID for a new comment and reuse it for retries. If omitted, the CLI prints the generated write ID to stderr before sending. Add `--reply-to COMMENT_UUID` to reply in the same thread, including when the selected comment is a reply. The host checks the organization, viewer, issue and parent before writing. A repeated write ID must match the original issue, author, parent and body. When the provider's response is lost, ruca reads the same ID before reporting the outcome. The simple `linear.addIssueComment` RPC is available with `--legacy`; inspect the issue after an unconfirmed legacy call.

With both `--allow-linear-comment ACCOUNT ISSUE_UUID` and `--share-linear-context WORKTREE`, use `ruca-remote linear-issues add-comment --current --cwd /absolute/host/worktree --workspace ORGANIZATION_UUID --body "Ready for review" --write-id COMMENT_UUID`. The host checks the selected issue, organization and viewer against the comment grant and addresses the write by issue UUID. A retry with the same comment UUID returns the existing matching comment.

To change the issue currently selected in a checkout, grant both `--share-linear-context WORKTREE` and `--allow-linear-state ACCOUNT ISSUE_UUID`. Run `ruca-remote linear-issues set-state --current --cwd /absolute/host/checkout --workspace ORGANIZATION_UUID --to "In Review"`. For a caller on a different machine, supply `--remote --terminal-handle UUID` instead of a host directory. The host resolves the organization's URL key and the selected identifier, checks the provider's immutable issue UUID against the write grant, then reads the same UUID and validates the viewer, organization, URL, identifier and team again. Conflicting saved folder identifiers or organization hints prevent a write. A changed selection or registration during preflight cancels the write. Concurrent catalog changes wait while the confirmed request is in flight. After an unconfirmed response, inspect the original UUID before retrying. Other issue mutations require their documented explicit targets.

To allow editing or deleting one existing Linear comment, start the host with `--edit-linear-comment ACCOUNT ISSUE_UUID COMMENT_UUID` or `--delete-linear-comment ACCOUNT ISSUE_UUID COMMENT_UUID`. Run `ruca-remote linear-issues edit-comment COMMENT_UUID --workspace ORGANIZATION_UUID --body TEXT` or `delete-comment COMMENT_UUID --workspace ORGANIZATION_UUID` on a paired desktop. Each permission covers a single comment written by the approved viewer. After an ambiguous response, the host reads the comment on the same issue and confirms the requested body or the comment’s absence. Linear accepts concurrent edits in provider order.

### Post a Jira issue comment

Use `ruca-host --share-jira-site SITE --allow-jira-comment ACCOUNT_ID ISSUE_KEY=NUMERIC_ID` to allow a paired desktop to post to one Jira issue. The remote command is `ruca-remote jira-add-comment --site SITE --key ENG-7 --body "Ready for review"`. For Data Center supply the Jira username as `ACCOUNT_ID`. The host checks the current Jira viewer, the issue key and numeric ID, and the selected local credential before posting. The Cloud endpoint receives an Atlassian Document Format document and Data Center receives plain text. If Jira loses its response, inspect the issue before sending another comment.

### Paired local webhooks

Register a hook against a saved `webhook.call` trigger with `ruca-session webhook register`. At host startup, select individual `wh_…` hook IDs. Read and pause grants are independent and repeatable.

```sh
ruca-host --pairing-file "$LINK" --share-webhook "$HOOK" --allow-pause-webhook "$HOOK"
ruca-remote --pairing-file "$LINK" webhook list --bot "$BOT_UUID"
ruca-remote --pairing-file "$LINK" webhook card --hook "$HOOK"
ruca-remote --pairing-file "$LINK" webhook calls --hook "$HOOK"
ruca-remote --pairing-file "$LINK" webhook pause --hook "$HOOK"
ruca-remote --pairing-file "$LINK" webhook resume --hook "$HOOK"
```

The same commands accept the usual `--ssh` connection option before `webhook`. Desktop runtime credentials use `webhooks.list`, `webhooks.card`, `webhooks.calls` and `webhooks.pause`. A bot list contains only its individually shared hooks. Mobile credentials have no access. Call history returns up to 100 admitted calls, newest first, with the call ID, time and local execution state. The history row omits local chat IDs, sender bodies, signing material and key-file paths.

A card’s `url` is the relative receiver path. The operator chooses the loopback origin with `ruca-session webhook serve`. The card reports the execution host’s online state, current key generation, recent accepted call and pending admissions. Each local webhook takes signed JSON, dispatches the saved trigger, and reports results to the local chat. Pausing cancels its queued work. Both pause and resume return the resulting `paused` value and `pending: false` once the transaction commits. Key rotation remains an owner CLI operation. The local receiver uses the saved trigger for admission. Cloud URLs and minute-level refusal counters have separate contracts.

Grant `--inspect-webhook-bodies "$HOOK"` after the owner enables bounded retention on that exact hook. This permission allows both quoted individual envelopes and retrospective filter counts. It works independently of card/history and pause grants.

```sh
ruca-remote --pairing-file "$LINK" webhook call --hook "$HOOK" --call "$CALL_ID"
ruca-remote --pairing-file "$LINK" webhook check --hook "$HOOK" --text-contains urgent
ruca-remote --pairing-file "$LINK" webhook check --hook "$HOOK" --filters '{"where":[{"path":"body.priority","op":"in","values":["high","urgent"]}]}'
```

These commands use `webhooks.call` and `webhooks.check` over the same direct or SSH connection. Read access is bound to the approved retention generation, bot and saved trigger. Clearing or changing retention requires restarting the runtime with a new grant. An absent, expired or oversized body contributes to `unknown`. The filter checks the most recent 50 admitted calls. Changing filter arguments never dispatches work.


To permit a real test run, add `--allow-sample-webhook "$HOOK"` to the runtime host. A paired desktop can then run `ruca-remote --pairing-file "$LINK" webhook sample --hook "$HOOK" --operation-id "$OP"` over a direct connection or SSH. The original `webhooks.sample` method returns `{"callId":"call_…"}`. Keep the same operation ID for a retry. This grant only starts the existing saved task, through its normal scheduler. History uses `sample: true` for the operator-generated call and its card records that no sender signature was supplied. Card, body and pause grants are independent.

Approving `--comment-gitlab-issues PROJECT` or `--comment-gitlab-mrs PROJECT` in a desktop pair for a registered GitLab project allows posting general comments to the original `gitlab.addIssueComment`, `gitlab.addMRComment`. `ruca-remote --environment my-ssh gitlab-add-issue-comment --repo PROJECT --number 7 --body-file note.md` and `gitlab-add-mr-comment --repo PROJECT --iid 12 --body 'Verified'` are the respective commands. `--body-file` reads the client's UTF-8 file. The body is limited to 64 KiB, and text whose first line is `/` may be interpreted as a quick action and will be rejected. With only comment permissions, inline discussions, MR status changes, or queries for other projects cannot be performed. The server verifies a valid receipt containing the project and item IDs, author, and body. If the POST response is lost, the server will not resubmit the request, so verify the discussion before resending. [GitLab quick actions ](https://docs.gitlab.com/user/project/quick_actions/)

`--comment-gitlab-mr-diffs PROJECT` is a desktop permission that allows posting discussions only in additional lines verified in the current MR of the GitLab project. Use `ruca-remote --environment my-ssh gitlab-add-mr-inline-comment --repo PROJECT --iid 12 --file src/new.rs --old-file src/old.rs --line 18 --base-sha BASE --start-sha START --head-sha HEAD --body-file review.md` for this. The file name is the path present in GitLab's diff list, and the host does not open local files. Verify line numbers, name changes, and diff versions; reject patches that are omitted or truncated and those with moved HEADs. After GitLab receives a POST, if the connection is lost, refresh the discussion first. [GitLab Discussions API ](https://docs.gitlab.com/api/discussions/#create-a-new-thread-in-the-merge-request-diff)

If `--update-gitlab-mr-state PROJECT` is approved, the desktop token allows closing or reopening an open MR or reopening a closed MR in the corresponding GitLab project. An example of direct connection is `ruca-remote --pairing-file offer.json gitlab-update-mr-state --repo PROJECT --iid 12 --state closed`. For SSH, use `--environment my-ssh`. If the selected state matches the current state, the operation succeeds without writing; MRs that are merged or locked are rejected. The host verifies the project and MR ID, source commit, and current state, then clears the cached branch review lookup for the project that it has stored after changing the state. GitLab does not provide atomic commit conditions for this state change. If an error indicating the target has changed occurs during verification, refresh the MR. [original call ](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/gitlab/merge-requests/merge-request-state-mutations.ts) · [GitLab MR API ](https://docs.gitlab.com/api/merge_requests/#update-merge-request)

`--update-gitlab-issues PROJECT` allows editing of issue title, description, status, labels, and assignee in the desktop pair of the GitLab project. Use it as `ruca-remote --environment my-ssh gitlab-update-issue --repo PROJECT --number 7 --title 'Check the release' --body-file issue.md --state opened --add-label triage --remove-assignee alice --add-assignee kim` does. Direct connections are made using `--pairing-file`. Only changed fields for title and description are updated, while labels are added or removed by name. GitLab can create new labels if the requested label does not exist in the project. Descriptions are limited to 64 KiB and do not support GitLab quick actions. Assignees are updated only for numeric project and issue assignees, using user names verified from existing issues and project members. If multiple types of edits are requested in a single request, some edits may be applied first. In case of errors, re-read the issue and select only the necessary changes. [GitLab issue update ](https://docs.gitlab.com/api/issues/#edit-an-issue) · [GitLab assignee command ](https://docs.gitlab.com/user/project/quick_actions/)

When the assignee actually changes, verify GitLab GraphQL's multi-assignee support using the global ID of the issue. If the version does not support a single assignee setting or response, it is impossible to assign another assignee, and no incremental editing will be initiated. This feature is unnecessary when the current assignee status matches the requested one, or when only the title, description, status, or labels are updated. [GitLab assignee widget](https://docs.gitlab.com/api/graphql/reference/objects/#workitemwidgetdefinitionassignees)

The host's `--update-gitlab-mrs PROJECT` allows editing the MR title, description, and labels in the desktop pair of the GitLab project, as well as reverting a draft. Use it like `ruca-remote --environment my-ssh gitlab-update-mr --repo PROJECT --iid 12 --ready-for-review --body-file update.md --add-label reviewed`. MR closing, reopening, and reviewer assignment each require separate approval. You cannot include quick actions in the description. To change the title when reverting a draft, split the request into two. `readyForReview` queries the GitLab schema before requesting a status change, and for supported versions, only sends a fixed `/ready` to the project and MR. When clearly confirming the old schema, remove the prefix of the currently verified draft title. It aborts new writes on permission errors, ambiguous responses, or a changed HEAD. If editing the description or labels fails after reverting a draft, refresh the MR and resend only the remaining fields. [original MR update ](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/gitlab/merge-requests/merge-request-update.ts) · [GitLab ready command ](https://docs.gitlab.com/user/project/quick_actions/#ready)

For a paired desktop to update one Jira issue, start the host with `--share-jira-site SITE --edit-jira-fields ACCOUNT_ID ISSUE_KEY=NUMERIC_ID`. Use `ruca-remote jira-update-issue --site SITE --key ENG-7 --updates '{"title":"Ready for QA","labelOperations":{"add":["tested"],"remove":["pending"]}}'` over a direct or SSH connection. The original `jira.updateIssue` request accepts a title, a full label set or label additions/removals, and a numeric priority ID or null to clear priority. The host verifies the current viewer, key and numeric ID, writes to the numeric issue URL and reads back the requested fields. An unchanged request completes without sending a PUT. A lost response triggers a read. Incremental label changes preserve unrelated labels. Concurrent full-set replacements follow Jira’s ordering.

To change the assignee, grant `--assign-jira-issue ACCOUNT_ID ISSUE_KEY=NUMERIC_ID` and use `--updates '{"assigneeAccountId":"USER"}'` or `{"assigneeAccountId":null}` to unassign. Jira Cloud takes an account ID and Data Center takes a username. The assignment goes to the dedicated assignee endpoint. A request can combine fields and assignment when both grants identify the same issue and viewer. The host checks both permissions before writing and confirms the fields before changing the assignee. If Jira accepts only part of a request, its result asks the caller to check the issue. Repeating the request skips changes already applied.

A state-only transition needs its own grant. For example, `--transition-jira-issue U-1 ENG-7=77 8=6` authorizes transition 8 to status 6 for the selected viewer and issue. Use `ruca-remote jira-update-issue --site SITE --key ENG-7 --updates '{"transitionId":"8"}'`. The host checks the available transitions and their required fields before sending the transition. A transition that needs additional input is refused. When the issue is already in status 6 the host skips the POST. When the response is lost it checks the current status. A request with multiple edits applies ordinary fields, the assignee, and finally the transition. Each step needs its own grant for the same issue and viewer. [Jira Cloud transitions](https://developer.atlassian.com/cloud/jira/platform/rest/v3/api-group-issues/#api-rest-api-3-issue-issueidorkey-transitions-get) · [Jira Data Center transitions](https://developer.atlassian.com/server/jira/platform/rest/v10002/api-group-issue/)

`--merge-gitlab-mrs PROJECT` You can approve branch merges within the project via desktop pairing. An example command is `ruca-remote --environment my-ssh gitlab-merge-mr --repo PROJECT --iid 12 --method squash --expected-head SHA`. The omitted approach of the source `gitlab.mergeMR` is a regular merge. If Ruca's optional argument `expectedHeadSha` is not provided, the merge will pin the first commit retrieved. If the commit must match the reviewed one, specify the full SHA. GitLab atomically checks this SHA during merging and applies protection branches, approvals, pipelines, and project merge policies. Post-merge processing configured in the project may also be executed. Verify branch names and project names before and after the operation, and GitLab API's atomic conditions apply only to the source commit.

Ruca requests a merge once for a numeric project and a MR, then checks the actual merge status. To indicate a successful squash, the final squash commit SHA from GitLab is required. If the response is lost or background processing exceeds the check timeout, query the MR again before resending the same changes. Reusing branches from different projects and source branches `rebase` cannot be handled via this pairing permission. [Original merge agreement](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/gitlab/merge-requests/merge-request-state-mutations.ts) · [GitLab merge API](https://docs.gitlab.com/api/merge_requests/#merge-a-merge-request)

You can remove a hook previously specified as `--allow-delete-webhook HOOK_ID` in the runtime and set to `ruca-remote --environment NAME webhook delete --hook HOOK_ID`. Associated event triggers, pending deferred tasks, stored bodies, and call histories are cleaned up together. Other hooks, existing chats, bots, and saved prompts are retained. Sending the same request again will return the removed state.

`ruca-host --share-gitlab-rate-limit ACCOUNT` is shared only with the desktop pair for the GitLab account selected in the current profile, limited to REST request quotas of that account. `ruca-remote --environment my-ssh gitlab-rate-limit [--host HOST[:PORT]] [--force]` for lookup. Successful responses for requests without a host and for requests with a specified host are each retained in memory for 30 seconds. `--force` is always re-fetched. If a lookup fails, the previously cached result is cleared. Token revocation, visible only on the server, is reflected on the next lookup; profile account switching and credential changes revoke the existing shared access prior to cache lookup.

The result at `snapshot.fetchedAt` is Unix milliseconds, `snapshot.rest.resetAt` is Unix seconds. If no request limit header is provided, `rest` is `null`. When only some are present, absent counts are shown as 0, matching the original. Project-level read permissions do not share usage across the entire account. [Original allocation agreement ](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/gitlab/requests/gitlab-auth-and-rate-limit.ts) · [GitLab request limit header ](https://docs.gitlab.com/administration/settings/user_and_ip_rate_limits/#response-headers)

To create an issue of type 4 in project ENG (ID 20), grant `--share-jira-site SITE --create-jira-issue ACCOUNT_ID ENG=20 4`. A paired runtime can run `ruca-remote jira-create-issue --site SITE --project-id 20 --issue-type-id 4 --title "Update release notes"`. A description and up to 64 Jira custom fields are optional. Pass `--custom-fields '{"customfield_10001":"USER"}' --user-field customfield_10001` for a user field. The host checks the project and viewer and uses its selected Cloud or Data Center credentials. A successful response includes the new ID, key and browse URL. If the response is lost, check the project before retrying, since Jira may already have created the issue.

To fill a transition screen, append the exact field names to the transition permission, for example `--transition-jira-issue U-1 ENG-7=77 8=6:resolution,customfield_10001`. Include their values in `transitionFields`. The host accepts the listed resolution and custom fields only when Jira offers them for this transition. To add a comment to the same transition, also grant `--allow-jira-comment U-1 ENG-7=77` and supply `transitionComment`. The status, screen values and comment are sent in one POST. If Jira has already reached the target or the final acknowledgment is missing, check its history before retrying: the status alone cannot confirm the screen values or comment.

A running host accepts one transition request at a time per numeric Jira issue. A competing request receives `stream_limit` before it can apply any edits. Check Jira before retrying a transition with screen fields or a comment, particularly when a different host or Jira client can also change the issue.

When Jira requires its system comment on a transition screen, send the text in `transitionComment` with the matching comment grant. The host checks that the live screen permits adding a comment when Jira lists the available operations. A required resolution can travel in the same request.

`ruca-remote terminal-resolve-active --worktree PATH` returns the handle of the newest live interactive PTY in that registered checkout or folder. The query uses the host's existing `--share-terminals` or `--control-terminals` grants. Omit `--worktree` to search all permitted roots in the same order as `terminals`. Add `--require-unambiguous` when the caller needs exactly one possible terminal. An empty or ambiguous selection returns `no_active_terminal`.

A PTY started through either `ruca-session start` or `terminal-create` records the registration and physical directory it entered. After removal and re-registration, start a new PTY for the new registration. An older Git PTY can still qualify through its saved, current checkout instance. An unidentifiable older live worker cannot be selected and prevents an identity claim in its shared directory. Structured agent processes and stopped PTYs are excluded. The headless query has no window-focus information.

`--create-gitlab-issues PROJECT` grants desktop peers permission to create issues as the selected GitLab user in this registered project. Run `ruca-remote --environment my-ssh gitlab-create-issue --repo PROJECT --title "Release checklist" --body-file checklist.md`. Each call prints a fresh request UUID to standard error. To retry after losing the connection, repeat the call with the printed `--request-id UUID` and the original content. A fresh UUID can create another issue with identical content. The original `gitlab.createIssue` RPC uses the same frame ID with its existing `repo`, `title` and `body` parameters.

The host records the request before sending the creation POST. A confirmed retry verifies the original issue ID, author and project and returns its current canonical issue URL. A lost provider response can leave the outcome unknown. Check the project’s issue list before intentionally starting a new request. A new host process using the same profile, unchanged project registration and creator can recover stored receipts. Quick actions in descriptions require other permissions and are refused. [Original GitLab creation contract](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/gitlab/issues/gitlab-issue-queries.ts) · [GitLab issue creation API](https://docs.gitlab.com/api/issues/#create-an-issue)

For paired Jira issue creation, pass the form values in `--custom-fields` on `ruca-remote jira-create-issue`. For example, `'{"assignee":"USER","components":[{"id":"3"}]}'` uses the assignee picker and a required component on the selected project and issue type. The host reads that type’s live create metadata. It accepts the offered assignee and required system fields, checks option membership and array shape, and converts user IDs to Jira Cloud account references or Data Center usernames. For `environment` and plain-text multiline inputs it sends Cloud ADF or Data Center text. The existing `--user-field` option continues to identify custom user fields.

Use the dedicated project ID, issue type ID, title and description options for those four fields. The host rejects overrides in the additional field map, optional system fields other than assignee, and field shapes the create dialog cannot represent. A lost creation acknowledgment still requires checking Jira before retrying.

To merge from a fork to the default repository on the same instance, select the same GitLab account name for both checkouts you've registered. Specify `--merge-gitlab-mrs TARGET --allow-gitlab-mr-fork TARGET SOURCE` on the host and run `ruca-remote --environment my-ssh gitlab-merge-mr --repo TARGET --iid 12 --method squash --expected-head SHA` on the desktop. Repeat `--allow-gitlab-mr-fork` for each pair of approvals. The host verifies the full commit of the source branch, the actual user, and the source project number recorded in the MR. It supports standard merges and squash merges with branch retention policies. Explicitly specify source branch retention in the merge request, and after GitLab completes the merge, it rechecks the source branch and commits. The value GitLab atomically checks is the source SHA; if the result cannot be verified due to remote configuration or permission changes, recheck the MR. [GitLab MR merge ](https://docs.gitlab.com/api/merge_requests/#merge-a-merge-request)

### First SSH login

On the owner computer, choose a GNU/Linux login in OpenSSH's known hosts, a free guest loopback port, a local signed backend feed, and an unused file in a private directory. `ssh-enroll` installs the verified package, obtains the runtime identity over the authenticated SSH channel, and registers a fresh private pairing. An existing guest identity is reused. The host runs in the foreground and stops when its owner exits or removes the environment.

```sh
ruca-remote --ssh user@lab ssh-test
mkdir -p -m 700 "$HOME/.ruca"
ruca-remote ssh-enroll lab user@lab --listen-port 4400 --feed release.json --public-key publisher.pub --pairing-out "$HOME/.ruca/lab.link"
# From another terminal while the first command runs
ruca-remote --environment lab status
```

A successful `ssh-test` confirms the SSH host key and batch login, including on a machine without ruca. The same test accepts `--environment lab` for a saved login. Keep the pairing file in place while using that registration. To restart the host and use the same name in another terminal, activate its next credential with a new output file.

```sh
ruca-remote --environment lab ssh-prepare --start --activate --feed release.json --public-key publisher.pub --pairing-out "$HOME/.ruca/lab-next.link"
```

Activation preserves the SSH address and host key, and invalidates approvals bound to the previous registration. The previous file is kept for the owner.

To change an issue's task fields from a paired desktop, start the host with `--allow-linear-task ACCOUNT ISSUE_UUID`. The same CLI works over direct pairing and SSH.

```
ruca-remote linear-issues update-task ISSUE_UUID --workspace ORG_UUID assignee --me
ruca-remote linear-issues update-task ISSUE_UUID --workspace ORG_UUID priority 2
ruca-remote linear-issues update-task ISSUE_UUID --workspace ORG_UUID estimate --value 3
ruca-remote linear-issues update-task ISSUE_UUID --workspace ORG_UUID due-date --value 2028-02-29
ruca-remote linear-issues update-task ISSUE_UUID --workspace ORG_UUID labels add "Needs review"
```

Assignee also takes `--to-id USER_UUID`. Assignee, estimate and due date take `--clear`. Label modes are `add`, `remove` and `set`. Each takes one to 100 team label UUIDs or exact, case-insensitive names. Use a UUID when names collide. Add and remove preserve other labels changed at the same time. Set replaces the label collection. The host checks the complete list of assigned label UUIDs. The previous and current task fields show up to 50 label cards, matching the original result.

To target the selected issue, grant `--share-linear-context WORKTREE` alongside the exact issue's task permission, then replace `ISSUE_UUID` in the examples with `--current --cwd /absolute/host/checkout`. A remote directory needs `--remote --terminal-handle UUID` instead. The host checks the organization, viewer, issue and team again immediately before sending a change. An existing match skips the mutation. After sending once it reads the same issue to confirm the result, including when the acknowledgement was lost. If confirmation fails, inspect the issue before retrying.

### Attach to an independently running Linux host

An owner running `ruca-host` under their own supervisor can publish its desktop link at `$HOME/.ruca-host/runtime.link` with `--pairing-file`. Use a private directory (0700), an owner-only file, a stable identity, and a fixed loopback listener. On the client, use an unused private output file.

```sh
ruca-remote ssh-attach lab user@lab --pairing-out "$HOME/.ruca/lab.link"
ruca-remote --environment lab status
```

The client authenticates the SSH login, reads the owner's private link and verifies the running host through a separate encrypted connection before registering it. The host continues running when the client exits. If the supervisor starts the same host with a fresh credential at the same address, run `ruca-remote ssh-attach lab --pairing-out "$HOME/.ruca/lab-next.link"` to renew the registration. This preserves the previous file and invalidates approvals tied to the previous local registration.

### Running a Linux host after SSH logout

Run these commands **on the Linux guest as the account that will own the service**. Choose an unused, fixed loopback port. The unit runs the absolute `ruca-host` executable used at installation, so keep that executable installed at this path. This starts a baseline paired runtime with its usual default permissions. Worktree and mutation grants from a separate foreground process do not carry over.

```sh
ruca-host service install --listen 127.0.0.1:8793
ruca-host service start
ruca-host service status
ruca-host service restart
```

Install writes `ruca-host.service` in the user's systemd unit directory, plus a `0600` pairing file at `$HOME/.ruca-host/runtime.link` and a private installation journal. `start` enables the service for the user manager. A successful start or restart waits for the host to bind its loopback port. The identity and credential are stable across service restarts, so a client with the private pairing can reconnect over its pinned SSH connection. Keep the guest's `.ruca-host` directory at `0700`. A pre-existing valid `.ruca-host/host.db` supplies the host key. Conflicting files and locally modified units are reported.

For operation after the last login session ends, check `loginctl show-user "$USER" -p Linger`. On systems configured to stop the user's manager at logout, the administrator can explicitly enable lingering for that account with `loginctl enable-linger USERNAME`. `journalctl --user -u ruca-host.service` shows startup errors such as an occupied port. [systemd login manager documentation](https://www.freedesktop.org/software/systemd/man/latest/loginctl.html)

```sh
ruca-host service stop
ruca-host service uninstall
```

Stop disables autostart and keeps the pairing for the next start. Uninstall removes the managed pairing, journal and unit and retains `host.db`. A subsequent install issues a fresh credential, so the previous pairing cannot reconnect. If a managed file was replaced, restore the original or move the conflicting file aside before retrying. A previously published file that went missing must be restored from the original inode or the original installation can be uninstalled. The service unit uses the owner's normal systemd configuration under `$HOME` (including `XDG_CONFIG_HOME` inside that home). SSH foreground enrollment continues to terminate with its control channel, and `--pairing-file` continues to require an unused output path.

### Paired bot boards, memory and discussions

Select local UUIDs on the host. With no grants the bot commands are disabled.
All grants apply to runtime clients, including the saved SSH route. Mobile
invites cannot use them. Restart the host to change the selection.

| Read access | Read and write access | Scope |
| --- | --- | --- |
| `--share-bot-board BOT` | `--edit-bot-board BOT` | Board contents, links, change log, named chat list and recent task titles and states |
| `--share-bot-avatar BOT` | `--edit-bot-avatar BOT` | The uploaded PNG and its version |
| `--share-bot-memory BOT` | `--edit-bot-memory BOT` | Current facts and retained history, including previous text |
| `--share-bot-group GROUP` | `--annotate-bot-group GROUP` | Group roster, threads, posts and replies |

Each flag accepts one UUID and may be repeated. Memory edits affect the bot's
future instructions. Group annotation permits new threads and owner notes only.
These grants do not authorize launching a bot, reading individual chat messages,
or retrieving saved prompts. Board, avatar and memory grants expose the bot's display
name and provider in `bot list`. A group grant does not share its members' boards.

```sh
ruca-host --pairing-file "$LINK" --edit-bot-board "$BOT" \
  --share-bot-memory "$BOT" --annotate-bot-group "$GROUP"
ruca-remote --pairing-file "$LINK" bot list
ruca-remote --pairing-file "$LINK" bot add --bot "$BOT" --request-id "$REQUEST" --title "Review release notes"
ruca-remote --pairing-file "$LINK" bot items --bot "$BOT" --all
ruca-remote --pairing-file "$LINK" bot show --bot "$BOT" --item 1
ruca-remote --pairing-file "$LINK" bot memory --bot "$BOT"
ruca-remote --pairing-file "$LINK" bot read --group "$GROUP"
```

Use a fresh request UUID per board change or group note. Retry the same
operation with the same UUID after a lost response. For an existing item supply
its latest `--revision`. Read the item again on conflict. Continue item lists
with `--before` and the returned `next_before`, and events with `--after` and
`next_after`. Use `--until` in Unix milliseconds or `--clear` with `bot snooze`.
A new thread has no retry key. Check `bot threads` before repeating a creation.
To change a fact pass its current `--fact` text and `--version`. To undo a
change use the `seq` from `bot history` with `bot undo --sequence`.

### Review and change multiple board items

`bot board --bot ID` returns open item summaries including snoozed items.
Pass `--closed` to page through completed and canceled items, repeat
`--chat ID` to restrict the counts and rows, and pass `nextBefore` as
`--before`. Use `bot recent --bot ID --item N` to see the latest events first.
A board editor can acknowledge the whole board at its observed
`boardRevision` with `bot board-opened --bot ID --board-revision N`.

```sh
ruca-remote --pairing-file "$LINK" bot board --bot "$BOT"
ruca-remote --pairing-file "$LINK" bot batch-status --bot "$BOT" \
  --request-id "$REQUEST" --item 1:2 --item 4:1 --status done --note "Checked"
```

Copy the `review` strings from the board. Every item needs its current
revision. A stale, invalid or repeated item rolls back the whole request.
Retry the same request UUID and arguments to recover its original receipt.
Use `--note` for waiting and `--reason` for cancellation. Single-item
shortcuts are `bot done`, `bot cancel` and `bot owner-comment`.
These actions change the board without dispatching workers.

### Bot activity and suggestions

A board reader can list task and conversation titles with `bot activity`, filter
to named chats with `bot own-chats`, search titles with `bot search` and review
unacknowledged activity with `bot unseen`. These commands accept `--bot ID`,
`--limit 1..100` and `--after SESSION_ID` from the previous page's `nextAfter`.
Message text is excluded. Board editors acknowledge the displayed version.
If the turn finishes first, its result stays unread.

To open an existing Activity link on the client, use `open-chat` with its
`sessionId`. The reply includes the current title, state, unread flag and
version. This leaves the host window and read marks alone. Reading the
messages still requires a separate conversation grant. With memory read
access, `tidy-up` reports the nightly setting, current status and retained
change counts from the last run that changed memory. Diagnostics stay on
the host. This command cannot schedule, start or undo a run.

```sh
ruca-remote --pairing-file "$LINK" bot search --bot "$BOT" release
ruca-remote --pairing-file "$LINK" bot open-chat --bot "$BOT" --chat-id "$SESSION"
ruca-remote --pairing-file "$LINK" bot tidy-up --bot "$BOT"
ruca-remote --pairing-file "$LINK" bot seen --bot "$BOT" "$SESSION" --version "$VERSION"
ruca-remote --pairing-file "$LINK" bot look-now --bot "$BOT"
ruca-remote --pairing-file "$LINK" bot up-next --bot "$BOT"
ruca-remote --pairing-file "$LINK" bot seen-through --bot "$BOT" "$LAST_SUGGESTION"
ruca-remote --pairing-file "$LINK" bot draft --bot "$BOT" "$SUGGESTION"
```

A board editor can use `look-now` to suggest up to 20 open, unsnoozed items,
prioritizing items which need owner input. This uses the existing board and
does not contact a model. `up-next` and `new-suggestions` are read-only.
`seen-through` acknowledges through a displayed ID, preserving later results.
`draft` returns the board item's unsent request. `dismiss` hides that revision
of the item. Neither action runs a worker. A changed item requires a new review.
The local owner can also use `ruca-session bot inbox --bot ID --help`.

### Bot avatars

Share a bot's picture separately from its messages, memory and board.
`bot avatar` reports the current version and PNG data. With `--output`,
the client verifies the declared dimensions and SHA-256 digest, then creates
a new local file without replacing an existing one. The initial version
is zero. Both replacement and clearing require the observed version.
Use a square PNG between 512 and 2000 pixels, at most 2 MiB.

```sh
ruca-remote --pairing-file "$LINK" bot avatar --bot "$BOT"
ruca-remote --pairing-file "$LINK" bot set-avatar --bot "$BOT" --input photo.png --version "$VERSION"
ruca-remote --pairing-file "$LINK" bot avatar --bot "$BOT" --output copy.png
ruca-remote --pairing-file "$LINK" bot clear-avatar --bot "$BOT" --version "$NEW_VERSION"
```

The owner can also run `ruca-session bot inbox --bot ID avatar` or
`ruca-session bot inbox --bot ID set-avatar --version VERSION --input photo.png`.
Use `--clear` in place of the input to clear the avatar locally.

### Terminal capacity, exit waits and input recovery

`--share-terminal-limit` permits aggregate counts across the profile. It does
not expose lost session IDs or terminal text. `--edit-terminal-limit` also lets
runtime clients change the maximum number of starting and running PTYs (1–4096).
The default unlimited policy appears as `null`. Lowering the cap leaves existing
processes alive. A limit change or host restart invalidates the last
`daemonNonce`. On conflict or a lost reply, read the policy again.

```sh
ruca-remote --pairing-file "$LINK" terminal-limit
ruca-remote --pairing-file "$LINK" terminal-set-limit 12 --daemon-nonce "$NONCE"
```

With `--share-terminals PATH` or `--control-terminals PATH`, use the
`scrollbackRef` from `terminal-show` for the latest 1 MiB of plain text. This
reference identifies the PTY, so the returned text advances with its journal.
The response flags truncation if earlier bytes were dropped. `terminal-wait`
checks a registered interactive terminal for exit for up to ten seconds.
A timeout returns `wait.satisfied=false`. The host checks registration again on
each poll. Input mode reset requires control permission. Its receipt confirms
that the live worker was asked to reset modes. Retry with the same UUID.

```sh
ruca-remote --pairing-file "$LINK" terminal-show "$PTY"
ruca-remote --pairing-file "$LINK" terminal-scrollback --worktree "$WORKTREE" --ref "$REF"
ruca-remote --pairing-file "$LINK" terminal-wait "$PTY" --timeout-ms 3000
ruca-remote --pairing-file "$LINK" terminal-reset-input-modes "$PTY" --request-id "$REQUEST"
```

### Paired runs and approval gates

Select registered workspace paths on the host. The following grants include
read access to that workspace's objectives, tasks, worker states, gate questions
and option names. They do not expose the bodies of saved prompts.

| Flag | Additional access |
| --- | --- |
| `--share-runs PATH` | Metadata only |
| `--plan-runs PATH` | Create and select runs, plan tasks and request approvals |
| `--stop-runs PATH` | Stop an entire run or a worker |
| `--share-run-output PATH` | Read worker answers, which may contain sensitive text |

The host checks the workspace registration and directory identity on every
request. The commands accept direct runtime links and SSH environments. They
do not accept mobile invites. Use a new UUID for each new run, task and gate.
Reusing the same UUID with the same content returns the existing record.

```sh
ruca-remote --pairing-file "$LINK" run --worktree "$W" create "$RUN" --objective "Check the release"
ruca-remote --pairing-file "$LINK" run --worktree "$W" add "$RUN" "$TASK" --bot "$BOT" --saved review
ruca-remote --pairing-file "$LINK" run --worktree "$W" tasks "$RUN"
ruca-remote --pairing-file "$LINK" run --worktree "$W" ask "$BOT" "$GATE" --question "Run the review?" --choice review
```

Use `--requires TASK` on a later task for each predecessor. Planning grants
never authorize execution. To allow a start, the operator must select the
existing pair with `--start-run-task RUN:TASK` or `--decide-run-gate BOT:GATE`
and provide `--run-session-worker /absolute/path/to/ruca-session` alongside
a workspace grant. A gate decision can be limited to rejection by omitting
the worker. Only install trusted workers and provider CLIs. The worker must
be installed outside the shared workspaces. A replaced binary, a changed
saved prompt or an unmet dependency blocks a new start. Retry the same
task or decision after a lost reply. Each starts at most one provider turn.

```sh
ruca-remote --pairing-file "$LINK" run --worktree "$W" start "$RUN" "$TASK"
ruca-remote --pairing-file "$LINK" run --worktree "$W" worker "$RUN" "$TASK"
ruca-remote --pairing-file "$LINK" run --worktree "$W" output "$RUN" "$TASK" --offset 0
ruca-remote --pairing-file "$LINK" run --worktree "$W" decide "$BOT" "$GATE" --reject
```

`output` returns at most 64 KiB per call. While `more` is true, pass `next`
as the next UTF-8 byte offset. The response carries the worker state.

`run --worktree "$W" session-address "$SESSION"` resolves an original run
worker session UUID to its conversation inside that workspace. To inspect
an existing worker's original saved task text or answer, grant
`--share-run-transcript RUN:TASK` alongside a workspace permission. Use
`run --worktree "$W" transcript "$RUN" "$TASK" prompt` or replace `prompt`
with `answer`. The same UTF-8 chunk rules apply. Answer-only permissions do
not grant access to the saved prompt.

### Open a structured worker chat

Start with `--share-runs "$W"` for metadata. Add `--share-run-transcript "$RUN:$TASK"` only to share the original request and response of that exact dispatch. The separate `--share-run-output "$W"` grant covers worker answers across the workspace and leaves prompts private.

```sh
ruca-remote --pairing-file "$LINK" run --worktree "$W" list
ruca-remote --pairing-file "$LINK" run --worktree "$W" dock "$RUN"
ruca-remote --pairing-file "$LINK" run --worktree "$W" party-open "$RUN" "dispatch:$TASK"
ruca-remote --pairing-file "$LINK" run --worktree "$W" party-open "$RUN" "session:$WORKER_SESSION" --part answer
```

`orchestration.partyOpen` opens the original structured turn in the requesting client. The selector may be `dispatch:TASK`, `session:WORKER_SESSION` or `chat:CHAT`. The default response includes the chat UUID in `location.sessionId`, the worker UUID in `location.workerSessionId` and the turn number. The `access` fields indicate which message controls to offer. Text is requested separately and checked against the current grant. Use `--part prompt` for the original message or `--part answer` for a completed answer. Each call returns up to 4 KiB of UTF-8 in `page.text`. While `page.more` is true, repeat with `--offset` set to `page.next`.

The client displays one worker turn. It cannot send messages through this operation or read later turns of the same chat. Opening the view does not acknowledge the outcome, select a run, change retention or start a terminal. A released, abandoned or expired worker returns `location: null` and `lost: "chat"`. An approved transcript remains accessible separately through the transcript command.

### Live answers between paired hosts

Add `--share-peer-worker-live TASK` to the worker host's
`--allow-peer-worker home RUN TASK VERSION` grant. Use the initiating
host's persistent identity and the worker session ID returned by `start` or `show`.

```sh
ruca-host --identity-file "$HOME_DB" federation --environment away \
  read "$TASK" --run "$RUN" --session "$SESSION" --limit 256
```

The `orchestration.federationRead` operation returns the running worker’s
structured assistant text, including provisional messages that may change.
It exposes no raw PTY, saved prompt, tool records or mailbox. Use
`--cursor` with the previous `nextCursor` to continue. A completed answer
requires `--share-peer-worker-output TASK` and `read-output`. See
[reading and reconnecting](../../docs/backend-operations.md#read-a-running-workers-reply)
for limits, corrections and the original host identity requirement.

### Worker mail between paired hosts

The [worker launch guide](../../docs/backend-operations.md#start-an-approved-worker-on-a-peer-host)
describes reciprocal environments, persistent identities and the reviewed
plan version. Add these flags to the worker host's existing
`--allow-peer-worker home RUN TASK VERSION` grant as needed.

| Worker host grant | What the approved home can do |
| --- | --- |
| `--share-peer-worker-mail TASK` | Pull questions from this dispatch and acknowledge contiguous stored pages. |
| `--allow-peer-worker-replies TASK` | Also send a reply to a question already pulled from the same dispatch. Requires its mail grant. |

The home uses `ruca-host --identity-file "$HOME_DB" federation --environment away`
with `pull`, `ack` or `import`. The three RPCs are `orchestration.federationPull`,
`orchestration.federationAck` and `orchestration.federationImport`. Each operation
checks the original home identity, workspace registration, run, dispatch and
worker session. Mail grants are independent of output and stop permissions.
See [request IDs, paging and recovery](../../docs/backend-operations.md#relay-worker-questions-between-hosts).

### Hand off a saved bot task

The host owner first approves a direction with
`ruca-session bot allow-handoff --from "$SENDER" --to "$RECIPIENT"`.
Choose an existing parent task conversation belonging to the sender, a
saved prompt on the recipient and a fresh UUID for the handoff. Both bots
must belong to the same registered run workspace for paired handoffs.

```sh
ruca-host --pairing-file "$LINK" --share-runs "$W" \
  --allow-run-handoff "$REQUEST" "$SENDER" "$PARENT" "$RECIPIENT" audit \
  --run-session-worker /absolute/path/to/ruca-session \
  --share-handoff-output "$REQUEST"
ruca-remote --pairing-file "$LINK" run --worktree "$W" dispatch "$REQUEST" --dry-run
ruca-remote --pairing-file "$LINK" run --worktree "$W" dispatch "$REQUEST"
ruca-remote --pairing-file "$LINK" run --worktree "$W" request-show "$REQUEST"
ruca-remote --pairing-file "$LINK" run --worktree "$W" session-workers "$PARENT"
ruca-remote --pairing-file "$LINK" run --worktree "$W" outcome "$REQUEST" --offset 0
```

The runtime can inspect the slot with `dispatch-show REQUEST`. Dispatch
checks the original grant, saved prompt, recipient role and memory before
admission. Only one child and initial turn are recorded per request. A
retry returns the original receipt. A delegated child cannot dispatch again.
The worker uses the recipient's own context. The parent transcript stays
with the sender.

For an existing request, `--share-run-handoff REQUEST` allows metadata
without launching work. `--share-handoff-output REQUEST` also permits the
initial completed answer in pages up to 64 KiB. These grants omit raw
worker errors, prompts and later messages. Revoking the direction invalidates
the old request grants even if the direction is later enabled again.

### Shared agent conversations

Use `--share-agent-chat CHAT_UUID` to share the title, provider, prompt and
answer text, image IDs, pending messages, and current options of one chat in
a registered workspace. This includes potentially sensitive conversation text.
File bytes still need separate attachment permissions. The host checks the
chat database and workspace registration on each call. Mobile invites have
no access to these commands.

`--control-agent-chat CHAT_UUID --chat-session-worker /absolute/path/to/ruca-session`
also permits sending arbitrary instructions to that agent, changing the model
and goal, editing the queue and stopping the specified active turn. Only grant
control to trusted clients. The agent runs on the host under its configured
permissions. These commands cannot change its permission mode. The same
restrictions on the installed worker apply as for paired runs.

For a personal conversation, `chat "$CHAT" info` returns `canRename` and
`titleRevision`. With control access and `ruca.agentChat.title.v1`, use
`chat "$CHAT" rename --title "Release checklist" --revision 0`,
`rename --clear --revision N` or `regenerate-name --revision N`.
Regeneration uses visible prompt text locally. Read the current revision
again if another window has changed the label.

To let a trusted client create one conversation, generate a distinct slot
UUID and start the host with `--create-agent-chat SLOT_UUID PROVIDER WORKTREE`
and the same `--chat-session-worker` flag. Choose `codex`, `claude`, `gemini`,
`opencode` or `copilot`. Creating a conversation grants control over it and does not
launch a provider. The configured provider must be available to send turns.
Run `chat-create` without an argument to see the available slots, then pass
one slot to get a new `sessionId`. Repeat that call after a host restart with
the same grant to recover the same conversation and its queue. Removing and
registering the project again invalidates the binding. A slot cannot select
a different workspace, account, provider or pre-existing chat.

```sh
ruca-remote --pairing-file "$LINK" chat-create
ruca-remote --pairing-file "$LINK" chat-create "$SLOT_UUID"
ruca-remote --pairing-file "$LINK" chat "$CHAT" info
ruca-remote --pairing-file "$LINK" chat "$CHAT" history --limit 10
ruca-remote --pairing-file "$LINK" chat "$CHAT" item 5 answer --offset 0
ruca-remote --pairing-file "$LINK" chat "$CHAT" send --request-id "$REQUEST" --prompt "Summarize the diff"
ruca-remote --pairing-file "$LINK" chat "$CHAT" queue
ruca-remote --pairing-file "$LINK" chat "$CHAT" move "$ITEM" --revision 1 --end
ruca-remote --pairing-file "$LINK" chat "$CHAT" submit "$ITEM" --revision 2
```

History previews contain up to 8 KiB per field. Pass `nextBefore` to
`history --before` for earlier turns. Use `item` for 64 KiB UTF-8 chunks
and pass `next` as the next offset while `more` is true.

`send` stores the message before attempting delivery. A busy chat returns
`queued: true`. `enqueue` only adds to the queue. A desktop viewing this
conversation can automatically dispatch pending messages. With no open
desktop use `submit` when the chat is idle. Repeat the same request UUID
and content after a lost admission reply. If delivery fails, check the
queue and history before resubmitting. Moving prompts invalidates the
revisions of all displaced rows. Use `cancel TURN` with the observed turn
number so a late cancellation cannot interrupt the following message.

### Review a personal chat without opening a terminal

Choose a conversation you already intend to share. The existing
`--share-agent-chat` grant also allows ordinary history and queue reads.
The optional second flag below shares anonymous status reports from the
latest turn of that same personal Claude or Codex chat.

```sh
ruca-host --pairing-file "$LINK" --share-agent-chat "$CHAT" \
  --share-chat-mcp-status "$CHAT"
ruca-remote --pairing-file "$LINK" chat-list
ruca-remote --pairing-file "$LINK" chat "$CHAT" handoff-status
ruca-remote --pairing-file "$LINK" chat "$CHAT" read-turn "$TURN" answer --version "$VERSION"
ruca-remote --pairing-file "$LINK" chat "$CHAT" read-turn "$TURN" answer --version "$VERSION" \
  --content-version "$CONTENT_VERSION" --offset "$NEXT"
ruca-remote --pairing-file "$LINK" chat "$CHAT" mcp-status
```

`chat-list` (`ruca.agentSession.sharedChats`) returns at most 128 approved
personal conversations. Each row includes a chat UUID, opaque workspace ID,
provider, creation time, saved title when available, and latest recorded turn
and state. The list omits message previews, private paths, provider session
IDs and terminal rows. A shared or controlled conversation or a previously
opened creation slot can qualify. Imported, bot, group, automation and
worker chats and question-only or approval-only grants do not qualify.

`agentSession.handoffStatus` identifies the owner of the saved conversation.
`owner: "native"` and `phase: "idle"` mean Ruca holds the record and there is
no transfer in progress. Check `latest.state` for the recorded worker state.
These reads leave interrupted turns and pending messages untouched.

The status also lists up to eight original turns after the latest context
clear, oldest first. `more` indicates earlier turns. Pass the selected
`turn` and `version` to `read-turn` (`ruca.agentSession.readTurn`). Choose
`prompt` or `answer` only when that field is true. A turn stopped by the
owner is shown as canceled. An unexplained interruption stays interrupted.

Only settled message parts up to 1 MiB are offered. The first read masks
recognized credentials across the selected part before splitting it into
pages of up to 4 KiB of UTF-8. Keep the returned `contentVersion` as
`$CONTENT_VERSION`. While `page.more` is true, use `page.next` as `$NEXT`.
The offset counts bytes of the displayed text. Supply both versions on
subsequent pages, including when revisiting offset zero. A change to the
original part invalidates its content version even when the masked text
looks identical. Refresh status and select the message again if it changed.
The text can still contain sensitive material. Tool steps, diagnostics,
attachment bytes and queued prompts are excluded.

The `mcpStatus` flag indicates whether the owner also granted
`--share-chat-mcp-status` for this shared or controlled chat.
`agentSession.mcp` accepts only `operation: {"action":"status"}`. It reads
the saved report, with `runtimeChecked: false`. No report (`reported: false`)
differs from a report listing no servers. The labels `Server 1`, `Server 2`
and so on identify rows only within this report. `used: true` means Codex
reported a tool call without confirming connection health. Server names,
addresses, credentials, tool lists, counts and failure details stay on the
host. Sign-in, reconnect, toggle and tool calls are unavailable. The
[configuration grants](#read-only-mcp-configuration) remain separate.

### Recover a lost send reply and review the current conversation

On an individually shared or controlled native chat, `send-recorded` checks
the request UUID used with `send`, `enqueue` or `send-all`. A receipt
confirms admission even after a queue edit, removal or context reset.
Delivery may still be pending. Use `earlier-operations` with up to 128
request or queue item IDs to locate the earliest settled turn before the
oldest turn on screen. This includes messages sent together as a batch.
Only turns after the latest context reset are eligible. If `earliestSequence`
is a number, pass the accompanying `historyBefore` to `history`.

```sh
ruca-remote --pairing-file "$LINK" chat "$CHAT" send-recorded --request-id "$REQUEST"
ruca-remote --pairing-file "$LINK" chat "$CHAT" earlier-operations --operation "$REQUEST" --operation "$ITEM" --before "$OLDEST"
ruca-remote --pairing-file "$LINK" chat "$CHAT" history --before "$HISTORY_BEFORE" --limit 1
ruca-remote --pairing-file "$LINK" chat "$CHAT" commands
ruca-remote --pairing-file "$LINK" chat "$CHAT" continuation-context --workspace-id "$WORKSPACE" --cursor "$EPOCH:$SEQUENCE"
```

Use the `continuation.workspaceId` and `continuation.expectedCursor` values
from `commands`. A changed cursor returns `superseded`. Review `commands`
again before requesting a new excerpt. The excerpt contains the first
request and recent settled messages in this context, up to 64 KiB of text.
Check `truncated` for omissions. No file is written and no attachment bytes,
tool logs or pending drafts are included. These reads exclude imported
archives, bot threads, bot tasks, group chats and worker conversations.

### Review and pause queued messages

The queue page includes `delivery.paused`, `delivery.pending` and
`delivery.version`. A controlled chat on a host advertising
`ruca.agentChat.queueDelivery.v1` supports a persistent pause. Use the version
from the complete reviewed queue. Pages from different versions should be
read again before a decision.

```sh
ruca-remote --pairing-file "$LINK" chat "$CHAT" queue
ruca-remote --pairing-file "$LINK" chat "$CHAT" pause-queue --version "$VERSION"
# Read the queue again before resuming.
ruca-remote --pairing-file "$LINK" chat "$CHAT" resume-queue --version "$PAUSED_VERSION"
```

During a pause, `send` can save new items with `queued: true` and
`queuePaused: true`. Submitting a pending, unheld message returns
`chat_queue_paused`. Editing, reordering or adding messages invalidates
an earlier review. A resume lifts only the queue-wide pause. Individual
holds and active turns are preserved. A retry cannot lift a later pause.
Resuming dispatches nothing by itself. An open desktop can pick up the
queue or require a manual Retry. Without one, use `submit`.

To prevent automatic dispatch while editing, reserve a specific queue
revision on hosts advertising `ruca.agentChat.editHold.v1`. Use a fresh
private v4 UUID for `EDIT`. The queue response lists held IDs, revisions and
expiration times in `holds`. It never returns editor IDs.

```sh
ruca-remote --pairing-file "$LINK" chat "$CHAT" hold "$ITEM" acquire --revision 2 --edit-id "$EDIT"
ruca-remote --pairing-file "$LINK" chat "$CHAT" hold "$ITEM" renew --revision 2 --edit-id "$EDIT"
ruca-remote --pairing-file "$LINK" chat "$CHAT" edit "$ITEM" --revision 2 --edit-id "$EDIT" --prompt 'Review tests'
```

The hold expires 45 seconds after acquisition or renewal. Saving or removing
the message with the same edit UUID releases it atomically. Use `release` in
place of `renew` to abandon the edit. Other clients cannot send, remove,
change or reorder the held message. An older desktop may ask for a manual
retry after a blocked send. Review the queue again after expiry or a lost reply.

### Check current requests

With an individual `--answer-agent-question` or `--answer-agent-approval`
grant, run `ruca-remote --pairing-file "$LINK" chat "$CHAT" current-requests`
to read the live cards and their `marker.version`. The card kind identifies
the existing question or approval response command. For a versioned read,
pass `--version UUID` and concatenate each `json` piece using `--cursor`
with its `nextCursor` until that field is null. On `restart`, discard older
pieces and read the new version from the beginning. General chat access
alone cannot read these cards.

### Skip a displayed asynchronous Codex question

Choose an existing personal Codex conversation that you already intend to
share. Add `--allow-skip-async-questions CHAT_UUID` to the same chat’s
`--share-agent-chat` or `--control-agent-chat` grant. Sharing a chat also
exposes its normal history and queue. The additional grant lets paired
runtime clients read question titles and choices and dismiss the current
card for everyone. Mobile pairings cannot use either operation.

```sh
ruca-host --pairing-file "$LINK" --share-agent-chat "$CHAT" \
  --allow-skip-async-questions "$CHAT"
ruca-remote --pairing-file "$LINK" chat "$CHAT" handoff-status
ruca-remote --pairing-file "$LINK" chat "$CHAT" async-questions
ruca-remote --pairing-file "$LINK" chat "$CHAT" skip-async-questions --item-id "$ITEM"
```

Check `canSkipAsyncQuestions` in the handoff status. The Ruca read method
`ruca.agentSession.asyncQuestions` takes `sessionId` and returns the same
`sessionId`, `worktreeId`, `provider` and `createdMs` plus `card`. A null card
means there is nothing to skip. Review every question before using the
64-character lowercase hexadecimal `result.card.itemId` as `ITEM`.
An eligible card is a recorded asynchronous message from the main Codex
agent. A card has at most 16 questions with up to 16 choices each, within
32 KiB of combined text. Review cards containing detected credentials or
hidden text locally.

`agentSession.skipAsyncQuestions` takes only `sessionId` and `itemId`. It
returns `{"ok":true}` for the reviewed item or a harmless retry. The host
remembers one displayed ID per grant across CLI connections. Read the card
again after restarting the host or when a newer question arrives. The
original conversation, registration, directory, account, context and
worker must still match. Skipping keeps earlier questions dismissed and
sends no answer or terminal input. It never starts a provider, accepts a
tool request or resolves a blocking question or approval.

### Answer one displayed Claude question

Start the host with `--answer-agent-question CHAT_UUID` for each eligible
personal Claude chat. The owner must also opt in for
[one local text turn](../ruca-sessions/README.md#interactive-claude-questions).
A runtime client with `ruca.agentChat.questions.v1` can read the displayed
question, option labels and descriptions. Review what those fields may reveal
before granting access. The grant alone gives no message history, sending,
cancellation or Gemini approval permissions. General chat control alone
cannot answer. Mobile invitations are ineligible.

```sh
ruca-remote --pairing-file "$LINK" chat "$CHAT" questions
ruca-remote --pairing-file "$LINK" chat "$CHAT" respond-to-question \
  --turn-id "$TURN" --item-id "$ITEM" --expected-revision "$REV" \
  --option-id "$OPTION" --request-id "$REQUEST"
```

`ruca.agentSession.questions` lists live cards. `agentSession.respondToQuestion`
accepts the Ruca chat and turn identifiers, current item revision, a single
displayed option ID and a fresh request UUID. Only a successful matching
Claude tool result confirms delivery. On `question_unconfirmed`, repeat the
same request to check its status. A changed selection or another UUID cannot
overwrite the first decision.

### Reset provider context without deleting the conversation

The owner reviews `ruca-session chat context CHAT_ID`. An idle, unmanaged
chat can return a version. To enable the reset, share or control that chat
and grant `--allow-chat-clear CHAT_ID VERSION`. A control grant alone cannot
reset provider context. The next send starts a fresh provider thread.
History, attachments, model, instructions and account selection remain.

```sh
ruca-host --pairing-file "$LINK" --share-agent-chat "$CHAT" --allow-chat-clear "$CHAT" "$VERSION"
ruca-remote --pairing-file "$LINK" chat "$CHAT" commands
ruca-remote --pairing-file "$LINK" chat "$CHAT" clear-context --version "$VERSION" --request-id "$REQUEST"
```

The host compares the reviewed thread, account, last turn and workspace.
Running turns, pending prompts and a linked CLI prevent clearing. Retry with
the same request UUID after a lost response. A different request must refer
to a current approved version. The legacy `agentSession.hold`,
`agentSession.release` and `agentSession.restartResume` calls acknowledge
older clients only. They do not start providers or claim edit holds.

With a controlled chat, `chat CHAT_ID close TURN` stops only the selected
structured turn and waits for its worker to exit. It preserves the local
journal and pending queue. A stale number cannot close a more recent turn.
Bot and group work stays with its owner.

### Catalog changes from a runtime client

The operator can grant the following rights independently, repeating each
flag for every permitted path. A replaced checkout or a new registration at
the same path needs a new grant. Use the project IDs from `repositories` for project
operations. Hidden projects remain in the catalog with a `hiddenAt` timestamp.
This is a presentation preference and does not restrict access.

| Host flag | Commands in `ruca-remote` |
| --- | --- |
| `--edit-project-list PROJECT_ROOT` | `repo-hide --id ID`, `repo-unhide --id ID`, `repo-reorder --id ID1 --id ID2` |
| `--allow-activate-worktree PATH` | `worktree-activate --worktree ID_OR_PATH` selects the profile's active workspace for CLI operations |
| `--allow-unregister-project PROJECT_ROOT` | `repo-unregister --id ID` forgets the project and removes its catalog metadata, including selection and workspace notes. Files and Git checkouts stay on disk. |

Reordering moves only the named projects among their existing positions.
An unauthorized or duplicate ID rejects the entire request. Activation does
not open or switch desktop windows. Mobile credentials cannot change the catalog.

### Clone into an approved directory

```sh
ruca-host --pairing-file "$LINK" --allow-clone-repo "$SOURCE" "$PARENT" tools
ruca-remote --pairing-file "$LINK" repo-clone --url "$SOURCE" --destination "$PARENT" --folder-name tools
```

The host chooses the source, existing absolute parent path and new directory
name together. Use a public HTTPS Git URL without credentials, query parameters
or redirects, or an absolute path to a trusted local primary checkout. The client
must repeat the approved source exactly. The operator can grant up to eight
destinations. `--share-clone-parent` on its own grants only preflight checks.

Git runs in private staging with global configuration, credential helpers,
hooks and submodule recursion disabled. It has a two-minute timeout and does
not hold the catalog lock during the transfer. Publication requires an absent
destination on the profile's filesystem. Even an existing empty directory is
left untouched. A retry on a registered clone verifies its origin and keeps
local edits. An in-progress clone returns `clone_busy`. Use the same arguments
again after a lost reply.

#### Stop a clone before publication

With the same host approval, add `--cancellable` on the client. This works on
a direct runtime link, through SSH or through a registered WSL connection.
The client checks for `ruca.repo.cloneCancellable.v1` before sending the
source or destination. Older hosts require the original command.

```sh
ruca-remote --pairing-file "$LINK" repo-clone --cancellable \
  --url "$SOURCE" --destination "$PARENT" --folder-name tools
```

Press **Ctrl+C** once and wait for the result. The client asks the host to
stop Git and its helpers on the original connection. A disconnect requests
the same stop if the host sees it in time. The host closes cancellation
under the catalog lock immediately before publishing or reusing a checkout.
It never removes an existing destination or rolls back a published checkout.

| Client status | What to do |
| --- | --- |
| `cloned` | Use the returned `repoId`. Registration completed, possibly before the stop arrived. |
| `cancelled` | No new checkout was published by this operation. A fresh request can use the same approval. |
| `unconfirmed` | Check the host and destination before retrying. A lost reply can mean the project was already registered. |

Only `cloned` exits successfully. Git or authorization failures report a
separate error. If the host cannot confirm process termination or private
cleanup, it preserves the staging area and blocks new clones to that
destination for this host process. Have the owner inspect it before
restarting the host. A different folder at the same path is never treated
as staging to delete.

For RPC clients, `repo.cloneCancellable` takes the same arguments as
`repo.clone` plus a fresh nonzero UUID in `operationId`. The CLI generates
one unless given `--operation-id`. Only the original socket can invoke
`repo.cloneCancel`, with that operation ID and a different RPC request ID.
Each socket accepts one active clone and up to 64 distinct operation IDs.
Mobile links and preflight grants cannot use these methods.

Wait for both replies after requesting cancellation. The original result
contains `repo` or `{"cancelled":true}`, or reports the original error.
The stop result has `cancelled` and `outcome`. A `finished` outcome means
the operation settled before cancellation and can include a Git failure.
The host waits up to ten seconds for a stop to settle before reporting
`unconfirmed`. Keepalives do not extend this deadline. A cancellation
request cannot use a second connection to stop another client's work.

### Host preflight and model choices

`--share-host-diagnostics` enables `ruca-remote preflight`. It checks for
Git, gh and glab and caches the report for 30 seconds. Use `--force` to
refresh it. Authentication appears as `null` unless the operator supplies
`--check-github-auth /absolute/path/to/gh` or
`--check-gitlab-auth /absolute/path/to/glab`. Each approved CLI runs
`auth status --hostname` against its public service with a five-second timeout.
The host reports the exit status and discards stdout and stderr. A failed
check does not identify the reason for a login problem. The glab grant also
enables a fresh `ruca-remote gitlab-diagnose-auth` check for gitlab.com.

For a shared Codex conversation, `ruca-remote chat CHAT_UUID models` lists
the host's built-in model and reasoning effort choices. It does not query
the provider account. `chat CHAT_UUID options` includes the selected effort.

### GitLab project to-dos, job traces and retries

Each grant uses a registered primary checkout and its selected GitLab account.
The host pins the numeric project ID. The host and repository must still
match when the request completes.

| Host grant | Paired or SSH command |
| --- | --- |
| `--share-gitlab-todos PROJECT` | `gitlab-todos --repo ID [--done] [--page 2]` |
| `--share-gitlab-job-traces PROJECT` | `gitlab-job-trace --repo ID --job-id N [--log-excerpt]` |
| `--retry-gitlab-job PROJECT JOB PIPELINE` | `gitlab-retry-job --repo ID --job-id N --pipeline-id P` |

To-do pages include issue and merge request targets only. The host checks
the project of each returned record. Follow `nextPage` even if a filtered
page is empty. CI logs can contain secrets. Only enable trace access for
trusted clients. A trace is limited to 8 MiB of UTF-8. Pages return up to
256 KiB. Pass `nextOffset` to `--offset` while `more` is true, or use
`--log-excerpt` for the last 16 KiB.

Retrying a failed or canceled job can incur runner costs and run deployment
steps. It requires approval of the exact job and pipeline. The runtime
records an attempt before sending the POST and verifies the replacement's
project, pipeline, commit and job name. A second call rechecks the replacement
without reposting. If confirmation was lost, check the pipeline directly.

### Transfer managed skills

A skill contains instructions that an agent may use in future conversations.
Inspect the source and its assets before authorizing the exact hash. A
worktree grant for other files does not authorize skill installation through
these commands.

```sh
ruca skills inspect ./release-notes
ruca-host --pairing-file "$LINK" --share-managed-skills "$WORKTREE" \
  --install-skill "$WORKTREE" "$HASH" --share-skill-bundle "$WORKTREE" "$HASH"
ruca-remote --pairing-file "$LINK" skills --worktree "$WORKTREE" push ./release-notes --hash "$HASH" --preview
ruca-remote --pairing-file "$LINK" skills --worktree "$WORKTREE" push ./release-notes --hash "$HASH"
ruca-remote --pairing-file "$LINK" skills --worktree "$WORKTREE" list
ruca-remote --pairing-file "$LINK" skills --worktree "$WORKTREE" inspect release-notes
ruca-remote --pairing-file "$LINK" skills --worktree "$WORKTREE" pull release-notes --hash "$HASH" --output ./copy
```

Each host grant is independent. `--share-managed-skills` permits listing the
ledger and checking installed metadata. `--share-skill-bundle` permits downloading
one version. The client verifies the name and SHA-256 before publishing a new
directory without the host's ownership marker. It never replaces a local directory.

For updates use `--update-skill WORKTREE OLD_HASH NEW_HASH` on the host and
`push DIRECTORY --expected OLD_HASH --hash NEW_HASH` on the client. For removal
use `--remove-skill WORKTREE HASH` and `remove NAME --expected HASH`. Add
`--preview` to verify an install, update or removal without applying it.
Modified or unmanaged directories fail verification.

The client transfers up to 4 MiB of files, at most 1 MiB per file. An upload
belongs to one runtime connection. The host accepts identical repeated chunks
and discards a canceled, disconnected or expired upload. The client and host
both verify the complete package before installation. A repeat upload of the
already installed and unchanged version reports `changed: false`.

### Cancellable Git drafts from a local model

`--allow-git-draft WORKTREE PORT MODEL` permits a runtime client to send
staged or committed changes in the selected Git checkout to one Ollama model
on the host's IPv4 loopback interface. Only grant access to trusted clients
and a trusted local service. Drafts may reveal repository content. The
client cannot override the model, endpoint or launch command.

```sh
ruca-host --pairing-file "$LINK" --allow-git-draft "$WORKTREE" 11434 "$MODEL"
ruca-remote --pairing-file "$LINK" git-draft-models --worktree "$WORKTREE"
ruca-remote --pairing-file "$LINK" git-draft --worktree "$WORKTREE" --stream
ruca-remote --pairing-file "$LINK" git-draft --worktree "$WORKTREE" --review-base main
ruca-remote --pairing-file "$LINK" git-cancel-draft --worktree "$WORKTREE" --generation-id "$ID" --review
```

Without `--review-base` the source is the staged diff. A review uses the
merge base of HEAD and a local branch or a fully qualified local or tracking
ref. The host rejects empty diffs and diffs above 256 KiB. It checks the diff
again before returning the final draft. Drafting does not create a commit or
publish a review.

The client prints the generation UUID to stderr before sending the request.
To cancel from a second connection, supply that UUID and the same workspace.
Use `--review` only for review drafts. At most one generation can run in
each approved checkout. Closing the connection drops its model request.
With `--stream`, JSON lines on stderr contain provisional response fragments.
Use the validated final title and body on stdout. The local owner CLI also
accepts `ruca git --worktree PATH draft --model MODEL --stream`.

### Time schedules on a paired host

These flags apply to individual stored time schedules. The desktop runtime
and SSH route can read run states without receiving saved prompts, output or
provider error messages. The host checks the original bot and its workspace
registration for each request.

| Host permission | Corresponding commands in `ruca-remote schedule` |
| --- | --- |
| `--share-schedule ID` | `list`, `show ID`, `runs ID [--before SLOT_MS]` |
| `--manage-schedule ID` | Also `set ID --enabled true` or `set ID --enabled false` |
| `--remove-schedule ID` | Also `remove ID`. Past chats remain in the profile. |
| `--run-schedule ID --schedule-worker /absolute/path/to/ruca-session` | Also `run-now ID --request-id UUID` |

A manual run requires an enabled, idle schedule whose next slot is in the
future and a scheduler that is not paused. It leaves the next regular slot
unchanged. Reusing the request UUID returns the same chat. A scheduled run
still needs the ordinary scheduler service.

`--plan-schedule BOT_UUID SAVED_NAME` allows a client to propose a calendar for
that saved task. Use `schedule plan --creation-key UUID --bot BOT_UUID --saved SAVED_NAME --rrule EXPRESSION --timezone ZONE`.
The host saves a disabled plan. The operator can review it with
`ruca-session bot schedules`. Planning alone cannot start or enable a job.

### Fetch an approved worktree base

```sh
ruca-host --pairing-file "$LINK" \
  --allow-fetch-branch "$PROJECT" "$ORIGIN" main \
  --allow-fetch-review "$PROJECT" "$ORIGIN" pr 7 \
  --allow-fetch-review "$PROJECT" "$ORIGIN" mr 9
ruca-remote --pairing-file "$LINK" git-fetch --worktree "$PROJECT" --branch main
ruca-remote --pairing-file "$LINK" worktree-prefetch --repo "$PROJECT" --branch main
ruca-remote --pairing-file "$LINK" worktree-review-base --repo "$PROJECT" --pr 7
ruca-remote --pairing-file "$LINK" worktree-review-base --repo "$PROJECT" --mr 9
```

The operator supplies the primary checkout and its exact direct origin URL.
Choose a public HTTPS repository or a trusted local primary checkout. Each
grant selects one branch or review number. The server fetches only that
advertised head. It uses a private Git directory and the selected repository's
object store. Neither the current branch, the index nor `FETCH_HEAD` is changed.

Branch updates fast-forward `refs/remotes/origin/BRANCH` only. Review heads
are recorded separately under `refs/ruca/reviews/`. Results include the
reference and the verified commit for a subsequent worktree operation.
A deleted review or a changed origin is an error. Failed fetches may leave
unreferenced objects. Worktree creation requires its own approval.

### Advance a clean local Git branch

Use a separate grant for the checked-out branch, its current full commit ID
and the exact new tip reviewed by the operator. The checked-out branch and
the origin branch must have the same name. An origin fetch grant is also
required for `git-pull`. For a linked worktree, grant the fetch on the
registered primary project.

```sh
ruca-host --pairing-file "$LINK" \
  --allow-git-fast-forward "$WORKTREE" main "$FROM" "$TO" \
  --allow-fetch-branch "$PROJECT" "$ORIGIN" main
ruca-remote --pairing-file "$LINK" git-pull --worktree "$WORKTREE" \
  --branch main --expected-head "$FROM" --target-head "$TO"
```

Use `git-fast-forward` with the same arguments for an already fetched
`origin/main`. That operation requires no network access or fetch grant.
Both methods require a runtime pairing and advertise `ruca.git.advance.v1`.
They enforce the clean checkout restrictions of `git-switch-branch`, require
complete history and verify that the target descends from the approved
commit. A successful advance keeps the branch attached and updates its
files, index and applicable reflogs. A repeat at the approved tip returns
`advanced: false`.

A pull can refresh the origin tracking ref before a dirty checkout, a busy
lock or a diverging local branch prevents the second step. A different
advertised tip is rejected before replacing the tracking ref. If Git cannot
verify the final checkout, inspect the worktree, branch and reflogs locally.
No merge commit, force update, rebase or push is performed.

### Review a cherry-pick or revert on a paired checkout

The owner chooses one registered checkout, its checked-out local branch, the
full current HEAD, the operation and a full single-parent commit ID. Choose
one action per host. Use an absolute path for the registered worktree.
A runtime pairing with this grant can preview and confirm that change.
It cannot supply a replacement message or a different ref.

```sh
ruca-host --pairing-file "$LINK" --allow-git-commit-action "$WORKTREE" main "$HEAD_ID" cherry-pick "$COMMIT_ID"
ruca-remote --pairing-file "$LINK" git-cherry-pick --worktree "$WORKTREE" --commit-id "$COMMIT_ID"
# Review the expected HEAD, subject, paths, tree and candidate commit ID.
ruca-remote --pairing-file "$LINK" git-cherry-pick --worktree "$WORKTREE" --commit-id "$COMMIT_ID" --approval "$APPROVAL"
```

For a revert, select `revert` on the host and use `git-revert` on the client.
The new revert commit has the current HEAD as its parent. The existing
history stays in place. A cherry-pick keeps the original author and uses
the repository owner's configured committer. Commit timestamps are fixed
at preview time. Both commands check `ruca.git.commitAction.v1`.

Preview uses a private object store and leaves the real worktree, index,
refs and object database untouched. A merge conflict, an empty change or
an unsupported policy produces no candidate. Confirming a candidate requires
the original registration, checked-out branch, parent ID, commit policy
and a clean, idle checkout. The host applies the result through the same
private checkout and locked index, branch and reflog publication used for
fast-forward. On success a repeated request for the same approval returns
the receipt at the applied tip. A restart invalidates the approval.
For an unverified final checkout, inspect the branch, index and files locally
before trying a new operation.

The current scope is an ordinary files-based repository with complete
history, an unsigned commit policy, no applicable commit hooks, no custom
attributes and regular tracked files. Use local Git for a root or merge
commit, signature requirements, conflicts or a sequencer already in progress.
A preview covers up to 256 changed paths and 2,048 generated objects totaling
up to 64 MiB. Checkout snapshot limits also apply.

### Temporary image transfers

The host flag `--receive-clipboard-images` allows runtime credentials to
upload a PNG or JPEG and receive its temporary path on the host. Use this
for an image already saved to a file. The CLI does not read or change
the system clipboard. An SSH client can use the same commands on its target.

```sh
ruca-remote --pairing-file "$LINK" clipboard-image ./diagram.png
ruca-remote --pairing-file "$LINK" release-image "$HOST_IMAGE_PATH"
```

Uploads are connection-specific, expire after five minutes of inactivity,
and are capped at 18 MiB. Each CLI upload verifies a SHA-256 digest. The host
decodes the image with bounded dimensions and memory before creating a file.
The client cannot choose its directory or file name. Only files held by this
host instance can be released. Finished images expire after 15 minutes and
are cleaned up on orderly shutdown. A forced process exit can leave files
in the profile's `clipboard-images` directory. The host keeps at most 64
images and 128 MiB of retained image bytes per instance.

### Follow several terminals on one connection

```sh
ruca-remote --pairing-file "$LINK" terminal-multiplex --terminal "$FIRST" --terminal "$SECOND"
```

Use one to four distinct PTY UUIDs on a runtime with `--share-terminals PATH`
or `--control-terminals PATH`. The CLI prints JSON events tagged by terminal
and stream ID. It acknowledges output after writing it to stdout. Snapshots
arrive as start, chunk and end events. One terminal exiting does not end the
other subscriptions. SSH and WSL use the same protocol. Use `terminal-follow`
for reconnectable single-terminal byte cursors.

The underlying `terminal.multiplex` call uses encrypted version-one binary
frames. A client can negotiate byte credit and pause a stream. JSON
`terminal.subscribe` clients can request `outputAck: 1` and acknowledge
UTF-16 code units with `terminal.ackOutput`. Tokens belong to one socket.

With control permission a client may obtain a connection-specific
`terminal.openInputSession` for a registered live PTY and subscribe with
`inputAck: 1`. Sequence numbers start at one. Duplicate input is acknowledged
without resending. A gap asks for the next missing sequence. An unknown
delivery must not be resent. A viewport claim can replace the current owner.
Passive size updates must match that owner. Detaching the current owner
requests restoration of the original size. Inputs and viewport ownership do
not transfer to another socket. Mobile invites do not grant terminal access.

### Ask the desktop owner to open a browser tab

Browser requests are off by default. Open the registered workspace in the
Ruca desktop window, then run the host with the same profile. Keep the
pairing file outside the workspace. On the paired desktop use the absolute
workspace path on the host.

```sh
# On the host
ruca-host --pairing-file "$LINK" --allow-browser-review "$WORKTREE"

# On the paired desktop, one request at a time
ruca-remote --pairing-file "$LINK" browser --worktree "$WORKTREE" open-url https://example.org/docs
ruca-remote --pairing-file "$LINK" browser --worktree "$WORKTREE" tab-create
```

The owner sees the workspace path, web origin, exact address and request ID.
On Windows the existing Ruca window can leave its minimized state without
taking focus so it can display the review. If an address changes during
normalization, the review also shows what the peer supplied. In a small
window or with a long address, scroll to the end of the request or use
Page Down to reveal the open button. Only a local click on **Open in new
tab** or **Open blank tab** creates a tab. **Decline** and Escape leave the tabs alone. A blank tab
ignores the configured home page. On macOS the page loads inside Ruca.
On Linux and Windows the new tab uses Ruca’s private browser window.
After approval, the usual local browsing history and tab restore settings apply.

Keep the command connected. The first JSON line reports `submitted` with
`opened: false`. A second reports `opened`, `declined`, `invalidated`,
`expired` or `failed` with the same `requestId`. Only `opened` means Ruca
created the tab. It says nothing about whether the page loaded. Ctrl+C
disconnects the request. An unanswered request expires after 60 seconds.
If the connection fails after a click, check the host window before trying
again. Closing the connection does not undo a completed action.

The runtime capability is `ruca.browser.review.v1`. The paired methods
`browser.openUrl` and `browser.tabCreate` take `worktree`, a new version 4
UUID in `requestId` and an HTTPS `url`. Only `browser.tabCreate` can omit
`url` for a blank tab. The CLI generates a UUID unless you specify
`--request-id` before the subcommand. Reuse is rejected. The host accepts
up to 32 workspace grants and one outstanding request at a time. The host
and window each remember up to 4,096 request IDs for their lifetimes.

The host refuses mobile credentials and unapproved paths. The desktop
checks the current workspace, checkout identity, project registration and
live connection again on approval. Switching away, replacing the directory
or registering the project again invalidates the pending request.
Addresses are limited to 4,096 bytes. Files, scripts, embedded credentials,
recognized secret values and the private workspace origin are refused.
Never include secrets in a URL. A shell can retain command arguments.
The peer receives no URL, tab ID, page data, browsing history or network
events. This permission grants no control over existing tabs or other apps.

### Watch shared accounts, chats, workers and approvals

```sh
ruca-remote --pairing-file "$LINK" watch status
ruca-remote --pairing-file "$LINK" watch accounts
ruca-remote --pairing-file "$LINK" watch chat "$CHAT"
ruca-remote --pairing-file "$LINK" watch workers --worktree "$WORKTREE" "$RUN"
ruca-remote --pairing-file "$LINK" watch --count 2 approvals --worktree "$WORKTREE" "$BOT"
```

A state watch prints an initial JSON line and one line each time the sampled state
changes. Use Ctrl+C or `--count` to end it. The count includes the initial
snapshot. Each socket holds one watch. The host samples every 750 ms and
rechecks the original grants. Intermediate states may be coalesced. This
is a view of current state, not a durable event journal.

`accounts` shows the same approved Codex and Claude rows as `account list`.
When a slot becomes unavailable or an account is renamed or revoked, the
next snapshot omits the retired slot or account. Reusing the name does
not share a replacement registration. The watch never contacts a provider
or reads sign-in data. A chat grant alone cannot watch accounts.

`status` lists shared native chat states without text. A single chat watch
includes the latest turn preview, model settings and queued item IDs and
revisions. The same chat permissions apply to history reads. Worker and
approval watches use the selected workspace's run grants. They show up to
25 recent workers or 100 pending questions without prompts or answers.

For older worker pages use `run --worktree PATH dock RUN --before SEQUENCE`.
Use `acknowledge RUN TASK --settlement VALUE` with the exact returned settlement
and a planning grant. Pass `--unread` to undo an acknowledgement. Reading
`dock-result` requires the output grant. `dock-stop` needs the stop grant.

### Watch future chat completions

Share an existing native conversation with a runtime client. This grant also
permits the usual chat history reads. Choose only a chat you intend to share.

```sh
ruca-host --pairing-file "$LINK" --share-agent-chat "$CHAT"
ruca-remote --pairing-file "$LINK" watch --count 1 completions "$CHAT"
ruca-remote --pairing-file "$LINK" watch completions
```

The first line, `ready`, marks the start of observation. The next line for a
finished turn gives its chat ID, turn number as a string, opaque workspace
ID, recorded outcome and completion time in milliseconds. The command with
`--count 1` stops after one completion. Use Ctrl+C to stop earlier.
Omit the chat ID to follow the currently shared native conversations on
this connection. Controlled chats and already opened creation slots can
qualify. Imported, bot, group, automation and worker conversations do not.
Approval or question access alone gives no completion access.

`agentSession.subscribeTurnCompletions` with `{}` sends only new
`completion` events. Ruca's optional `sessionId` restricts the stream to
one chat. The CLI also sets `ready: true` for the opening receipt.
Prompt events are unsupported. Omit `includePrompts` or set it to false.
The host tracks unfinished turns across samples, including turns already
running at the initial read. It sends separate `success`, `failure` or
`cancellation` events even if several arrive together. A missing finish
time or an unexplained interruption yields no event. Prompts, answers,
error details and provider session IDs stay on the host.

The host ends the feed if a grant or chat identity changes or if more than
256 turn rows need checking in one sample. Starting a new watch establishes
a new baseline. Completions while disconnected are not replayed. Use
`chat "$CHAT" history` to check what you missed.

### Watch approved chat programs

Use an existing CLI installation grant. The read grant also permits
separate release and version checks, so review that permission before
sharing it. The watch itself never starts a program or contacts a service.

```sh
ruca-host --pairing-file "$LINK" --share-agent-cli "codex=$CODEX_EXECUTABLE"
ruca-remote --pairing-file "$LINK" watch availability
```

Use an absolute executable path. `agentSession.subscribeAvailability`
accepts `{}`. Each `availability` frame replaces the previous snapshot
and lists only host-approved Codex, Claude, Copilot and OpenCode launchers
(`opencode` or `opencode2`). `available` means the host's chat launcher
search finds the approved executable. The watch does not verify version
compatibility, sign-in or service health. An absent program has
`chatProgram: "missing"`. An unverified selection or an update in progress
reports `unknown`. Replacing a pinned installation ends the observation.
Reselect it on the host before sharing a replacement.

Both watches require a runtime pairing, have separate capabilities and use
the same one-watch limit as the other observations. Each line carries a
`subscriptionId` and a zero-based `revision`. To stop, send
`agentSession.unsubscribe` with that `subscriptionId` on the same
connection or close the socket. A new connection needs a new subscription.

### Inspect the program that started a PTY

With an existing read or control grant for the terminal's registered
workspace, use `ruca-remote terminal-agent-status ID` or
`ruca-remote terminal-inspect-process ID --scan-children`. The local
equivalent is `ruca-session inspect-process ID --scan-children`.

New interactive workers record the recognized launch agent without recording
its argument list. The host verifies the original worker and PTY process
birth times before reporting it as live. This identifies a directly launched
agent and does not infer which program was later started inside a shell.
Foreground status stays unknown when there is no independent evidence.
Child-process evidence distinguishes `children`, `no-children` and
`unverifiable`. The last of these does not establish that a shell is idle.

### GitHub work items over pairing and SSH

`--share-github-items PROJECT` shares task metadata, issue and PR descriptions,
discussion and review comments, and branch lookups for the selected origin.
Use `--share-github-field-options PROJECT` for label and assignee pickers,
`--share-github-quota PROJECT` for account quota counters, and
`--share-github-pr-files PROJECT` for changed PR file contents, including
PR fork revisions. These rights are independent. Each uses the primary
registered checkout, the direct origin and the host-selected account.

```sh
ruca-remote --pairing-file "$LINK" github --repo "$ID" slug
ruca-remote --pairing-file "$LINK" github --repo "$ID" list --query 'is:open label:bug'
ruca-remote --pairing-file "$LINK" github --repo "$ID" count --kind pr
ruca-remote --pairing-file "$LINK" github --repo "$ID" details 24
ruca-remote --pairing-file "$LINK" github --repo "$ID" comments 24 --review
ruca-remote --pairing-file "$LINK" github --repo "$ID" file 24 src/lib.rs --head-sha "$HEAD_SHA"
```

Search uses the single-repository GitHub.com task filters. Use `--kind issue`
or `--kind pr` for type-specific filters. A mixed list keeps independent counts
and page positions and reports unsuccessful sources in `incomplete`. Missing
counts do not become zero. File reads return at most 128 KiB of UTF-8 per
page. Supply `--original` for the base version and `--offset` with the previous
`next` while `more` is true.

### GitHub changes over pairing and SSH

Select a named account on the registered primary checkout. Each host flag
grants a separate action. The host checks the actor, repository and selected
issue or PR against GitHub when it starts and again for each request. A
mobile credential carries none of these grants.

| Host flag | Allowed `github-change` commands |
| --- | --- |
| `--upload-github-images PROJECT` | `upload` for an image on GitHub.com |
| `--create-github-issues PROJECT` | `create` |
| `--edit-github-issue PROJECT NUMBER` | `edit-issue` for the title, description or open state |
| `--comment-github-issue PROJECT NUMBER` | `comment` on that issue |
| `--edit-github-comment PROJECT ISSUE COMMENT_ID` | `edit-comment` for that author's comment only |
| `--delete-github-comment PROJECT ISSUE COMMENT_ID` | `delete-comment` for that author's comment only |
| `--edit-github-pr PROJECT NUMBER` | `edit-pr`, `title`, `state` |
| `--review-github-pr PROJECT NUMBER HEAD` | `review` and `reply` at the approved 40-digit commit |
| `--manage-github-pr PROJECT NUMBER HEAD` | `draft`, `ready`, `request-reviewers`, `remove-reviewers`, `thread`, `reaction`, `viewed` |
| `--auto-merge-github-pr PROJECT NUMBER HEAD` | `auto-merge` with `--strategy merge`, `squash`, `rebase` or `off` |
| `--rerun-github-checks PROJECT NUMBER HEAD` | `rerun` for failed jobs or `rerun --all` for all completed checks |
| `--merge-github-pr PROJECT NUMBER HEAD` | `merge` using a merge commit with that exact SHA |

For a separately authorized GitHub.com repository,
`github-change --repo ID --request-id UUID upload --input image.png`
sends one PNG or JPEG of up to 2 MiB. The host verifies the image and uses
a filename based on the request UUID. The response contains the URL.
No issue or comment is posted. This upload sends the selected image bytes
including any embedded metadata. A confirmed retry reconstructs the URL
from its saved asset ID. Live uploads depend on GitHub service support.

Use a fresh UUID for each intentional change. Keep it if the connection
breaks. For example, to post one comment on an approved issue, run

```sh
REQUEST_ID=$(uuidgen)
ruca-remote --pairing-file "$LINK" github-change --repo "$ID" \
  --request-id "$REQUEST_ID" comment 24 --body 'I verified this on the release branch.'
```

An edit needs `--updated-at` from a recent `github details` result. The host
compares the value before submitting. A concurrent provider edit can still
race that check. Review actions and merges take `--head`. GitHub also checks
the SHA in the merge request. Review management, auto-merge and check
reruns require separate approval of the exact head. Review thread and
reaction targets use GraphQL node IDs and must belong to this PR. The
host maps GitHub Actions checks to workflow runs on the selected repository
and commit. A batch of rerun requests can succeed partially. Inspect its
current state before retrying with another UUID.

For issue and PR details, issue edits, PR text or state edits and issue
comments, `--repo slug:HOST/OWNER/REPO` selects a registered project by its
direct GitHub origin. The same host grants still apply. A missing match or
multiple eligible checkouts with that slug are refused. A comment change
requires its numeric ID and `--updated-at` from the issue discussion. The host
checks the original author and parent issue even for a deletion.

```sh
ruca-remote --pairing-file "$LINK" github --repo slug:github.com/owner/project details 24
ruca-remote --pairing-file "$LINK" github-change --repo slug:github.com/owner/project \
  --request-id "$REQUEST" edit-comment 24 987 --updated-at "$WHEN" --body "Updated text"
```

The host reserves the UUID in its private profile before submitting and saves
only hashes and provider-issued IDs. Repeating an identical confirmed request
returns the stored receipt with `replayed` set to true. The same UUID cannot
be reused with a different action, target, account or content. An incomplete
receipt returns `github_change_unconfirmed` without submitting again. Inspect
the repository before creating a new request. An edit refused before sending
may have reserved the UUID as well.

### List, launch and recover shared agents

`ruca-remote agent list` includes explicitly shared chats and live terminals
whose directly launched agent and process identity can be verified. Chat
access and terminal access retain their own grants. Workspace IDs in this
list are opaque. Use `--worktree ID` or `--state` to narrow the list.
A terminal reports an unknown task state because a live process alone cannot
tell us whether the agent has finished a task.

```sh
ruca-remote --pairing-file "$LINK" agent list
ruca-remote --pairing-file "$LINK" agent show "$SESSION"
ruca-remote --pairing-file "$LINK" agent read "$SESSION" --limit 20
ruca-remote --pairing-file "$LINK" agent pane "$PANE_KEY" --worktree "$WORKTREE_ID"
ruca-remote --pairing-file "$LINK" agent terminal-id "$PANE_KEY" --worktree "$WORKTREE_ID"
```

Use the session ID from `orcaSessionId`. Chat reads return up to 100 recent
messages, with `limited` and `shortened` indicators when appropriate.
Use `chat SESSION item TURN answer` for longer content. Terminal reads return
visible lines of the PTY screen. The CLI never treats those lines as a
provider transcript. Headless terminal tabs have one leaf. Their pane keys
use the session UUID for both IDs and stop resolving on exit.

For a chat, choose the host-approved provider, worktree ID and slot from
`chat-create`. For a terminal, the host must have selected a recognized
agent executable with `--start-terminal` and `--terminal-program`. Its
arguments come from the owner. Choose a fresh operation UUID for each new
terminal. A terminal launch grant alone does not allow reading its screen.

```sh
ruca-remote --pairing-file "$LINK" agent launch codex --surface chat \
  --worktree "$WORKTREE_ID" --operation-id "$SLOT_UUID"
ruca-remote --pairing-file "$LINK" agent launch claude --surface terminal \
  --worktree "$ROOT" --operation-id "$REQUEST"
ruca-remote --pairing-file "$LINK" agent replay claude --surface terminal \
  --worktree "$ROOT" --operation-id "$REQUEST"
```

After a lost response, `replay` only looks for the matching session and
checks the original grant. It does not start an agent. A missing receipt
does not confirm whether an earlier launch started. Inspect the workspace
before making a new request.

### Continue an interrupted chat

A controlled chat's `info` result includes `continuation.turnItemId` only
when the latest native turn can be continued on its original provider thread.
Pass that exact ID to `continue`. It is an opaque reference on the current
host process. Only one request can admit the continuation. An identical retry
can return its turn number with `replayed` set to true. Admission does not
mean the provider has completed the turn. Read `history` to check the result.

```sh
ruca-remote --pairing-file "$LINK" chat "$CHAT" info
ruca-remote --pairing-file "$LINK" chat "$CHAT" continue "$TURN_ITEM_ID"
ruca-remote --pairing-file "$LINK" chat-recovery
```

`chat-recovery` lists eligible controlled chats interrupted before the host
started. No agent runs at startup. Choose one listed chat and use
`chat CHAT resume TURN_ITEM_ID` or `chat CHAT dismiss TURN_ITEM_ID`.
Dismissal hides the startup offer for the lifetime of this host. A deliberate
`continue` remains available through the chat itself. A newer turn,
changed provider thread or account, or a nonempty queue prevents submission.
After restarting the host, check the new offer before taking any action.
The provider receives the same verification instruction as Continue in
the desktop app. The old prompt and attachments are not resubmitted.

To change one idle Codex chat's reasoning effort, use
`chat CHAT effort --model MODEL high` or `chat CHAT effort --model MODEL --clear`.
The selected model must still match. Choose a level returned by
`chat CHAT models`. Changes leave the default picker settings for new desktop
conversations intact.

### Share workspace token counts

`--share-workspace-usage WORKTREE` shares provider-level counts for
completed native turns in one registered workspace, including bot work.
The client can request UTC calendar days or a combined interval without
receiving chat IDs, prompts, answers, account names or worker commands.
The host accepts only `ruca:nativeTurns` through this usage permission.
Sharing a conversation does not enable workspace usage reports.

```sh
ruca-remote --pairing-file "$LINK" usage --worktree "$ROOT" --days 7 --daily
ruca-session usage --cwd "$ROOT" --days 7 --daily
```

Compare `measuredTurns` with `completedTurns` before interpreting a total.
Older turns can lack counters. [Measurement and date rules](../ruca-sessions/README.md#report-native-chat-usage)

### Shared agent picker preferences

The owner can share the profile's default and disabled agent IDs with
`--share-agent-preferences` or `--share-host-diagnostics`. Only
`--edit-agent-preferences` permits changes. Read the current revision before
each edit. A concurrent change from the desktop, the local CLI or another
runtime client causes a `settings_changed` error.

```sh
ruca-remote --pairing-file "$LINK" agent-settings
ruca-remote --pairing-file "$LINK" agent-settings default codex --revision "$REVISION"
ruca-remote --pairing-file "$LINK" agent-settings availability claude \
  --enabled false --revision "$NEXT_REVISION"
```

Choose `auto` for automatic selection or `blank` for an empty terminal.
Disabling the selected default resets it to automatic. A disabled agent
cannot be selected as default. This permission does not authorize running
a command, modifying its arguments or changing provider permission modes.

### Terminal command and agent prompt templates

Global and project-specific quick commands have independent grants. Only
share a scope if it is safe to disclose all of its saved text. Neither
reading nor editing a template runs a command, sends a prompt or grants
terminal control. The saved `appendEnter` preference is metadata.

| Scope | Read | Read and edit |
| --- | --- | --- |
| Global | `--share-quick-commands` | `--edit-quick-commands` |
| One registered project | `--share-project-commands PROJECT` | `--edit-project-commands PROJECT` |

Omit `--repo` for global templates. Use the primary project path or ID
for project templates. A fresh registration cannot access old templates.
Each scope holds up to 64 entries totaling 256 KiB. IDs may contain letters,
numbers, dash, underscore, colon and period. Each entry has its own revision.

```sh
ruca-remote --pairing-file "$LINK" quick --repo "$ID" list
ruca-remote --pairing-file "$LINK" quick --repo "$ID" terminal validate \
  --label "Check the project" --command "cargo check --locked"
ruca-remote --pairing-file "$LINK" quick --repo "$ID" prompt review \
  --label "Review the diff" --agent codex --prompt "Check the staged changes"
ruca-remote --pairing-file "$LINK" quick --repo "$ID" delete validate --revision "$REVISION"
```

Use `--revision` to edit an existing entry. Creation requires an unused ID.
After a conflict or lost reply, list the scope again. These headless templates
live separately from the desktop's saved window state. The [local owner CLI](../ruca-sessions/README.md#exchange-quick-commands)
can read a selected desktop entry or export a template to a new file.

### Browse selected Jira issues and attachments

Use the existing `--share-jira-site SITE` and repeated
`--share-jira-issue KEY` grants for runtime issue cards, full issues and
comments. A page scans at most eight approved keys with two concurrent
summary reads. Search compares the title and key locally, so the query
is never passed to Jira as JQL. Read `unavailable` for skipped resources.
Continue with `--after` and `nextAfter` even if a search page has no matches.
For a large issue or comment page, use `jira-stream` instead of a single reply.

```sh
ruca-remote --pairing-file "$LINK" jira-tasks --site "$SITE" list
ruca-remote --pairing-file "$LINK" jira-tasks --site "$SITE" search payments
ruca-remote --pairing-file "$LINK" jira-tasks --site "$SITE" get ENG-7
ruca-remote --pairing-file "$LINK" jira-tasks --site "$SITE" comments ENG-7 --limit 10
```

To share an image, add `--share-jira-image ENG-7 12345` on the host and run
`jira-tasks --site "$SITE" image ENG-7 12345 --output diagram.png` on the client.
The host verifies that the issue lists that numeric attachment and retrieves
it from the selected API without following a response URL or a redirect.
Only PNG, JPEG, GIF and WebP up to 2 MiB are supported here. The client checks
the declared size, format signature and digest and creates a new local file.

### Draft a Jira title from an unsaved description

Use `--allow-jira-summary SITE PORT MODEL` to select the site label and a
model served by Ollama on the host's IPv4 loopback interface. This grant
does not require Jira credentials or permit site access. It sends only
the supplied description and optional project and issue type names to
the selected model. Review the returned title before creating an issue.

```sh
DRAFT=$(uuidgen)
REQUEST=$(uuidgen)
ruca-remote --pairing-file "$LINK" jira-tasks --site "$SITE" summarize \
  --draft-id "$DRAFT" --request-id "$REQUEST" --input description.txt
```

To cancel from a second connection, run `jira-tasks --site "$SITE" cancel
--draft-id "$DRAFT" --request-id "$REQUEST"` with the same pairing. Use a
fresh request UUID for each generation. One title request can run at a time.
Disconnecting also drops the model request. Descriptions are limited to
32,000 UTF-16 units and a title to 255.

### Make targeted Linear changes

Use `linear-change --workspace ORGANIZATION_UUID` over a runtime pairing
or SSH. The host captures a named account at startup and verifies the
current viewer, organization, registration and target before each change.
Read and write permissions are independent.

| Host flag | Commands allowed |
| --- | --- |
| `--share-linear-issues ACCOUNT` | `context ISSUE_UUID` |
| `--share-linear-comments ACCOUNT` as well | `context ISSUE_UUID --comments 1..5` |
| `--create-linear-issues ACCOUNT TEAM_UUID` | `create` and `task` in that team |
| `--create-linear-projects ACCOUNT TEAM_UUID` | `project` for that team |
| `--edit-linear-issue ACCOUNT ISSUE_UUID` | `edit` and `save` on that issue |
| `--link-linear-issue ACCOUNT ISSUE_UUID` | `link` with a credential-free HTTP(S) URL |
| `--relate-linear-issues ACCOUNT ISSUE_UUID OTHER_UUID` | `relate` for the ordered pair |

```sh
ruca-remote --pairing-file "$LINK" linear-change --workspace "$ORG" context "$ISSUE" --comments 3
ruca-remote --pairing-file "$LINK" linear-change --workspace "$ORG" task \
  --team "$TEAM" --write-id "$WRITE_ID" --title "Validate new build" --priority 2
ruca-remote --pairing-file "$LINK" linear-change --workspace "$ORG" save "$ISSUE" \
  --updated-at "$UPDATED" --clear-estimate --due-date 2027-01-07
```

Choose a fresh version 4 UUID for each new issue, project, attachment or
relationship. The service receives this ID. If a reply is lost, the host
checks for that same record and its requested fields. Inspect the specified
ID before starting another write. Edits check the observed `updatedAt`
before sending. A concurrent provider change may still race that check.
Use `--clear-due-date` and `--clear-estimate` to remove saved fields.
An edit which already matches the requested values returns `unchanged`.

### Choose a named home for an approved chat

By default, a new chat slot uses the provider's ambient profile. The host
can restrict a slot to one or more existing private Codex or Claude homes
with repeated `--allow-chat-account SLOT_UUID NAME` arguments. The slot's
provider determines the account type. This grant permits agent turns with
that account. Only grant it to a trusted client. No provider directory,
access token or sign-in data is returned by the account list.

```sh
ruca-host --pairing-file "$LINK" --create-agent-chat "$SLOT" codex "$ROOT" \
  --chat-session-worker "$SESSION_BIN" --allow-chat-account "$SLOT" work
ruca-remote --pairing-file "$LINK" account list
ruca-remote --pairing-file "$LINK" account select-codex "$SLOT" "$ACCOUNT_ID"
```

Selecting an account opens the slot's one conversation without sending a
prompt. Use `select-claude` for a Claude slot. With a single approved home,
`chat-create SLOT` also selects it. With multiple choices, explicitly name
one. Repeat the selection with `--replay-only` to recover an existing chat.
After a host restart, retrieve fresh account handles. A new registration,
a different account or a replacement directory cannot take over a chat.

The separate host flags `--share-agent-account PROVIDER NAME`,
`--rename-agent-account PROVIDER NAME` and `--revoke-agent-account PROVIDER NAME`
permit listing, renaming or disabling future use of one registration. Use
`account rename-codex ACCOUNT_ID NEW_NAME` or `account remove-codex ACCOUNT_ID`
with the relevant grant. Claude has the corresponding commands. Renaming
retires the original host label. Revocation retains the provider files and
does not stop an already running process.

### Offline plugin catalog grants

Review the [local catalog](../ruca-cli/README.md#offline-plugin-catalogs)
and its package fingerprints on the host. Repeat the flags for each
authorized alias or worker.

| Operator choice | Runtime permission |
| --- | --- |
| `--offer-plugin-catalog ALIAS DIRECTORY CATALOG_SHA` | Register the reviewed local document under this alias once |
| `--share-plugin-catalog ALIAS` | Read an existing catalog and its release metadata |
| `--remove-plugin-catalog ALIAS CATALOG_SHA` | Remove this registration, preserving installed code |
| `--install-catalog-worker ALIAS DIRECTORY WORKER_SHA` | Install one approved worker from an already registered catalog, disabled |

```sh
ruca-remote --pairing-file "$LINK" plugin catalog-list
ruca-remote --pairing-file "$LINK" plugin catalog-add team --fingerprint "$CATALOG_SHA"
ruca-remote --pairing-file "$LINK" plugin catalog-list --catalog team --offset 0 --limit 10
ruca-remote --pairing-file "$LINK" plugin install acme.counter --fingerprint "$WORKER_SHA"
ruca-remote --pairing-file "$LINK" plugin catalog-remove team --fingerprint "$CATALOG_SHA"
```

The catalog response omits paths and repository URLs. A catalog grant
alone never authorizes installation or activation. After initial registration,
the owner must grant installation separately. The host revalidates both
the package and the original catalog registration inside the worker write
transaction. Removing and re-adding even an identical document invalidates
previous installation and removal grants.

### Approved plugin workers

The host can share selected trusted-worker packages with runtime clients.
Inspect the installed worker with `ruca --json plugin inspect PLUGIN`
and review the source and the `approvalFingerprint` before enabling a grant.
The host checks the installation identity, code and dependency hashes
inside the transaction used for the operation. Reinstalling the same
worker does not transfer its old grants.

| Host option | Scope |
| --- | --- |
| `--share-plugin ID` | Name, version, fingerprint, enabled state and declared actions |
| `--share-plugin-panel ID SHA PANEL` | Only the reviewed static panel of this enabled worker |
| `--share-plugin-logs ID` | Also list redacted invocation outcomes |
| `--manage-plugin ID SHA` | Enable or disable that installed snapshot |
| `--allow-plugin-command ID SHA COMMAND` | Invoke the exact declared command, including any data it returns |
| `--allow-plugin-event ID SHA EVENT` | Deliver one declared event type |
| `--allow-plugin-workspaces ID SHA` | Allow the worker's declared `workspace:read` access during approved calls, including project names and local paths |
| `--control-plugin-system` | Change the global worker and theme switch after checking its current state |
| `--uninstall-plugin ID SHA` | Remove the selected worker and erase its private data |

```sh
ruca-remote --pairing-file "$LINK" plugin list
ruca-remote --pairing-file "$LINK" plugin inspect counter
ruca-remote --pairing-file "$LINK" plugin consent counter enable --fingerprint "$SHA"
ruca-remote --pairing-file "$LINK" plugin run counter increment \
  --request-id "$REQUEST" --args '{"step":1}'
ruca-remote --pairing-file "$LINK" plugin logs counter
```

Review the worker before allowing any invocation. Its own settings and
stored data may affect the result. The command or event UUID commits in
the same transaction as the worker's state. Repeating a successful call
returns a completion receipt without re-running the worker or retrieving
the original result. Failed activations roll back worker changes. Log
entries contain declared operation names and outcomes. Arguments, console
output, exception details and returned values stay out of the log.

**Install or update from a reviewed host directory.** Inspect the local
folder with `ruca --json plugin inspect FOLDER`. For a new worker use
`--install-plugin-source FOLDER NEW_SHA`. To update an installed worker from
its original directory, use `--update-plugin-source ID OLD_SHA NEW_SHA`.
A paired client can list the offered snapshots, recheck one using
`plugin refresh ID`, then run `plugin install ID --fingerprint NEW_SHA`
or `plugin update ID --fingerprint NEW_SHA`. Only the owner chooses a
directory. These approvals are single-use. A changed source fails before
publication. The new worker is saved disabled, with no automatic activation.

### Share one static plugin panel

On the host, [preview the installed panel](../ruca-cli/README.md#static-plugin-panels)
and review its exact text. Use the full `approvalFingerprint` from the list
as `SHA`. Both the plugin system and the selected worker must already be on.
Each flag grants one panel to runtime clients. Mobile invites have no access.

```sh
ruca plugin worker panels sample.tools
ruca plugin worker panel sample.tools review
ruca-host --pairing-file "$LINK" --share-plugin-panel sample.tools "$SHA" review
```

On the paired client, run `ruca-remote --pairing-file "$LINK" plugin panel sample.tools review`.
The `plugins.readPanelEntry` request accepts only `pluginKey` and `panelId`.
The Ruca response is the same fixed display tree as the local preview.
There is no guest frame, executable entry, session token or action channel.
The host reads no files from the original plugin folder and returns no
module source, settings, logs or worker storage. Panel access grants no
plugin listing or command access, and `--share-plugin` alone grants no panels.

Disabling the worker or plugin system blocks reads. Changing the package
or removing and reinstalling it invalidates the grant, even if the old
contents return. Review the new installation before restarting the host
with a fresh grant.

### Start a blank bot chat

A runtime with `--edit-bot-board BOT` can open a dedicated blank chat using
`ruca-remote --pairing-file "$LINK" bot new-session --bot "$BOT" --request-id "$REQUEST"`.
The resulting `sessionId` uses the bot's provider. Concurrent opens can
share an unused blank thread. A repeated request UUID returns its original
thread even after messages arrive. This command never starts the provider.
Reading or sending chat content requires separate chat permissions.

### Bot profile and group administration

`--create-bot SLOT_UUID PROVIDER WORKTREE` authorizes one registration in
an active project. Choose a separate UUID for each slot. `bot-admin choices`
returns eligible providers and opaque workspace IDs. Repeating the same
request, even after restart, returns the registered bot ID. Changing the
role or project registration cannot repurpose the slot. Creating a bot does
not send work to it or share its private information.

| Host option | Permitted operation |
| --- | --- |
| `--delete-empty-bot BOT REVISION` | Remove only this reviewed, unused registration while keeping the folder |
| `--share-bot-profile BOT` | Read that role, including instructions, via `bot-admin roster` |
| `--edit-bot-profile BOT` | Also replace the role at the reviewed revision, affecting future prompts |
| `--create-bot-group SLOT_UUID BOT` | Create one group with exactly the configured roster. Repeat for each required member |
| `--manage-bot-group GROUP` | View or change the name, member list and sort key with the current group revision |
| `--delete-empty-bot-group GROUP REVISION` | Remove this exact empty group once at the reviewed revision |
| `--allow-group-member GROUP BOT` | Permit adding this additional bot to the managed group |
| `--stop-bot-group GROUP` | Stop selected worker replies on one existing group post |

```sh
ruca-remote --pairing-file "$LINK" bot-admin choices
ruca-remote --pairing-file "$LINK" bot-admin create "$SLOT" --name Reviewer \
  --purpose "Review changes in this workspace"
ruca-remote --pairing-file "$LINK" bot-admin roster
ruca-remote --pairing-file "$LINK" bot-admin create-group "$GROUP_SLOT" --name Review
ruca-remote --pairing-file "$LINK" bot-admin update-group "$GROUP" \
  --revision "$REVISION" --member "$BOT_ONE" --member "$BOT_TWO"
```

The owner can preview an unused registration with
`ruca-session bot remove-empty BOT`. Supply the returned role revision to
`--delete-empty-bot BOT REVISION`. The approved runtime can then run
`ruca-remote --pairing-file "$LINK" bot-admin delete-empty-bot "$BOT" --revision "$REVISION"`.
The host rechecks the current role and dependencies in the removal transaction.
A newly opened chat, saved task, group membership, memory history, tool
selection or other bot state blocks the removal. A role or board edit grant
alone cannot remove a bot. There is no folder deletion option.

`bot-admin reorder-group GROUP --revision N --sidebar-order 5` changes a
single group's position. Ranked groups come first, with the UUID breaking
ties. `bot-admin delete-empty-group GROUP --revision N` requires a separate
grant. A new thread, post or worker chat blocks removal, even when the
roster revision has not changed. Existing bots and their work stay in place.

Role edits replace all role fields. Group edits with member arguments
replace the entire roster. With no members specified, a name edit keeps
the existing roster. Group administration does not grant access to messages
or enable starting agent turns. Select a group read or note grant separately.

### Google Workspace permissions

Use a dedicated, short-lived OAuth access token with just the scopes needed by
the selected services. Supply one token through a noninteractive pipe, closed
after the token. Keep secrets out of command lines and inherited environments.
For example, with a private token file outside every shared directory:

```sh
ruca-host --listen 127.0.0.1:0 --pairing-file "$LINK" \
  --google-token-stdin --share-google-calendar primary \
  --share-gmail-search alerts 'label:alerts' --share-gmail-message "$MESSAGE" \
  --edit-google-document "$DOC" --edit-google-sheet "$SHEET" 'Data!A1:C10' \
  < "$PRIVATE_TOKEN_FILE"
```

The host holds the credential in memory. Restart with a new token after expiry
or revocation. The SSH foreground mode already uses stdin and cannot share
this input. Only a runtime pairing with `ruca.google.workspace.v1` can call
these commands. Each permission applies to all runtime clients on this host.

| Host option | Allowed `ruca-remote google` operations |
| --- | --- |
| `--share-google-calendar-list` | `calendars` lists calendar metadata for the account |
| `--share-google-calendar CAL` | `events CAL` and `event CAL ID` report summaries, times, status and ETags |
| `--create-google-events CAL` | `add-event CAL --request-id UUID --title TEXT --start YYYY-MM-DD --end YYYY-MM-DD` creates an all-day event with an exclusive end date and no invitees |
| `--edit-google-event CAL ID` | `event CAL ID` and `rename-event CAL ID --etag ETAG --title TEXT` using the quoted ETag |
| `--share-google-folder ID` | `folder ID` and `search-files ID NAME` list direct children by metadata |
| `--share-google-file ID` | `file ID` returns file metadata |
| `--share-google-document ID` | `doc ID` returns plain text from the document body and its revision |
| `--edit-google-document ID` | Also `append ID --revision REV --text TEXT` and `replace ID --revision REV --find MATCH --text TEXT` using a required revision ID. Replacement covers all case-sensitive matches in the document |
| `--share-google-sheet ID RANGE` | `sheet ID RANGE` returns displayed cell values and a snapshot hash |
| `--edit-google-sheet ID RANGE` | Also `write ID RANGE --revision HASH --values '[["ready",1]]'` for raw values within the chosen rectangle |
| `--share-gmail-search ALIAS QUERY` | `mail-search ALIAS` returns message and thread IDs for the fixed search |
| `--share-gmail-message ID` | `message ID` returns From, To, Date and Subject headers |
| `--share-gmail-text ID` | Also `message ID --body` includes inline UTF-8 plain text up to 512 KiB |
| `--edit-gmail-label ID LABEL` | `label ID LABEL --add true` or `--add false` for one custom label ID, INBOX, UNREAD, STARRED or IMPORTANT |
| `--share-google-contacts` | `contacts QUERY` searches the address book for names, email addresses and phone numbers |

Run `ruca-remote --pairing-file "$LINK" google status` to see permission counts
and search aliases. This reports configuration without validating the token
against Google. A listed message or file still needs its own read permission.
Repeat a paged command with the same arguments and `--cursor UUID` from
`next` to continue. The host keeps up to 128 page references for ten minutes.
Use `--limit` from 1 to 100, default 20.

Specify a tab and an exact, finite A1 rectangle of up to 20,000 cells.
Sheets rechecks displayed values immediately before writing. Another editor
can still change cells between those two requests, and changes with identical
displayed values can go undetected. Use a dedicated range when concurrent
edits are possible. Reuse the same UUID to reconcile an uncertain event
creation. Inspect the destination after any unconfirmed write before retrying.
The runtime does not send mail, expose attachments, share files, manage OAuth
or disclose saved Gmail queries in results. An operator-provided search query
is visible in the local host command line.

### Select a signed backend release

Use `--share-managed-runtime ROOT` for version, selected archive hash,
publisher fingerprint and health. The dedicated private runtime directory
must be outside writable worktrees. Keep host credentials elsewhere.
This feature handles native backend bundles. It never starts an installer,
executes the selected tools or restarts a service.

To offer a package, supply the absolute paths of a signed local manifest and
an independently trusted publisher public key. Put the archive beside the
manifest. See [signing backend bundles](../ruca-update/README.md).

```sh
ruca-host --pairing-file "$LINK" --share-managed-runtime "$ROOT" \
  --offer-managed-release "$MANIFEST" "$PUBLIC_KEY" --allow-managed-action install
ruca-remote --pairing-file "$LINK" managed-runtime status
ruca-remote --pairing-file "$LINK" managed-runtime check
ruca-remote --pairing-file "$LINK" managed-runtime stage --approval "$APPROVAL"
ruca-remote --pairing-file "$LINK" managed-runtime progress
ruca-remote --pairing-file "$LINK" managed-runtime install --approval "$APPROVAL"
```

Check the operation, platform, version and SHA-256 before copying `approval`
from the host response. A release offer permits staging a private verified
copy for the running host. A separate action grant permits a single change
to the reviewed local selection. The client cannot supply a feed, key,
directory, version or process command.

| Operator action | Selected release |
| --- | --- |
| `install` | An initial signed release at an empty selection |
| `update` | A newer verified release from the original publisher |
| `recover` | The exact signed package recorded for the active version |
| `rollback` | The verified previous version already stored on the host. Omit the release offer |

Use the matching `managed-runtime` command and the same approval on retry.
An owner changing the selection, replacing the runtime root or presenting
a different signed release requires another review. Only runtime pairings
can see or change the selection. Check `healthy` and `stale` after a lost
reply. Use `ruca-update runtime --root "$ROOT" path ruca-host` locally to
obtain the verified executable path for a later owner-controlled restart.

### Read-only MCP configuration

Choose up to 16 registered workspace roots with `--share-mcp-servers WORKTREE`.
Each grant covers the root's `.mcp.json`. A separate `--share-user-mcp-servers`
grant covers only `mcp-servers/.orca/bot-tools.json` under the active Ruca
profile. The host checks source identity and contents on each request. A
changed file or registration requires a new review and host grant. Sources
are limited to 256 KiB each. The host does not search provider homes.

| Runtime client subcommand | RPC | Result |
| --- | --- | --- |
| `mcp-servers list` | `mcpServers.list` | Approved names, opaque IDs, transport, scope, restrictions, enabled state and configuration completeness. |
| `mcp-servers details ID` | `mcpServers.details` | One redacted record and a version token. Copy the ID from the current list. |
| `mcp-servers config-problems` | `ruca.mcpServers.configProblems` | Local configuration issues with `runtimeChecked: false`. |
| `mcp-servers preview-paste --stdin` | `mcpServers.previewPaste` | Proposed names with collisions resolved against the approved inventory. Requires `--allow-mcp-paste-preview`. |

The metadata capability is `ruca.mcpServers.metadata.v1`. Replies omit raw
commands, argument values, endpoint URLs, headers, environment variables and
credential handles. Server names remain visible. The preview capability
`ruca.mcpServers.previewPaste.v1` accepts a separate input pipe with up to
6 KiB of UTF-8 text. Supported input includes JSON definitions, a direct
HTTP or HTTPS URL, and simple command lines. The host parses the supplied
text without saving it, running a command or making a connection. A partial
inventory blocks previews. See the [CLI example](../../docs/backend-operations.md#inspect-mcp-configuration).
Mobile clients cannot use these grants. The diagnostic does not implement
live `mcpServers.problems`.

### Composio tool selections

The runtime grant `--share-bot-tools BOT USER` shares the tool names already
saved for one bot and one named Composio user in this profile. It also
reports the names that a client may edit. It needs no project key. Grant
individual edits with `--edit-bot-tool BOT SLUG` for each allowed tool.

```sh
ruca-host --pairing-file "$LINK" --share-bot-tools "$BOT" user_123 \
  --edit-bot-tool "$BOT" GMAIL_LIST_DRAFTS --edit-bot-tool "$BOT" GMAIL_GET_DRAFT
ruca-remote --pairing-file "$LINK" bot-tools --bot "$BOT" list
ruca-remote --pairing-file "$LINK" bot-tools --bot "$BOT" context
ruca-remote --pairing-file "$LINK" bot-tools --bot "$BOT" add GMAIL_LIST_DRAFTS --version "$VERSION"
```

Use the latest returned `version` for every change. `remove SLUG` deselects
one name. `update --tool SLUG --tool SLUG` replaces the editable subset,
and `update --clear` clears only that subset. A change by the owner or a
host restart can require a fresh version. None of these commands installs
an MCP server, runs tools or sends a bot prompt.

For live read-only discovery, additionally pass `--share-composio-catalog BOT`
for `apps`, `app SLUG` and `details TOOL` or `--share-composio-connections BOT`
for `connections`. Both require `--composio-key-stdin`. Supply a single key
over noninteractive stdin and close the pipe. Google token input and SSH
foreground mode also use stdin, so run those on a separate host process.
The remote client receives app slugs and connection statuses without
account identifiers, credentials or authorization links. Public descriptions
are limited to 4 KiB. Pass the returned `next` as `--cursor` with unchanged
filters for the next page. The operator CLI handles hosted sign-in links
and disconnection. Mobile invitations have no access.
