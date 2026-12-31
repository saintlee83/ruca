//! A private temporary command inbox stands in for the desktop. No web
//! view, sign-in, DNS lookup or request to the proposed destination is needed.
use super::{peer::Peer, *};
use ruca_remote::{
    browser::{self, Action, CAPABILITY, Options},
    terminal_follow::Route,
};
use ruca_sessions::desktop::{
    self, Done,
    browser::{Decision, Proposal, SUBMITTED},
};
use serde_json::json;
use std::io;
use uuid::Uuid;

const OPEN: &str = "browser.openUrl";
const CREATE: &str = "browser.tabCreate";
const URL: &str = "https://private.invalid/only-local?q=42#details";
const FLAG: &str = "--allow-browser-review";

async fn advertised(peer: &mut Peer) -> Result<bool> {
    let status = peer.call("status.get", json!({})).await?;
    Ok(status["result"]["capabilities"]
        .as_array()
        .unwrap()
        .contains(&json!(CAPABILITY)))
}

async fn receive(requests: &Path) -> Result<(Uuid, Box<Proposal>)> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some((id, command)) = desktop::accept(requests) {
            let desktop::Command::ReviewBrowser(proposal) = command? else {
                anyhow::bail!("expected a browser proposal")
            };
            return Ok((id, proposal));
        }
        anyhow::ensure!(Instant::now() < deadline, "no browser proposal");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn acknowledge(requests: &Path, id: Uuid) -> io::Result<()> {
    desktop::answer(
        requests,
        id,
        &Ok(Done {
            message: SUBMITTED.into(),
            ..Done::default()
        }),
    )
}

async fn disconnected(requests: &Path, proposal: &Proposal) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while proposal.connected(requests) {
        assert!(Instant::now() < deadline, "the permit survived the socket");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(proposal.finish(requests, Decision::Opened).is_err());
}

#[tokio::test]
async fn browser_grants_are_explicit_runtime_only_and_do_not_outlive_registration() -> Result<()> {
    let root = tempdir()?;
    let profile = root.path().join("profile");
    let store = Store::new(profile.clone());
    let worktree = root.path().join("work");
    let other = root.path().join("other");
    for path in [&worktree, &other] {
        fs::create_dir(path)?;
        store.add_as(path, ProjectKind::Folder)?;
    }
    let link = profile.join("runtime");
    let mobile = profile.join("mobile");
    let good = json!({"worktree":worktree, "requestId":Uuid::new_v4(), "url":URL});
    let (requests, lock) = desktop::prepare(&profile)?;
    lock.lock()?;
    let disabled = profile.join("disabled");
    let no_grant = start(
        &profile,
        "127.0.0.1:0",
        &disabled,
        None,
        false,
        &[("--share-worktree-ps", &worktree)],
    )?;
    let mut peer = Peer::open(&disabled).await?;
    assert!(!advertised(&mut peer).await?);
    assert_eq!(
        peer.call(OPEN, good.clone()).await?["error"]["code"],
        "permission_denied"
    );
    drop(peer);
    drop(no_grant);
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[(FLAG, &worktree)],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert!(advertised(&mut peer).await?);
    assert!(!advertised(&mut phone).await?);
    for method in [OPEN, CREATE] {
        assert_eq!(
            phone.call(method, good.clone()).await?["error"]["code"],
            "permission_denied"
        );
        let wrong = json!({"worktree":other,"requestId":Uuid::new_v4(),"url":URL});
        assert_eq!(
            peer.call(method, wrong).await?["error"]["code"],
            "permission_denied"
        );
        for invalid in [
            json!({"tabId":Uuid::new_v4()}),
            json!({"script":"run()"}),
            json!({"focus":true}),
            json!({"url":"javascript:alert(1)"}),
            json!({"url":"file:///tmp/file"}),
            json!({"url":"https://user:private@private.invalid"}),
            json!({"url":"https://ruca-file.workspace/a"}),
            json!({"url":null}),
            json!({"requestId":Uuid::nil()}),
        ] {
            let mut body = good.clone();
            body.as_object_mut()
                .unwrap()
                .extend(invalid.as_object().unwrap().clone());
            let reply = peer.call(method, body).await?;
            assert_eq!(reply["error"]["code"], "invalid_params");
            assert!(!reply.to_string().contains("private"));
        }
    }
    let blank = json!({"worktree":worktree, "requestId":Uuid::new_v4()});
    assert_eq!(
        peer.call(OPEN, blank).await?["error"]["code"],
        "invalid_params"
    );
    store.remove(&worktree)?;
    store.add_as(&worktree, ProjectKind::Folder)?;
    assert_eq!(
        peer.call(OPEN, good).await?["error"]["code"],
        "permission_denied"
    );
    assert!(!desktop::waiting(&requests));
    Ok(())
}

