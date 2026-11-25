# Migrate a legacy orcad catalog offline

Ruca can register repositories, project groups, and active folders in a local profile from an export of the legacy v1 catalog migration RPC requests. It verifies the bytes of blobs and terminal scrollback snapshots listed in the commit request and archives them in the same profile. The source host and its sessions can be offline.

## Run the migration

```sh
ruca --json migration verify migration.jsonl
ruca --json migration apply migration.jsonl --source-root /old/work --local-root /srv/work
ruca migration list
```

`verify` replays the entire input in a temporary directory and checks content hashes and catalog structure. `apply` also checks local paths. Pass both root options to map paths under an existing local directory. Omit both when the source and target absolute paths are identical. Prepare the checkouts and folders on the target machine before migrating. Use absolute path syntax recognized by the current host.

`apply` preserves the names of projects already registered at the same path and with the same type. A group ID conflict or an existing membership in a different local group aborts the entire apply. New groups, membership and sort order, the active project, and the migration receipt are published in one catalog change.

## Input file

Put the public RPC request's `method` and `params` on each line of a UTF-8 JSONL file. List requests in their original sending order. The input requires only requests. Responses, connection tokens, and authorization headers can be omitted.

| Request | Required fields |
| --- | --- |
| `orcad.migration.stageCatalog` | Include the v1 source manifest and `manifestSha256` in `params.manifest` in the first request. |
| `orcad.migration.stageBlobChunk` | Send `migrationId`, `manifestSha256`, a `blob` descriptor, `offset`, and `bytesBase64`. Each descriptor contains `blobKind`, `key`, `sha256`, and `byteLength`. |
| `orcad.migration.stageSnapshotChunk` | Send the same migration ID and hash, the `ref` declared in the manifest, `offset`, and `bytesBase64`. |
| `orcad.migration.commitCatalog` | In the last request, `params.manifest` and `expectedBlobs` must match the transmitted data. For a migration without blobs, use an empty list or omit `expectedBlobs`. |

You can interleave chunks from different objects. Chunks within one object must cover its bytes without gaps. Verification fails when bytes resent at the same offset differ from the staged bytes. The importer handles retries of identical staging requests, status queries, and the final commit request. A truncated input or missing commit bytes leaves the catalog and receipt unpublished. After restarting, you can rerun `apply` with the same source file.

## Results and scope

`ruca migration list` shows completed migration IDs and archive paths. With `RUCA_HOME` set, archives live at `$RUCA_HOME/legacy-migrations/<bundleSha256>/`. The `commit.json` file contains the manifest and commit descriptors. Object contents are stored at `objects/<sha256>`. The capture is opened read-only.

The archive retains terminal restore hints, shell history, agent session records, terminal history, automation run records, and scrollback. The commit document also retains archived folders and dormant manifest state. Applying shell history to the current shell, replaying agents, terminals, or automations, and running a live orcad migration server are separate operations. SHA-256 checks the consistency of the source and received bytes. Verify the source host's identity by comparing the manifest hash and receipt received through a trusted channel.

Reapplying identical data and path mappings under the same migration ID returns the existing receipt and preserves later local edits. Submitting different data or mappings under the same ID reports a conflict. If interrupted just after publishing the archive files, a retry rechecks the bytes and completes the catalog commit.

[Upstream v1 catalog format](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/orcad-migration/orcad-migration-manifest.ts) · [Blob contract](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/orcad-migration/orcad-migration-blob-transfer.ts) · [Scrollback contract](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/orcad-migration/orcad-migration-scrollback.ts)
