use super::{peer::Peer, *};
use base64::engine::general_purpose::STANDARD;
use ruca_remote::RuntimeRequest;
use serde_json::json;

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNQcGj4DwADRAHgMqq/hAAAAABJRU5ErkJggg==";

#[tokio::test]
async fn temporary_images_are_decoded_before_publication_and_owned_by_the_receiving_runtime()
-> Result<()> {
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    fs::create_dir(&profile)?;
    let runtime = profile.join("link");
    let mobile = profile.join("mobile");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command.arg("--receive-clipboard-images");
    let _host = start_command(
        command,
        &profile,
        "127.0.0.1:0",
        &runtime,
        Some(&mobile),
        &[],
    )?;
    let mut a = Peer::open(&runtime).await?;
    let mut b = Peer::open(&runtime).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let save = "clipboard.saveImageAsTempFile";
    let begin = "clipboard.startImageUpload";
    let append = "clipboard.appendImageUploadChunk";
    let commit = "clipboard.commitImageUpload";
    let abort = "clipboard.abortImageUpload";
    let release = "ruca.clipboard.release";
    let upload = json!({"expectedBase64Length":PNG.len(),"fileName":"ignored.jpg"});
    assert_eq!(
        phone.call(begin, upload.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        a.call(save, json!({"contentBase64":"bm90IGFuIGltYWdl"}))
            .await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        a.call(save, json!({"contentBase64":PNG,"connectionId":"other"}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        a.call(
            begin,
            json!({"expectedBase64Length":100,"fileName":"../no"})
        )
        .await?["error"]["code"],
        "invalid_params"
    );
    let one = a.call(save, json!({"contentBase64":PNG})).await?;
    let path = one["result"].as_str().unwrap();
    assert_eq!(fs::read(path)?, STANDARD.decode(PNG)?);
    assert_eq!(
        a.call(release, json!({"path":runtime})).await?["error"]["code"],
        "permission_denied"
    );
    assert!(runtime.is_file());
    assert_eq!(
        a.call(release, json!({"path":path})).await?["result"]["released"],
        true
    );
    assert!(!Path::new(path).exists());
    let key = a.call(begin, upload.clone()).await?["result"].clone();
    assert_eq!(
        b.call(abort, key.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(a.call(abort, key.clone()).await?["result"]["aborted"], true);
    assert_eq!(
        a.call(commit, key).await?["error"]["code"],
        "permission_denied"
    );
    let key = a.call(begin, upload.clone()).await?["result"].clone();
    assert_eq!(
        a.call(commit, key).await?["error"]["code"],
        "clipboard_incomplete"
    );
    let key = a.call(begin, upload.clone()).await?["result"].clone();
    let part = |offset: usize, data: &str| json!({"uploadId":key["uploadId"],"offset":offset,"contentBase64":data});
    assert_eq!(
        a.call(append, part(12, &PNG[12..])).await?["error"]["code"],
        "invalid_params"
    );
    for _ in 0..2 {
        assert_eq!(
            a.call(append, part(0, &PNG[..12])).await?["result"]["receivedBase64Length"],
            12
        );
    }
    assert_eq!(
        a.call(append, part(0, "AAAA")).await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        b.call(append, part(12, &PNG[12..])).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        a.call(append, part(12, &PNG[12..])).await?["result"]["receivedBase64Length"],
        PNG.len()
    );
    let mut wrong = key;
    wrong["expectedSha256"] = json!("wrong");
    assert_eq!(
        a.call(commit, wrong).await?["error"]["code"],
        "clipboard_hash_mismatch"
    );
    let get = |request| inspect(Offer::read_file(&runtime).unwrap(), request);
    let bytes = STANDARD.decode(PNG)?;
    let reply = get(RuntimeRequest::ClipboardImage(bytes.clone())).await?;
    let file = reply["result"].as_str().unwrap().to_owned();
    assert!(file.ends_with(".png"));
    assert_eq!(fs::read(&file)?, bytes);
    assert_eq!(
        get(RuntimeRequest::ReleaseImage(file.clone())).await?["ok"],
        true
    );
    assert!(!Path::new(&file).exists());
    Ok(())
}
