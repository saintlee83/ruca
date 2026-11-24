"""Guest commands for the dedicated Debian Compute Engine VM."""
import base64
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import time
import urllib.request

RUNTIME = Path("/run/ruca-cell")
STATE = Path("/srv/ruca-cell")
DEVICE = Path("/dev/disk/by-id/google-ruca-state")
SECRETS = {"jwks": "jwks.json", "director": "director.key", "certificate": "tls.pem", "private_key": "tls.key"}
META_TOKEN = "http://169.254.169.254/computeMetadata/v1/instance/service-accounts/default/token"


def run(*args, **options):
    return subprocess.run(args, check=True, **options)


def state_disk():
    device = DEVICE.resolve(strict=True)
    raw = device.stat()
    if not stat.S_ISBLK(raw.st_mode):
        raise RuntimeError("The named state device is not a block device")
    STATE.mkdir(mode=0o700, exist_ok=True)
    mounted = subprocess.run(["findmnt", "-rn", "--mountpoint", STATE, "-o", "MAJ:MIN"], capture_output=True, text=True)
    expected = f"{os.major(raw.st_rdev)}:{os.minor(raw.st_rdev)}"
    if mounted.returncode == 0:
        if mounted.stdout.strip() != expected:
            raise RuntimeError("An unexpected device is mounted at the relay state path")
    elif mounted.returncode == 1:
        elsewhere = subprocess.run(["findmnt", "-rn", "--source", device], capture_output=True)
        if elsewhere.returncode != 1:
            raise RuntimeError("The relay disk is already mounted elsewhere or could not be inspected")
        fs = subprocess.run(["blkid", "-p", "-o", "value", "-s", "TYPE", device], capture_output=True, text=True)
        if fs.returncode == 2:
            # A damaged volume must never be mistaken for a new disk.
            size = run("blockdev", "--getsize64", device, capture_output=True, text=True).stdout.strip()
            if not size.isdecimal() or int(size) == 0:
                raise RuntimeError("Could not determine the size of the state volume")
            run("cmp", "-s", "-n", size, device, "/dev/zero")
            run("mkfs.ext4", "-q", "-L", "ruca-state", device)
        elif fs.returncode != 0 or fs.stdout.strip() != "ext4":
            raise RuntimeError("Expected an ext4 relay volume or a completely blank disk")
        run("mount", "-o", "nodev,nosuid,noexec", device, STATE)
    else:
        raise RuntimeError("Could not inspect the relay mount")
    data = STATE / "relay"
    data.mkdir(mode=0o700, exist_ok=True)
    if not stat.S_ISDIR(data.lstat().st_mode):
        raise RuntimeError("Expected a directory for the relay database")
    os.chown(data, 65532, 65532)
    data.chmod(0o700)


def read_json(url, headers):
    class NoRedirect(urllib.request.HTTPRedirectHandler):
        def redirect_request(self, req, fp, code, msg, headers, newurl):
            return None

    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())
    with opener.open(urllib.request.Request(url, headers=headers), timeout=15) as response:
        data = response.read(128 * 1024 + 1)
    if len(data) > 128 * 1024:
        raise RuntimeError("Oversized credential service response")
    return json.loads(data)


def prepare(cfg):
    state_disk()
    # Host-side pulls use the VM identity. Block requests from the workload's bridge.
    rule = ["DOCKER-USER", "-d", "169.254.169.254/32", "-j", "REJECT"]
    if subprocess.run(["iptables", "-w", "-C", *rule], stderr=subprocess.DEVNULL).returncode:
        run("iptables", "-w", "-I", *rule)
    RUNTIME.mkdir(mode=0o700, exist_ok=True)
    secrets = RUNTIME / "secrets"
    secrets.mkdir(mode=0o700, exist_ok=True)
    os.chown(secrets, 65532, 65532)
    secrets.chmod(0o700)
    token = read_json(META_TOKEN, {"Metadata-Flavor": "Google"})["access_token"]
    with tempfile.TemporaryDirectory(dir=RUNTIME) as temporary:
        stage = Path(temporary)
        for kind, filename in SECRETS.items():
            ref = cfg["secrets"][kind]
            url = f"https://secretmanager.googleapis.com/v1/projects/{cfg['project']}/secrets/{ref}:access"
            payload = read_json(url, {"Authorization": f"Bearer {token}"})["payload"]["data"]
            data = base64.b64decode(payload, validate=True)
            if not data:
                raise ValueError("An empty secret version was supplied")
            file = stage / filename
            file.write_bytes(data)
            os.chown(file, 65532, 65532)
            file.chmod(0o400)
        for filename in SECRETS.values():
            (stage / filename).replace(secrets / filename)
        run("docker", "--config", temporary, "login", "--username", "oauth2accesstoken",
            "--password-stdin", cfg["registry"], input=token.encode(), stdout=subprocess.DEVNULL)
        run("docker", "--config", temporary, "pull", "--platform", "linux/amd64", cfg["image"])


def serve(cfg):
    env = {
        "HOST": "0.0.0.0", "PORT": "8080", "RUCA_RELAY_CELL_URL": cfg["origin"],
        "RUCA_RELAY_REGION": cfg["region"], "RUCA_RELAY_DATA_DIR": "/data/relay",
        "RUCA_RELAY_JWKS_FILE": "/config/jwks.json", "RUCA_RELAY_DIRECTOR_KEY_FILE": "/config/director.key",
        "RELAY_AUTH_ISSUER": cfg["issuer"], "RELAY_JWT_AUDIENCE": cfg["audience"],
        "TLS_CERT_FILE": "/config/tls.pem", "TLS_KEY_FILE": "/config/tls.key",
    }
    args = ["docker", "run", "--platform", "linux/amd64", "--pull=never", "--name", "ruca-relay-cell", "--user", "65532:65532",
            "--read-only", "--cap-drop", "ALL", "--security-opt", "no-new-privileges=true",
            "--publish", "0.0.0.0:443:8080", "--mount", f"type=bind,src={STATE}/relay,dst=/data/relay",
            "--mount", f"type=bind,src={RUNTIME}/secrets,dst=/config,readonly"]
    for key, value in env.items():
        args.extend(["--env", f"{key}={value}"])
        if key.startswith("RUCA_"):
            # Older pinned cell images still read the original names.
            args.extend(["--env", f"ORCA_{key[5:]}={value}"])
    os.execvp("docker", [*args, cfg["image"], "ruca-relay-edge"])


def health(cfg):
    host = cfg["hostname"]
    for endpoint in ["/health", "/__health/object"]:
        response = run("curl", "--silent", "--show-error", "--fail", "--max-time", "5", "--noproxy", "*",
                       "--resolve", f"{host}:443:127.0.0.1", cfg["origin"] + endpoint, capture_output=True)
        if json.loads(response.stdout).get("ok") is not True:
            raise RuntimeError(f"Relay health check failed at {endpoint}")


if __name__ == "__main__":
    config = json.loads(Path("/etc/ruca-cell/config.json").read_text())
    command = sys.argv[1]
    if command == "ready":
        for attempt in range(30):
            try:
                health(config)
                break
            except (subprocess.CalledProcessError, RuntimeError, ValueError):
                if attempt == 29:
                    raise
                time.sleep(1)
    else:
        {"prepare": prepare, "serve": serve, "health": health}[command](config)
