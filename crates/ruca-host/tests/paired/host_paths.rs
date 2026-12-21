use super::{bots::result, peer::Peer, *};
use ruca_remote::RuntimeRequest;
use serde_json::json;

const METHOD: &str = "files.hostPathsExist";

#[tokio::test]
async fn approved_roots_allow_only_absolute_metadata_probes_and_preserve_request_order()
-> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let work = tmp.path().join("work");
    let docs = tmp.path().join("docs");
    let private = tmp.path().join("private");
    let nested = docs.join("nested");
    let catalog = Store::new(home.clone());
    for path in [&work, &docs, &private, &nested] {
        fs::create_dir(path)?;
        catalog.add_as(path, ProjectKind::Folder)?;
    }
    let note = work.join("note 한글.md");
    let pdf = docs.join("report.pdf");
    let absent = work.join("none");
    let secret = private.join("hidden");
    for path in [&note, &pdf, &secret, &nested.join("unshared")] {
        fs::write(path, "body is not metadata")?;
    }
    let link = home.join("runtime");
    let mobile = home.join("mobile");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[("--share-host-paths", &work), ("--share-host-paths", &docs)],
    )?;
    let mut client = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let query = |paths: Value| json!({"worktree":work,"paths":paths});
    let request = query(json!([
        pdf,
        note,
        absent,
        docs,
        pdf,
        secret,
        nested.join("unshared"),
        "relative",
        work.join("../private/hidden")
    ]));
    let denied = json!({"error":"file_unavailable"});
    assert_eq!(
        result(&mut client, METHOD, request.clone()).await?,
        json!([{"exists":true},{"exists":true},{"exists":false},{"exists":true},{"exists":true},denied,denied,denied,denied])
    );
    assert_eq!(
        phone.call(METHOD, request).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        client
            .call(
                "files.read",
                json!({"worktree":work,"relativePath":"note 한글.md"})
            )
            .await?["error"]["code"],
        "permission_denied"
    );
    let typed = RuntimeRequest::HostPathsExist {
        worktree: work.to_string_lossy().into_owned(),
        files_only: true,
        paths: [&docs, &note, &absent]
            .map(|p| p.to_string_lossy().into_owned())
            .to_vec(),
    };
    assert_eq!(
        inspect(Offer::read_file(&link)?, typed).await?["result"],
        json!([{"exists":false},{"exists":true},{"exists":false}])
    );
    assert_eq!(
        result(&mut client, METHOD, query(json!([]))).await?,
        json!([])
    );
    for invalid in [
        query(json!([1])),
        query(json!(vec![&note; 129])),
        query(json!(["x".repeat(4097)])),
        json!({"worktree":work,"paths":[note],"filesOnly":"true"}),
        json!({"worktree":work,"paths":[note],"followSymlinks":true}),
    ] {
        assert_eq!(
            client.call(METHOD, invalid).await?["error"]["code"],
            "invalid_params"
        );
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&secret, work.join("alias"))?;
        std::os::unix::fs::symlink(&private, work.join("alias-dir"))?;
        fs::hard_link(&secret, work.join("hard"))?;
        assert_eq!(
            result(
                &mut client,
                METHOD,
                query(json!([
                    work.join("alias"),
                    work.join("alias-dir/hidden"),
                    work.join("hard")
                ]))
            )
            .await?,
            json!([denied, denied, denied])
        );
    }
    catalog.remove(&work)?;
    catalog.add_as(&work, ProjectKind::Folder)?;
    assert_eq!(
        client.call(METHOD, query(json!([note]))).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
