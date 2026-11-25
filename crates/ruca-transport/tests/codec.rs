use ruca_transport::{Frame, brotli_decompress, decode_utf8, gunzip};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GzipVector {
    name: String,
    gzip_hex: String,
    output_limit: usize,
    native: Option<String>,
}

#[test]
fn matches_upstream_mobile_gzip_vectors() {
    let vectors: Vec<GzipVector> =
        serde_json::from_str(include_str!("gunzip-vectors.json")).unwrap();
    for vector in vectors {
        let wire = hex::decode(vector.gzip_hex).unwrap();
        let expected = vector.native.map(|s| hex::decode(s).unwrap());
        assert_eq!(
            gunzip(&wire, vector.output_limit).ok(),
            expected,
            "{}",
            vector.name
        );
    }
}

#[test]
fn frame_checks_the_declared_length_and_passes_unrecognized_kinds_through() {
    for frame in [
        Frame::Binary(vec![0, 255, 37]),
        Frame::Text("워크트리".into()),
    ] {
        let mut wire = frame.compress().unwrap();
        assert_eq!(Frame::inflate(&wire).unwrap(), Some(frame));
        wire[2] -= 1;
        assert!(Frame::inflate(&wire).is_err());
        wire[2..6].fill(255);
        assert!(Frame::inflate(&wire).is_err());
        wire[1] = 3;
        assert_eq!(Frame::inflate(&wire).unwrap(), None);
    }
}

#[test]
fn mobile_brotli_budget_and_utf8_fallback() {
    let wire = hex::decode("0f05804f726361206d6f62696c6503").unwrap();
    assert_eq!(brotli_decompress(&wire, 12).unwrap(), b"Orca mobile");
    assert_eq!(brotli_decompress(&wire, 4).unwrap(), b"Orca");
    assert!(brotli_decompress(&wire[..6], 12).is_err());
    assert_eq!(decode_utf8(b"orca"), Some("orca"));
    assert_eq!(decode_utf8(b"\xef\xbb\xbforca"), None);
    assert_eq!(decode_utf8(&[255]), None);
}
