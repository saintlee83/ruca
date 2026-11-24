use super::*;
use serde_json::json;

const SNAP: &str = "v1-abcdefabcdefabcdefabcdefabcdefab";

fn request(method: &str, params: Value) -> Value {
    json!({"method":format!("orcad.migration.{method}"),"params":params})
}
fn write(path: &Path, rows: &[Value]) {
    let rows: Vec<_> = rows.iter().map(Value::to_string).collect();
    fs::write(path, rows.join("\n")).unwrap();
}
fn fixture(source: &Path, label: &str) -> Vec<Value> {
    let blob_bytes = b"opaque-run-history";
    let snapshot_bytes = b"terminal scrollback";
    let blob = json!({"blobKind":"automation-run-history","key":"migration","sha256":digest(blob_bytes),"byteLength":blob_bytes.len()});
    let snapshot = json!({"tabId":"tab","leafId":"leaf","ref":SNAP,"sha256":digest(snapshot_bytes),"byteLength":snapshot_bytes.len()});
    let mut manifest = json!({
        "version":1,"migrationId":"from-ssh","createdAt":"2025-01-01T00:00:00Z","source":{"sshTargetId":"remote","targetLabel":"host","sshTargetGeneration":null},
        "payload":{"repositories":[{"id":"repo","path":source.join("repository"),"displayName":label,"kind":"folder","projectGroupId":"grp","projectGroupOrder":1.75}],
        "projectGroups":[{"id":"grp","name":"Imported","parentPath":source,"parentGroupId":null,"tabOrder":0,"isCollapsed":false,"color":null}],
        "folderWorkspaces":[{"id":"folder","name":"Desk","folderPath":source.join("desk"),"projectGroupId":"grp","sortOrder":0},
        {"id":"archived","name":"Old","folderPath":source.join("gone"),"projectGroupId":"grp","isArchived":true}],
        "dormantState":{"version":1,"automationRunHistory":{"sha256":digest(blob_bytes),"byteLength":blob_bytes.len()},"terminalScrollbackSnapshots":[snapshot]}}});
    let mut canonical = Vec::new();
    wire::encode(&manifest, &mut canonical).unwrap();
    let digest = digest(&canonical);
    manifest["manifestSha256"] = json!(digest);
    let mut blob_request = json!({"migrationId":"from-ssh","manifestSha256":digest,"blob":blob,"offset":0,"bytesBase64":STANDARD.encode(&blob_bytes[..6])});
    let start = request("stageCatalog", json!({"manifest":manifest}));
    let mut rows = vec![
        start.clone(),
        request("stageBlobChunk", blob_request.clone()),
        start,
        request("stageBlobChunk", blob_request.clone()),
    ];
    // A retried tail overlaps bytes already received.
    blob_request["offset"] = json!(3);
    blob_request["bytesBase64"] = json!(STANDARD.encode(&blob_bytes[3..]));
    rows.push(request("stageBlobChunk", blob_request));
    rows.push(request("stageSnapshotChunk",json!({"migrationId":"from-ssh","manifestSha256":digest,"ref":SNAP,"offset":0,"bytesBase64":STANDARD.encode(snapshot_bytes)})));
    let commit = request(
        "commitCatalog",
        json!({"manifest":manifest,"expectedBlobs":[blob]}),
    );
    rows.extend([commit.clone(), commit]);
    rows
}

#[test]
fn matches_public_canonical_manifest_digest() {
    // Independent JavaScript golden, including numeric property order, UTF-16 sorting and negative zero.
    let manifest = json!({"version":1,"migrationId":"example","createdAt":"2025-01-01T00:00:00Z","source":{"sshTargetId":"source","sshTargetGeneration":null,"targetLabel":"source"},
        "payload":{"repositories":[],"projectGroups":[],"folderWorkspaces":[],"extra":{"2":0.000001,"10":1e-7,"𐀀":1e21,"":-0.0}},
        "manifestSha256":"edd3f251cc3268bf4953953597fbdc6980b339b85cdb79854848315b4c54b6ae"});
    assert!(hash_manifest(&manifest).is_ok());
}

