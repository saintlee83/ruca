# Paired artifact sharing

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

This implementation serves authenticated paired runtime clients. Anonymous public links, hosted HTML rendering, automatic expiry and cloud account grants require a separate service. Published HTML is returned as bytes without rendering or executing it on the host.
