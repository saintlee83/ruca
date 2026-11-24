# ruca relay edge

A Rust relay cell and director for Orca v1 mobile pairing. Run them together for a single site or deploy one director with independent regional cells. The director assigns a host and resolves a paired phone's credential. The cell connects an authenticated host and phone. Their paired v2 session encrypts its text and binary frames end to end.

Run with an ES256 public JWKS supplied by the identity provider that issues your desktop host-control JWTs. A token must have the configured audience, a user and profile, the host ID derived from its Curve25519 public key, the host-control purpose and a future expiration. Setting the issuer binds verification to that issuer. The service reads keys at startup. Include both verification keys during an issuer rotation and restart after updating the file.

```sh
ORCA_RELAY_CELL_URL=https://cell.example.test \
ORCA_RELAY_JWKS_FILE=/etc/orca/relay.jwks \
RELAY_JWT_AUDIENCE=orca-relay \
RELAY_AUTH_ISSUER=https://auth.example.test \
ORCA_RELAY_DATA_DIR=/var/lib/orca/relay \
cargo run --locked -p orca-relay-edge
```

| Setting | Meaning |
| --- | --- |
| `ORCA_RELAY_CELL_URL` | Canonical public HTTPS origin. The director returns it to clients and the host checks the origin in its challenge. |
| `ORCA_RELAY_JWKS_FILE`, `RELAY_JWKS` | Public ES256 JWK set, as a file or inline JSON. The file takes precedence. |
| `RELAY_JWT_AUDIENCE`, `RELAY_AUTH_ISSUER` | Required JWT audience and optional issuer. |
| `HOST`, `PORT` | Cell listen address and port. Default `127.0.0.1:8080`. |
| `ORCA_RELAY_DIRECTOR_PORT` | Optional second listener on the same address. Point the director hostname at this listener when invite clients need a director-to-cell redirect. The cell listener also handles assignment and resume resolution. |
| `TLS_CERT_FILE`, `TLS_KEY_FILE` | PEM chain and private key for both listeners. Omit these when the reverse proxy terminates TLS. The Rust relay ingress can connect to a TLS-enabled cell using its upstream trust configuration. |
| `INGRESS_SECRETS` | Optional comma-separated current and retiring HMAC secrets. A verified `x-orca-ingress` claim supplies the client's IP address for admission and its public front-door origin for host proof. Direct requests use the peer IP and configured origin. |
| `ORCA_RELAY_DATA_DIR` | Private local SQLite directory. Default `./data/relay-rust`. One running process owns each directory. |
| `ORCA_RELAY_REGION` | Advertised region, `us-central1` by default or `asia-east2`. |

`GET /health` checks liveness, `GET /__health/object` checks SQLite and `GET /v1/regions` supplies the region catalog. The director accepts `POST /v1/assign` with a bearer JWT and `POST /v1/resolve` with a resume credential. Host control upgrades at `/v1/host/control` and proves possession of its Curve25519 secret. The phone opens `/v1/connect/<relayHostId>` and sends its outer credential as its first frame. The host attaches at `/v1/host/data/<connId>` using the one-time ticket and current control generation. An accepted pair can exchange opaque frames up to 8 MiB.

The store preserves host ownership, control generations, invite attempt counts, resume credential hashes, previous-token grace periods and operation receipts. Live control rebinds preserve pending tickets and active sockets. A disconnected control has 30 seconds to rebind. A process restart closes network connections. The protocol limits each host to eight simultaneous pairs. This service caps concurrency at 128 upgraded WebSockets and 256 HTTP connections per process. Slow peers have bounded write deadlines. Separate mobile relay credentials from the desktop's encrypted device tokens when revoking access.

SIGTERM stops listeners and releases connected hosts. Restart the process to pick up configuration or certificate changes.

## Multiple relay cells

