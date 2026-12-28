//! Upload an image to the selected GitHub repository for use in an issue or pull request.
use super::{access, invalid, issues::Remote, needed, read_json, request, work_items::Source};
use crate::accounts::Access;
use reqwest::{Method, Url};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::Path,
    time::Duration,
};

const LIMIT: u64 = 10 * 1024 * 1024;

fn media_type(name: &str) -> io::Result<&'static str> {
    if name.len() > 255 || name.contains(['/', '\\']) || name.chars().any(char::is_control) {
        return Err(invalid("Invalid attachment filename"));
    }
    let extension = Path::new(name)
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    Ok(match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        _ => return Err(invalid("Expected a PNG, JPEG, GIF, WebP or SVG image")),
    })
}

/// Only uploads with the account `reader`, if one is given.
pub fn upload(
    checkout: &Path,
    source: Source<'_>,
    reader: Option<&Access>,
    image: &Path,
) -> io::Result<Value> {
    let name = image
        .file_name()
        .and_then(|v| v.to_str())
        .ok_or_else(|| invalid("Expected a UTF-8 image filename"))?;
    media_type(name)?;
    if !fs::metadata(image)?.is_file() {
        return Err(invalid("Expected a regular image file"));
    }
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(image)?;
    let meta = file.metadata()?;
    if !meta.is_file() || !(1..=LIMIT).contains(&meta.len()) {
        return Err(invalid("Expected a nonempty image of at most 10 MiB"));
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    upload_bytes(checkout, source, reader, name, bytes)
}

/// Uploads an image that is not a file, such as one from the clipboard. `name` tells its type.
pub fn upload_bytes(
    checkout: &Path,
    source: Source<'_>,
    reader: Option<&Access>,
    name: &str,
    bytes: Vec<u8>,
) -> io::Result<Value> {
    let media_type = media_type(name)?;
    if bytes.is_empty() || bytes.len() as u64 > LIMIT {
        return Err(invalid("Expected a nonempty image of at most 10 MiB"));
    }
    let (repository, _) = source.resolve(checkout)?;
    let selected = access(checkout)?;
    if reader.is_some_and(|reader| *reader != selected) {
        return Err(Remote::Project.changed());
    }
    let credential = selected.token.ok_or_else(|| needed("upload an image"))?;
    send(
        &repository,
        "https://uploads.github.com/user-attachments/assets",
        &credential,
        name,
        media_type,
        bytes,
    )
}

fn send(
    repository: &str,
    endpoint: &str,
    credential: &str,
    name: &str,
    media_type: &str,
    bytes: Vec<u8>,
) -> io::Result<Value> {
    let (_, slug) = repository
        .rsplit_once("/repos/")
        .ok_or_else(|| invalid("Expected a repository endpoint"))?;
    let repo: Value = read_json(request(
        Method::GET,
        repository,
        "",
        "application/vnd.github+json",
        None,
        Some(credential),
    )?)?;
    let id = repo["id"]
        .as_u64()
        .filter(|id| (1..=9_007_199_254_740_991).contains(id));
    let id = id
        .filter(|_| {
            repo["full_name"]
                .as_str()
                .is_some_and(|v| v.eq_ignore_ascii_case(slug))
        })
        .ok_or_else(|| invalid("GitHub returned a different or invalid repository"))?;
    send_selected(id, endpoint, credential, name, media_type, bytes)
}

pub(super) fn send_selected(
    id: u64,
    endpoint: &str,
    credential: &str,
    name: &str,
    media_type: &str,
    bytes: Vec<u8>,
) -> io::Result<Value> {
    let mut url = Url::parse(endpoint).map_err(io::Error::other)?;
    url.query_pairs_mut()
        .append_pair("name", name)
        .append_pair("content_type", media_type)
        .append_pair("repository_id", &id.to_string());
    let response = crate::api::client()?
        .post(url)
        .bearer_auth(credential)
        .header("Content-Type", "application/octet-stream")
        .timeout(Duration::from_secs(120))
        .body(bytes)
        .send()
        .map_err(io::Error::other)?;
    if !response.status().is_success() {
        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            crate::accounts::gh_sign_in::refused(Some(credential));
        }
        return Err(io::Error::other(match response.status().as_u16() {
            status @ (401 | 403 | 404) => format!(
                "GitHub could not upload this image with the selected account (HTTP {status}). Attach it on GitHub or use an image URL."
            ),
            status => format!("GitHub image upload returned HTTP {status}"),
        }));
    }
    let result: Value = read_json(response)?;
    let url = result["url"]
        .as_str()
        .and_then(|s| Url::parse(s).ok())
        .filter(|u| {
            u.origin().ascii_serialization() == "https://github.com"
                && u.username().is_empty()
                && u.password().is_none()
                && u.path()
                    .strip_prefix("/user-attachments/")
                    .is_some_and(|p| !p.is_empty())
        })
        .ok_or_else(|| invalid("GitHub did not return an attachment URL"))?;
    Ok(json!({"url":url.as_str()}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::serve;
    const META: &str = r#"{"id":724,"full_name":"Team/Project"}"#;
    #[test]
    fn rejects_invalid_images_before_looking_up_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("empty.PNG");
        let file = File::create(&image).unwrap();
        for size in [0, LIMIT + 1] {
            file.set_len(size).unwrap();
            let error = upload(dir.path(), Source::Origin, None, &image).unwrap_err();
            assert!(error.to_string().contains("10 MiB"));
        }
        let error = upload(
            dir.path(),
            Source::Origin,
            None,
            &dir.path().join("image.exe"),
        )
        .unwrap_err();
        assert!(error.to_string().contains("PNG"));
        for (name, bytes) in [("image.exe", 1), ("a/b.png", 1), ("image.png", 0)] {
            let source = Source::Repository("owner/repo");
            let error = upload_bytes(dir.path(), source, None, name, vec![0; bytes]).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");
        }
    }
    #[test]
    fn another_account_than_the_page_had_uploads_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let source = Source::Repository("owner/repo");
        let other = Access {
            account: None,
            token: Some("another account".into()),
        };
        let sent = upload_bytes(dir.path(), source, Some(&other), "a.png", vec![0]);
        let error = sent.unwrap_err().to_string();
        assert!(error.contains("nothing was sent"), "{error}");
    }
    #[test]
    fn attachment_is_binary_repository_scoped_and_never_retried() {
        let image = vec![0x89, 0, 0xff, 0x42];
        let upload = |base: &str| {
            send(
                &format!("{base}/repos/team/project"),
                &format!("{base}/user-attachments/assets"),
                "fixture",
                "résumé #1.png",
                "image/png",
                image.clone(),
            )
        };
        let approved = "https://github.com/user-attachments/assets/257";
        let (result, requests) = serve(
            vec![
                (200, META.into()),
                (201, json!({"url":approved}).to_string()),
            ],
            upload,
        );
        assert_eq!(result.unwrap(), json!({"url":approved}));
        assert_eq!(requests[0].target, "/repos/team/project");
        assert_eq!(requests[1].method, "POST");
        assert_eq!(
            requests[1].target,
            "/user-attachments/assets?name=r%C3%A9sum%C3%A9+%231.png&content_type=image%2Fpng&repository_id=724"
        );
        assert!(
            requests[1]
                .headers
                .contains("authorization: bearer fixture")
                && requests[1]
                    .headers
                    .contains("content-type: application/octet-stream")
        );
        assert_eq!(requests[1].bytes, image);
        for meta in [
            r#"{"id":0,"full_name":"team/project"}"#,
            r#"{"id":724,"full_name":"team/other"}"#,
        ] {
            assert!(serve(vec![(200, meta.into())], upload).0.is_err());
        }
        for result in [
            (403, "{}".into()),
            (
                200,
                json!({"url":"https://github.com.example/user-attachments/assets/x"}).to_string(),
            ),
        ] {
            assert!(serve(vec![(200, META.into()), result], upload).0.is_err());
        }
    }
}
