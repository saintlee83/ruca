#!/usr/bin/env python3
"""Check Ruca desktop downloads offline without extracting, installing or running any package."""

import argparse
from contextlib import contextmanager
import gzip
import hashlib
import os
from pathlib import Path
import plistlib
import re
import stat
import sys
import tarfile
import tomllib
import unicodedata
from xml.parsers.expat import ExpatError
import zipfile
import zlib


SUMS = "SHA256SUMS"
TOOLS = ("ruca", "ruca-host", "ruca-remote", "ruca-session")
MAX_FILE = 2 * 1024**3
MAX_SUMS = 64 * 1024
CHUNK = 1024**2
BAD_INPUT = (ValueError, OSError, EOFError, ExpatError, tarfile.TarError, zipfile.BadZipFile, zlib.error)


def packages(version):
    """The five final uploads in rust.yml, using each packager's architecture names."""
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
        raise ValueError("Use a three-part release version such as 0.2.0")
    result = {}
    for runner, cpu, mac, linux, deb in [
        ("ARM64", "arm64", "arm64", "aarch64", "arm64"),
        ("X64", "x64", "x86_64", "x86_64", "amd64"),
    ]:
        result[f"macOS-{runner}"] = {
            **{f"ruca-{version}-{mac}.{ext}": f"macos-{cpu}" for ext in ("pkg", "dmg", "zip")},
            f"ruca-headless-{version}-macos-{cpu}.tar.gz": f"macos-{cpu}",
        }
        result[f"Linux-{runner}"] = {
            f"ruca_{version}_{deb}.deb": f"linux-{cpu}",
            f"ruca-{version}-1.{linux}.rpm": f"linux-{cpu}",
            f"ruca-{version}-{linux}.AppImage": f"linux-{cpu}",
            f"ruca-headless-{version}-linux-{cpu}.tar.gz": f"linux-{cpu}",
        }
    # Only the Ubuntu x64 job runs docs/build.py. The draft collects the
    # standalone guide alongside the platform packages.
    result["Linux-X64"][f"ruca-guide-{version}.zip"] = "guide"
    result["Windows-X64"] = {
        f"ruca-{version}-windows-x64.msi": "windows-x64",
        f"ruca-{version}-windows-x64-setup.exe": "windows-x64",
        f"ruca-headless-{version}-windows-x64.zip": "windows-x64",
    }
    return result


def exact(label, actual, wanted):
    missing, extra = set(wanted) - set(actual), set(actual) - set(wanted)
    if missing or extra:
        issues = []
        for reason, names in [("missing", missing), ("unexpected", extra)]:
            if names:
                issues.append(f"{reason} {', '.join(ascii(n) for n in sorted(names)[:20])}")
        raise ValueError(f"{label} has " + " and ".join(issues))


def select(names, macos):
    """Never combine the outputs of the two different macOS jobs."""
    available = set(names) - {"ruca-windows-desktop-binaries", "ruca-windows-desktop-binaries.zip"}
    artifacts = {}
    for item in sorted(available):
        name = item.removesuffix(".zip")
        if name in artifacts:
            raise ValueError(f"Both a ZIP and a directory were supplied for {name!a}")
        artifacts[name] = item
    builds = {"ruca-macOS-ARM64", "ruca-macOS-X64"}
    signed = {"signed-macOS-ARM64", "signed-macOS-X64"}
    present = set(artifacts)
    if builds <= present and signed <= present:
        if not macos:
            raise ValueError("Both macOS pairs are present. Choose --macos signed or --macos build")
        for name in (builds if macos == "signed" else signed):
            del artifacts[name]
    if not macos:
        if builds & present and signed & present:
            raise ValueError("Mixed macOS jobs. Supply a matching ARM64 and X64 pair")
        macos = "signed" if signed & present else "build"
    wanted = (signed if macos == "signed" else builds) | {
        "ruca-Linux-ARM64", "ruca-Linux-X64", "ruca-Windows-X64"
    }
    exact("The download folder", artifacts, wanted)
    return {key.split("-", 1)[1]: value for key, value in artifacts.items()}, macos


