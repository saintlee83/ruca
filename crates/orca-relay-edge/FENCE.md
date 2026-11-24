# Fence a stopped relay cell

`ruca-relay-fence-broker` serves `POST /v1/fence-source` for a self-hosted Rust managed cell. It acquires the serving process’s exclusive volume lock, verifies the public origin previously recorded by the managed cell, then commits a permanent fence and signed receipt together. A fenced volume rejects relay startup before the service opens a listener. Existing ownership and credential records remain on the volume for recovery operations.

The proof applies to the specific local storage that the broker and relay share. Provision one authoritative local volume per managed cell, run this version of the relay on it before fencing, and use filesystem storage with working cross-process locks. An old binary, a separate copy of the volume or a restore from a pre-fence snapshot can bypass this software fence. Retire those copies separately. For detached or unreachable virtual machines, infrastructure-level isolation still belongs to the hypervisor or cloud operator. The GCE/Terraform mutation runner, GCS lease takeover and target supersession require separate provider support.

## Configure the broker

Generate a private Ed25519 receipt key. Publish the resulting verification key to receipt consumers through a trusted channel and keep historical public keys after rotation.

```sh
umask 077
openssl genpkey -algorithm Ed25519 -outform DER -out receipt-key.der
ruca-relay-fence-broker public-key receipt-key.der > receipt-public.txt
```

| Environment variable | Value |
| --- | --- |
| `ORCA_RELAY_FENCE_SOURCE_DATA_DIR` | The configured managed cell's existing writable relay directory, including `relay.lock` and its SQLite database. |
| `ORCA_RELAY_FENCE_SOURCE_CELL_ID`, `ORCA_RELAY_FENCE_SOURCE_ORIGIN` | Stable operator cell ID and exact canonical HTTPS origin last recorded by the relay. |
| `ORCA_RELAY_FENCE_TARGET_CELL_IDS` | Comma-separated IDs allowed as intended targets in the proof. Each request can name up to 16. |
| `ORCA_RELAY_FENCE_IMAGE_COMMIT` | The operator-approved, 40-character lowercase hex deployment revision. Pin this value and the deployed image together. |
| `ORCA_RELAY_FENCE_JWKS_FILE` | ES256 operator issuer's public JWK set. Loaded on startup. |
| `ORCA_RELAY_FENCE_REQUEST_ISSUER`, `ORCA_RELAY_FENCE_REQUEST_SUBJECT`, `ORCA_RELAY_FENCE_REQUEST_AUDIENCE` | Exact issuer, operator subject and broker-specific audience for inbound bearer JWTs. Tokens require `exp` and an `iat` within the last five minutes. The broker honors `nbf` when present. |
| `ORCA_RELAY_FENCE_SIGNING_KEY_FILE` | Private Ed25519 PKCS#8 DER file for signed receipts. |
| `TLS_CERT_FILE`, `TLS_KEY_FILE` | PEM certificate chain and private key. Required unless the broker listens on loopback. |
| `HOST`, `PORT` | Default `127.0.0.1:8080`. |

Start `ruca-relay-fence-broker` with those settings. `GET /healthz` reports the configured revision. Stop the source relay and its automatic restart policy after completing any needed host migration. A successful request permanently retires that volume. The broker does not transfer hosts or reassign their devices.

```json
{
  "v": 1,
  "operationId": "retire_source_001",
  "fenceCommit": "1234567890123456789012345678901234567890",
  "targetCellIds": ["us-west"],
  "confirmation": "FENCE_SOURCE"
}
```

Save the request as `fence-request.json`. Send it over the configured authenticated route and verify the receipt with the trusted public key. The verification command prints the signed source ID and origin, intended targets, deployment revision, operation ID and Unix timestamp in milliseconds. Compare these claims against the deployment being retired.

```sh
curl --fail-with-body --cacert operator-ca.pem \
  -H "Authorization: Bearer $OPERATOR_ID_TOKEN" -H 'Content-Type: application/json' \
  --data-binary @fence-request.json https://broker.example.test/v1/fence-source > receipt.json
ruca-relay-fence-broker verify-proof receipt-public.txt receipt.json
```

A successful response retains the upstream `ok`, `operationId` and `fenceCommit` fields and adds a compact Ed25519 JWS under `proof`. Retries with the same command receive the original receipt, including after broker restart or receipt key rotation. Targets are normalized by ID order. A running source, different operation against an already fenced source, mismatched revision, wrong cell identity or an upstream `expectedLease` with no matching outstanding lease produces HTTP 409. The operator may retry after a transient storage error.

`cargo test --locked -p orca-relay-edge --test fence` starts a real managed cell and broker on loopback, checks authentication, rejects a running or incorrectly mounted source, verifies and tampers with an ephemeral proof, restarts the broker and tries starting the fenced relay.

## Evacuate a fenced source

`ruca-relay-edge evacuate` relocates all of a fenced cell’s hosts to one approved managed cell during an outage window. Keep the original director HTTPS origin and its trust configuration reachable by clients. The target must accept the host issuer, audiences and keys used by the source. Update all serving binaries before the move. The director and destination must each have started once with this version to record their roles. A source already fenced by the preceding broker version can be migrated from its persisted epoch-1 data.

Add stable `cellId` fields to the source and destination entries of the director’s `ORCA_RELAY_CELLS_FILE`. The source ID and public origin must match the signed proof, and its entry must have `"draining": true`. The destination ID must appear in the proof's `targetCellIds`; its inventory entry must accept assignments. Each cell has its own director API key.

1. Drain the source, stop its service and obtain its signed fence receipt using the broker. Stop the director and target relay. Keep supervisor restarts disabled throughout the operation.
2. Mount the three authoritative data directories locally under stable absolute paths. Use storage with reliable exclusive locks, durable flushes and SQLite rollback-journal support, and keep recoverable backups. The command needs write access to the director and target databases and their journal directories. It opens the existing source database read-only and locks all three process lock files.
3. Run the command with the director's environment, trusted Ed25519 public key and saved broker receipt. It checks the recorded origins, roles, source fence, target, host ownership and all assignment epochs. Existing target hosts keep their own placements. Overlapping host assignments or credentials fail the operation.

```sh
ORCA_RELAY_CELL_URL=https://director.example.test \
ORCA_RELAY_CELLS_FILE=/etc/orca/cells.json \
ORCA_RELAY_DATA_DIR=/mnt/director \
ruca-relay-edge evacuate /mnt/source /mnt/target us-west /etc/orca/receipt-public.txt /var/lib/orca/fence-receipt.json
```

The response includes the operation ID, source, target, number of relocated hosts and `alreadyCompleted`. The command preserves current and grace resume hashes, credential versions, expiration times, invite attempt counts and idempotency records. New host control sessions present the incremented assignment epoch and prove possession of the host key again. Control rebind secrets, live streams, pending attachment tickets and invite reservation holds expire across the move. A director placement recorded before a failed remote registration can move with its recorded owner and a new epoch.

The director and target commit their records in one attached SQLite transaction in rollback-journal mode. If the process exits unexpectedly, remount the same stores at the **same absolute paths** and rerun the same command before starting either service. Leave all rollback journals in place for recovery. An exact retry reports completion. Restoring just one database from an older snapshot requires reconciling the storage set. [SQLite transactions with attached databases](https://www.sqlite.org/lang_attach.html)

Start the target and director on their original endpoints. The source stays fenced, and the director permanently excludes its old origin from new assignments. Existing Rust paired profiles look up their resume credential at their pinned director and authenticate to the returned cell. A fresh invite can follow a director redirect when its previous cell is unavailable. The receiving host must also retain its original host identity and paired-device records.
