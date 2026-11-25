FROM rust:1.95.0-bookworm@sha256:6258907abe69656e41cd992e0b705cdcfabcbbe3db374f92ed2d47121282d4a1 AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --locked --release -p ruca-relay-edge -p ruca-relay-ingress -p ruca-push-gateway -p ruca-connector-wake \
    && mkdir /out \
    && cp target/release/ruca-relay-edge target/release/ruca-relay-ingress target/release/ruca-push-gateway target/release/ruca-connector-wake target/release/ruca-relay-fence-broker /out/ \
    && rm -rf target /usr/local/cargo/registry

FROM debian:bookworm-slim@sha256:734a72b3d6142a71993b4bc580ca01d8ca687f77a2c422d96a961d3376b179bc
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=build /out/ /usr/local/bin/
RUN mkdir -p /data && chown 65532:65532 /data && chmod 0700 /data
USER 65532:65532
# Image defaults use legacy aliases so either spelling can override a mounted data directory.
ENV HOST=0.0.0.0 PORT=8080 ORCA_RELAY_DATA_DIR=/data/relay ORCA_PUSH_DATA_DIR=/data/push ORCA_WAKE_DATA_DIR=/data/wake
EXPOSE 8080
CMD ["ruca-relay-edge"]
