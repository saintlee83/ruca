#!/usr/bin/env python3
"""Exercise the offline verifier on tiny local fixtures. No package is executed."""

from contextlib import redirect_stderr, redirect_stdout
import gzip
import hashlib
import importlib.util
import io
import os
from pathlib import Path
import plistlib
import random
import stat
import tarfile
import tempfile
import unittest
from unittest.mock import patch
import warnings
import zipfile


spec = importlib.util.spec_from_file_location("verify", Path(__file__).with_name("verify-release.py"))
verify = importlib.util.module_from_spec(spec)
spec.loader.exec_module(verify)

VERSION = "0.2.0"
TOOLS = ["ruca", "ruca-host", "ruca-session", "ruca-remote"]
SUMS = "SHA256SUMS"


def zipped(files, compression=zipfile.ZIP_DEFLATED):
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w", compression) as out:
        for name, data in files.items():
            out.writestr(name, data)
    return buffer.getvalue()


def tarred(files, link=False, tool_mode=0o755):
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as archive:
        for name, data in files.items():
            member = tarfile.TarInfo(name)
            member.mode = 0o644 if name.endswith("/LICENSE") else tool_mode
            member.mtime = 1.25  # A PAX timestamp as in headless.py.
            if link and name.endswith("/ruca"):
                member.type = tarfile.SYMTYPE
                member.linkname = "/not/a/package"
            else:
                member.size = len(data)
            archive.addfile(member, io.BytesIO(data))
    return buffer.getvalue()


def binary(osname, cpu):
    b = bytearray(256)
    if osname == "macos":
        b[:4] = b"\xcf\xfa\xed\xfe"
        b[4:8] = (0x100000C if cpu == "arm64" else 0x1000007).to_bytes(4, "little")
        b[12] = 2
    elif osname == "linux":
        b[:6] = b"\x7fELF\x02\x01"
        b[16] = 3
        b[18] = 62 if cpu == "x64" else 183
    else:
        b[:2] = b"MZ"
        b[60] = 128
        b[128:134] = b"PE\0\0\x64\x86"
        b[150] = 2
        b[152:154] = b"\x0b\x02"
    return bytes(b)


def cli_files(platform):
    system, cpu = platform.split("-")
    executable = binary(system, cpu)
    suffix = ".exe" if system == "windows" else ""
    folder = f"ruca-headless-{VERSION}-{platform}/"
    return {**{folder + name + suffix: executable for name in TOOLS}, folder + "LICENSE": b"notices"}


def mac_files(cpu, version=VERSION):
    base = "ruca.app/Contents/"
    info = plistlib.dumps({
        "CFBundleVersion": version, "CFBundleShortVersionString": version,
        "CFBundleExecutable": "ruca-desktop", "CFBundleIdentifier": "app.ruca.desktop",
        "CFBundleIconFile": "ruca.icns",
    })
    resources = ["ruca.icns", "LICENSE", "THIRD-PARTY-LICENSES.txt", "FONT-NOTICES.txt",
                 "Geist-OFL.txt", "JetBrainsMono-OFL.txt", "SymbolsNerdFontMono-OFL.txt"]
    return {
        "ruca.app/": b"",
        "__MACOSX/._ruca.app": b"metadata",
        base + "Info.plist": info,
        **{base + "Resources/" + name: b"notice" for name in resources},
        **{base + "MacOS/" + name: binary("macos", cpu) for name in TOOLS + ["ruca-desktop", "ruca-update"]},
    }


def mac_app(cpu, version=VERSION):
    return zipped(mac_files(cpu, version))


def appimage(cpu):
    data = bytearray(binary("linux", cpu))
    data[8:11] = b"AI\x02"
    return bytes(data)


def checksums(files):
    return "".join(f"{hashlib.sha256(data).hexdigest()}  {name}\n" for name, data in sorted(files.items())).encode()


