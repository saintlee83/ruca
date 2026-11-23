# Orca relay edge

A standalone Rust relay cell and director for Orca v1 mobile pairing. The director assigns a host and resolves a paired phone's credential. The cell connects an authenticated host and phone. Their paired v2 session encrypts its text and binary frames end to end.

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

This deployment runs one cell and one assignment epoch. Multi-cell migration, Cloudflare Durable Objects, Control Plane admin APIs, the Google Cloud fence broker, load-balancer token/CIDR claims and remote JWKS discovery require separate infrastructure. SIGTERM stops both listeners and releases connected hosts. There is no in-place certificate reload on this service.

## Tests and container

`cargo test --locked -p orca-relay-edge` uses an ephemeral issuer and loopback sockets. It checks the original host-proof and signed-ingress vectors, director assignment and invite redirect, E2EE catalog transport frames, credential rotation, revocation, control rebinds and storage reopening.

Build the three cloud service binaries in one non-root image. The build context uses the workspace manifests and crate files from the selected Git revision. Set `repo_root` to the path to the Rust fork from any directory.

```sh
repo_root=/path/to/r-orca
git -C "$repo_root" archive HEAD Cargo.toml Cargo.lock crates | \
  docker build -f crates/orca-relay-edge/Dockerfile -t orca-cloud:local -
docker run --rm -p 127.0.0.1:8080:8080 \
  --mount type=volume,src=orca-relay-data,dst=/data \
  --mount type=bind,src=/absolute/path/relay.jwks,dst=/config/relay.jwks,readonly \
  -e ORCA_RELAY_CELL_URL=https://cell.example.test \
  -e ORCA_RELAY_JWKS_FILE=/config/relay.jwks \
  -e RELAY_JWT_AUDIENCE=orca-relay \
  orca-cloud:local
```

The same image accepts `orca-relay-ingress` or `orca-push-gateway` as its command. Each service uses its own configuration and should run as a separate container.
