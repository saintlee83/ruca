//! Versioned owner-selected bot portraits. Stored content is independent of
//! the bot checkout, the user's picture directories and chat attachments.
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{ImageFormat, ImageReader, Limits};
use ring::digest::{SHA256, digest};
use rusqlite::Transaction;
use std::io::{Cursor, Read, Write};

pub const MAX: usize = 2 * 1024 * 1024;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Portrait {
    pub version: u64,
    pub pixels: Option<u32>,
    pub sha256: Option<String>,
    pub png: Option<String>,
}

fn validated(bytes: &[u8]) -> io::Result<(u32, String)> {
    if bytes.is_empty() || bytes.len() > MAX || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(invalid("Choose a PNG no larger than 2 MiB"));
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(2000);
    limits.max_image_height = Some(2000);
    limits.max_alloc = Some(48 * 1024 * 1024);
    let mut read = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
    read.limits(limits);
    let image = read
        .decode()
        .map_err(|_| invalid("Invalid or oversized PNG"))?;
    let side = image.width();
    if side != image.height() || !(512..=2000).contains(&side) {
        return Err(invalid("Choose a square PNG between 512 and 2000 pixels"));
    }
    Ok((side, hex::encode(digest(&SHA256, bytes))))
}

fn decode(encoded: &str) -> io::Result<Vec<u8>> {
    if encoded.len() > MAX.div_ceil(3) * 4 {
        return Err(invalid("PNG too large"));
    }
    STANDARD
        .decode(encoded)
        .map_err(|_| invalid("Invalid base64 PNG"))
}

pub fn load_file(file: &Path) -> io::Result<String> {
    if !file.is_file() {
        return Err(invalid("Choose an existing PNG file"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(file)?
        .take((MAX + 1) as u64)
        .read_to_end(&mut bytes)?;
    validated(&bytes)?;
    Ok(STANDARD.encode(bytes))
}
impl Portrait {
    fn new(version: u64, bytes: Option<&[u8]>) -> io::Result<Self> {
        let (pixels, sha256) = bytes.map(validated).transpose()?.unzip();
        Ok(Self {
            version,
            pixels,
            sha256,
            png: bytes.map(|data| STANDARD.encode(data)),
        })
    }
    /// Verify the complete reply before publishing to a new, user-selected file.
    pub fn save_new(&self, path: &Path) -> io::Result<()> {
        let bytes = decode(
            self.png
                .as_deref()
                .ok_or_else(|| invalid("This bot has no avatar"))?,
        )?;
        let (pixels, sha) = validated(&bytes)?;
        if Some(pixels) != self.pixels || Some(&sha) != self.sha256.as_ref() {
            return Err(invalid("Invalid avatar identity"));
        }
        let mut tmp = tempfile::NamedTempFile::new_in(
            path.parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new(".")),
        )?;
        tmp.write_all(&bytes)?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(path).map_err(|e| e.error)?;
        Ok(())
    }
}

impl Chats {
    fn raw_avatar(&self, bot: Uuid) -> io::Result<(u64, Option<Vec<u8>>)> {
        self.bot(bot)?;
        if !inbox::has(&self.db, "bot_avatars")? {
            return Ok((0, None));
        }
        let stored = self
            .db
            .query_row(
                "SELECT version,CASE WHEN length(png)>?2 THEN X'' ELSE png END
            FROM bot_avatars WHERE bot=?1",
                params![bot.to_string(), MAX],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?;
        Ok(stored.unwrap_or((0, None)))
    }
    pub fn bot_avatar(&self, bot: Uuid) -> io::Result<Portrait> {
        let (version, bytes) = self.raw_avatar(bot)?;
        Portrait::new(version, bytes.as_deref())
    }

    /// A clear is a versioned tombstone, so a delayed upload cannot revive it.
    pub fn set_bot_avatar(&self, bot: Uuid, expected: u64, png: Option<&str>) -> io::Result<u64> {
        let bytes = png.map(decode).transpose()?;
        if let Some(bytes) = &bytes {
            validated(bytes)?;
        }
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let (version, old) = self.raw_avatar(bot)?;
        if old == bytes && (version == expected || expected.checked_add(1) == Some(version)) {
            return Ok(version);
        }
        if version != expected || version >= 9_007_199_254_740_991 {
            return Err(invalid("Review the current avatar version"));
        }
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS bot_avatars(
            bot TEXT PRIMARY KEY,version INTEGER NOT NULL,png BLOB)",
        )
        .map_err(db_err)?;
        tx.execute(
            "INSERT INTO bot_avatars(bot,version,png) VALUES(?,?,?)
            ON CONFLICT(bot) DO UPDATE SET version=excluded.version,png=excluded.png",
            params![bot.to_string(), version + 1, bytes],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(version + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn verify_pixels_and_never_replace_a_download() -> io::Result<()> {
        fn picture(width: u32, height: u32) -> Vec<u8> {
            let mut cursor = Cursor::new(Vec::new());
            image::DynamicImage::new_rgb8(width, height)
                .write_to(&mut cursor, ImageFormat::Png)
                .unwrap();
            cursor.into_inner()
        }
        for bad in [
            picture(511, 511),
            picture(512, 513),
            vec![0; MAX + 1],
            b"\x89PNG\r\n\x1a\n".to_vec(),
        ] {
            assert!(validated(&bad).is_err());
        }
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("portrait.png");
        let bytes = picture(512, 512);
        let mut value = Portrait::new(1, Some(&bytes))?;
        value.save_new(&path)?;
        assert_eq!(load_file(&path)?, value.png.clone().unwrap());
        assert!(value.save_new(&path).is_err());
        value.sha256 = Some("invalid".into());
        let absent = tmp.path().join("unverified.png");
        assert!(value.save_new(&absent).is_err());
        assert!(!absent.exists());
        assert_eq!(std::fs::read(path)?, bytes);
        Ok(())
    }
}
