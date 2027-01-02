//! Disposable profiles, a loopback host and inert public origins only.
use super::{peer::Peer, *};
use ruca_artifacts::{Artifacts, Document, PublicLink, PublicOrigin};
use ruca_transport::offer::ParsedOffer;
use serde_json::json;
use uuid::Uuid;

const LIST: &str = "artifacts.mobileList";
const AVAILABLE: &str = "artifacts.mobileAvailability";
const PREVIEW: &str = "ruca.artifacts.mobilePreview";

struct Phone {
    profile: MobileProfile,
    id: String,
    addr: String,
}

impl Phone {
    async fn pair(home: &Path) -> Result<Self> {
        let runtime = home.join("initial-runtime");
        let invite = home.join("initial-mobile");
        let _host = start(home, "127.0.0.1:0", &runtime, Some(&invite), false, &[])?;
        let endpoint =
            ParsedOffer::<serde::de::IgnoredAny>::runtime(fs::File::open(runtime)?)?.endpoint;
        let addr = format!("127.0.0.1:{}", endpoint.port().unwrap());
        let profile = MobileProfile::prepare(&fs::read_to_string(invite)?)?
            .finish()
            .await?;
        let status = profile.inspect(Query::Status).await?;
        let id = status["result"]["pairedDeviceId"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(profile.artifact_page(None).await?.is_none());
        Ok(Self { profile, id, addr })
    }

    async fn peer(&self) -> Result<Peer> {
        let saved = serde_json::to_value(&self.profile)?;
        let offer = ParsedOffer::read_for(saved["code"].as_str().unwrap().as_bytes(), "mobile")?;
        Peer::authenticate(offer, false).await
    }

    fn host(&self, home: &Path, items: &[(&Path, &str)], desktop: Option<&Path>) -> Result<Host> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        for (path, id) in items {
            command
                .arg("--share-mobile-artifact")
                .arg(&self.id)
                .arg(path)
                .arg(id);
        }
        if let Some(path) = desktop {
            command.arg("--share-artifacts").arg(path);
        }
        start_command(
            command,
            home,
            &self.addr,
            &home.join("runtime"),
            Some(&home.join("other-phone")),
            &[],
        )
    }
}

struct Folder {
    path: std::path::PathBuf,
    db: Artifacts,
    registration: String,
}
impl Folder {
    fn new(home: &Path, path: &Path) -> Result<Self> {
        fs::create_dir(path)?;
        let path = path.canonicalize()?;
        let store = Store::new(home.to_path_buf());
        let project = store.add_as(&path, ProjectKind::Folder)?;
        let registration = store.grant_repo_settings(&project)?;
        Ok(Self {
            db: Artifacts::at(home, &path)?,
            path,
            registration,
        })
    }
    fn link(&self, id: &str, revision: u64) -> Result<PublicLink> {
        Ok(self.db.share(
            id,
            revision,
            &PublicOrigin::parse("https://share.example.invalid")?,
            3600,
            &self.registration,
        )?)
    }
    fn publish(&self, name: &str, content: &str) -> Result<String> {
        let row = self.db.publish(name, &document(name, content))?;
        Ok(row.slug)
    }
}

fn document<'a>(filename: &'a str, content: &'a str) -> Document<'a> {
    Document {
        filename,
        title: Some("Shared <brief> & 한글"),
        mime: "text/html",
        content,
    }
}

