//! Browse a selected host with a fixed command; the requested path is supplied over stdin.
use super::{capture, fixed_command};
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::Value;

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

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub name: String,
    pub is_directory: bool,
}

fn valid_name(name: &str, windows: bool) -> bool {
    !(matches!(name, "" | "." | "..")
        || name.len() > 4096
        || name.contains(['/', '\0'])
        || windows && name.contains('\\'))
}

pub(super) fn checked_listing(value: &Value) -> Result<Value> {
    let path = value["resolvedPath"]
        .as_str()
        .context("Missing directory path")?;
    let flavor = match value["pathFlavor"].as_str() {
        Some("win32")
            if path.starts_with(r"\\")
                || (path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                    && path.get(1..3).is_some_and(|p| matches!(p, ":\\" | ":/"))) =>
        {
            "win32"
        }
        Some("posix") if path.starts_with('/') => "posix",
        _ => anyhow::bail!("Invalid directory path flavor"),
    };
    ensure!(
        path.len() <= 4096 && !path.contains('\0'),
        "Invalid directory path"
    );
    let rows = value["entries"]
        .as_array()
        .context("Missing directory entries")?;
    ensure!(rows.len() <= LIMIT, "Directory exceeds the listing limit");
    let entries: Vec<Entry> = serde_json::from_value(value["entries"].clone())?;
    ensure!(
        entries
            .iter()
            .all(|e| valid_name(&e.name, flavor == "win32")),
        "Invalid remote directory entry"
    );
    Ok(serde_json::to_value(Listing {
        resolved_path: path.to_owned(),
        path_flavor: flavor,
        entries,
    })?)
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
        ensure!(matches!(kind, b'd' | b'f'), "Invalid remote entry kind");
        ensure!(valid_name(name, windows), "Invalid remote directory entry");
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
    let mut ssh = fixed_command(alias)?;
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
    let mut line = path.as_bytes().to_vec();
    line.push(b'\n');
    let output=capture(ssh, &line, std::time::Duration::from_secs(15)).await.context("Could not list the SSH directory; check the host key, login, path and remote operating system")?;
    parse(&output, windows)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pinned_directory_response_only_returns_public_names_and_valid_paths() {
        use serde_json::json;
        let mut reply = json!({"pathFlavor":"win32","resolvedPath":r"C:\work","secret":"private",
            "entries":[{"name":"자료","isDirectory":true,"content":"hidden"}]});
        let row = checked_listing(&reply).unwrap();
        assert_eq!(
            row,
            json!({"pathFlavor":"win32","resolvedPath":r"C:\work",
            "entries":[{"name":"자료","isDirectory":true}]})
        );
        reply["entries"][0]["name"] = r"..\escape".into();
        assert!(checked_listing(&reply).is_err());
        reply["entries"] = json!([]);
        reply["resolvedPath"] = "C:relative".into();
        assert!(checked_listing(&reply).is_err());
        reply["pathFlavor"] = "posix".into();
        reply["resolvedPath"] = "/자료".into();
        assert!(checked_listing(&reply).is_ok());
    }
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