def samples():
    result = {}
    for tag, cpu, mac, linux, deb in [
        ("ARM64", "arm64", "arm64", "aarch64", "arm64"),
        ("X64", "x64", "x86_64", "x86_64", "amd64"),
    ]:
        result["ruca-macOS-" + tag] = {
            f"ruca-0.2.0-{mac}.dmg": b"koly" + bytes(508),
            f"ruca-0.2.0-{mac}.pkg": b"xar!",
            f"ruca-0.2.0-{mac}.zip": mac_app(cpu),
            f"ruca-headless-0.2.0-macos-{cpu}.tar.gz": tarred(cli_files("macos-" + cpu)),
        }
        result["ruca-Linux-" + tag] = {
            f"ruca_0.2.0_{deb}.deb": b"!<arch>\ndebian-binary",
            f"ruca-0.2.0-1.{linux}.rpm": b"\xed\xab\xee\xdb",
            f"ruca-0.2.0-{linux}.AppImage": appimage(cpu),
            f"ruca-headless-0.2.0-linux-{cpu}.tar.gz": tarred(cli_files("linux-" + cpu)),
        }
    result["ruca-Linux-X64"]["ruca-guide-0.2.0.zip"] = zipped({
        "Cargo.toml": b'[workspace.package]\nversion = "0.2.0"\n',
        "LICENSE": b"notice", "index.html": b"home", "docs/guide.css": b"css", "docs/usage.html": b"usage",
    })
    result["ruca-Windows-X64"] = {
        "ruca-0.2.0-windows-x64.msi": b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1",
        "ruca-0.2.0-windows-x64-setup.exe": b"MZbootstrap",
        "ruca-headless-0.2.0-windows-x64.zip": zipped(cli_files("windows-x64")),
    }
    return result


