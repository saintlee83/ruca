use super::{ICON_BYTES, http::Response};
use base64::{Engine, engine::general_purpose::STANDARD};
use dom_query::Document;
use url::Url;

pub(super) fn head(body: &[u8]) -> (Option<String>, Option<String>) {
    // Limit parser work on markup-heavy documents independently of the network byte budget.
    let end = body
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == b'<')
        .nth(4096)
        .map_or(body.len(), |(index, _)| index);
    let body = &body[..end];
    let html = Document::from(String::from_utf8_lossy(body).as_ref());
    let text = html.select("title").first().text();
    let mut units = 0;
    let title: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= 120
        })
        .collect();
    let links = html.select("link[rel][href]");
    let icon = links.nodes().iter().find_map(|node| {
        let rel = node.attr("rel")?;
        if !rel
            .split_ascii_whitespace()
            .any(|r| r.eq_ignore_ascii_case("icon"))
        {
            return None;
        }
        node.attr("href")
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
    });
    ((!title.is_empty()).then_some(title), icon)
}
// Limit icons to bounded passive raster formats. Verify the advertised type against file bytes.
fn raster(mime: &str, data: &[u8]) -> bool {
    match mime {
        "image/png" => data.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/jpeg" => data.starts_with(&[0xff, 0xd8, 0xff]),
        "image/gif" => data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a"),
        "image/webp" => data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP"),
        "image/x-icon" | "image/vnd.microsoft.icon" => data.starts_with(&[0, 0, 1, 0]),
        _ => false,
    }
}
fn data_url(mime: &str, bytes: &[u8]) -> Option<String> {
    (!bytes.is_empty() && bytes.len() <= ICON_BYTES && raster(mime, bytes))
        .then(|| format!("data:{mime};base64,{}", STANDARD.encode(bytes)))
}
pub(super) fn embedded_icon(href: &str) -> Option<String> {
    let (mime, encoded) = href.strip_prefix("data:")?.split_once(";base64,")?;
    if encoded.len() > ICON_BYTES.div_ceil(3) * 4 {
        return None;
    }
    data_url(mime, &STANDARD.decode(encoded).ok()?)
}
pub(super) fn icon(url: &Url, r: Response) -> Option<String> {
    if r.status != 200 {
        return None;
    }
    let mime = if (r.mime.is_empty() || r.mime == "application/octet-stream")
        && url.path().to_ascii_lowercase().ends_with(".ico")
    {
        "image/x-icon"
    } else {
        &r.mime
    };
    data_url(mime, &r.body)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn port_page_metadata_caps_title_and_refuses_active_or_mislabeled_icons() {
        let (title, icon) = head(
            format!(
                "<title>  A &amp; {} </title><link rel='shortcut ICON' href='/logo.png'>",
                "🦀".repeat(80)
            )
            .as_bytes(),
        );
        let text = title.unwrap();
        assert!(text.encode_utf16().count() <= 120 && text.starts_with("A & 🦀"));
        assert_eq!(icon.as_deref(), Some("/logo.png"));
        assert_eq!(
            embedded_icon("data:image/png;base64,iVBORw0KGgo="),
            Some("data:image/png;base64,iVBORw0KGgo=".into())
        );
        for data in [
            "data:image/svg+xml;base64,PHN2Zz4=",
            "data:image/png;base64,PHN2Zz4=",
            "data:text/html;base64,PA==",
        ] {
            assert!(embedded_icon(data).is_none());
        }
        let mut bytes = vec![0; ICON_BYTES + 1];
        bytes[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        assert!(data_url("image/png", &bytes).is_none());
    }
}