Run one `ruca-relay-edge` process per cell with its own private data directory, `ORCA_RELAY_CELL_URL`, region, and `ORCA_RELAY_DIRECTOR_KEY_FILE`. Generate each cell’s private key with `openssl rand -hex 32` and mount a copy into the director. Each cell uses the same trusted host JWT issuer configuration and its own TLS certificate or terminating proxy.

Run the director as a separate instance of the same binary with its own data directory, listener and host JWT verification keys. Set `ORCA_RELAY_CELL_URL` on this instance to the public **director** origin. Set `ORCA_RELAY_CELLS_FILE` to an inventory like the following. Key file paths are relative to the inventory file, or can be absolute. The director connects to the configured cell origins via HTTPS, with system certificate roots by default. Set `ORCA_RELAY_CELL_CA_FILE` to trust a private PEM CA bundle for those connections.

```json
[
  {"cellUrl":"https://us.cell.example.test","region":"us-central1","probeOrigin":"https://us.probe.director.example.test","keyFile":"keys/us"},
  {"cellUrl":"https://asia.cell.example.test","region":"asia-east2","probeOrigin":"https://asia.probe.director.example.test","keyFile":"keys/asia"}
]
```

Start the Rust host with `--relay-director https://director.example.test --relay-token-file <private-jwt-file>`. Use `--relay-region asia-east2` to request that region for a new host. Route each probe hostname’s `/health` to a cell in that region. Original Orca clients require these hostnames to be subdomains of the director. The public catalog may advertise up to two distinct probe origins per region. Keep the director’s SQLite directory on persistent storage.

- On the first authorized assignment, the director honors `preferredRegion` when available, otherwise preferring `us-central1`. For multiple cells in the chosen region, a hash of the host ID and cell origin breaks the tie. The director records the owner and origin in SQLite, then registers the owner on that cell through its authenticated internal endpoint. Registration is idempotent if a reply is lost.
- Reconnects keep the recorded origin across restarts and inventory changes. Set `"draining":true` on a cell and restart the director to stop new placements there. Its existing host controls, invite redirects and resume lookups still work. If the recorded cell disappears or cannot serve a request, the director returns a retryable error. Restore its endpoint and data to recover the assignment.
- The host still authenticates with its issuer token and key proof at the selected cell. The director sends credential hashes to that cell for invite and resume checks. A public request cannot supply a destination URL. Each managed cell serves the director API under `/internal/director/` with its own key. Allowing only the director to reach that path also works when using a reverse proxy.

To adopt an existing Rust single-cell installation, stop both processes, mount the old cell data directory on the director host, and import its existing owners before allowing assignments. Use the director’s inventory configuration for this command. The destination origin must be listed there.

```sh
ORCA_RELAY_DATA_DIR=/var/lib/orca/director \
ORCA_RELAY_CELL_URL=https://director.example.test \
ORCA_RELAY_CELLS_FILE=/etc/orca/cells.json \
ruca-relay-edge import-placements /mnt/old-cell-data https://us.cell.example.test
```

The command takes the cell’s existing process lock, reads its SQLite database and commits the director’s routes together. Repeating the same import is safe. A conflicting owner or origin rolls back the import. Start the old cell as a managed cell using its original data directory and public origin. Its devices, control generations and credential grace periods remain in that directory.

New assignments start at epoch 1. An offline evacuation advances the epochs of affected hosts and transfers their device credentials. Static inventory and a single director database remain operational prerequisites. Live migration, replicated director storage, automatic regional failover and GCE infrastructure control are separate workflows.

The offline source fence broker can permanently retire a stopped managed cell and produce an independently verifiable receipt. Use the receipt to evacuate its hosts to an approved active cell and reconnect existing devices through the pinned director. [Configuration, requests and proof verification](FENCE.md)

## Tests and container

`cargo test --locked -p orca-relay-edge` uses an ephemeral issuer and loopback sockets. It checks the original host-proof and signed-ingress vectors, director assignment and invite redirect, E2EE catalog transport frames, credential rotation, revocation, control rebinds and storage reopening. The two-cell test generates a temporary TLS CA with OpenSSL, authenticates a host at its regional cell and exercises director and cell restarts, draining, stale credentials and an unavailable assigned cell.

