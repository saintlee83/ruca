# Direct runtime host

The host exposes the registered Orca Rust project catalog through the upstream direct v2 WebSocket handshake. Desktop, mobile and CLI clients can read host status, repositories and active worktrees. The host uses the same local profile as the CLI and desktop. Desktop and mobile receive separate credentials. Every RPC is bound to its authenticated connection.

```sh
mkdir -p -m 700 "$HOME/.orca-rust-host"
cd "$HOME/.orca-rust-host"
orca-host --listen 127.0.0.1:47329 --identity-file host.db \
    --pairing-file desktop.link --mobile-pairing-file mobile.link
```

Choose a specific reachable LAN IP instead of loopback to pair a phone. Copy the mobile invite into the app or give the runtime link to the desktop or `orca-remote`. Access files are created exclusively. Use a directory accessible only to the host account. On Windows the files inherit directory ACLs.

With a stable address and identity file, paired mobile clients can reconnect after a host restart. Run `orca-host --listen <same-IP:port> --identity-file host.db` to resume, or supply a new link filename to issue another invite at startup. Omitting the identity file creates a transient host. The desktop bearer link is valid for the process lifetime. The mobile client proposes a replacement credential and retires the invitation on first replacement login. Lost exchange responses can be retried. The database stores the host private seed and hashes of mobile credentials.

```sh
orca-host devices --identity-file host.db
orca-host revoke DEVICE_ID --identity-file host.db
```

Revocation applies to future requests on existing connections as well as new connections. Run `cargo test -p orca-host` for the complete loopback pairing, restart, and revocation flow.

## Mobile relay

A host can publish an Orca v2 mobile invite carrying both its direct endpoint and its assigned relay cell. Initialize the persistent identity first and give the returned `relayHostId` to the trusted identity provider when requesting a host-control JWT.

```sh
cargo run --locked -p orca-host -- --identity-file ./host.db relay-identity
cargo run --locked -p orca-host -- --identity-file ./host.db \
  --relay-director https://director.example.test --relay-token-file ./host.jwt \
  --mobile-pairing-file ./mobile.link
```

The host reads the JWT file at startup and checks for a renewed token while connected. The director assigns the cell over authenticated HTTPS. The host validates the challenge origin, identity, key and expiration before sending its proof. For an installation using a private CA, set `ORCA_RELAY_CA_FILE` to a PEM trust bundle on the host and client. A new control connection establishes a fresh generation. A phone can reconnect with its saved resume credential.

Open the link in the native mobile application to persist a paired profile. The mobile client exchanges its inner device ticket, installs a hash of its separately generated relay resume token, and confirms each resumed session inside the encrypted channel. The fork uses the cell pinned by the invite. A director-driven cross-cell migration requires pairing again. A CLI can also read the catalog during the invite window without storing a profile.

```sh
cargo run --locked -p orca-remote -- repositories --relay-mobile --pairing-file ./mobile.link
cargo test --locked -p orca-host --test relayed
```

The integration test creates a temporary issuer, private CA, TLS cell, host identity and project. It runs the host binary, checks mobile pairing and catalog queries, reopens a persisted mobile profile after a host restart, and verifies that local device revocation blocks further queries.

Start the host with `--share-activity` to let paired devices list terminal states and chat provider names in active, registered workspaces. This is an optional Rust fork RPC (`activity.list`). Its response omits command lines, prompts, answers and transcripts. The normal access-link and revocation checks apply to every activity request.
