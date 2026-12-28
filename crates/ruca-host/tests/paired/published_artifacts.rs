use super::*;
use ruca_artifacts::{Artifacts, Document};
use ruca_remote::{ArtifactQuery as A, RuntimeRequest};
async fn rpc(
    offer: ruca_transport::offer::ParsedOffer,
    cli: bool,
    method: &str,
    params: Value,
) -> Result<Value> {
    use futures_util::{SinkExt, StreamExt};
    use ruca_transport::paired::{ClientHandshake, Transport};
    use tokio_tungstenite::tungstenite::Message;
    tokio::time::timeout(Duration::from_secs(60), async {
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
        let req = ruca_transport::catalog::rpc_request(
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
    let mobile_offer = ruca_transport::offer::ParsedOffer::read_for(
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
    let runtime_offer = ruca_transport::offer::ParsedOffer::runtime(fs::File::open(&link)?)?;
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

#[tokio::test]
async fn publishing_raw_contract_requires_current_source_grant_and_condition() -> Result<()> {
    use ruca_transport::offer::ParsedOffer;
    use serde_json::json;
    let home = tempdir()?;
    let root = tempdir()?;
    let project = Store::new(home.path().into());
    project.add_as(root.path(), ProjectKind::Folder)?;
    // The publisher accepts inline client bytes only, even when a pairing file is inside the worktree.
    let runtime = root.path().join("link");
    let mobile = home.path().join("mobile");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command.arg("--manage-artifact").arg(root.path()).args([
        "release",
        "http://127.0.0.1:8129",
        "600",
    ]);
    let _host = start_command(
        command,
        home.path(),
        "127.0.0.1:0",
        &runtime,
        Some(&mobile),
        &[],
    )?;
    let offer = || ParsedOffer::read_for(fs::File::open(&runtime)?, "runtime");
    let request = json!({"sourceKey":"release"});
    let initial = rpc(
        offer()?,
        true,
        "artifacts.getPublishedLink",
        request.clone(),
    )
    .await?;
    assert_eq!(initial["result"]["status"], "ok");
    assert!(initial["result"]["value"].is_null());
    let data = json!({"sourceKey":"release","content":"# First","contentType":"text/markdown","fileName":"file.md"});
    let first = rpc(offer()?, true, "artifacts.publish", data.clone()).await?;
    assert_eq!(first["result"]["value"]["change"], "created", "{first}");
    let item = &first["result"]["value"]["item"];
    assert_eq!(item["artifact"]["byteSize"], 7);
    assert_eq!(item["artifact"]["renderedContentType"], "text/html");
    assert_eq!(item["artifact"]["version"], 1);
    assert_eq!(item["artifact"]["originalFileName"], "file.md");
    let again = rpc(
        offer()?,
        true,
        "artifacts.getPublishedLink",
        request.clone(),
    )
    .await?;
    assert_eq!(
        again["result"]["value"],
        json!({"shareUrl":item["shareUrl"]})
    );
    assert_eq!(
        rpc(offer()?, true, "artifacts.unshare", request.clone()).await?["error"]["code"],
        "conflict"
    );
    assert_eq!(
        rpc(
            offer()?,
            true,
            "artifacts.getPublishedLink",
            json!({"sourceKey":"other"})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        rpc(
            offer()?,
            true,
            "artifacts.list",
            json!({"worktree":root.path()})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    for field in ["apiUrl", "authToken", "path"] {
        let mut req = data.clone();
        req[field] = "fixture".into();
        assert_eq!(
            rpc(offer()?, true, "artifacts.share", req).await?["error"]["code"],
            "invalid_params"
        );
    }
    let mut invalid = data;
    invalid["fileName"] = "../private.md".into();
    invalid["ifMatch"] = again["result"]["rucaPublication"]["ifMatch"].clone();
    assert_eq!(
        rpc(offer()?, true, "artifacts.update", invalid).await?["error"]["code"],
        "invalid_params"
    );
    let paired = MobileProfile::prepare(&fs::read_to_string(&mobile)?)?
        .finish()
        .await?;
    let mobile_code = serde_json::to_value(&paired)?;
    for method in [
        "artifacts.getPublishedLink",
        "artifacts.publish",
        "artifacts.share",
        "artifacts.update",
        "artifacts.unshare",
        "artifacts.delete",
    ] {
        let m = ParsedOffer::read_for(mobile_code["code"].as_str().unwrap().as_bytes(), "mobile")?;
        assert_eq!(
            rpc(m, false, method, request.clone()).await?["error"]["code"],
            "permission_denied"
        );
    }
    project.remove(root.path())?;
    project.add_as(root.path(), ProjectKind::Folder)?;
    assert_eq!(
        rpc(offer()?, true, "artifacts.getPublishedLink", request).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