Build the five cloud service binaries in one non-root image. The build context uses the workspace manifests and crate files from the selected Git revision. Set `repo_root` to the path to the Rust fork from any directory.

```sh
repo_root=/path/to/r-orca
"$repo_root/packaging/build-cloud.sh" -t ruca-cloud:local
docker run --rm -p 127.0.0.1:8080:8080 \
  --mount type=volume,src=orca-relay-data,dst=/data \
  --mount type=bind,src=/absolute/path/relay.jwks,dst=/config/relay.jwks,readonly \
  -e ORCA_RELAY_CELL_URL=https://cell.example.test \
  -e ORCA_RELAY_JWKS_FILE=/config/relay.jwks \
  -e RELAY_JWT_AUDIENCE=orca-relay \
  ruca-cloud:local
```

The same image accepts `ruca-relay-ingress`, `ruca-push-gateway`, `ruca-connector-wake` or `ruca-relay-fence-broker` as its command. Each service uses its own configuration and should run as a separate container.

## Drain new connections for a host cohort

From the director environment, select a cell ID from its inventory and one to 64 registered relay host IDs. These commands send an authenticated HTTPS request to that cell using its configured key and CA.

```sh
ruca-relay-edge drain start west HOST_ID_1 HOST_ID_2
ruca-relay-edge drain status west HOST_ID_1 HOST_ID_2
ruca-relay-edge drain cancel west HOST_ID_1 HOST_ID_2
```

The live cell stops admitting new phone connections for those hosts. Already admitted connections can finish, and the status lists the number of pending or attached connections for each host. A valid credential presented during the drain gets retry code 4503 and keeps its remaining invitation attempts. Unknown members cause the entire update to roll back. The selection survives a cell restart, and repeating the same action is safe. Cancel reopens admission immediately. This controls admission on one cell. Moving host ownership and credentials to another cell still uses the fenced evacuation procedure.

## Multiple directors sharing PostgreSQL routes

Run two or more directors with the same public director origin, cell inventory and PostgreSQL routing database. Each director needs its own private SQLite directory. The first successful placement fixes a host's owner and cell for all directors. On reconnect a director asks that cell to verify the actual invite or resume credential. Cell credentials, connected WebSockets and cell admission state stay at the assigned cell.

Initialize a dedicated PostgreSQL database with the included schema and copy the printed cluster UUID. Apply the schema once with the database owner. The runtime database user only needs `USAGE` on the schema, `SELECT` on both tables and `INSERT` on the placements table.

```sh
psql -v ON_ERROR_STOP=1 -d ruca -f crates/orca-relay-edge/sql/director.sql
```

Configure each director with `RUCA_RELAY_DIRECTOR_POSTGRES_FILE` pointing to a private JSON file. Supply the printed UUID, database role, and port of the local PostgreSQL server or an authenticated database proxy. The optional password is read from this file. On Unix a file containing a password must have mode 0600 or stricter. The Rust client only connects to loopback addresses. For a database on another machine, run a TLS-authenticated database proxy locally.

```json
{"clusterId":"<UUID from the schema>","host":"127.0.0.1","port":5432,"database":"ruca","user":"ruca_director","password":"<database password>"}
```

Use fresh director directories and a new fleet or restore the same routing database from backup. A director with existing SQLite placements refuses a switch. A directory bound to PostgreSQL requires the same cluster on subsequent starts. During a database outage new route lookups return a retryable error. Established cell connections continue. The SQLite import and fenced evacuation commands apply to SQLite directors. Moving credentials between PostgreSQL-routed cells and automatic regional failover remain open.

## Deploy a managed cell on Compute Engine

The ruca OpenTofu configuration provisions one digest-pinned cell with a retained zonal data disk, scoped VM identity and TLS health checks in an operator-selected project, VPC and supported region. [Deployment, upgrade and recovery](../../deploy/gcp/relay-cell/README.md)