class Verify(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.folder = Path(temp.name) / "Downloads"
        self.folder.mkdir()
        self.groups = samples()

    def download(self, zip_groups=()):
        for name, group in self.groups.items():
            bundle = {**group, SUMS: checksums(group)}
            dest = self.folder / name
            if name in zip_groups:
                dest.with_suffix(".zip").write_bytes(zipped(bundle))
            else:
                dest.mkdir()
                for file, data in bundle.items():
                    (dest / file).write_bytes(data)

    def run_cli(self, *args, error=None):
        stdout, stderr = io.StringIO(), io.StringIO()
        with redirect_stdout(stdout), redirect_stderr(stderr):
            command = ["--version", VERSION, str(self.folder), *args]
            if error:
                with self.assertRaises(SystemExit) as failure:
                    verify.main(command)
                self.assertEqual(failure.exception.code, 1)
                self.assertIn(error, stderr.getvalue())
                self.assertEqual("", stdout.getvalue())
            else:
                self.assertEqual(0, verify.main(command))
        return stdout.getvalue()

    def test_actions_directories_and_raw_zips_are_identical_to_the_draft(self):
        flat = {k: v for group in self.groups.values() for k, v in group.items()}
        expected = checksums(flat).decode()
        self.assertEqual(20, len(flat))
        base = self.folder
        for label, zipped_groups in [("unzipped", ()), ("zips", self.groups), ("mixed", ["ruca-Windows-X64"])]:
            self.folder = base / label
            self.folder.mkdir()
            self.download(zipped_groups)
            (self.folder / "ruca-windows-desktop-binaries.zip").write_bytes(b"not a release")
            self.assertIn("19 packages", self.run_cli())
            self.assertEqual(expected, self.run_cli("--checksums"))
        self.folder = base / "draft"
        self.folder.mkdir()
        for name, data in flat.items():
            (self.folder / name).write_bytes(data)
        (self.folder / SUMS).write_bytes(checksums(flat))
        self.assertEqual(expected, self.run_cli("--checksums"))
        self.run_cli("--macos", "signed", error="Actions artifacts only")
        (self.folder / SUMS).unlink()
        self.run_cli(error="missing 'SHA256SUMS'")

    def test_seeking_in_large_packages_inside_actions_zips_keeps_the_metadata_limit(self):
        self.download(self.groups)
        group = self.groups["ruca-macOS-ARM64"]
        noise = random.Random(42).randbytes(3 * 1024**2)
        group["ruca-0.2.0-arm64.dmg"] = noise + b"koly" + bytes(508)
        app = mac_files("arm64")
        app["ruca.app/Contents/MacOS/ruca-desktop"] += noise
        group["ruca-0.2.0-arm64.zip"] = zipped(app)
        path = self.folder / "ruca-macOS-ARM64.zip"
        for method in [zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED]:
            with self.subTest(method=method):
                path.write_bytes(zipped({**group, SUMS: checksums(group)}, method))
                self.assertIn("19 packages", self.run_cli())
        with zipfile.ZipFile(path, "w") as archive:
            for n in range(20):
                info = zipfile.ZipInfo(str(n))
                info.comment = b"x" * 60000
                archive.writestr(info, b"x")
        self.run_cli(error="Oversized archive metadata")

    def test_app_identity_resources_and_case_insensitive_duplicates(self):
        def check(files, message):
            with self.assertRaisesRegex(ValueError, message):
                verify.inspect_package(io.BytesIO(zipped(files)), "app.zip", "macos-x64", VERSION)

        base = "ruca.app/Contents/"
        for key in ["CFBundleExecutable", "CFBundleIdentifier", "CFBundleIconFile"]:
            files = mac_files("x64")
            info = plistlib.loads(files[base + "Info.plist"])
            info[key] = "another-app"
            files[base + "Info.plist"] = plistlib.dumps(info)
            check(files, key)
        for resource in ["LICENSE", "ruca.icns", "THIRD-PARTY-LICENSES.txt", "Geist-OFL.txt"]:
            files = mac_files("x64")
            name = base + "Resources/" + resource
            files[name] = b""
            check(files, "Missing or empty")
            del files[name]
            check(files, "Missing or empty")
        for rogue in ["Other.app/Contents/icon", "ruca.app2/Contents/Info.plist", "README"]:
            check({**mac_files("x64"), rogue: b"stray"}, "Unexpected app ZIP")
        check({**mac_files("x64"), base + "info.PLIST": b"other"}, "duplicate or unsupported ZIP")

    def test_crc_errors_after_the_header_are_detected_even_when_the_upload_hash_matches(self):
        for member in ["LICENSE", "ruca.exe"]:
            with self.subTest(member=member):
                files = cli_files("windows-x64")
                path = f"ruca-headless-{VERSION}-windows-x64/{member}"
                files[path] += bytes(verify.CHUNK + 20) + b"last block"
                data = bytearray(zipped(files, zipfile.ZIP_STORED))
                data[data.index(b"last block")] ^= 1
                windows = self.groups["ruca-Windows-X64"]
                windows[f"ruca-headless-{VERSION}-windows-x64.zip"] = data
                self.folder = self.folder.parent / member
                self.folder.mkdir()
                self.download(self.groups)
                self.run_cli("--checksums", error="CRC")

    def test_headless_tar_requires_program_modes_and_two_end_blocks(self):
        files = cli_files("linux-x64")
        def inspect(data):
            verify.inspect_package(io.BytesIO(data), "ruca-headless-0.2.0-linux-x64.tar.gz",
                                   "linux-x64", VERSION)
        with self.assertRaisesRegex(ValueError, "execute permission"):
            inspect(tarred(files, tool_mode=0o644))
        raw = gzip.decompress(tarred(files))
        with tarfile.open(fileobj=io.BytesIO(raw), mode="r:") as tar:
            list(tar)
            body = raw[:tar.offset]
        inspect(gzip.compress(body + bytes(1024)))
        for trailer in [b"", bytes(512), bytes(1024) + b"stray", bytes(1025)]:
            with self.assertRaisesRegex(ValueError, "Invalid end"):
                inspect(gzip.compress(body + trailer))

    def test_type_2_appimage_requires_an_appimage_header(self):
        for data in [binary("linux", "x64"), appimage("x64").replace(b"AI\x02", b"AI\x01")]:
            with self.assertRaisesRegex(ValueError, "Type 2 AppImage"):
                verify.inspect_package(io.BytesIO(data), "ruca.AppImage", "linux-x64", VERSION)

    def test_the_guide_belongs_to_linux_x64_and_has_its_own_version(self):
        linux = self.groups["ruca-Linux-X64"]
        filename = "ruca-guide-0.2.0.zip"
        with zipfile.ZipFile(io.BytesIO(linux.pop(filename))) as bundle:
            guide = {file: bundle.read(file) for file in bundle.namelist()}
        self.download()
        self.run_cli(error=filename)
        for member in ("LICENSE", "docs/usage.html", "index.html"):
            incomplete = {name: data for name, data in guide.items() if name != member}
            with self.assertRaisesRegex(ValueError, "Missing or empty guide file"):
                verify.inspect_package(io.BytesIO(zipped(incomplete)), filename, "guide", VERSION)
        guide["Cargo.toml"] = b'[workspace.package]\nversion = "0.1.0"\n'
        with self.assertRaisesRegex(ValueError, "Guide Cargo.toml"):
            verify.inspect_package(io.BytesIO(zipped(guide)), filename, "guide", VERSION)

    def test_total_expanded_size_is_limited_across_members(self):
        payload = zipped(cli_files("windows-x64"))
        with patch.object(verify, "MAX_FILE", 512), self.assertRaisesRegex(ValueError, "Expanded ZIP"):
            verify.inspect_package(io.BytesIO(payload), "ruca-headless-0.2.0-windows-x64.zip",
                                   "windows-x64", VERSION)

    def test_macos_jobs_do_not_mix_or_silently_fall_back(self):
        for tag in ("ARM64", "X64"):
            self.groups["signed-macOS-" + tag] = self.groups["ruca-macOS-" + tag]
        self.download(self.groups)
        self.run_cli(error="Both macOS pairs")
        self.assertIn("source = signed", self.run_cli("--macos", "signed"))
        self.assertIn("source = build", self.run_cli("--macos", "build"))
        (self.folder / "ruca-macOS-ARM64.zip").unlink()
        (self.folder / "signed-macOS-X64.zip").unlink()
        self.run_cli(error="Mixed macOS")
        self.run_cli("--macos", "signed", error="signed-macOS-X64")

    def test_missing_platform_duplicate_input_wrong_version_and_extra_file(self):
        self.download()
        self.run_cli("--version", "v0.2.0", error="three-part")
        self.run_cli("--version", "0.2.1", error="0.2.1")
        extra = self.folder / "ruca-Linux-ARM64.zip"
        extra.write_bytes(b"duplicate")
        self.run_cli(error="Both a ZIP and a directory")
        extra.unlink()
        root = self.folder / "ruca-Windows-X64"
        (root / "ignored.exe").write_bytes(b"extra")
        self.run_cli(error="ignored.exe")
        (root / "ignored.exe").unlink()
        (root / "ruca-0.2.0-windows-x64.msi").unlink()
        self.run_cli(error="windows-x64.msi")
        root.rename(root.with_name("other"))
        self.run_cli(error="ruca-Windows-X64")

    def test_no_output_on_bad_hash_or_manifest_path(self):
        self.download()
        root = self.folder / "ruca-Windows-X64"
        manifest = root / SUMS
        original = manifest.read_bytes()
        for value, error in [
            (original + original, "Duplicate"),
            (original.split(b"\n", 1)[1], "missing"),
            (original.replace(b"  ruca", b"  ../ruca"), "Malformed"),
            (b"0" * 64 + b"  /etc/example\n", "Malformed"),
            (b"0" * (verify.MAX_SUMS + 1), "exceeds"),
            (b"abc  ruca.exe\n", "Malformed"),
        ]:
            manifest.write_bytes(value)
            self.run_cli("--checksums", error=error)
        manifest.write_bytes(original.replace(b"  ", b" *").replace(b"\n", b"\r\n"))
        self.assertIn("5 platforms", self.run_cli())
        (root / "ruca-0.2.0-windows-x64.msi").write_bytes(b"modified")
        self.run_cli("--checksums", error="SHA-256 mismatch")

    def test_recalculated_checksums_do_not_conceal_wrong_binary_or_version(self):
        failures = [
            ("ruca-macOS-ARM64", "ruca-0.2.0-arm64.dmg", b"koly", "ruca-0.2.0-arm64.dmg"),
            ("ruca-Linux-X64", "ruca-0.2.0-x86_64.AppImage", binary("linux", "arm64"), "linux-x64"),
            ("ruca-macOS-X64", "ruca-0.2.0-x86_64.zip", mac_app("x64", "9.0.0"), "Info.plist"),
            ("ruca-macOS-ARM64", "ruca-0.2.0-arm64.zip", mac_app("x64"), "macos-arm64"),
            ("ruca-Linux-X64", "ruca-headless-0.2.0-linux-x64.tar.gz", tarred(cli_files("linux-x64"), True), "tar member"),
        ]
        programs = cli_files("windows-x64")
        programs[next(iter(programs))] = binary("macos", "arm64")
        failures.append(("ruca-Windows-X64", "ruca-headless-0.2.0-windows-x64.zip", zipped(programs), "windows-x64"))
        base = self.folder
        for i, (group, name, changed, error) in enumerate(failures):
            with self.subTest(name=name):
                self.folder = base / str(i)
                self.folder.mkdir()
                self.groups = samples()
                self.groups[group][name] = changed
                self.download(self.groups)
                self.run_cli(error=error)

    @unittest.skipIf(os.name == "nt", "symlinks may require Windows privileges")
    def test_does_not_follow_local_links(self):
        self.download()
        path = self.folder / "ruca-Windows-X64"
        outside = self.folder.parent / "outside"
        path.rename(outside)
        path.symlink_to(outside, target_is_directory=True)
        self.run_cli(error="Refusing")
        path.unlink()
        outside.rename(path)
        (path / SUMS).rename(outside)
        (path / SUMS).symlink_to(outside)
        self.run_cli(error="Refusing")

    def test_refuses_unsafe_and_duplicate_zip_members_without_extracting_anything(self):
        self.download(self.groups)
        path = self.folder / "ruca-Linux-X64.zip"
        ordinary = path.read_bytes()
        symlink = zipfile.ZipInfo("link")
        symlink.external_attr = (stat.S_IFLNK | 0o777) << 16
        # ZipInfo normalizes backslashes to slashes on Windows. Write the
        # literal archive name and check what the verifier will actually read.
        backslash = zipfile.ZipInfo(r"sub\item")
        backslash.filename = backslash.orig_filename
        for entry in ("../outside", "C:/file", backslash, SUMS, symlink):
            name = entry if isinstance(entry, str) else entry.filename
            with self.subTest(name=name):
                path.write_bytes(ordinary)
                with warnings.catch_warnings(), zipfile.ZipFile(path, "a") as archive:
                    warnings.simplefilter("ignore", UserWarning)
                    archive.writestr(entry, b"untrusted")
                with zipfile.ZipFile(path) as archive:
                    self.assertEqual(archive.infolist()[-1].orig_filename, name)
                self.run_cli(error="ZIP entry")
                self.assertFalse((self.folder.parent / "outside").exists())
        path.write_bytes(b"broken zip")
        self.run_cli(error="zip file")


if __name__ == "__main__":
    unittest.main()
