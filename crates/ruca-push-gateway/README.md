# ruca push gateway

A single-instance Rust push gateway for the Orca v1 host and mobile notification contract. It provides host proof challenges and sessions, owned device registration, APNs and FCM delivery, plus a SQLite queue that survives restarts. The public routes are `GET /health`, `GET /ready`, `POST /v1/host/challenge`, `POST /v1/host/session`, authenticated `GET/POST /v1/devices`, `DELETE /v1/devices/<registrationId>` and `POST /v1/send`.

Run the health and storage checks locally without provider credentials.

```sh
RUCA_PUSH_MODE=validation RUCA_PUSH_PUBLIC_URL=http://127.0.0.1:8080 \
  cargo run --locked -p ruca-push-gateway
```

Send a GET to `http://127.0.0.1:8080/health` or `/ready`. Validation mode returns 503 for the other routes. The integration test runs an active gateway with generated keys on ephemeral loopback ports, authenticates two hosts, and receives actual notification requests at local APNs and FCM test servers.

```sh
cargo test --locked -p ruca-push-gateway
```

| Variable | Use |
| --- | --- |
| `RUCA_PUSH_PUBLIC_URL` | Exact canonical public origin included in the signed proof transcript. HTTPS is required outside loopback. |
| `HOST`, `PORT` | HTTP listen address and port. Defaults to `127.0.0.1` and `8080`. Terminate public TLS at the reverse proxy. |
| `RUCA_PUSH_MODE` | `active` (default) or `validation`. Active mode requires at least one provider. |
| `RUCA_PUSH_DATA_DIR` | Durable local storage. Defaults to `./data/push-rust`. One process holds the directory lock. |
| `RUCA_PUSH_APNS_KEY`, `RUCA_PUSH_APNS_KEY_ID`, `RUCA_PUSH_APPLE_TEAM_ID` | PEM PKCS#8 P-256 signing key and both ten-character Apple identifiers. Supply all three to enable APNs. |
| `RUCA_PUSH_APNS_TOPIC` | Defaults to `dev.ruca.mobile`. For an existing upstream deployment, set its original bundle ID explicitly. The registration chooses production or sandbox. |
| `RUCA_PUSH_FCM_PROJECT_ID` | Enables the Firebase HTTP v1 provider for the named project. |
| `RUCA_PUSH_FCM_ACCESS_TOKEN_FILE` | Optional file containing a short-lived OAuth access token. The worker rereads it for each Android send. |
| `GOOGLE_APPLICATION_CREDENTIALS` | Google service-account JSON used when the token file is absent. Without either file the worker requests a token from Google instance metadata. Other ADC credential types require a managed token file. |

The host decrypts a Curve25519-XSalsa20-Poly1305 challenge and proves possession with HMAC-SHA-256. A successful proof can mint one session, and a new session replaces the host's previous one. The store keeps hashes of the expected proof and bearer token. Registered provider tokens and pending notification payloads are stored in the data directory, which should be accessible only by the service account. New data directories and SQLite files on Unix use owner-only permissions.

A successful send response acknowledges the durable queue. A single worker delivers pending notifications in order for each registration, checks expiration, suppresses superseded alerts, marks rejected device tokens dead, and retries transient failures within the delivery window. An interruption between provider acceptance and local acknowledgement can duplicate delivery. Badges are queued in this implementation, so a badge send reports queue acceptance rather than the provider's immediate result. Unix SIGTERM and Ctrl-C stop admission, drain in-flight requests and allow an active provider attempt to finish.

This service owns its SQLite schema. Running multiple replicas with a shared database and importing the upstream PostgreSQL deployment are outside its supported configuration. HTTP admission uses the immediate socket peer and bounded per-minute counters, so traffic behind one reverse proxy shares an IP budget.