#[test]
fn verifies_replays_and_applies_atomic_catalog_and_archived_bytes() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::new(tmp.path().join("profile"));
    let mapping = PathMap {
        source_root: tmp.path().join("old"),
        local_root: tmp.path().join("local"),
    };
    for name in ["desk", "repository"] {
        fs::create_dir_all(mapping.local_root.join(name)).unwrap();
    }
    let capture = tmp.path().join("requests.jsonl");
    write(&capture, &fixture(&mapping.source_root, "Example"));
    let original = fs::read(&capture).unwrap();
    let verified = verify(&capture).unwrap();
    assert!(!store.profile_dir().exists());
    let receipt = store.apply_migration(&capture, Some(&mapping)).unwrap();
    assert_eq!(verified.bundle_sha256, receipt.bundle_sha256);
    assert_eq!(
        (
            receipt.repositories,
            receipt.active_folders,
            receipt.archived_folders,
            receipt.blobs,
            receipt.snapshots
        ),
        (1, 1, 1, 1, 1)
    );
    let local = crate::canonical_path(&mapping.local_root).unwrap();
    assert_eq!(store.list().unwrap().len(), 2);
    assert_eq!(
        store.groups().unwrap()[0].projects,
        vec![local.join("desk"), local.join("repository")]
    );
    assert_eq!(
        store.catalog().unwrap().repo_settings[&local.join("repository")].project_group_order,
        Some(1.75)
    );
    assert_eq!(store.migration_receipts().unwrap()["from-ssh"], receipt);
    let objects = store
        .profile_dir()
        .join("legacy-migrations")
        .join(&receipt.bundle_sha256)
        .join("objects");
    for bytes in [&b"opaque-run-history"[..], b"terminal scrollback"] {
        assert_eq!(fs::read(objects.join(digest(bytes))).unwrap(), bytes);
    }
    store.remove(&local.join("desk")).unwrap();
    assert_eq!(
        store.apply_migration(&capture, Some(&mapping)).unwrap(),
        receipt
    );
    assert_eq!(
        store.list().unwrap().len(),
        1,
        "retry preserves later local changes"
    );
    assert_eq!(fs::read(&capture).unwrap(), original);
    write(&capture, &fixture(&mapping.source_root, "Changed"));
    assert!(store.apply_migration(&capture, Some(&mapping)).is_err());
    assert_eq!(store.migration_receipts().unwrap()["from-ssh"], receipt);
}

#[test]
fn incomplete_or_corrupt_input_leaves_the_existing_catalog_untouched() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::new(tmp.path().join("profile"));
    let capture = tmp.path().join("requests.jsonl");
    store.add_as(tmp.path(), ProjectKind::Folder).unwrap();
    let file = store.profile_dir().join("projects.json");
    let original = fs::read(&file).unwrap();
    let rows = fixture(tmp.path(), "test");
    let mut missing_snapshot = rows.clone();
    missing_snapshot.remove(5);
    let mut conflicting_retry = rows.clone();
    conflicting_retry[3]["params"]["bytesBase64"] = json!(STANDARD.encode(b"broken"));
    let mut mismatch = rows.clone();
    mismatch[5]["params"]["bytesBase64"] = json!(STANDARD.encode(b"wrong scrollback!!!"));
    let mut missing_blob = rows.clone();
    missing_blob.retain(|r| r["method"] != "orcad.migration.stageBlobChunk");
    let mut undeclared = rows.clone();
    let n = undeclared.len();
    for r in &mut undeclared[n - 2..] {
        r["params"]["expectedBlobs"] = json!([]);
    }
    let mut bad_manifest = rows.clone();
    bad_manifest[0]["params"]["manifest"]["createdAt"] = json!("tampered");
    let mut no_commit = rows.clone();
    no_commit.truncate(6);
    for invalid in [
        missing_snapshot,
        conflicting_retry,
        mismatch,
        missing_blob,
        undeclared,
        bad_manifest,
        no_commit,
    ] {
        write(&capture, &invalid);
        assert!(verify(&capture).is_err());
        assert!(store.apply_migration(&capture, None).is_err());
        assert_eq!(fs::read(&file).unwrap(), original);
    }
    write(&capture, &rows);
    // A valid capture with missing local project paths must also roll back its group and receipt.
    assert!(verify(&capture).is_ok());
    assert!(store.apply_migration(&capture, None).is_err());
    assert_eq!(fs::read(file).unwrap(), original);
}

#[test]
fn recovers_archive_published_before_catalog_commit_and_detects_corruption() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::new(tmp.path().join("profile"));
    for dir in ["desk", "repository"] {
        fs::create_dir(tmp.path().join(dir)).unwrap();
    }
    let input = tmp.path().join("capture");
    write(&input, &fixture(tmp.path(), "recover"));
    let receipt = store.apply_migration(&input, None).unwrap();
    // Simulate the first import having synced its immutable archive without publishing projects.json.
    fs::remove_file(store.profile_dir().join("projects.json")).unwrap();
    assert_eq!(store.apply_migration(&input, None).unwrap(), receipt);
    let p = store
        .profile_dir()
        .join("legacy-migrations")
        .join(&receipt.bundle_sha256)
        .join("objects")
        .join(digest(b"terminal scrollback"));
    fs::write(p, b"tampered scrollback").unwrap();
    assert!(store.apply_migration(&input, None).is_err());
}
