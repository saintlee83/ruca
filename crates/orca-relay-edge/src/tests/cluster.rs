use super::super::director::{Director, Role};
use super::*;
use reqwest::{Client as Http, StatusCode};
use rustls::{ClientConfig, RootCertStore};
use std::{net::SocketAddr, process::Command};
use tokio::task::JoinHandle;
use tokio_tungstenite::{Connector, connect_async_tls_with_config};

struct Server {
    addr: SocketAddr,
    stop: watch::Sender<()>,
    handle: JoinHandle<Result<()>>,
}
impl Server {
    fn listen(
        socket: TcpListener,
        cell: Arc<Cell>,
        tls: Option<TlsAcceptor>,
        director: bool,
    ) -> Result<Self> {
        let addr = socket.local_addr()?;
        let (stop, rx) = watch::channel(());
        Ok(Self {
            addr,
            stop,
            handle: tokio::spawn(serve(socket, cell, tls, director, rx)),
        })
    }
    async fn stop(self) -> Result<()> {
        drop(self.stop);
        self.handle.await?
    }
}
fn tls(dir: &Path) -> Result<(TlsAcceptor, Arc<ClientConfig>)> {
    fs::write(
        dir.join("cert.conf"),
        "[req]\ndistinguished_name=dn\n[dn]\n[ca]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign\n[server]\nbasicConstraints=critical,CA:FALSE\nsubjectAltName=IP:127.0.0.1\nextendedKeyUsage=serverAuth\n",
    )?;
    for args in [
        "req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 1 -subj /CN=ca -config cert.conf -extensions ca -keyout ca.key -out ca.pem",
        "req -new -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -subj /CN=cell -keyout cell.key -out cell.csr",
        "x509 -req -in cell.csr -CA ca.pem -CAkey ca.key -set_serial 2 -days 1 -extfile cert.conf -extensions server -out cell.pem",
    ] {
        ensure!(
            Command::new("openssl")
                .current_dir(dir)
                .args(args.split_whitespace())
                .output()?
                .status
                .success(),
            "create test certificate"
        );
    }
    let cert = CertificateDer::from_pem_file(dir.join("cell.pem"))?;
    let key = PrivateKeyDer::from_pem_file(dir.join("cell.key"))?;
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from_pem_file(dir.join("ca.pem"))?)?;
    Ok((
        TlsAcceptor::from(Arc::new(
            ServerConfig::builder()
                .with_no_client_auth()
                .with_single_cert(vec![cert], key)?,
        )),
        Arc::new(
            ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        ),
    ))
}
async fn control(addr: SocketAddr, tls: Arc<ClientConfig>, jwt: &str) -> Result<Client> {
    let mut req = format!("wss://{addr}/v1/host/control").into_client_request()?;
    req.headers_mut()
        .insert("authorization", format!("Bearer {jwt}").parse()?);
    Ok(
        connect_async_tls_with_config(req, None, false, Some(Connector::Rustls(tls)))
            .await?
            .0,
    )
}
const PUBLIC: &str = "https://director.example.test";
#[tokio::test]
async fn two_cells_keep_assignment_route_invites_and_resumes_across_restart() -> Result<()> {
    two_cells(None).await
}

#[tokio::test]
#[ignore = "requires RUCA_TEST_DIRECTOR_POSTGRES_FILE and a dedicated initialized PostgreSQL database"]
async fn shared_postgres_directors_route_real_cell_invites_and_resume_after_restart() -> Result<()>
{
    let config =
        std::env::var_os("RUCA_TEST_DIRECTOR_POSTGRES_FILE").context("Specify a test database")?;
    two_cells(Some(Path::new(&config))).await
}

