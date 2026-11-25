# Connector wake service

`ruca-connector-wake` notifies a connected machine that it should poll its connector. The service implements the original machine WebSocket and signed publisher HTTP routes. The machine’s existing polling API retrieves the work.

```sh
RUCA_WAKE_JWKS_FILE=/etc/ruca/auth-public.jwks \
WAKE_AUTH_ISSUER=https://auth.example.test \
WAKE_ADMIN_ISSUER=https://connector.example.test \
WAKE_ADMIN_KEY_FILE=/etc/ruca/wake-admin.key \
RUCA_WAKE_DATA_DIR=/var/lib/ruca/wake \
cargo run --locked -p ruca-connector-wake
```

- `RUCA_WAKE_JWKS_FILE` loads public ES256 P-256 verification keys at startup. `WAKE_JWKS` supplies the same JSON directly. Set `WAKE_AUTH_ISSUER` to bind the machine token to the issuing service. Include overlapping public keys during rotation.
- The publisher and service share a private HS256 key of at least 32 characters. Use `WAKE_ADMIN_KEY_FILE` for a mounted secret or `WAKE_ADMIN_KEY` for its literal value. `WAKE_ADMIN_KEY_NEXT_FILE` and `WAKE_ADMIN_KEY_NEXT` admit a second key during rotation. Set `WAKE_ADMIN_ISSUER` to the publisher's issuer claim.
- `HOST` and `PORT` default to `127.0.0.1:8080`. Set `TLS_CERT_FILE` and `TLS_KEY_FILE` for native TLS, or terminate HTTPS at a reverse proxy. Each instance owns its local SQLite data directory and live machine sockets. Route socket upgrades and wake requests for the same deployment to that instance.
- `GET /health` checks liveness. `GET /__health/object` checks SQLite readiness.

## Machine socket

Connect to `GET /v1/connector/wake` over WebSocket with an ES256 bearer JWT. Its audience is `orca-connector-wake`, its purpose is `connector-wake`, and `sub` and `mid` form the host ID `sub:mid`. The service verifies expiry and any not-before claim at upgrade. A newer socket for the same host replaces the older one with close code 4409. A machine may send the exact text frame `{"type":"keepalive"}` and receive `{"type":"keepalive-ack"}`. Frames over 1 KiB close the socket with code 1009.

## Publisher

Send `POST /__admin/wake` with an exact Content-Length and a JSON body containing a `hosts` array of 1–500 host IDs. Sign a bearer JWT with HS256, issuer `WAKE_ADMIN_ISSUER`, audience `orca-connector-wake-admin`, purpose `connector-wake-admin`, op `wake`, issued-at time, and `bodySha256`, the unpadded base64url SHA-256 of the request body bytes. An admin token is usable for at most 120 seconds. An earlier expiry or later not-before claim also applies.

The response has integer fields `delivered`, `noSocket` and `error`, counting distinct hosts. A delivery sends exactly `{"type":"wake"}`. A machine that was offline uses its ordinary safety poll. The response counts acknowledged WebSocket writes. A recipient can close after a write.

The service records a digest of the signed request and delivery counts in SQLite. Retrying the same authorized token/body returns the completed counts, including across restarts. Concurrent retries can receive HTTP 503 and `Retry-After: 1` until the first dispatch completes. If the process stops mid-dispatch, replay reports the interrupted batch as errors and leaves recovery to polling. To publish a separate wake with the same hosts during the same second, mint a new token with a unique signed `jti`. Expired receipts are removed.

Cloud-provider account connectors, distributed WebSocket placement, automatic JWKS downloads, and country filtering using a trusted ingress provider are outside this service. Its tests use real loopback sockets and ephemeral keys generated locally.

```sh
cargo test --locked -p ruca-connector-wake
```
