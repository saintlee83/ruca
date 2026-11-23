FROM rust:1.95.0-bookworm@sha256:6258907abe69656e41cd992e0b705cdcfabcbbe3db374f92ed2d47121282d4a1 AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --locked --release -p orca-relay-edge -p orca-relay-ingress -p orca-push-gateway \
    && mkdir /out \
    && cp target/release/orca-relay-edge target/release/orca-relay-ingress target/release/orca-push-gateway /out/ \
    && rm -rf target /usr/local/cargo/registry

FROM debian:bookworm-slim@sha256:734a72b3d6142a71993b4bc580ca01d8ca687f77a2c422d96a961d3376b179bc
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=build /out/ /usr/local/bin/
RUN mkdir -p /data && chown 65532:65532 /data && chmod 0700 /data
USER 65532:65532
ENV HOST=0.0.0.0 PORT=8080 ORCA_RELAY_DATA_DIR=/data/relay ORCA_PUSH_DATA_DIR=/data/push
EXPOSE 8080
CMD ["orca-relay-edge"]
