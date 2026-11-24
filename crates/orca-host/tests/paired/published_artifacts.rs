use super::*;
use orca_artifacts::{Artifacts, Document};
use orca_remote::{ArtifactQuery as A, RuntimeRequest};
async fn rpc(
    offer: orca_transport::offer::ParsedOffer,
    cli: bool,
    method: &str,
    params: Value,
) -> Result<Value> {
    use futures_util::{SinkExt, StreamExt};
    use orca_transport::paired::{ClientHandshake, Transport};
    use tokio_tungstenite::tungstenite::Message;
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut socket, _) = tokio_tungstenite::connect_async(offer.endpoint.as_str()).await?;
        let client = ClientHandshake::start(offer.key, Transport::Direct)?;
        socket
            .send(Message::text(client.hello().to_string()))
            .await?;
        let mut channel = client.accept_ready(&serde_json::from_str(
            socket.next().await.unwrap()?.to_text()?,
        )?)?;
        socket
            .send(Message::text(channel.seal_token_auth(&offer.token, cli)?))
            .await?;
        channel.accept_token_auth(socket.next().await.unwrap()?.to_text()?)?;
        let req = orca_transport::catalog::rpc_request(
            "artifact-check",
            method,
            &offer.token,
            Some(params),
        );
        socket
            .send(Message::text(channel.seal_text(&req.to_string())?))
            .await?;
        Ok(serde_json::from_str(
            &channel.open_text(socket.next().await.unwrap()?.to_text()?)?,
        )?)
    })
    .await?
}
#[tokio::test]
async fn registered_runtime_grant_reads_snapshots_and_observes_revocation() -> Result<()> {
    let home = tempdir()?;
    let root = tempdir()?;
    let other = tempdir()?;
    let store = Store::new(home.path().to_owned());
    let project = store.add_as(root.path(), ProjectKind::Folder)?;
    store.add_as(other.path(), ProjectKind::Folder)?;
    let doc = Document {
        filename: "artifact.md",
        title: Some("QA"),
        mime: "text/markdown",
        content: "published only",
    };
    let db = Artifacts::at(home.path(), root.path())?;
    let a = db.publish("private/source-key", &doc)?;
    let path = root.path().to_str().unwrap().to_owned();
    let link = home.path().join("no-grant");
    let off = start(home.path(), "127.0.0.1:0", &link, None, false, &[])?;
    let list = |worktree: String| RuntimeRequest::Artifact {
        worktree,
        operation: A::List {
            cursor: None,
            limit: 20,
        },
    };
    assert_eq!(
        inspect(Offer::read(fs::File::open(&link)?)?, list(path.clone())).await?["error"]["code"],
        "permission_denied"
    );
    drop(off);
    let link = home.path().join("access");
    let mobile = home.path().join("mobile-artifacts");
    let _server = start(
        home.path(),
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[("--share-artifacts", root.path())],
    )?;
    let query = |op| {
        inspect(
            Offer::read(fs::File::open(&link).unwrap()).unwrap(),
            RuntimeRequest::Artifact {
                worktree: path.clone(),
                operation: op,
            },
        )
    };
    let response = query(A::List {
        cursor: None,
        limit: 5,
    })
    .await?;
    assert_eq!(response["result"]["page"]["artifacts"][0]["slug"], a.slug);
    assert!(!response.to_string().contains("private/source-key"));
    assert_eq!(
        inspect(
            Offer::read(fs::File::open(&link)?)?,
            list(other.path().display().to_string())
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    let read = |revision| A::Read {
        slug: a.slug.clone(),
        revision,
        offset: 0,
        length: 6,
    };
    assert_eq!(
        query(read(1)).await?["result"]["chunk"]["dataBase64"],
        "cHVibGlz"
    );
    db.update(
        &a.slug,
        1,
        &Document {
            content: "updated snapshot",
            ..doc
        },
    )?;
    assert_eq!(query(read(1)).await?["error"]["code"], "conflict");
    let pending = MobileProfile::prepare(&fs::read_to_string(&mobile)?)?;
    let paired = pending.finish().await?;
    // Runtime share grants are independently checked on every request. Mobile profiles expose only their scoped RPC subset.
    assert_eq!(
        paired.inspect(Query::Status).await?["result"]["deviceScope"],
        "mobile"
    );
    let mobile_code = serde_json::to_value(&paired)?;
    let mobile_offer = orca_transport::offer::ParsedOffer::read_for(
        mobile_code["code"].as_str().unwrap().as_bytes(),
        "mobile",
    )?;
    assert_eq!(
        rpc(
            mobile_offer,
            false,
            "artifacts.list",
            serde_json::json!({"worktree":path})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    let runtime_offer = orca_transport::offer::ParsedOffer::runtime(fs::File::open(&link)?)?;
    assert_eq!(
        rpc(
            runtime_offer,
            true,
            "artifacts.unshare",
            serde_json::json!({"worktree":path,"slug":a.slug})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    db.unpublish(&a.slug, 2)?;
    assert_eq!(query(read(2)).await?["error"]["code"], "not_found");
    let b = db.publish("private/source-key", &doc)?;
    assert_ne!(b.slug, a.slug);
    store.set_archived(&project, root.path(), true)?;
    assert_eq!(
        query(A::Show {
            slug: b.slug.clone()
        })
        .await?["error"]["code"],
        "permission_denied"
    );
    store.set_archived(&project, root.path(), false)?;
    assert_eq!(
        query(A::Show {
            slug: b.slug.clone()
        })
        .await?["result"]["artifact"]["slug"],
        b.slug
    );
    store.remove(root.path())?;
    assert_eq!(
        query(A::Show { slug: b.slug }).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