#[tokio::test]
async fn browser_review_delivers_a_submission_and_a_separate_local_result_once() -> Result<()> {
    let root = tempdir()?;
    let profile = root.path().join("profile");
    let worktree = root.path().join("work");
    fs::create_dir(&worktree)?;
    let store = Store::new(profile.clone());
    store.add_as(&worktree, ProjectKind::Folder)?;
    let (requests, lock) = desktop::prepare(&profile)?;
    lock.lock()?;
    let link = profile.join("runtime");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[(FLAG, &worktree)],
    )?;
    for (action, url, decision) in [
        (
            Action::OpenUrl { url: URL.into() },
            Some(URL),
            Decision::Opened,
        ),
        (Action::TabCreate { url: None }, None, Decision::Declined),
        (
            Action::TabCreate {
                url: Some(URL.into()),
            },
            Some(URL),
            Decision::Invalidated,
        ),
    ] {
        let request = Uuid::new_v4();
        let mut output = vec![];
        let options = Options {
            worktree: worktree.to_str().unwrap().into(),
            request_id: Some(request),
            action,
        };
        let client = browser::review(Offer::read_file(&link)?, Route::Direct, options, |event| {
            output.push(event);
            Ok(())
        });
        let local = async {
            let (id, proposal) = receive(&requests).await?;
            assert_eq!(proposal.request_id, request);
            assert_eq!(
                proposal.worktree,
                ruca_workspace::canonical_path(&worktree)?
            );
            assert_eq!(proposal.url.as_deref(), url);
            drop(proposal.verify(&store)?);
            acknowledge(&requests, id)?;
            proposal.finish(&requests, decision)?;
            Ok::<_, anyhow::Error>(())
        };
        tokio::try_join!(client, local)?;
        assert_eq!(
            output,
            [
                json!({"requestId":request,"status":"submitted","opened":false}),
                json!({"requestId":request,"status":decision,"opened":decision==Decision::Opened}),
            ]
        );
        let mut second = Peer::open(&link).await?;
        let replay = json!({"worktree":worktree,"requestId":request,"url":URL});
        assert_eq!(
            second.call(OPEN, replay).await?["error"]["code"],
            "browser_review_duplicate"
        );
        assert!(!desktop::waiting(&requests));
    }
    assert_eq!(fs::read_dir(&requests)?.count(), 1);
    Ok(())
}

#[tokio::test]
async fn a_disconnect_retires_the_permit_even_before_the_window_acknowledges_it() -> Result<()> {
    let root = tempdir()?;
    let profile = root.path().join("profile");
    let worktree = root.path().join("work");
    fs::create_dir(&worktree)?;
    Store::new(profile.clone()).add_as(&worktree, ProjectKind::Folder)?;
    let link = profile.join("runtime");
    let (requests, lock) = desktop::prepare(&profile)?;
    lock.lock()?;
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[(FLAG, &worktree)],
    )?;
    let mut second = Peer::open(&link).await?;
    for answered in [true, false] {
        let mut peer = Peer::open(&link).await?;
        let request = Uuid::new_v4();
        let params = json!({"worktree":worktree,"requestId":request,"url":URL});
        peer.send("browser", OPEN, params.clone()).await?;
        let (id, proposal) = receive(&requests).await?;
        assert!(proposal.connected(&requests));
        if answered {
            acknowledge(&requests, id)?;
            assert_eq!(peer.recv().await?["result"]["status"], "submitted");
        }
        assert_eq!(
            second.call(OPEN, params).await?["error"]["code"],
            "browser_review_busy"
        );
        drop(peer);
        disconnected(&requests, &proposal).await;
        if !answered {
            acknowledge(&requests, id)?;
        }
    }
    Ok(())
}
