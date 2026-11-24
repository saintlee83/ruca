//! Resolve image attachments from the selected issue's metadata, then read the numeric ID
//! through Jira's authenticated no-redirect content endpoint. Filenames and URLs in metadata
//! never select a local path or a credential destination.
use super::{Jira, Value, id, invalid, io, json, key};
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use std::{
    collections::HashSet,
    io::{Read, Write},
    path::Path,
};
const MAX: u64 = 8 * 1024 * 1024;

fn image_type(s: &str) -> Option<&'static str> {
    match s {
        "image/png" | "image/apng" => Some("image/png"),
        "image/jpeg" | "image/jpg" => Some("image/jpeg"),
        "image/gif" => Some("image/gif"),
        "image/webp" => Some("image/webp"),
        "image/bmp" => Some("image/bmp"),
        "image/tiff" => Some("image/tiff"),
        "image/x-icon" | "image/vnd.microsoft.icon" => Some("image/x-icon"),
        "image/avif" => Some("image/avif"),
        _ => None,
    }
}
fn image_signature(t: &str, b: &[u8]) -> bool {
    match t {
        "image/png" => b.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/jpeg" => b.starts_with(b"\xff\xd8\xff"),
        "image/gif" => b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a"),
        "image/webp" => b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP"),
        "image/bmp" => b.starts_with(b"BM"),
        "image/tiff" => b.starts_with(b"II\x2a\0") || b.starts_with(b"MM\0\x2a"),
        "image/x-icon" => b.starts_with(b"\0\0\x01\0"),
        "image/avif" if b.len() >= 16 && &b[4..8] == b"ftyp" => {
            let size = u32::from_be_bytes(b[..4].try_into().unwrap()) as usize;
            b.get(8..size).is_some_and(|payload| {
                payload.len() >= 8
                    && (matches!(&payload[..4], b"avif" | b"avis")
                        || payload[8..]
                            .chunks_exact(4)
                            .any(|brand| matches!(brand, b"avif" | b"avis")))
            })
        }
        _ => false,
    }
}
impl Jira {
    pub fn attachment_images(&self, issue: &str) -> io::Result<Value> {
        let issue = key(issue)?;
        let data = self.get(
            &format!("issue/{issue}"),
            &[("fields", "attachment".into())],
        )?;
        if data["key"] != issue {
            return Err(invalid("Jira returned another issue's attachments"));
        }
        let rows = data["fields"]["attachment"]
            .as_array()
            .ok_or_else(|| invalid("Missing Jira attachment list"))?;
        let mut seen = HashSet::new();
        let mut images = Vec::new();
        for r in rows {
            let Some(mime) = r["mimeType"]
                .as_str()
                .map(str::to_ascii_lowercase)
                .filter(|t| image_type(t).is_some())
            else {
                continue;
            };
            let Some(size) = r["size"].as_u64().filter(|n| (1..=MAX).contains(n)) else {
                continue;
            };
            let aid = id(r["id"].as_str().unwrap_or(""))?;
            if !seen.insert(aid) {
                return Err(invalid("Duplicate Jira attachment ID"));
            }
            images.push(json!({"id":aid,"filename":r["filename"].as_str().unwrap_or(""),"mimeType":mime,"size":size}));
        }
        Ok(json!({"issue":issue,"images":images}))
    }
    pub fn save_attachment_image(
        &self,
        issue: &str,
        attachment: &str,
        destination: &Path,
    ) -> io::Result<Value> {
        let attachment = id(attachment)?;
        if destination.file_name().is_none() {
            return Err(invalid("Supply a new output file path"));
        }
        match destination.symlink_metadata() {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Output file already exists",
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let listing = self.attachment_images(issue)?;
        let selected = listing["images"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == attachment)
            .ok_or_else(|| {
                invalid("The selected issue has no eligible image with that attachment ID")
            })?;
        let expected = selected["size"].as_u64().unwrap();
        let mime = image_type(selected["mimeType"].as_str().unwrap()).unwrap();
        let res = self
            .client
            .get(format!(
                "{}/attachment/content/{attachment}?redirect=false",
                self.endpoint
            ))
            .basic_auth(&self.email, Some(&self.token))
            .header(ACCEPT, "image/*, application/octet-stream")
            .send()
            .map_err(|e| io::Error::other(e.without_url()))?;
        if res.status().as_u16() != 200 {
            return Err(io::Error::other(format!(
                "Jira attachment content returned HTTP {}",
                res.status().as_u16()
            )));
        }
        if res.content_length().is_some_and(|n| n != expected) {
            return Err(invalid(
                "Jira content length differs from the issue attachment metadata",
            ));
        }
        let reported = res.headers().get(CONTENT_TYPE).map(|v| {
            v.to_str()
                .unwrap_or("invalid header")
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        });
        if let Some(t) = reported
            && t != "application/octet-stream"
            && image_type(&t) != Some(mime)
        {
            return Err(invalid("Jira returned an unexpected attachment media type"));
        }
        let mut data = Vec::new();
        res.take(expected + 1).read_to_end(&mut data)?;
        if data.len() as u64 != expected || !image_signature(mime, &data) {
            return Err(invalid(
                "Attachment size or image signature differs from the issue metadata",
            ));
        }
        let parent = destination
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        file.write_all(&data)?;
        file.as_file().sync_all()?;
        file.persist_noclobber(destination).map_err(|e| e.error)?;
        Ok(
            json!({"issue":listing["issue"],"attachment":attachment,"mimeType":mime,"bytes":expected,"path":destination}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::{Reply, serve_raw};
    const GIF: &[u8] =
        b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";
    fn local(origin: &str) -> Jira {
        let mut api = Jira::new(
            "https://example.atlassian.net",
            None,
            "test@qa".into(),
            "local".into(),
            None,
        )
        .unwrap();
        api.endpoint = format!("{origin}/rest/api/3");
        api
    }
    fn metadata(id: &str, size: u64) -> Reply {
        let v = json!({"key":"ENG-7","fields":{"attachment":[{"id":id,"mimeType":"image/gif","filename":"../../remote-name","size":size,"content":"http://127.0.0.1:1/never-contact"},{"id":"8","mimeType":"text/html","size":2}]}});
        (200, vec![], serde_json::to_vec(&v).unwrap())
    }
    #[test]
    fn pinned_downloads_reject_foreign_ids_redirects_and_mislabeled_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("saved.gif");
        let (r, req) = serve_raw(
            vec![
                metadata("5", GIF.len() as u64),
                (
                    200,
                    vec![("Content-Type".into(), "application/octet-stream".into())],
                    GIF.into(),
                ),
            ],
            |o| local(o).save_attachment_image("eng-7", "5", &path),
        );
        assert_eq!(r.unwrap()["bytes"], GIF.len());
        assert_eq!(std::fs::read(&path).unwrap(), GIF);
        assert_eq!(req[0].target, "/rest/api/3/issue/ENG-7?fields=attachment");
        assert_eq!(
            req[1].target,
            "/rest/api/3/attachment/content/5?redirect=false"
        );
        assert!(
            req.iter()
                .all(|r| r.headers.contains("authorization: basic"))
        );
        let (r, req) = serve_raw(vec![], |o| {
            local(o).save_attachment_image("ENG-7", "5", &path)
        });
        assert_eq!(r.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert!(req.is_empty());
        let rejected = tmp.path().join("must-not-exist");
        let target = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        target.set_nonblocking(true).unwrap();
        let foreign = format!("http://{}/media", target.local_addr().unwrap());
        let cases = vec![
            vec![metadata("6", 4)],
            vec![metadata("5", MAX + 1)],
            vec![
                metadata("5", 4),
                (303, vec![("Location".into(), foreign)], vec![]),
            ],
            vec![metadata("5", 4), (200, vec![], b"<svg".to_vec())],
            vec![metadata("5", 4), (200, vec![], GIF.into())],
        ];
        for steps in cases {
            let (r, _) = serve_raw(steps, |o| {
                local(o).save_attachment_image("ENG-7", "5", &rejected)
            });
            assert!(r.is_err());
            assert!(!rejected.exists());
        }
        assert_eq!(
            target.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }
}
