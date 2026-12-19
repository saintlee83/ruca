//! Validate UTF-8 and signatures incrementally, retaining the original lock during replacement.
use super::{BINARY, Comparison, Dir, Fault, INVALID, UNREADABLE, conflict, replace_existing};
use crate::files::read_baseline::Pin;
use ring::digest::{Context, SHA256};
use ruca_transport::catalog::{DiskSignature, UPLOAD_MAX_BYTES};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{Read, Seek},
};

struct Text {
    bytes: u64,
    hash: [u8; 32],
    signature: String,
}
fn scan(input: impl Read) -> Result<Text, Fault> {
    let mut hash = Context::new(&SHA256);
    let mut signature = DiskSignature::default();
    let bytes = ruca_transport::text_file::read(input, UPLOAD_MAX_BYTES, |s| {
        hash.update(s.as_bytes());
        signature.update(s)
    })
    .map_err(|e| match e.kind() {
        std::io::ErrorKind::InvalidData => BINARY,
        std::io::ErrorKind::FileTooLarge => {
            ("file_too_large", "Staged text exceeds the 50 MiB limit")
        }
        _ => UNREADABLE,
    })?;
    Ok(Text {
        bytes,
        hash: hash.finish().as_ref().try_into().unwrap(),
        signature: signature.finish(),
    })
}

pub(in crate::files) fn signature(file: &File) -> Result<String, Fault> {
    Ok(scan(file)?.signature)
}

fn copy(mut from: &File, mut to: impl std::io::Write, size: u64) -> std::io::Result<()> {
    from.rewind()?;
    if std::io::copy(&mut from.take(size + 1), &mut to)? != size {
        return Err(std::io::Error::other("Incomplete staged text"));
    }
    Ok(())
}

pub(in crate::files) struct Input<'a> {
    pub file: &'a File,
    pub size: u64,
    pub hash: &'a [u8],
}

pub(in crate::files) fn commit(
    dir: &Dir,
    name: &str,
    staged: Input<'_>,
    existing: Option<&Pin>,
    pre: &Value,
    recheck: impl Fn() -> Result<(), Fault>,
    create: impl Fn() -> Result<(), Fault>,
) -> Result<Value, Fault> {
    let expected = pre
        .get("expectedSignature")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 64)
        .ok_or(INVALID)?;
    if pre.get("allowMissing").is_some_and(|v| !v.is_boolean())
        || pre
            .get("requireLosslessUtf8")
            .is_some_and(|v| !v.is_boolean())
    {
        return Err(INVALID);
    }
    let body = scan(staged.file)?;
    if body.bytes != staged.size || body.hash.as_slice() != staged.hash {
        return Err((
            "upload_hash_mismatch",
            "Private text stage no longer matches the accepted bytes",
        ));
    }
    recheck()?;
    match dir.symlink_metadata(name) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if pre.get("allowMissing").and_then(Value::as_bool) != Some(true) {
                return Ok(conflict("missing"));
            }
            create()?;
            let publish = super::super::create::publish(
                dir,
                name,
                |f| copy(staged.file, f, body.bytes),
                || {
                    create()?;
                    recheck()
                },
            );
            return match publish {
                Ok(()) => {
                    recheck()?;
                    Ok(json!({"ok":true}))
                }
                Err(("already_exists", _)) => Ok(conflict("changed")),
                Err(e) => Err(e),
            };
        }
        Err(_) => return Err(UNREADABLE),
        Ok(_) => (),
    }
    let Some(original) = existing else {
        return Ok(conflict("changed"));
    };
    replace_existing(
        dir,
        name,
        recheck,
        |current| {
            if original != current {
                return Ok(Comparison::Conflict("changed"));
            }
            let revision = crate::files::stat::version(current.as_file())?;
            let before = match scan(current.as_file()) {
                Ok(v) => v,
                Err(BINARY) => return Ok(Comparison::Conflict("not-utf8")),
                Err(e) => return Err(e),
            };
            if crate::files::stat::version(current.as_file())? != revision {
                return Ok(Comparison::Conflict("changed"));
            }
            if before.bytes == body.bytes && before.hash == body.hash {
                return Ok(Comparison::Identical);
            }
            if before.signature != expected {
                return Ok(Comparison::Conflict("changed"));
            }
            Ok(Comparison::Replace((before.hash, revision)))
        },
        |to| copy(staged.file, to, body.bytes).map_err(|_| UNREADABLE),
        |file, (hash, revision)| {
            Ok(scan(file)?.hash == hash && crate::files::stat::version(file)? == revision)
        },
    )
}
