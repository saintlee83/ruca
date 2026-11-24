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
wake=$network-wake
fence=$network-fence
volume=$network-data
target=$network-target
director=$network-director
move=$network-move
cleanup() {
    result=$?
    trap - EXIT
    if [ "$result" -ne 0 ]; then
        for name in "$edge" "$ingress" "$push" "$wake" "$fence" "$target" "$director" "$move"; do
            if docker inspect "$name" >/dev/null 2>&1; then docker logs --tail 12 "$name" >&2 || true; fi
        done
    fi
    docker rm -f "$ingress" "$push" "$edge" "$wake" "$fence" "$target" "$director" "$move" >/dev/null 2>&1 || true
    docker volume rm "$volume" "$target" "$director" >/dev/null 2>&1 || true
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
openssl genpkey -algorithm Ed25519 -outform DER -out "$tmp/fence.der"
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
chmod 444 "$tmp/tls.pem" "$tmp/tls.key" "$tmp/ca.pem" "$tmp/secret" "$tmp/jwks" "$tmp/fence.der"
docker network create --opt com.docker.network.bridge.enable_ip_masquerade=false "$network" >/dev/null
docker volume create "$volume" >/dev/null
docker create --pull=never --name "$edge" --network "$network" --network-alias edge --env-file "$tmp/edge.env" \
    --mount "type=volume,src=$volume,dst=/data" -e ORCA_RELAY_DATA_DIR=/data -e ORCA_RELAY_DIRECTOR_KEY_FILE=/tmp/secret \
    -e ORCA_RELAY_CELL_URL=https://edge:8080 -e ORCA_RELAY_JWKS_FILE=/tmp/jwks -e RELAY_JWT_AUDIENCE=orca-relay \
    -e TLS_CERT_FILE=/tmp/tls.pem -e TLS_KEY_FILE=/tmp/tls.key "$image" orca-relay-edge >/dev/null
docker create --pull=never --name "$ingress" --network "$network" -p 127.0.0.1::8080 \
    -e INGRESS_NAME=smoke -e INGRESS_ORIGIN=https://127.0.0.1 -e UPSTREAM_URL=https://edge:8080 \
    -e UPSTREAM_CA_FILE=/tmp/ca.pem -e INGRESS_SECRET_FILE=/tmp/secret \
    -e TLS_CERT_FILE=/tmp/tls.pem -e TLS_KEY_FILE=/tmp/tls.key "$image" orca-relay-ingress >/dev/null
docker create --pull=never --name "$push" --network "$network" -p 127.0.0.1::8080 \
    -e ORCA_PUSH_MODE=validation -e ORCA_PUSH_PUBLIC_URL=http://127.0.0.1:8080 "$image" orca-push-gateway >/dev/null
docker create --pull=never --name "$wake" --network "$network" -p 127.0.0.1::8080 \
    -e ORCA_WAKE_JWKS_FILE=/tmp/jwks -e WAKE_ADMIN_KEY_FILE=/tmp/secret -e WAKE_ADMIN_ISSUER=smoke-connector "$image" orca-connector-wake >/dev/null
docker create --pull=never --name "$fence" --network "$network" -p 127.0.0.1::8080 --mount "type=volume,src=$volume,dst=/data" \
    -e ORCA_RELAY_FENCE_SOURCE_DATA_DIR=/data -e ORCA_RELAY_FENCE_SOURCE_CELL_ID=source -e ORCA_RELAY_FENCE_SOURCE_ORIGIN=https://edge:8080 \
    -e ORCA_RELAY_FENCE_IMAGE_COMMIT=1234567890123456789012345678901234567890 -e ORCA_RELAY_FENCE_TARGET_CELL_IDS=target \
    -e ORCA_RELAY_FENCE_JWKS_FILE=/tmp/jwks -e ORCA_RELAY_FENCE_REQUEST_ISSUER=smoke -e ORCA_RELAY_FENCE_REQUEST_SUBJECT=operator \
    -e ORCA_RELAY_FENCE_REQUEST_AUDIENCE=private-broker -e ORCA_RELAY_FENCE_SIGNING_KEY_FILE=/tmp/fence.der \
    -e TLS_CERT_FILE=/tmp/tls.pem -e TLS_KEY_FILE=/tmp/tls.key "$image" orca-relay-fence-broker >/dev/null
for file in tls.pem tls.key jwks fence.der; do docker cp "$tmp/$file" "$fence:/tmp/$file"; done
for file in jwks secret; do docker cp "$tmp/$file" "$wake:/tmp/$file"; done
for file in tls.pem tls.key jwks secret; do docker cp "$tmp/$file" "$edge:/tmp/$file"; done
for file in tls.pem tls.key ca.pem secret; do docker cp "$tmp/$file" "$ingress:/tmp/$file"; done
docker start "$edge" "$ingress" "$push" "$wake" "$fence" >/dev/null
for name in "$edge" "$ingress" "$push" "$wake" "$fence"; do
    uid=$(docker exec "$name" id -u)
    test "$uid" -gt 0 || { echo "$name ran as root" >&2; exit 1; }
done
python3 - "$(docker port "$ingress" 8080/tcp)" "$(docker port "$push" 8080/tcp)" "$(docker port "$wake" 8080/tcp)" "$(docker port "$fence" 8080/tcp)" "$tmp" "$edge" <<'PY'
import base64, hashlib, hmac, http.client, json, pathlib, ssl, subprocess, sys, time
ingress, push, wake, broker, directory, edge = sys.argv[1:]
directory = pathlib.Path(directory)
ca = directory / "ca.pem"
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
assert check(wake, "/__health/object")["ok"] is True
def b64(data):
    return base64.urlsafe_b64encode(data).rstrip(b"=")
body = b'{"hosts":["smoke:0000000000000000"]}'
claims = {"aud": "orca-connector-wake-admin", "iss": "smoke-connector", "iat": int(time.time()),
          "purpose": "connector-wake-admin", "op": "wake", "bodySha256": b64(hashlib.sha256(body).digest()).decode()}
signed = b64(b'{"alg":"HS256"}') + b"." + b64(json.dumps(claims).encode())
key = (directory / "secret").read_bytes().strip()
token = (signed + b"." + b64(hmac.digest(key, signed, "sha256"))).decode()
host, port = wake.rsplit(":", 1)
for _ in range(2):
    conn = http.client.HTTPConnection(host, int(port), timeout=3)
    try:
        conn.request("POST", "/__admin/wake", body, {"Authorization": "Bearer " + token})
        response = conn.getresponse()
        assert response.status == 200 and json.load(response) == {"delivered": 0, "noSocket": 1, "error": 0}
    finally:
        conn.close()
revision = check(broker, "/healthz", encrypted=True)["fenceCommit"]
now = int(time.time())
claims = {"iss": "smoke", "sub": "operator", "aud": "private-broker", "iat": now, "exp": now + 90}
signed = b64(b'{"alg":"ES256","kid":"smoke"}') + b"." + b64(json.dumps(claims).encode())
der = subprocess.run(["openssl", "dgst", "-sha256", "-sign", directory / "issuer.key"], input=signed, capture_output=True, check=True).stdout
# OpenSSL emits DER integers. JOSE uses fixed-width unsigned R and S instead.
assert der[0] == 0x30 and der[1] == len(der) - 2 and der[2] == 2
r_end = 4 + der[3]
assert der[r_end] == 2 and der[r_end + 1] == len(der) - r_end - 2
sig = b"".join(int.from_bytes(n, "big").to_bytes(32, "big") for n in (der[4:r_end], der[r_end + 2:]))
token = (signed + b"." + b64(sig)).decode()
host, port = broker.rsplit(":", 1)
command = {"v": 1, "operationId": "smoke-fence", "fenceCommit": revision, "confirmation": "FENCE_SOURCE", "targetCellIds": ["target"]}
def fence_source():
    conn = http.client.HTTPSConnection(host, int(port), timeout=5, context=tls)
    try:
        conn.request("POST", "/v1/fence-source", json.dumps(command), {"Authorization": "Bearer " + token})
        response = conn.getresponse()
        return response.status, json.load(response)
    finally:
        conn.close()
assert fence_source() == (409, {"error": "source_in_use"})
subprocess.run(["docker", "stop", edge], check=True, stdout=subprocess.DEVNULL)
status, receipt = fence_source()
assert status == 200 and receipt["ok"] and receipt["fenceCommit"] == revision and receipt["proof"]
assert fence_source() == (status, receipt)
(directory / "receipt.json").write_text(json.dumps(receipt))
PY
docker exec "$fence" orca-relay-fence-broker public-key /tmp/fence.der > "$tmp/fence.pub"
chmod 444 "$tmp/receipt.json" "$tmp/fence.pub"
for file in receipt.json fence.pub; do docker cp "$tmp/$file" "$fence:/tmp/$file"; done
docker exec "$fence" orca-relay-fence-broker verify-proof /tmp/fence.pub /tmp/receipt.json >/dev/null
openssl rand -hex 32 > "$tmp/target.key"
cat > "$tmp/cells.json" <<'JSON'
[
  {"cellId":"source","cellUrl":"https://edge:8080","region":"us-central1","probeOrigin":"https://us.director.test","keyFile":"secret","draining":true},
  {"cellId":"target","cellUrl":"https://target:8080","region":"asia-east2","probeOrigin":"https://asia.director.test","keyFile":"target.key"}
]
JSON
chmod 444 "$tmp/cells.json" "$tmp/target.key"
docker volume create "$target" >/dev/null
docker volume create "$director" >/dev/null
docker create --pull=never --name "$target" --network "$network" -p 127.0.0.1::8080 \
    --mount "type=volume,src=$target,dst=/data" -e ORCA_RELAY_DATA_DIR=/data -e ORCA_RELAY_DIRECTOR_KEY_FILE=/tmp/target.key \
    -e ORCA_RELAY_CELL_URL=https://target:8080 -e ORCA_RELAY_JWKS_FILE=/tmp/jwks -e RELAY_JWT_AUDIENCE=orca-relay "$image" >/dev/null
docker create --pull=never --name "$director" --network "$network" -p 127.0.0.1::8080 \
    --mount "type=volume,src=$director,dst=/data" -e ORCA_RELAY_DATA_DIR=/data -e ORCA_RELAY_CELLS_FILE=/tmp/cells.json \
    -e ORCA_RELAY_CELL_URL=https://director.test -e ORCA_RELAY_JWKS_FILE=/tmp/jwks -e RELAY_JWT_AUDIENCE=orca-relay "$image" >/dev/null
for file in jwks target.key; do docker cp "$tmp/$file" "$target:/tmp/$file"; done
for file in jwks target.key secret cells.json; do docker cp "$tmp/$file" "$director:/tmp/$file"; done
docker start "$target" "$director" >/dev/null
python3 - "$(docker port "$target" 8080/tcp)" "$(docker port "$director" 8080/tcp)" <<'PY'
import http.client, json, sys, time
for address in sys.argv[1:]:
    host, port = address.rsplit(":", 1)
    assert host == "127.0.0.1"
    deadline = time.monotonic() + 20
    while True:
        conn = http.client.HTTPConnection(host, int(port), timeout=2)
        try:
            conn.request("GET", "/__health/object")
            assert json.load(conn.getresponse())["ok"]
            break
        except (OSError, http.client.HTTPException):
            if time.monotonic() >= deadline:
                raise
            time.sleep(.25)
        finally:
            conn.close()
PY
docker stop "$target" "$director" >/dev/null
docker create --pull=never --name "$move" --network none \
    --mount "type=volume,src=$volume,dst=/source" --mount "type=volume,src=$target,dst=/target" --mount "type=volume,src=$director,dst=/data" \
    -e ORCA_RELAY_DATA_DIR=/data -e ORCA_RELAY_CELLS_FILE=/tmp/cells.json -e ORCA_RELAY_CELL_URL=https://director.test \
    "$image" orca-relay-edge evacuate /source /target target /tmp/fence.pub /tmp/receipt.json >/dev/null
for file in target.key secret cells.json fence.pub receipt.json; do docker cp "$tmp/$file" "$move:/tmp/$file"; done
for repeated in false true; do
    docker start -a "$move" > "$tmp/result.json"
    python3 - "$tmp/result.json" "$repeated" <<'PYRESULT'
import json, pathlib, sys
result = json.loads(pathlib.Path(sys.argv[1]).read_text())
assert result["source"] == "https://edge:8080" and result["target"] == "https://target:8080"
assert result["alreadyCompleted"] == (sys.argv[2] == "true"), result
PYRESULT
done
echo "Five non-root services passed. TLS relay routing, push storage, signed wake retries, source fencing and a repeatable offline evacuation succeeded."