async fn two_cells(postgres: Option<&Path>) -> Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let (server_tls, client_tls) = tls(dir)?;
    let issuer = Issuer::new();
    let public = if postgres.is_some() {
        format!("https://{}.director.example.test", uuid::Uuid::new_v4())
    } else {
        PUBLIC.to_owned()
    };
    let public_host = public.strip_prefix("https://").unwrap();
    let start_cell = |socket: TcpListener, region: &str, secret: String| -> Result<Server> {
        let mut cell = Cell::new(
            &dir.join(region),
            format!("https://{}", socket.local_addr()?),
            region.to_owned(),
            &issuer.jwks,
            Some("issuer".into()),
            "orca".into(),
            &[],
        )?;
        Arc::get_mut(&mut cell).unwrap().role = Role::Managed(secret.into());
        cell.state
            .lock()
            .unwrap()
            .store
            .record_identity(&cell.origin, "managed")?;
        Server::listen(socket, cell, Some(server_tls.clone()), false)
    };
    let us_key = "a1".repeat(32);
    let asia_key = "b2".repeat(32);
    fs::write(dir.join("us.key"), &us_key)?;
    fs::write(dir.join("asia.key"), &asia_key)?;
    let us = start_cell(
        TcpListener::bind("127.0.0.1:0").await?,
        "us-central1",
        us_key.clone(),
    )?;
    let asia = start_cell(
        TcpListener::bind("127.0.0.1:0").await?,
        "asia-east2",
        asia_key.clone(),
    )?;
    let us_origin = format!("https://{}", us.addr);
    let asia_origin = format!("https://{}", asia.addr);
    let mut config = json!([
        {"cellId":"west","cellUrl":us_origin,"region":"us-central1","keyFile":"us.key","probeOrigin":format!("https://us.probe.{public_host}")},
        {"cellId":"east","cellUrl":asia_origin,"region":"asia-east2","keyFile":"asia.key","probeOrigin":format!("https://asia.probe.{public_host}")}
    ]);
    let file = dir.join("cells.json");
    let ca = dir.join("ca.pem");
    fs::write(&file, config.to_string())?;
    let director = |socket: TcpListener, instance: &str| -> Result<Server> {
        let d = Director::load(&public, &file, Some(&ca))?;
        let mut cell = Cell::new(
            &dir.join(instance),
            public.clone(),
            "us-central1".into(),
            &issuer.jwks,
            Some("issuer".into()),
            "orca".into(),
            &[],
        )?;
        let inner = Arc::get_mut(&mut cell).unwrap();
        inner.role = Role::Director(d);
        inner.routes = postgres
            .map(|path| crate::postgres::Routes::load(path, &public))
            .transpose()?;
        inner
            .state
            .lock()
            .unwrap()
            .store
            .select_routes(inner.routes.as_ref().map(|r| r.cluster_id))?;
        cell.state
            .lock()
            .unwrap()
            .store
            .record_identity(&cell.origin, "director")?;
        Server::listen(socket, cell, None, true)
    };
    let server = director(TcpListener::bind("127.0.0.1:0").await?, "director")?;
    let director_addr = server.addr;
    let endpoint = format!("http://{director_addr}");
    let http = Http::builder()
        .no_proxy()
        .tls_certs_only(reqwest::Certificate::from_pem_bundle(&fs::read(&ca)?)?)
        .build()?;
    let keys = crypto_box::KeyPair::generate();
    let id = &hash(keys.public_key.as_bytes())[..16];
    let claims = |id: &str, user: &str| json!({"sub":user,"prof":"profile","relayHostId":id,"purpose":"host-control","exp":millis()/1000+300,"iss":"issuer","aud":"orca"});
    let assign = |id: &str, user: &str, region: &str| {
        http.post(format!("{endpoint}/v1/assign"))
            .bearer_auth(issuer.jwt(&claims(id, user)))
            .json(&json!({"v":1,"relayHostId":id,"preferredRegion":region}))
    };
    let jwt = issuer.jwt(&claims(id, "user"));
    let catalog: Value = http
        .get(format!("{endpoint}/v1/regions"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(catalog["regions"].as_array().unwrap().len(), 2);
    let assignment: Value = assign(id, "user", "asia-east2")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(assignment["cellUrl"], asia_origin);
    assert_eq!(assignment["assignmentEpoch"], 1);
    assert_eq!(
        assign(id, "other-owner", "asia-east2")
            .send()
            .await?
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        http.post(format!("{us_origin}/v1/assign"))
            .bearer_auth(&jwt)
            .json(&json!({"v":1,"relayHostId":id}))
            .send()
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        http.post(format!("{us_origin}/internal/director/assign"))
            .bearer_auth(&asia_key)
            .json(&json!({"relayHostId":id,"user":"user"}))
            .send()
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let mut wrong = control(us.addr, client_tls.clone(), &jwt).await?;
    write(&mut wrong,json!({"type":"host-hello","v":1,"relayHostId":id,"assignmentEpoch":1,"hostPublicKeyB64":STANDARD.encode(keys.public_key.as_bytes()),"appVersion":"test"})).await?;
    assert!(
        matches!(message(&mut wrong).await?,Message::Close(Some(frame)) if u16::from(frame.code)==4409)
    );
    let c: Claims = serde_json::from_value(claims(id, "user"))?;
    let ws = control(asia.addr, client_tls.clone(), &jwt).await?;
    let (mut control_ws, _) = hello_on(ws, &asia_origin, &c, &keys, None, 1).await?;
    write(
        &mut control_ws,
        json!({"type":"invite-create","reqId":"invite","relayDeviceId":"phone"}),
    )
    .await?;
    let invite = read(&mut control_ws).await?["inviteToken"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut moved = phone(&director_addr.to_string(), id, &invite).await?;
    assert_eq!(read(&mut moved).await?["cellUrl"], asia_origin);
    let mut invalid = phone(&director_addr.to_string(), id, &token()).await?;
    assert_eq!(read(&mut invalid).await?["code"], 4401);
    let resume = token();
    write(&mut control_ws,json!({"type":"device-credential-install","v":1,"reqId":"install","relayDeviceId":"phone","newResumeTokenHash":hash(resume.as_bytes()),"authorization":{"mode":"authenticated-direct","directAuthId":"test-direct"}})).await?;
    assert_eq!(
        read(&mut control_ws).await?["type"],
        "device-credential-installed"
    );
    let prior_token = token();
    let rotated_token = token();
    for (req, raw) in [("first", &prior_token), ("rotate", &rotated_token)] {
        write(&mut control_ws,json!({"type":"device-credential-install","v":1,"reqId":req,"relayDeviceId":"tablet","newResumeTokenHash":hash(raw.as_bytes()),"authorization":{"mode":"authenticated-direct","directAuthId":req}})).await?;
        assert_eq!(
            read(&mut control_ws).await?["type"],
            "device-credential-installed"
        );
    }
    write(
        &mut control_ws,
        json!({"type":"invite-create","reqId":"fresh","relayDeviceId":"guest"}),
    )
    .await?;
    let guest = read(&mut control_ws).await?["inviteToken"]
        .as_str()
        .unwrap()
        .to_owned();
    let resolve = |raw: &str| {
        http.post(format!("{endpoint}/v1/resolve"))
            .json(&json!({"v":1,"relayHostId":id,"resumeToken":raw}))
    };
    assert_eq!(
        resolve(&token()).send().await?.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        resolve(&resume)
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?["cellUrl"],
        asia_origin
    );
    if postgres.is_some() {
        let other = director(TcpListener::bind("127.0.0.1:0").await?, "director-two")?;
        let receiver = format!("http://{}", other.addr);
        let saved: Value = http
            .post(format!("{receiver}/v1/assign"))
            .bearer_auth(&jwt)
            .json(&json!({"v":1,"relayHostId":id,"preferredRegion":"us-central1"}))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        assert_eq!(saved["cellUrl"], asia_origin);
        let resolved: Value = http
            .post(format!("{receiver}/v1/resolve"))
            .json(&json!({"v":1,"relayHostId":id,"resumeToken":resume}))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        assert_eq!(resolved["cellUrl"], asia_origin);
        let mut guest_redirect = phone(&other.addr.to_string(), id, &guest).await?;
        assert_eq!(read(&mut guest_redirect).await?["cellUrl"], asia_origin);
        drop(guest_redirect);
        other.stop().await?;
    }
    drop(control_ws);
    drop(moved);
    drop(invalid);
    let asia_addr = asia.addr;
    asia.stop().await?;
    assert_eq!(
        resolve(&resume).send().await?.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    // The unavailable assignment cannot move to another cell and accept the same identity.
    assert_eq!(
        assign(id, "user", "us-central1").send().await?.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    server.stop().await?;
    config[1]["draining"] = json!(true);
    fs::write(&file, config.to_string())?;
    let asia = start_cell(TcpListener::bind(asia_addr).await?, "asia-east2", asia_key)?;
    let restarted = director(TcpListener::bind(director_addr).await?, "director")?;
    assert_eq!(
        assign(id, "user", "us-central1")
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?["cellUrl"],
        asia_origin
    );
    assert_eq!(
        resolve(&resume)
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?["cellUrl"],
        asia_origin
    );
    assert_eq!(
        assign("abcdefghijklmnop", "second", "asia-east2")
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?["cellUrl"],
        us_origin
    );
    restarted.stop().await?;
    asia.stop().await?;
    let database = dir.join("asia-east2");
    let destination = dir.join("us-central1");
    let director_db = dir.join("director");
    let d = Director::load(&public, &file, Some(&ca))?;
    let plan = crate::evacuation::Evacuation {
        director: &director_db,
        source: &database,
        target: &destination,
        target_id: "west",
        director_origin: &public,
        config: &d,
    };
    let (fence_public, receipt) = crate::fence::fixture(&database, &asia_origin, &issuer.jwks)?;
    if postgres.is_some() {
        us.stop().await?;
        let err = plan.apply(&fence_public, &receipt).unwrap_err();
        assert!(err.to_string().contains("PostgreSQL routes"), "{err}");
        return Ok(());
    }
    assert!(plan.apply(&fence_public, &receipt).is_err()); // the target still owns its socket and volume
    let us_addr = us.addr;
    us.stop().await?;
    let mut bad = receipt.clone();
    bad["fenceCommit"] = json!("0".repeat(40));
    assert!(plan.apply(&fence_public, &bad).is_err());
    // A credential hash collision is detected after writes start. Both databases must roll back.
    let target_db = rusqlite::Connection::open(destination.join("relay.sqlite3"))?;
    target_db.execute("INSERT INTO devices(host,device,hash,version,expires) VALUES('abcdefghijklmnop','collision',?,1,?)",rusqlite::params![hash(resume.as_bytes()),millis()+90000])?;
    drop(target_db);
    assert!(plan.apply(&fence_public, &receipt).is_err());
    let target_db = rusqlite::Connection::open(destination.join("relay.sqlite3"))?;
    assert_eq!(
        target_db.query_row("SELECT count(*) FROM hosts WHERE id=?", [id], |r| r
            .get::<_, usize>(0))?,
        0
    );
    target_db.execute("DELETE FROM devices WHERE device='collision'", [])?;
    drop(target_db);
    let old = store::Store::open(&director_db)?;
    assert_eq!(old.placement(id)?.unwrap().1, asia_origin);
    drop(old);
    let moved = plan.apply(&fence_public, &receipt)?;
    assert_eq!(moved["hosts"], 1);
    assert_eq!(moved["alreadyCompleted"], false);
    assert_eq!(
        plan.apply(&fence_public, &receipt)?["alreadyCompleted"],
        true
    );
    assert!(
        Cell::new(
            &database,
            asia_origin.clone(),
            "asia-east2".into(),
            &issuer.jwks,
            None,
            "orca".into(),
            &[]
        )
        .is_err()
    );
    // Removing the drain flag by mistake still cannot give the retired origin a new host.
    config[1]["draining"] = json!(false);
    fs::write(&file, config.to_string())?;
    let us = start_cell(TcpListener::bind(us_addr).await?, "us-central1", us_key)?;
    let server = director(TcpListener::bind(director_addr).await?, "director")?;
    assert_eq!(
        assign("xyzxyzxyzxyzxyza", "another", "asia-east2")
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?["cellUrl"],
        us_origin
    );
    let route = assign(id, "user", "asia-east2")
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(route["assignmentEpoch"], 2);
    assert_eq!(route["cellUrl"], us_origin);
    let resolved = resolve(&resume)
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(resolved["cellUrl"], us_origin);
    assert_eq!(resolved["assignmentEpoch"], 2);
    for raw in [&prior_token, &rotated_token] {
        assert_eq!(
            resolve(raw)
                .send()
                .await?
                .error_for_status()?
                .json::<Value>()
                .await?["assignmentEpoch"],
            2
        );
    }
    let mut visitor = phone(&director_addr.to_string(), id, &guest).await?;
    assert_eq!(
        read(&mut visitor).await?,
        json!({"type":"relay-moved","v":1,"cellUrl":us_origin,"assignmentEpoch":2})
    );
    drop(visitor);
    let mut stale = control(us.addr, client_tls.clone(), &jwt).await?;
    write(&mut stale,json!({"type":"host-hello","v":1,"relayHostId":id,"assignmentEpoch":1,"hostPublicKeyB64":STANDARD.encode(keys.public_key.as_bytes()),"appVersion":"test"})).await?;
    assert!(
        matches!(message(&mut stale).await?,Message::Close(Some(f)) if u16::from(f.code)==4409)
    );
    let ws = control(us.addr, client_tls.clone(), &jwt).await?;
    let (mut host, ack) = hello_on(ws, &us_origin, &c, &keys, None, 2).await?;
    write(&mut host,json!({"type":"device-credential-install-status","v":1,"reqId":"install","relayDeviceId":"phone"})).await?;
    assert_eq!(read(&mut host).await?["state"], "committed");
    write(&mut host,json!({"type":"device-credential-install","v":1,"reqId":"new-attempt","relayDeviceId":"phone","newResumeTokenHash":hash(token().as_bytes()),"authorization":{"mode":"authenticated-direct","directAuthId":"test-direct"}})).await?;
    assert_eq!(
        read(&mut host).await?["code"],
        "invalid_direct_authorization"
    );
    let open = async |path: &str| -> Result<Client> {
        Ok(connect_async_tls_with_config(
            format!("wss://{us_addr}{path}"),
            None,
            false,
            Some(Connector::Rustls(client_tls.clone())),
        )
        .await?
        .0)
    };
    let mut phone = open(&format!("/v1/connect/{id}")).await?;
    write(
        &mut phone,
        json!({"type":"relay-auth","mode":"connect","v":1,"credential":resume}),
    )
    .await?;
    let pending = read(&mut host).await?;
    assert_eq!(pending["kind"], "resume");
    let mut peer = open(&format!(
        "/v1/host/data/{}",
        pending["connId"].as_str().unwrap()
    ))
    .await?;
    write(&mut peer,json!({"type":"host-data-auth","v":1,"generation":ack["generation"],"connTicket":pending["connTicket"]})).await?;
    assert_eq!(read(&mut phone).await?["acceptedAs"], "current");
    let admin = Director::load(&public, &file, Some(&ca))?;
    let cohort = |action| crate::drain::Request {
        action,
        relay_host_ids: vec![id.to_string()],
    };
    use crate::drain::Action;
    let denied = http
        .post(format!("{us_origin}/internal/director/cohort"))
        .json(&cohort(Action::Start))
        .send()
        .await?;
    assert_eq!(denied.status(), reqwest::StatusCode::UNAUTHORIZED);
    let status = admin.cohort("west", &cohort(Action::Start)).await?;
    assert_eq!(status["hosts"][0]["draining"], true);
    assert_eq!(status["hosts"][0]["openConnections"], 1);
    for (credential, code) in [(&resume, 4503), (&token(), 4401)] {
        let mut refused = open(&format!("/v1/connect/{id}")).await?;
        write(
            &mut refused,
            json!({"type":"relay-auth","mode":"connect","v":1,"credential":credential}),
        )
        .await?;
        assert_eq!(read(&mut refused).await?["code"], code);
    }
    write(&mut phone, json!({"message":"post-migration"})).await?;
    assert_eq!(read(&mut peer).await?["message"], "post-migration");
    assert_eq!(
        admin.cohort("west", &cohort(Action::Cancel)).await?["hosts"][0]["draining"],
        false
    );
    assert_eq!(
        admin.cohort("west", &cohort(Action::Status)).await?["hosts"][0]["draining"],
        false
    );
    let mut resumed = open(&format!("/v1/connect/{id}")).await?;
    write(
        &mut resumed,
        json!({"type":"relay-auth","mode":"connect","v":1,"credential":resume}),
    )
    .await?;
    assert_eq!(read(&mut host).await?["kind"], "resume");
    drop(resumed);
    drop(phone);
    drop(peer);
    drop(host);
    drop(stale);
    server.stop().await?;
    us.stop().await?;
    Ok(())
}

#[test]
fn old_cell_assignments_import_atomically_and_repeatably() -> Result<()> {
    let old = tempfile::tempdir()?;
    let new = tempfile::tempdir()?;
    let mut director = store::Store::open(new.path())?;
    let legacy = store::Store::open(old.path())?;
    for host in ["aaaaaaaaaaaaaaaa", "bbbbbbbbbbbbbbbb"] {
        assert!(legacy.assign(host, "owner")?);
    }
    assert!(director.import_placements(old.path(), ORIGIN).is_err());
    drop(legacy);
    director.place("bbbbbbbbbbbbbbbb", "conflict", ORIGIN)?;
    assert!(director.import_placements(old.path(), ORIGIN).is_err());
    assert!(director.placement("aaaaaaaaaaaaaaaa")?.is_none());
    let another = tempfile::tempdir()?;
    let mut director = store::Store::open(another.path())?;
    assert_eq!(director.import_placements(old.path(), ORIGIN)?, 2);
    assert_eq!(director.import_placements(old.path(), ORIGIN)?, 2);
    assert_eq!(
        director.placement("aaaaaaaaaaaaaaaa")?,
        Some(("owner".to_owned(), ORIGIN.to_owned()))
    );
    Ok(())
}