@contextmanager
def local(path, directory=False, parent=None):
    """Open regular files only. Pin directories on systems with descriptor-relative opens."""
    relative = path.name if parent is not None else path
    before = os.stat(relative, dir_fd=parent, follow_symlinks=False)
    expected = stat.S_ISDIR if directory else stat.S_ISREG
    if (not expected(before.st_mode)
            or getattr(before, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT
            or (not directory and before.st_nlink != 1)):
        raise ValueError(f"Refusing a link or unexpected file type at {path.name!a}")
    if directory and os.listdir not in os.supports_fd:
        # On Windows lstat also identifies directory junctions.
        yield None
    else:
        flags = os.O_RDONLY | getattr(os, "O_BINARY", 0) | getattr(os, "O_NOFOLLOW", 0)
        flags |= getattr(os, "O_DIRECTORY" if directory else "O_NONBLOCK", 0)
        fd = os.open(relative, flags, dir_fd=parent)
        try:
            if not os.path.samestat(before, os.fstat(fd)):
                raise ValueError(f"{path.name!a} changed while opening it")
            if directory:
                yield fd
            else:
                with os.fdopen(fd, "rb", closefd=False) as stream:
                    yield stream
        finally:
            os.close(fd)
    after = os.stat(relative, dir_fd=parent, follow_symlinks=False)
    if not os.path.samestat(before, after) or (
        not directory and (before.st_size, before.st_mtime_ns, before.st_ctime_ns)
        != (after.st_size, after.st_mtime_ns, after.st_ctime_ns)
    ):
        raise ValueError(f"{path.name!a} changed during verification")


class ArchiveReader:
    """Bound metadata reads before zipfile or tarfile trusts a size in an archive."""

    def __init__(self, source):
        self.source = source
        self.metadata = True
        self.tell = source.tell
        self.seek = source.seek
        self.seekable = source.seekable

    def read(self, size=-1):
        if size > CHUNK:
            if self.metadata:
                raise ValueError("Oversized archive metadata")
            # ZipExtFile.seek reads up to 16 MiB of compressed input to
            # skip a member's contents. It accepts short reads here.
            size = CHUNK
        data = self.source.read(CHUNK + 1 if size < 0 else size)
        if len(data) > CHUNK:
            raise ValueError("Oversized archive metadata")
        return data


@contextmanager
def open_zip(stream):
    reader = ArchiveReader(stream)
    # ZipFile loads the central directory before the first member is opened.
    with zipfile.ZipFile(reader) as archive:
        reader.metadata = False
        yield archive


def members(archive, directories=False):
    result = {}
    seen = set()
    for entry in archive.infolist():
        name = entry.filename
        key = unicodedata.normalize("NFC", name.removesuffix("/")).casefold()
        kind = stat.S_IFMT(entry.external_attr >> 16)
        valid_type = stat.S_IFDIR if entry.is_dir() else stat.S_IFREG
        if (entry.orig_filename != name or "\\" in name or ":" in name
                or any(part in ("", ".", "..") for part in name.removesuffix("/").split("/"))
                or key in seen or kind not in (0, valid_type) or entry.flag_bits & 1
                or entry.compress_type not in (zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED)
                or (entry.is_dir() and not directories) or entry.file_size > MAX_FILE):
            raise ValueError(f"Unsafe, duplicate or unsupported ZIP entry {name!a}")
        seen.add(key)
        result[name] = entry
    return result


@contextmanager
def files(path, *, zipped=False, parent=None):
    with local(path, not zipped, parent) as obj:
        if zipped:
            with open_zip(obj) as archive:
                entries = members(archive)
                yield set(entries), lambda name: archive.open(entries[name])
        else:
            names = set(os.listdir(path if obj is None else obj)) - {".DS_Store"}
            yield names, lambda name: local(path / name, parent=obj)


def checksums(stream, expected):
    content = stream.read(MAX_SUMS + 1)
    if len(content) > MAX_SUMS:
        raise ValueError(f"{SUMS} exceeds 64 KiB")
    result = {}
    for line_number, line in enumerate(content.splitlines(), 1):
        row = re.fullmatch(rb"([0-9a-fA-F]{64}) [ *]([a-zA-Z0-9._-]+)", line)
        if not row:
            raise ValueError(f"Malformed {SUMS} line {line_number}")
        name = row[2].decode("ascii")
        if name in result:
            raise ValueError(f"Duplicate {SUMS} entry for {name}")
        result[name] = row[1].decode("ascii").lower()
    exact(SUMS, result, expected)
    return result


def executable(stream, platform, name):
    """Compare the same executable headers that packaging/headless.py accepts."""
    header = stream.read(64)
    actual = None
    if len(header) == 64:
        if header.startswith(b"\x7fELF\x02\x01") and int.from_bytes(header[16:18], "little") in (2, 3):
            actual = {62: "linux-x64", 183: "linux-arm64"}.get(int.from_bytes(header[18:20], "little"))
        elif header.startswith(b"\xcf\xfa\xed\xfe") and header[12:16] == b"\x02\0\0\0":
            actual = {0x1000007: "macos-x64", 0x100000C: "macos-arm64"}.get(int.from_bytes(header[4:8], "little"))
        elif header.startswith(b"MZ"):
            offset = int.from_bytes(header[60:64], "little")
            if 64 <= offset <= CHUNK:
                stream.read(offset - 64)
                pe = stream.read(26)
                if (pe.startswith(b"PE\0\0\x64\x86") and pe[24:26] == b"\x0b\x02"
                        and int.from_bytes(pe[22:24], "little") & 0x2002 == 2):
                    actual = "windows-x64"
    if actual != platform:
        raise ValueError(f"{name} should be {platform}, found {actual or 'unknown format'}")
    return header


def verify_members(archive, entries, programs, platform):
    # Reading through EOF makes zipfile verify each member's CRC. Bound the
    # total expansion as well as individual reads, including Apple metadata.
    if sum(item.file_size for item in entries.values()) > MAX_FILE:
        raise ValueError("Expanded ZIP exceeds 2 GiB")
    for name, entry in entries.items():
        with archive.open(entry) as stream:
            if name in programs:
                executable(stream, platform, name)
            while stream.read(CHUNK):
                pass
            if stream.tell() != entry.file_size:
                raise ValueError(f"Truncated ZIP member {name!a}")


def inspect_package(stream, name, platform, version):
    # The installer bootstrap for a 64-bit Windows app can itself be 32-bit.
    formats = {".pkg": b"xar!", ".dmg": b"koly", ".deb": b"!<arch>\ndebian-binary",
               ".rpm": b"\xed\xab\xee\xdb", ".msi": b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1", ".exe": b"MZ"}
    suffix = Path(name).suffix
    if suffix in formats:
        marker = formats[suffix]
        size = len(marker)
        if suffix == ".dmg":
            size = 512
            stream.seek(-size, os.SEEK_END)
        header = stream.read(size)
        if len(header) != size or not header.startswith(marker):
            raise ValueError(f"Unrecognized {suffix} package format")
    elif name.endswith(".AppImage"):
        header = executable(stream, platform, "AppImage runtime")
        if header[8:11] != b"AI\x02":
            raise ValueError("Expected a Type 2 AppImage")
    elif name.startswith("ruca-headless-"):
        windows = name.endswith(".zip")
        prefix = name.removesuffix(".zip" if windows else ".tar.gz") + "/"
        tools = {prefix + tool + (".exe" if windows else "") for tool in TOOLS}
        expected = tools | {prefix + "LICENSE"}
        if windows:
            with open_zip(stream) as archive:
                entries = members(archive)
                exact(name, entries, expected)
                for entry in entries.values():
                    if not entry.file_size:
                        raise ValueError(f"Empty {entry.filename}")
                verify_members(archive, entries, tools, platform)
        else:
            with (gzip.GzipFile(fileobj=stream) as raw,
                  tarfile.open(fileobj=ArchiveReader(raw), mode="r:") as archive):
                for entry in archive:
                    if (entry.name not in expected or not entry.isfile() or entry.issparse()
                            or entry.size <= 0 or entry.offset_data + entry.size > MAX_FILE):
                        raise ValueError(f"Unsafe, duplicate or unexpected tar member {entry.name!a}")
                    expected.remove(entry.name)
                    if entry.name in tools:
                        if not entry.mode & stat.S_IXUSR:
                            raise ValueError(f"Missing execute permission for {entry.name}")
                        with archive.extractfile(entry) as data:
                            executable(data, platform, entry.name)
                # tarfile also accepts EOF after the last member. Require both
                # zero blocks and drain the gzip stream through its CRC trailer.
                raw.seek(archive.offset)
                tail = raw.read(CHUNK + 1)
                if not 1024 <= len(tail) <= CHUNK or len(tail) % 512 or tail.strip(b"\0"):
                    raise ValueError("Invalid end of the headless tar archive")
            exact(name, set(), expected)
    elif platform == "guide":
        with open_zip(stream) as archive:
            entries = members(archive)
            for member in ("Cargo.toml", "LICENSE", "index.html", "docs/guide.css", "docs/usage.html"):
                if member not in entries or not entries[member].file_size:
                    raise ValueError(f"Missing or empty guide file {member}")
            if entries["Cargo.toml"].file_size > CHUNK:
                raise ValueError("Oversized guide Cargo.toml")
            manifest = tomllib.loads(archive.read("Cargo.toml").decode("utf-8"))
            workspace = manifest.get("workspace")
            package = workspace.get("package") if isinstance(workspace, dict) else None
            if not isinstance(package, dict) or package.get("version") != version:
                raise ValueError(f"Guide Cargo.toml does not identify Ruca {version}")
            verify_members(archive, entries, set(), platform)
    elif name.endswith(".zip"):
        # ditto also adds AppleDouble resource data and directory entries.
        with open_zip(stream) as archive:
            entries = members(archive, directories=True)
            for item in entries:
                if not item.startswith(("ruca.app/", "__MACOSX/")):
                    raise ValueError(f"Unexpected app ZIP entry {item!a}")
            base = "ruca.app/Contents/"
            plist = base + "Info.plist"
            tools = {base + "MacOS/" + tool for tool in (*TOOLS, "ruca-desktop", "ruca-update")}
            resources = {base + "Resources/" + file for file in (
                "ruca.icns", "LICENSE", "THIRD-PARTY-LICENSES.txt", "FONT-NOTICES.txt",
                "Geist-OFL.txt", "JetBrainsMono-OFL.txt", "SymbolsNerdFontMono-OFL.txt",
            )}
            for member in sorted(tools | resources | {plist}):
                if member not in entries or not entries[member].file_size:
                    raise ValueError(f"Missing or empty {member}")
            if entries[plist].file_size > CHUNK:
                raise ValueError("Oversized Info.plist")
            info = plistlib.loads(archive.read(entries[plist]))
            expected = {"CFBundleShortVersionString": version, "CFBundleVersion": version,
                        "CFBundleExecutable": "ruca-desktop", "CFBundleIdentifier": "app.ruca.desktop",
                        "CFBundleIconFile": "ruca.icns"}
            for key, value in expected.items():
                if not isinstance(info, dict) or info.get(key) != value:
                    raise ValueError(f"Info.plist expected {key} = {value}")
            verify_members(archive, entries, tools, platform)


def verify_group(view, expected, version, verified):
    names, read = view
    exact("The package set", names, set(expected) | {SUMS})
    with read(SUMS) as stream:
        sums = checksums(stream, expected)
    # Only the fixed package list supplies filenames to open.
    for name, platform in sorted(expected.items()):
        if name in verified:
            raise ValueError(f"Duplicate release filename {name}")
        with read(name) as stream:
            digest = hashlib.sha256()
            size = 0
            while block := stream.read(CHUNK):
                size += len(block)
                if size > MAX_FILE:
                    raise ValueError(f"{name} exceeds 2 GiB")
                digest.update(block)
            if not size or digest.hexdigest() != sums[name]:
                raise ValueError(f"Empty file or SHA-256 mismatch for {name}")
            stream.seek(0)
            try:
                inspect_package(stream, name, platform, version)
            except BAD_INPUT as error:
                raise ValueError(f"{name} — {error}") from error
            verified[name] = digest.hexdigest()


def verify(folder, version, macos=None):
    groups = packages(version)
    verified = {}
    with local(folder, directory=True) as root:
        names = set(os.listdir(folder if root is None else root)) - {".DS_Store"}
        expected = {name: cpu for group in groups.values() for name, cpu in group.items()}
        if SUMS in names or names.intersection(expected):
            if macos:
                raise ValueError("--macos selects Actions artifacts only")
            view = names, lambda name: local(folder / name, parent=root)
            verify_group(view, expected, version, verified)
            return verified, "draft"
        sources, source = select(names, macos)
        for group, expected in groups.items():
            item = sources[group]
            try:
                with files(folder / item, zipped=item.endswith(".zip"), parent=root) as view:
                    verify_group(view, expected, version, verified)
            except BAD_INPUT as error:
                raise ValueError(f"{item} — {error}") from error
    return verified, source


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("folder", type=Path, help="Folder of five Actions artifacts or the flat draft downloads")
    parser.add_argument("--version", required=True, help="Expected release, for example 0.2.0")
    parser.add_argument("--macos", choices=["build", "signed"], help="Select one macOS job for both processors")
    parser.add_argument("--checksums", action="store_true", help="Print only the combined SHA256SUMS on success")
    args = parser.parse_args(argv)
    try:
        verified, source = verify(args.folder, args.version, args.macos)
    except BAD_INPUT as error:
        parser.exit(1, f"Verification failed. {error}\n")
    if args.checksums:
        for name, digest in sorted(verified.items()):
            print(f"{digest}  {name}")
    else:
        print(f"Verified Ruca {args.version} ({len(verified)} files, 5 platforms)")
        for group, fileset in packages(args.version).items():
            print(f"  {group}  {len(fileset)} files")
        print("Includes 19 packages and the offline guide.")
        print(f"macOS source = {source}. Signatures and notarization were not checked.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
