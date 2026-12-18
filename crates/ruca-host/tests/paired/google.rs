use super::{bots::result, peer::Peer, *};
use ruca_remote::{
    RuntimeRequest,
    google::{CAPABILITY, Command as Google},
};
use serde_json::json;
use std::io::{Seek, Write};

#[tokio::test]
async fn google_grants_hide_private_searches_and_confine_every_operation() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    fs::create_dir(&profile)?;
    let (runtime, mobile) = (profile.join("runtime"), profile.join("mobile"));
    let mut token = tempfile::tempfile()?;
    token.write_all(b"fixture-test-token\n")?;
    token.rewind()?;
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.stdin(token).args([
        "--google-token-stdin",
        "--share-google-calendar",
        "work",
        "--edit-google-event",
        "other",
        "allowed",
        "--create-google-events",
        "allowed",
        "--share-google-file",
        "file",
        "--share-google-folder",
        "folder",
        "--share-google-document",
        "doc",
        "--share-google-sheet",
        "sheet",
        "Data!A1:B2",
        "--edit-google-sheet",
        "sheet",
        "Data!D1",
        "--share-gmail-search",
        "alerts",
        "from:private@example.invalid",
        "--share-gmail-message",
        "header",
        "--edit-gmail-label",
        "header",
        "STARRED",
    ]);
    let _host = start_command(cmd, &profile, "127.0.0.1:0", &runtime, Some(&mobile), &[])?;
    let mut peer = Peer::open(&runtime).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    for (client, enabled) in [(&mut peer, true), (&mut phone, false)] {
        let caps = result(client, "status.get", json!({})).await?["capabilities"].clone();
        assert_eq!(
            caps.as_array().unwrap().contains(&json!(CAPABILITY)),
            enabled
        );
    }
    let request = RuntimeRequest::Google(Box::new(Google::Status {}));
    let status = inspect(Offer::read_file(&runtime)?, request).await?["result"].clone();
    assert_eq!(status["configured"], true);
    assert_eq!(status["searches"], json!(["alerts"]));
    assert_eq!(status["editableRanges"], 1);
    for secret in [
        "private@example",
        "fixture-test-token",
        "Data!",
        "header\"",
        "work\"",
    ] {
        assert!(!status.to_string().contains(secret), "{status}");
    }
    assert_eq!(
        phone.call("google.status", json!({})).await?["error"]["code"],
        "permission_denied"
    );
    for (m, v) in [
        ("google.calendar.calendars", json!({})),
        ("google.calendar.list", json!({"calendar":"other"})),
        (
            "google.calendar.get",
            json!({"calendar":"other","id":"unshared"}),
        ),
        (
            "google.calendar.create",
            json!({"calendar":"work","requestId":uuid::Uuid::new_v4(),"title":"Event","start":"2026-02-02","end":"2026-02-03"}),
        ),
        (
            "google.calendar.update",
            json!({"calendar":"work","id":"allowed","etag":"tag","title":"new"}),
        ),
        ("google.drive.list", json!({"folder":"file"})),
        ("google.drive.search", json!({"folder":"root","query":"q"})),
        ("google.drive.read", json!({"id":"folder"})),
        ("google.docs.read", json!({"id":"file"})),
        (
            "google.docs.append",
            json!({"id":"doc","revision":"rev","text":"new"}),
        ),
        (
            "google.docs.replace",
            json!({"id":"doc","revision":"rev","find":"old","text":"new"}),
        ),
        (
            "google.sheets.read",
            json!({"id":"sheet","range":"Data!A1:C2"}),
        ),
        (
            "google.sheets.write",
            json!({"id":"sheet","range":"Data!A1:B2","revision":"old","values":[[1]]}),
        ),
        (
            "google.gmail.search",
            json!({"alias":"alerts","cursor":uuid::Uuid::new_v4()}),
        ),
        ("google.gmail.read", json!({"id":"header","body":true})),
        (
            "google.gmail.modify",
            json!({"id":"header","label":"INBOX","add":true}),
        ),
        ("google.contacts.find", json!({"query":"someone"})),
    ] {
        for client in [&mut peer, &mut phone] {
            let reply = client.call(m, v.clone()).await?;
            assert_eq!(reply["error"]["code"], "permission_denied", "{m}: {reply}");
        }
    }
    for (m, v) in [
        ("google.status", json!({"token":"different"})),
        ("google.docs.read", json!({"id":"doc","cursor":null})),
        (
            "google.calendar.list",
            json!({"calendar":"work","limit":101}),
        ),
        (
            "google.gmail.search",
            json!({"alias":"alerts","query":"other"}),
        ),
        (
            "google.drive.list",
            json!({"folder":"folder","cursor":"provider"}),
        ),
        (
            "google.sheets.write",
            json!({"id":"sheet","range":"Data!D1","revision":"any","values":[[1,2]]}),
        ),
    ] {
        let reply = peer.call(m, v).await?;
        assert_eq!(reply["error"]["code"], "invalid_params", "{m}: {reply}");
    }
    let unshared = profile.join("unshared");
    let _reader = start(&profile, "127.0.0.1:0", &unshared, None, false, &[])?;
    let mut reader = Peer::open(&unshared).await?;
    assert_eq!(
        reader.call("google.status", json!({})).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
