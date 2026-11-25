//! One bounded read on a dedicated runtime pairing. Dropping the client cancels the connection.
use super::{Connection, Offer, check_reply, rpc_request, terminal_follow::Route, text};
use anyhow::{Result, bail, ensure};
use futures_util::SinkExt;
use ruca_workspace::jira::stream::{CHUNK_UNITS, MAX_UNITS};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::{Duration, Instant, timeout, timeout_at},
};
use tokio_tungstenite::tungstenite::Message;

pub enum Read {
    Issue,
    Comments { start: u32, limit: u32 },
}

pub async fn read(
    offer: Offer,
    route: Route<'_>,
    site: &str,
    key: &str,
    kind: Read,
    mut output: impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    ensure!(
        offer.paired_device_id.is_none(),
        "Jira reads require runtime pairing"
    );
    let mut params = json!({"siteId":site,"key":key,"strict":true});
    let method = match kind {
        Read::Issue => "jira.getIssueStream",
        Read::Comments { start, limit } => {
            ensure!(
                (1..=100).contains(&limit),
                "Jira comment pages contain 1 to 100 entries"
            );
            params["startAt"] = start.into();
            params["maxResults"] = limit.into();
            "jira.issueCommentsStream"
        }
    };
    let connect = Duration::from_secs(15);
    match route {
        Route::Direct => {
            stream(
                timeout(connect, Connection::open(offer, true)).await??,
                method,
                params,
                &mut output,
            )
            .await
        }
        Route::Ssh(alias) => {
            stream(
                timeout(connect, super::ssh::connect(alias, offer)).await??,
                method,
                params,
                &mut output,
            )
            .await
        }
        Route::Wsl(distro) => {
            stream(
                timeout(connect, super::wsl::connect(distro, offer)).await??,
                method,
                params,
                &mut output,
            )
            .await
        }
    }
}

async fn stream<S: AsyncRead + AsyncWrite + Unpin>(
    mut connection: Connection<S>,
    method: &str,
    params: Value,
    output: &mut impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    let id = uuid::Uuid::new_v4().to_string();
    let rpc = rpc_request(&id, method, &connection.token, Some(params));
    let frame = connection.channel.seal_text(&rpc.to_string())?;
    timeout(
        Duration::from_secs(10),
        connection.socket.send(Message::text(frame)),
    )
    .await??;
    let mut units = 0;
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let frame = timeout_at(deadline, text(&mut connection.socket)).await??;
        let mut reply: Value = serde_json::from_str(&connection.channel.open_text(&frame)?)?;
        if reply["_keepalive"] == true {
            continue;
        }
        check_reply(&reply, &id).map_err(anyhow::Error::msg)?;
        if reply["ok"] != true {
            bail!(
                "Jira read failed: {}",
                reply["error"]["code"].as_str().unwrap_or("stream_error")
            );
        }
        ensure!(reply["streaming"] == true, "Expected a Jira stream frame");
        let event = reply["result"].take();
        match event["type"].as_str() {
            Some("chunk") => {
                let n = event["content"]
                    .as_str()
                    .map(|s| s.encode_utf16().count())
                    .unwrap_or(0);
                ensure!(
                    (1..=CHUNK_UNITS).contains(&n) && n <= MAX_UNITS - units,
                    "Invalid Jira chunk size"
                );
                units += n;
                output(event)?;
            }
            Some("end") if units > 0 => {
                output(event)?;
                return Ok(());
            }
            _ => bail!("Invalid Jira stream event order"),
        }
    }
}
