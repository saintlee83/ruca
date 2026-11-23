#!/bin/sh
# Exercise a locally built image with Docker, OpenSSL, and Python 3.
set -eu
image=${1:?pass the local Orca cloud image name}
docker image inspect "$image" >/dev/null
umask 077
tmp=$(mktemp -d)
network=orca-smoke-$(basename "$tmp" | tr -cd '[:alnum:]')
edge=$network-edge
ingress=$network-ingress
push=$network-push
cleanup() {
    result=$?
    trap - EXIT
    if [ "$result" -ne 0 ]; then
        for name in "$edge" "$ingress" "$push"; do
            if docker inspect "$name" >/dev/null 2>&1; then docker logs --tail 12 "$name" >&2 || true; fi
        done
    fi
    docker rm -f "$ingress" "$push" "$edge" >/dev/null 2>&1 || true
    docker network rm "$network" >/dev/null 2>&1 || true
    rm -rf "$tmp"
    exit "$result"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

cat > "$tmp/tls.conf" <<'EOF'
[req]
distinguished_name=dn
[dn]
[ca]
basicConstraints=critical,CA:TRUE
keyUsage=critical,keyCertSign,cRLSign
subjectKeyIdentifier=hash
[leaf]
basicConstraints=critical,CA:FALSE
keyUsage=critical,digitalSignature,keyEncipherment
extendedKeyUsage=serverAuth
subjectAltName=DNS:edge,IP:127.0.0.1
authorityKeyIdentifier=keyid:always
EOF
openssl req -x509 -newkey rsa:2048 -nodes -sha256 -days 1 -subj /CN=Orca-test-CA -config "$tmp/tls.conf" -extensions ca -keyout "$tmp/ca.key" -out "$tmp/ca.pem" 2>/dev/null
openssl req -new -newkey rsa:2048 -nodes -sha256 -subj /CN=edge -keyout "$tmp/tls.key" -out "$tmp/tls.csr" 2>/dev/null
openssl x509 -req -in "$tmp/tls.csr" -CA "$tmp/ca.pem" -CAkey "$tmp/ca.key" -set_serial 1 -days 1 -sha256 -extfile "$tmp/tls.conf" -extensions leaf -out "$tmp/tls.pem" 2>/dev/null
openssl ecparam -name prime256v1 -genkey -noout -out "$tmp/issuer.key"
openssl pkey -in "$tmp/issuer.key" -pubout -outform DER -out "$tmp/issuer.der"
python3 - "$tmp/issuer.der" > "$tmp/jwks" <<'PY'
import base64, json, pathlib, sys
spki = pathlib.Path(sys.argv[1]).read_bytes()
prefix = bytes.fromhex("3059301306072a8648ce3d020106082a8648ce3d03010703420004")
assert spki.startswith(prefix) and len(spki) == len(prefix) + 64
x, y = spki[-64:-32], spki[-32:]
def encode(value):
    return base64.urlsafe_b64encode(value).decode().rstrip("=")
print(json.dumps({"keys": [{"kty": "EC", "crv": "P-256", "kid": "smoke", "alg": "ES256",
                            "use": "sig", "x": encode(x), "y": encode(y)}]}))
PY
openssl rand -hex 32 > "$tmp/secret"
printf 'INGRESS_SECRETS=%s\n' "$(cat "$tmp/secret")" > "$tmp/edge.env"
# Config copies inside these disposable containers must be readable by the image's own UID.
chmod 444 "$tmp/tls.pem" "$tmp/tls.key" "$tmp/ca.pem" "$tmp/secret" "$tmp/jwks"
docker network create --opt com.docker.network.bridge.enable_ip_masquerade=false "$network" >/dev/null
docker create --pull=never --name "$edge" --network "$network" --network-alias edge --env-file "$tmp/edge.env" \
    -e ORCA_RELAY_CELL_URL=https://edge:8080 -e ORCA_RELAY_JWKS_FILE=/tmp/jwks -e RELAY_JWT_AUDIENCE=orca-relay \
    -e TLS_CERT_FILE=/tmp/tls.pem -e TLS_KEY_FILE=/tmp/tls.key "$image" orca-relay-edge >/dev/null
docker create --pull=never --name "$ingress" --network "$network" -p 127.0.0.1::8080 \
    -e INGRESS_NAME=smoke -e INGRESS_ORIGIN=https://127.0.0.1 -e UPSTREAM_URL=https://edge:8080 \
    -e UPSTREAM_CA_FILE=/tmp/ca.pem -e INGRESS_SECRET_FILE=/tmp/secret \
    -e TLS_CERT_FILE=/tmp/tls.pem -e TLS_KEY_FILE=/tmp/tls.key "$image" orca-relay-ingress >/dev/null
docker create --pull=never --name "$push" --network "$network" -p 127.0.0.1::8080 \
    -e ORCA_PUSH_MODE=validation -e ORCA_PUSH_PUBLIC_URL=http://127.0.0.1:8080 "$image" orca-push-gateway >/dev/null
for file in tls.pem tls.key jwks; do docker cp "$tmp/$file" "$edge:/tmp/$file"; done
for file in tls.pem tls.key ca.pem secret; do docker cp "$tmp/$file" "$ingress:/tmp/$file"; done
docker start "$edge" "$ingress" "$push" >/dev/null
for name in "$edge" "$ingress" "$push"; do
    uid=$(docker exec "$name" id -u)
    test "$uid" -gt 0 || { echo "$name ran as root" >&2; exit 1; }
done
python3 - "$(docker port "$ingress" 8080/tcp)" "$(docker port "$push" 8080/tcp)" "$tmp/ca.pem" <<'PY'
import http.client, json, ssl, sys, time
ingress, push, ca = sys.argv[1:]
tls = ssl.create_default_context(cafile=ca)
def check(address, path, encrypted=False):
    host, port = address.rsplit(":", 1)
    assert host == "127.0.0.1", address
    end = time.monotonic() + 25
    while True:
        conn = (http.client.HTTPSConnection(host, int(port), timeout=2, context=tls) if encrypted
                else http.client.HTTPConnection(host, int(port), timeout=2))
        try:
            conn.request("GET", path)
            response = conn.getresponse()
            if response.status != 200:
                raise OSError(f"{path} returned HTTP {response.status}")
            return json.load(response)
        except (OSError, http.client.HTTPException):
            if time.monotonic() >= end:
                raise
            time.sleep(.25)
        finally:
            conn.close()
catalog = check(ingress, "/v1/regions", encrypted=True)
assert catalog["v"] == 1 and any("https://edge:8080" in r["probeOrigins"] for r in catalog["regions"]), catalog
assert check(push, "/ready")["ok"] is True
assert check(push, "/health")["mode"] == "validation"
print("Three non-root services passed: ingress forwarded HTTPS to the TLS edge; push storage is ready in validation mode.")
PY
