# ruca relay ingress

This Rust service accepts TLS connections on one public hostname and forwards HTTP/1.1 requests and WebSocket upgrades to a configured ruca relay edge HTTPS origin. It requires a running edge and a shared ingress secret registered there. The edge owns client authentication, routing and host sessions.

Build and run it from the fork root with the following commands, after setting the required environment variables.

```sh
cargo build --locked --release -p orca-relay-ingress
./target/release/ruca-relay-ingress
```

| Variable | Value |
| --- | --- |
| `INGRESS_NAME` | Edge metric label of 1–32 lowercase ASCII letters, digits or hyphens |
| `INGRESS_ORIGIN` | Public origin clients dial, for example `https://relay.example.org` |
| `UPSTREAM_URL` | HTTPS origin of the edge, for example `https://edge.example.org` |
| `INGRESS_SECRET_FILE` | UTF-8 file containing the shared secret of at least 32 characters |
| `TLS_CERT_FILE` | Public server certificate chain in PEM format, leaf first |
| `TLS_KEY_FILE` | Matching unencrypted PEM private key |
| `HOST`, `PORT` | Public listen address and port, default `::` and `443` |
| `HEALTH_HOST`, `HEALTH_PORT` | Private HTTP health address and port, default `127.0.0.1` and `8081` |
| `UPSTREAM_CA_FILE` | Optional PEM trust anchors for the edge. Supplying a file replaces the native root store. The edge certificate must match the upstream hostname or IP. |
| `IDLE_TIMEOUT_MS` | WebSocket inactivity timeout and maximum wait for upstream upgrade response headers, default `300000`, minimum `120001` |
| `DRAIN_DELAY_MS`, `DRAIN_MS` | Load-balancer propagation delay and remaining tunnel lifetime, default `10000` and `30000` |

The public listener forwards the exact target `/health` and origin-form targets beginning with `/v1/`. It rejects ambiguous path separators and dot segments. It streams request and response bodies and forwards verified WebSocket upgrades as bidirectional byte streams. The edge receives the original authorization header and an HMAC-signed `x-orca-ingress` claim carrying the configured origin, socket peer IP and Unix timestamp. A load balancer in front of this process must preserve the client IP at the socket layer for the edge's per-IP limits.

The health listener exposes readiness at `/healthz` and JSON counters at `/stats`. Keep this plain HTTP listener on a private interface. On Unix, `SIGHUP` reloads the certificate and key for new connections. A failed reload preserves the last working pair. `SIGTERM` and Ctrl-C begin draining. Readiness immediately returns 503, new upgrades are refused, and the public listener closes after the propagation delay. Open tunnels can finish until the drain deadline. The process emits JSON lifecycle events and aggregate counters to stdout. Event timestamps come from the log collector.

The Rust listener supports HTTP/1.1 and WebSocket and rejects other upgrade protocols. It also removes headers named by the Connection header on both hops. The initial public TLS handshake has a 15-second timeout. Certificate reload by signal requires Unix. Changes to the upstream trust store, origin or shared secret require a restart. Run `cargo test --locked -p orca-relay-ingress` with OpenSSL on PATH to exercise a local TLS edge and a 4 MiB WebSocket echo. The signer also has a fixed golden vector from the upstream WebCrypto implementation.
