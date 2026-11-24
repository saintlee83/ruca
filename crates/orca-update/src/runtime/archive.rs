use super::{FileInfo, expected_names};
use crate::{bounded, copy_hash};
use anyhow::{Context, Result, ensure};
use flate2::bufread::GzDecoder;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{BufRead, BufReader, Read},
    path::Path,
};
use tar::Archive;
use zip::ZipArchive;

const MAX_FILE: u64 = 256 * 1024 * 1024;
const MAX_TOTAL: u64 = 1024 * 1024 * 1024;
struct Contents<'a> {
    stage: &'a Path,
    prefix: String,
    available: BTreeSet<String>,
    result: BTreeMap<String, FileInfo>,
    total: u64,
}
impl Contents<'_> {
    fn add(&mut self, path: &str, size: u64, source: impl Read) -> Result<()> {
        let name = path
            .strip_prefix(&self.prefix)
            .context("Wrong top-level package directory")?;
        ensure!(
            self.available.remove(name),
            "Unexpected or duplicate backend package entry"
        );
        ensure!(
            size > 0 && size <= MAX_FILE && self.total + size <= MAX_TOTAL,
            "Invalid extracted file size"
        );
        self.total += size;
        let dest = self.stage.join(name);
        let mut file = File::create_new(&dest)?;
        let (actual, sha256) = copy_hash(&mut source.take(size + 1), &mut file)?;
        ensure!(size == actual, "Truncated or oversized package entry");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(if name == "LICENSE" {
                0o600
            } else {
                0o700
            }))?;
        }
        file.sync_all()?;
        self.result
            .insert(name.to_owned(), FileInfo { size, sha256 });
        Ok(())
    }
}
pub(super) fn extract(
    archive: &Path,
    stage: &Path,
    prefix: &str,
    windows: bool,
) -> Result<BTreeMap<String, FileInfo>> {
    let mut out = Contents {
        stage,
        prefix: format!("{prefix}/"),
        available: expected_names(windows),
        result: BTreeMap::new(),
        total: 0,
    };
    let file = File::open(archive)?;
    if windows {
        let mut zip = ZipArchive::new(file)?;
        ensure!(
            zip.len() == out.available.len(),
            "Unexpected number of ZIP entries"
        );
        zip.validate_header_consistency()?;
        for index in 0..zip.len() {
            let entry = zip.by_index(index)?;
            ensure!(
                entry.is_file()
                    && !entry.is_symlink()
                    && entry
                        .unix_mode()
                        .is_none_or(|v| matches!(v & 0o170000, 0 | 0o100000)),
                "Expected a regular package entry"
            );
            let name = std::str::from_utf8(entry.name_raw())?.to_owned();
            out.add(&name, entry.size(), entry)?;
        }
    } else {
        let mut tar = Archive::new(GzDecoder::new(BufReader::new(file)));
        let mut metadata = 0;
        for entry in tar.entries()?.raw(true) {
            let mut entry = entry?;
            let ty = entry.header().entry_type();
            if ty.is_pax_local_extensions() {
                metadata += 1;
                ensure!(
                    metadata <= 11 && entry.size() <= 4096,
                    "Unexpected tar metadata"
                );
                for attr in entry.pax_extensions()?.context("Invalid tar metadata")? {
                    let attr = attr?;
                    ensure!(
                        matches!(attr.key()?, "mtime" | "atime" | "ctime"),
                        "Unsupported tar metadata field"
                    );
                }
                continue;
            }
            ensure!(ty.is_file(), "Expected a regular package entry");
            let name = std::str::from_utf8(&entry.path_bytes())?.to_owned();
            if !name.ends_with("/LICENSE") {
                ensure!(
                    entry.header().mode()? & 0o100 != 0,
                    "Backend binary lacks executable mode"
                );
            }
            out.add(&name, entry.size(), entry)?;
        }
        let mut gzip = tar.into_inner();
        let padding = bounded(&mut gzip, 64 * 1024)?;
        ensure!(
            padding.iter().all(|&byte| byte == 0) && gzip.into_inner().fill_buf()?.is_empty(),
            "Unexpected data after backend tar archive"
        );
    }
    ensure!(
        out.available.is_empty(),
        "Backend package is missing expected files"
    );
    Ok(out.result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};

    #[test]
    fn windows_backend_layout_is_exact_and_symlinks_fail_before_publication() -> Result<()> {
        let dir = tempfile::tempdir()?;
        for link in [false, true] {
            let archive = dir.path().join(format!("{link}.zip"));
            let dest = tempfile::tempdir_in(dir.path())?;
            let mut writer = ZipWriter::new(File::create(&archive)?);
            for name in expected_names(true) {
                let member = format!("ruca-backend-1.0.0-windows-x64/{name}");
                if link && name == "ruca-host.exe" {
                    writer.add_symlink(member, "../outside", SimpleFileOptions::default())?;
                } else {
                    writer.start_file(member, SimpleFileOptions::default())?;
                    writer.write_all(b"fixture")?;
                }
            }
            writer.finish()?;
            let result = extract(
                &archive,
                dest.path(),
                "ruca-backend-1.0.0-windows-x64",
                true,
            );
            if link {
                assert!(result.is_err());
            } else {
                assert_eq!(result?.len(), 11);
                assert_eq!(
                    std::fs::read(dest.path().join("ruca-host.exe"))?,
                    b"fixture"
                );
            }
        }
        Ok(())
    }
}
