# Artifact publishing and sharing

A local ruca administrator can publish an HTML or Markdown snapshot from an active registered worktree. The published copy has a UUID and revision. Changes to the source file become visible after an explicit update. A paired runtime can read published copies when the host operator grants access to that worktree.

```sh
ruca artifact --worktree "$worktree" publish --source-key release-notes --file docs/release.md --title 'Release notes'
ruca artifact --worktree "$worktree" lookup --source-key release-notes
ruca artifact --worktree "$worktree" update "$slug" --revision 1 --file docs/release.md
ruca-host --share-artifacts "$worktree" --pairing-file runtime.link
ruca-remote --pairing-file runtime.link artifact --worktree "$worktree" list
ruca-remote --pairing-file runtime.link artifact --worktree "$worktree" show "$slug"
ruca-remote --pairing-file runtime.link artifact --worktree "$worktree" read "$slug" --revision 2 --offset 0 --length 65536
ruca artifact --worktree "$worktree" unpublish "$slug" --revision 2
```

The local administrator controls the profile through its OS account. The host authenticates paired runtime credentials and rechecks the directory identity and active worktree registration on each request. The grant is read-only. Mobile credentials cannot use it. The source key is local metadata. Paired responses contain only the document's published name, optional title, MIME type, size, timestamps, UUID and revision.

Each snapshot contains up to 10 MiB of UTF-8 and each active worktree can publish up to 256 documents and 128 MiB. File selection resolves beneath the worktree and rejects symlinks. A list page contains up to 100 metadata records, ordered by UUID with a continuation cursor. Reads return up to 64 KiB of source bytes per request, base64 encoded. Decode the chunks as bytes before decoding UTF-8 because a range can end inside a character. Use the returned `nextOffset` with the same revision.

Publication and revocation use SQLite transactions in the private profile file `published-artifacts.sqlite3`. Repeating an identical publish returns its existing UUID. Updating or revoking requires the expected revision. Unpublishing makes later reads of that UUID fail, including pending pagination by offset. Republishing the same source key creates a fresh UUID. Previously downloaded copies remain with their recipients.

## Public read links

An owner can issue a separate bearer link for an already published snapshot. Start a dedicated HTTP listener for its registered worktree. The default binds an ephemeral loopback port and prints the selected origin. A fixed local port makes links usable across server restarts.

```sh
ruca artifact --worktree "$worktree" serve --listen 127.0.0.1:8174
```

Use a second terminal to issue the link and read it back by source key. The owner chooses the lifetime in seconds. The expiry is an absolute UTC timestamp.

```sh
ruca artifact --worktree "$worktree" share "$slug" --revision 2 --origin http://127.0.0.1:8174 --expires-in 3600 --json
ruca artifact --worktree "$worktree" shared-link --source-key release-notes --json
ruca artifact --worktree "$worktree" unshare "$slug" --revision 2 --share-id "$share_id"
```

An active link keeps its URL and original expiry on repeated issuance. Updating the published snapshot changes the revision served at the same URL. Both issuance and revocation check the administrator's expected document revision. The owner also supplies the non-secret `shareId` from the link receipt when revoking. A retry for an older share cannot revoke a replacement link for the same document revision. Revoking the public link preserves paired access. Unpublishing also retires public access. A new share after expiry or revocation receives a new token. A browser retrieving an expired or retired link receives HTTP 404.

The guest listener accepts GET and HEAD. It verifies the exact configured origin's Host header, token, expiry, worktree identity and current registration. Replacing a checkout or removing a project disables old links. Registering it again requires fresh links and a new serving process. Public URLs are available to the local owner. Treat each URL as a bearer credential when configuring a proxy's access logs.

HTML snapshots render under a sandboxed Content Security Policy. Inline styles and embedded data images are permitted. Script execution, forms and external subresources are disabled. Markdown uses CommonMark with table, strikethrough and task-list extensions. Inline HTML in Markdown is escaped. The rendered body is limited to 32 MiB. The listener sends a no-store cache policy and suppresses referrers. Revocation applies to subsequent requests. Recipients retain previously downloaded bytes.

For a self-hosted HTTPS deployment, run the loopback listener behind a dedicated HTTPS origin and pass that same origin to both `serve --origin` and `share --origin`. Forward the original Host header. All administrative changes still go through the owner's CLI. Production Orca Cloud sign-in, hosted edit tokens and cloud API compatibility need separate verification.
