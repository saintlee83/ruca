import base64
import importlib.util
import os
from pathlib import Path
import stat
import subprocess
import tempfile
import unittest
from unittest.mock import Mock, patch

SPEC = importlib.util.spec_from_file_location("cell", Path(__file__).resolve().parents[1] / "cell.py")
cell = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(cell)


class StateDiskTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.data = Path(tmp.name)
        self.device = Mock()
        self.device.resolve.return_value = self.device
        self.device.stat.return_value = Mock(st_mode=stat.S_IFBLK, st_rdev=os.makedev(8, 16))
        for mock in (patch.object(cell, "DEVICE", self.device), patch.object(cell, "STATE", self.data),
                     patch.object(os, "chown")):
            mock.start()
            self.addCleanup(mock.stop)

    def exercise(self, mounted=None, fs_type=None, blank=True, elsewhere=False):
        calls = []

        def fake(command, *args, **kwargs):
            cmd = [command, *args] if isinstance(command, str) else command
            calls.append(cmd)
            result, out = 0, ""
            if cmd[0] == "findmnt":
                result = 0 if (mounted and "--mountpoint" in cmd or elsewhere and "--source" in cmd) else 1
                out = mounted or ""
            elif cmd[0] == "blkid":
                result, out = (0, fs_type) if fs_type else (2, "")
            elif cmd[0] == "blockdev":
                out = "20971520"
            elif cmd[0] == "cmp" and not blank:
                raise subprocess.CalledProcessError(1, cmd)
            return subprocess.CompletedProcess(cmd, result, stdout=out)

        with patch.object(cell, "run", side_effect=fake), patch.object(subprocess, "run", side_effect=fake):
            if mounted not in (None, "8:16") or elsewhere or fs_type not in (None, "ext4") or not blank:
                with self.assertRaises((RuntimeError, subprocess.CalledProcessError)):
                    cell.state_disk()
            else:
                cell.state_disk()
        return [c[0] for c in calls]

    def test_only_completely_blank_unmounted_disk_is_formatted(self):
        self.assertEqual(self.exercise(), ["findmnt", "findmnt", "blkid", "blockdev", "cmp", "mkfs.ext4", "mount"])
        for opts in ({"fs_type": "ext4"}, {"fs_type": "xfs"}, {"blank": False},
                     {"mounted": "8:16"}, {"mounted": "8:32"}, {"elsewhere": True}):
            with self.subTest(opts=opts):
                self.assertNotIn("mkfs.ext4", self.exercise(**opts))
        self.assertEqual(self.exercise(mounted="8:16"), ["findmnt"])


class ContainerTests(unittest.TestCase):
    def test_cell_settings_reach_current_and_older_images(self):
        cfg = {"origin": "https://cell.example.test", "region": "fixture", "issuer": "issuer",
               "audience": "audience", "image": "fixture@sha256:" + "0" * 64}
        with patch.object(os, "execvp") as execute:
            cell.serve(cfg)
        command = execute.call_args.args[1]
        settings = dict(command[i + 1].split("=", 1) for i, arg in enumerate(command) if arg == "--env")
        self.assertEqual(settings["RUCA_RELAY_CELL_URL"], cfg["origin"])
        for key in ("CELL_URL", "REGION", "DATA_DIR", "JWKS_FILE", "DIRECTOR_KEY_FILE"):
            self.assertEqual(settings["RUCA_RELAY_" + key], settings["ORCA_RELAY_" + key])


class MaterialTests(unittest.TestCase):
    def test_pinned_secret_files_and_short_lived_registry_login(self):
        names = {k: f"fixture-{k}/versions/2" for k in cell.SECRETS}
        cfg = {"project": "ruca-fixture", "secrets": names, "registry": "registry.example.test",
               "image": "registry.example.test/fixture@sha256:" + "a" * 64}
        token = "ephemeral-test-only"
        calls = []

        def api(url, headers):
            if url == cell.META_TOKEN:
                self.assertEqual(headers, {"Metadata-Flavor": "Google"})
                return {"access_token": token}
            self.assertEqual(headers, {"Authorization": "Bearer " + token})
            ref = url.split("/secrets/")[1].removesuffix(":access")
            self.assertIn(ref, names.values())
            return {"payload": {"data": base64.b64encode(ref.encode()).decode()}}

        def docker(*args, **options):
            self.assertNotIn(token, args)
            self.assertTrue(Path(args[2]).is_dir())
            calls.append((args, options.get("input")))

        with tempfile.TemporaryDirectory() as tmp, patch.object(cell, "RUNTIME", Path(tmp)), \
                patch.object(cell, "state_disk"), patch.object(os, "chown"), \
                patch.object(subprocess, "run", return_value=Mock(returncode=0)), \
                patch.object(cell, "read_json", side_effect=api), patch.object(cell, "run", side_effect=docker):
            cell.prepare(cfg)
            self.assertEqual(calls[0][1], token.encode())
            self.assertIn("--password-stdin", calls[0][0])
            self.assertEqual(calls[1][0][-1], cfg["image"])
            self.assertFalse(Path(calls[0][0][2]).exists())
            for kind, filename in cell.SECRETS.items():
                secret = Path(tmp) / "secrets" / filename
                self.assertEqual(secret.read_text(), names[kind])
                self.assertEqual(stat.S_IMODE(secret.stat().st_mode), 0o400)


if __name__ == "__main__":
    unittest.main()