#[tokio::test]
async fn one_phone_gets_only_selected_links_and_a_revision_bound_static_preview() -> Result<()> {
    let temp = tempdir()?;
    let root = temp.path();
    let home = &root.join("host");
    fs::create_dir(home)?;
    let phone = Phone::pair(home).await?;
    let folder = Folder::new(home, &root.join("private-path"))?;
    let id=folder.publish("brief.html","<script>private-script</script><h1>한글 &amp; 🙂</h1><a href='https://ignored.invalid/'>label</a>")?;
    let publication = folder.link(&id, 1)?;
    let omitted = folder.publish("unselected.html", "omitted body")?;
    folder.link(&omitted, 1)?;
    let _host = phone.host(home, &[(&folder.path, &id)], None)?;
    let mut desktop = Peer::open(&home.join("runtime")).await?;
    let mut peer = phone.peer().await?;
    let other = MobileProfile::prepare(&fs::read_to_string(home.join("other-phone"))?)?
        .finish()
        .await?;
    assert_ne!(
        other.selection_id("shared")?,
        phone.profile.selection_id("shared")?
    );
    assert!(other.artifact_page(None).await?.is_none());
    let direct = json!({"worktree":folder.path});
    for method in [LIST, AVAILABLE, PREVIEW] {
        assert_eq!(
            desktop.call(method, json!({})).await?["error"]["code"],
            "permission_denied"
        );
    }
    for client in [&mut desktop, &mut peer] {
        assert_eq!(
            client.call("artifacts.list", direct.clone()).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(peer.call(AVAILABLE, json!({})).await?["result"], true);
    let list = peer.call(LIST, json!({})).await?;
    assert_eq!(
        list["result"]["value"]["artifacts"][0]["shareUrl"],
        publication.share_url
    );
    let raw = list.to_string();
    for secret in [
        "private-path",
        "private-script",
        "omitted body",
        "unselected.html",
        "ignored.invalid",
        &omitted,
    ] {
        assert!(!raw.contains(secret));
    }
    for args in [
        direct,
        json!({"cursor":omitted}),
        json!({"limit":99}),
        json!({"cursor":"bad"}),
    ] {
        assert_eq!(
            peer.call(LIST, args).await?["error"]["code"],
            "invalid_params"
        );
    }
    let page = phone.profile.artifact_page(None).await?.unwrap();
    assert_eq!(page.artifacts.len(), 1);
    let selected = &page.artifacts[0].edition;
    assert_eq!(selected.slug.to_string(), id);
    assert!(other.artifact_preview(selected).await.is_err());
    let preview = phone.profile.artifact_preview(selected).await?;
    assert!(!preview.truncated);
    assert!(preview.text.contains("한글 & 🙂") && preview.text.contains("label"));
    assert!(!preview.text.contains("private-script") && !preview.text.contains("ignored.invalid"));
    let mut different = selected.clone();
    different.slug = Uuid::parse_str(&omitted)?;
    assert!(phone.profile.artifact_preview(&different).await.is_err());
    let text = format!("{}🙂", "한".repeat(24_000));
    let new = folder.db.update(&id, 1, &document("brief.html", &text))?;
    assert!(phone.profile.artifact_preview(selected).await.is_err());
    let page = phone.profile.artifact_page(None).await?.unwrap();
    let revised = &page.artifacts[0].edition;
    assert_eq!(revised.revision, new.revision);
    let preview = phone.profile.artifact_preview(revised).await?;
    assert!(preview.truncated && preview.text.len() <= 64 * 1024);
    assert!(preview.text.starts_with("한한한"));
    assert!(folder.db.unshare(
        &id,
        new.revision,
        &publication.share_id,
        &folder.registration
    )?);
    assert!(
        phone
            .profile
            .artifact_page(None)
            .await?
            .unwrap()
            .artifacts
            .is_empty()
    );
    let next = folder.link(&id, new.revision)?;
    assert_ne!(next.share_id, selected.share_id);
    assert!(
        phone
            .profile
            .artifact_page(None)
            .await?
            .unwrap()
            .artifacts
            .is_empty()
    );
    let mut rebound = revised.clone();
    rebound.share_id = next.share_id;
    assert!(phone.profile.artifact_preview(&rebound).await.is_err());
    Ok(())
}

#[tokio::test]
async fn pages_skip_expired_links_and_retired_workspaces_and_stop_on_device_revocation()
-> Result<()> {
    let temp = tempdir()?;
    let root = temp.path();
    let home = &root.join("host");
    fs::create_dir(home)?;
    let phone = Phone::pair(home).await?;
    let folder = Folder::new(home, &root.join("first"))?;
    let another = Folder::new(home, &root.join("second"))?;
    let mut ids = vec![];
    for idx in 0..10 {
        let id = folder.publish(&format!("{idx}.html"), "primary")?;
        folder.link(&id, 1)?;
        ids.push(id);
    }
    let second = another.publish("second.html", "secondary")?;
    another.link(&second, 1)?;
    let mut items: Vec<_> = ids
        .iter()
        .map(|i| (folder.path.as_path(), i.as_str()))
        .collect();
    items.push((&another.path, &second));
    let _host = phone.host(home, &items, Some(&folder.path))?;
    let mut desktop = Peer::open(&home.join("runtime")).await?;
    let mut peer = phone.peer().await?;
    let list = json!({"worktree":folder.path});
    assert_eq!(
        desktop.call("artifacts.list", list.clone()).await?["ok"],
        true
    );
    let first = phone.profile.artifact_page(None).await?.unwrap();
    assert_eq!(first.artifacts.len(), 8);
    let cursor = first.next_cursor.as_deref().unwrap();
    let last = phone.profile.artifact_page(Some(cursor)).await?.unwrap();
    assert!(last.next_cursor.is_none());
    assert_eq!(last.artifacts.len(), 3);
    let mut expected = ids.clone();
    expected.push(second.clone());
    expected.sort();
    let seen: Vec<_> = first
        .artifacts
        .iter()
        .chain(&last.artifacts)
        .map(|a| a.edition.slug.to_string())
        .collect();
    assert_eq!(seen, expected);
    let expired = &first.artifacts[0].edition;
    let db = rusqlite::Connection::open(home.join("published-artifacts.sqlite3"))?;
    assert_eq!(
        db.execute(
            "UPDATE artifact_public_links SET expires_ms=0 WHERE slug=?",
            [expired.slug.to_string()]
        )?,
        1
    );
    assert!(phone.profile.artifact_preview(expired).await.is_err());
    let first = phone.profile.artifact_page(None).await?.unwrap();
    assert_eq!(first.artifacts.len(), 8);
    assert!(first.artifacts.iter().all(|x| x.edition != *expired));
    let store = Store::new(home.to_path_buf());
    store.remove(&folder.path)?;
    store.add_as(&folder.path, ProjectKind::Folder)?;
    assert_eq!(
        desktop.call("artifacts.list", list).await?["error"]["code"],
        "permission_denied"
    );
    let filtered = phone.profile.artifact_page(None).await?.unwrap();
    let count = usize::from(expired.slug.to_string() != second);
    assert_eq!(filtered.artifacts.len(), count);
    assert!(
        filtered
            .artifacts
            .iter()
            .all(|x| x.edition.slug.to_string() == second)
    );
    let revoked = Command::new(env!("CARGO_BIN_EXE_ruca-host"))
        .env("RUCA_HOME", home)
        .arg("--identity-file")
        .arg(home.join("host.db"))
        .args(["revoke", &phone.id])
        .status()?;
    assert!(revoked.success());
    assert!(peer.call(LIST, json!({})).await.is_err());
    assert!(phone.profile.artifact_page(None).await.is_err());
    Ok(())
}

#[tokio::test]
async fn a_mobile_pairing_ticket_never_receives_shared_documents_even_before_exchange_expires()
-> Result<()> {
    let temp = tempdir()?;
    let home = temp.path();
    let mobile = home.join("invite");
    let _host = start(
        home,
        "127.0.0.1:0",
        &home.join("runtime"),
        Some(&mobile),
        false,
        &[],
    )?;
    let offer = ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?;
    let id = offer.paired_device_id.clone().unwrap();
    let mut ticket = Peer::authenticate(offer, false).await?;
    for method in [AVAILABLE, LIST, PREVIEW] {
        assert_eq!(
            ticket.call(method, json!({})).await?["error"]["code"],
            "permission_denied"
        );
    }
    let db = rusqlite::Connection::open(home.join("host.db"))?;
    assert_eq!(
        db.execute(
            "UPDATE devices SET first_seen=0 WHERE id=? AND ticket=1",
            [id]
        )?,
        1
    );
    let pending = MobileProfile::prepare(&fs::read_to_string(mobile)?)?;
    assert!(pending.finish().await.is_err());
    assert!(pending.artifact_page(None).await.is_err());
    assert_eq!(
        ticket.call(LIST, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
