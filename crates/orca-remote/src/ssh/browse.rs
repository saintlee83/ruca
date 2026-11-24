//! Browse a selected host with a fixed command; the requested path is supplied over stdin.
use super::command;
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Serialize;
use std::{process::Stdio, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const MAX_OUTPUT: u64 = 1024 * 1024;
const LIMIT: usize = 4096;
const MARKER: &[u8] = b"ruca-dir-v1";
const POSIX: &str = r#"sh -c 'IFS= read -r path || exit 2
case "$path" in "~") path="$HOME";; "~/"*) path="$HOME/${path#??}";; /*) :;; *) path="./$path";; esac
CDPATH=; export CDPATH
cd -P "$path" && [ -r . ] && [ -x . ] || exit 3
printf "ruca-dir-v1\000%s\000" "$PWD"
for path in * .[!.]* ..?*; do
    [ -e "$path" ] || [ -L "$path" ] || continue
    if [ -d "$path" ]; then type=d; else type=f; fi
    printf "%s%s\000" "$type" "$path"
done'"#;
const WINDOWS: &str = r#"$ErrorActionPreference='Stop'
[Console]::InputEncoding=[Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false)
$p=[Console]::ReadLine()
if ($p -eq '~') {$p=$HOME} elseif ($p.StartsWith('~/') -or $p.StartsWith('~\')) {$p=Join-Path $HOME $p.Substring(2)}
$folder=Get-Item -LiteralPath $p -Force
if (!$folder.PSIsContainer -or $folder.PSProvider.Name -ne 'FileSystem') {exit 3}
[Console]::Write(('ruca-dir-v1'+[char]0+$folder.FullName+[char]0))
Get-ChildItem -LiteralPath $folder.FullName -Force | ForEach-Object {
    if ($_.PSIsContainer) {$t='d'} else {$t='f'}
    [Console]::Write(($t+$_.Name+[char]0))
}"#;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listing {
    pub resolved_path: String,
    pub path_flavor: &'static str,
    pub entries: Vec<Entry>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub name: String,
    pub is_directory: bool,
}

fn parse(bytes: &[u8], windows: bool) -> Result<Listing> {
    let body = bytes
        .strip_suffix(&[0])
        .context("Incomplete SSH directory listing")?;
    let mut fields = body.split(|b| *b == 0);
    ensure!(
        fields.next() == Some(MARKER),
        "Unexpected SSH directory response"
    );
    let resolved = std::str::from_utf8(fields.next().context("Missing remote directory")?)?;
    ensure!(
        !resolved.is_empty() && resolved.len() <= 8192,
        "Invalid remote directory"
    );
    let mut entries = Vec::new();
    for raw in fields {
        ensure!(
            entries.len() < LIMIT,
            "Directory has more than 4096 entries"
        );
        let (&kind, name) = raw.split_first().context("Missing entry kind")?;
        let name = std::str::from_utf8(name)?;
        ensure!(
            matches!(kind, b'd' | b'f')
                && !name.is_empty()
                && !matches!(name, "." | "..")
                && !name.contains('/')
                && !(windows && name.contains('\\')),
            "Invalid remote directory entry"
        );
        entries.push(Entry {
            name: name.to_owned(),
            is_directory: kind == b'd',
        });
    }
    entries.sort_by_cached_key(|e| (!e.is_directory, e.name.to_lowercase(), e.name.clone()));
    Ok(Listing {
        resolved_path: resolved.to_owned(),
        path_flavor: if windows { "win32" } else { "posix" },
        entries,
    })
}

pub async fn browse(alias: &str, path: &str, windows: bool) -> Result<Listing> {
    ensure!(
        !path.is_empty() && path.len() <= 8192 && !path.contains(['\0', '\r', '\n']),
        "Supply a directory path on one line"
    );
    let (mut ssh, destination) = command(alias)?;
    ssh.args([
        "-o",
        "ClearAllForwardings=yes",
        "-o",
        "RemoteCommand=none",
        "--",
        &destination,
    ]);
    if windows {
        let bytes: Vec<_> = WINDOWS.encode_utf16().flat_map(u16::to_le_bytes).collect();
        ssh.args([
            "powershell.exe",
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
            &STANDARD.encode(bytes),
        ]);
    } else {
        ssh.arg(POSIX);
    }
    tokio::time::timeout(Duration::from_secs(15),async {
        let mut child=ssh.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true).spawn().context("Start OpenSSH")?;
        let mut stdin=child.stdin.take().context("OpenSSH stdin")?;
        stdin.write_all(path.as_bytes()).await?;
        stdin.write_all(b"\n").await?;
        drop(stdin);
        let mut output=Vec::new();
        child.stdout.take().context("OpenSSH stdout")?.take(MAX_OUTPUT+1).read_to_end(&mut output).await?;
        ensure!(output.len() as u64<=MAX_OUTPUT,"SSH directory listing exceeds 1 MiB");
        ensure!(child.wait().await?.success(),"SSH directory listing failed; check the host key, login, path and remote operating system");
        parse(&output,windows)
    }).await.context("SSH directory listing timed out")?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn listing_preserves_literal_names_and_rejects_invalid_or_truncated_frames() {
        let listing = parse(b"ruca-dir-v1\0/a b\0ffile\nname\0d.DIR\0", false).unwrap();
        assert_eq!(listing.entries[0].name, ".DIR");
        assert_eq!(listing.entries[1].name, "file\nname");
        for raw in [
            b"noise\0/a\0".as_slice(),
            b"ruca-dir-v1\0/a",
            b"ruca-dir-v1\0/a\0f../x\0",
            b"ruca-dir-v1\0/a\0xabc\0",
        ] {
            assert!(parse(raw, false).is_err());
        }
    }
}
