"""Exercise a disposable Linux user with systemd and a private loopback sshd.
Pass the binary directory, SSH port, private client key and pinned known_hosts file.
Every login command opens a new actual SSH session and waits for it to close.
"""
from pathlib import Path
import base64, hashlib, json, os, shlex, socket, stat, subprocess, sys, tempfile


def main():
    binary, ssh_port, identity, known = sys.argv[1:]
    binary = Path(binary).resolve(strict=True)
    home = Path.home().resolve(strict=True)
    if os.getuid() == 0 or os.environ.get('RUCA_DISPOSABLE_SERVICE_TEST_HOME') != str(home):
        raise SystemExit('Set RUCA_DISPOSABLE_SERVICE_TEST_HOME to the dedicated test user home')
    host, remote = [str(binary / name) for name in ('ruca-host', 'ruca-remote')]
    state = home / '.ruca-host'
    unit = home / '.config/systemd/user/ruca-host.service'
    assert not state.exists() and not unit.exists()
    ssh = ['ssh', '-F', '/dev/null', '-T', '-p', ssh_port, '-i', identity, '-o', 'BatchMode=yes',
           '-o', 'IdentitiesOnly=yes', '-o', 'StrictHostKeyChecking=yes', '-o', 'GlobalKnownHostsFile=/dev/null',
           '-o', 'UserKnownHostsFile=' + known, '-o', 'ControlMaster=no', '127.0.0.1']

    def run(argv, ok=True):
        r = subprocess.run(argv, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=35)
        assert (r.returncode == 0) == ok, (str(argv[0]), r.returncode, r.stderr[-350:])
        return r.stdout

    def login(*args, ok=True):
        return run([*ssh, shlex.join([str(x) for x in args])], ok)

    def service(*args, ok=True):
        return login(host, 'service', *args, ok=ok)

    def status(path, ok=True):
        result = login(remote, '--pairing-file', path, 'status', ok=ok)
        if ok:
            data = json.loads(result)
            assert data['ok'] and data['_meta']['runtimeId']
            return data['_meta']['runtimeId']

    def data(path):
        code = path.read_bytes().strip().split(b'code=')[1]
        return json.loads(base64.urlsafe_b64decode(code + b'==='))

    def ident(path):
        s = path.stat()
        return s.st_ino, stat.S_IMODE(s.st_mode), hashlib.sha256(path.read_bytes()).hexdigest()

    with tempfile.TemporaryDirectory(dir=home) as scratch:
        peer = Path(scratch) / 'client.link'
        with socket.socket() as port:
            port.bind(('127.0.0.1', 0))
            addr = '127.0.0.1:' + str(port.getsockname()[1])
        service('install', '--listen', '0.0.0.0:12345', ok=False)
        service('install', '--listen', '127.0.0.1:0', ok=False)
        state.mkdir(mode=0o700, exist_ok=True)
        offer = state / 'runtime.link'
        offer.write_text('keep operator file')
        service('install', '--listen', addr, ok=False)
        assert offer.read_text() == 'keep operator file' and not unit.exists()
        offer.unlink()
        service('install', '--listen', addr)
        assert ident(offer)[1] == 0o600 and stat.S_IMODE(state.stat().st_mode) == 0o700
        saved = ident(offer)
        public = data(offer)['publicKeyB64']
        peer.write_bytes(offer.read_bytes()); peer.chmod(0o600)
        service('install', '--listen', addr)
        assert ident(offer) == saved and data(offer)['endpoint'] == 'ws://' + addr
        assert 'ActiveState=inactive' in service('status')
        service('start')
        first = status(peer)
        assert 'ActiveState=active' in service('status')
        pid = ['systemctl','--user','show','--property=MainPID','--value',unit.name]
        before = run(pid).strip()
        service('restart')
        after = run(pid).strip()
        assert before != after and after != '0' and status(peer) == first and ident(offer) == saved
        service('stop'); status(peer, ok=False)
        with socket.socket() as busy:
            busy.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            busy.bind(('127.0.0.1', int(addr.split(':')[1]))); busy.listen(1)
            service('start', ok=False); service('stop')
        service('start'); assert status(peer) == first
        original = state / 'original-test-link'
        offer.rename(original); offer.write_text('foreign credential'); offer.chmod(0o600)
        service('uninstall', ok=False)
        assert offer.read_text() == 'foreign credential' and unit.exists()
        service('stop'); offer.unlink(); original.rename(offer)
        service('uninstall'); service('uninstall')
        assert not offer.exists() and not unit.exists() and not (state/'service.json').exists()
        assert (state/'host.db').exists()
        service('install', '--listen', addr); service('start')
        assert data(offer)['publicKeyB64'] == public and ident(offer)[2] != saved[2] and status(offer) == first
        status(peer, ok=False)
        service('uninstall')
        print(json.dumps({'systemd':run(['systemctl','--version']).splitlines()[0], 'uid':os.getuid(),
            'credentialMode':'0600','directoryMode':'0700','separateSSHLogins':True,'sameRuntimeAfterRestart':True,
            'newMainPID':True,'busyPortStartRejected':True,'replacedCredentialPreserved':True,
            'reinstallRetainsIdentityAndRevokesOldCredential':True,'uninstalled':True}))


if __name__ == '__main__':
    main()
