//! One-shot, authenticated inspection of a directly paired Orca v2 runtime.
mod mobile;
mod offer;
pub mod relay;
mod report;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod ssh;
use anyhow::{Context, Result, anyhow, ensure};
use futures_util::{SinkExt, StreamExt};
pub use mobile::MobileProfile;
pub use offer::Offer;
use orca_transport::paired::{ClientHandshake, Session, Transport};
pub use report::{Report, display_reply};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

#[derive(Clone, Copy)]
pub enum Query {
    Status,
    Repositories,
    Worktrees,
    Activity,
}

fn config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(8 * 1024 * 1024 + 64))
        .max_frame_size(Some(8 * 1024 * 1024 + 64))
}

async fn text<S: AsyncRead + AsyncWrite + Unpin>(
    socket: &mut WebSocketStream<S>,
) -> Result<String> {
    loop {
        match socket
            .next()
            .await
            .context("Host closed the connection")??
        {
            Message::Text(frame) => return Ok(frame.to_string()),
            Message::Ping(_) => socket.flush().await?,
            Message::Pong(_) => (),
            _ => return Err(anyhow!("Expected a text frame from the runtime")),
        }
    }
}

pub async fn inspect(offer: Offer, query: Query) -> Result<Value> {
    tokio::time::timeout(Duration::from_secs(15), inspect_on_socket(offer, query))
        .await
        .context("Runtime request timed out")?
}

async fn inspect_on_socket(offer: Offer, query: Query) -> Result<Value> {
    let mut conn = Connection::open(offer, true).await?;
    conn.call(query.method(), None).await
}

impl Query {
    fn method(self) -> &'static str {
        match self {
            Self::Status => "status.get",
            Self::Repositories => "repo.list",
            Self::Worktrees => "worktree.list",
            Self::Activity => "activity.list",
        }
    }
}

struct Connection<S = MaybeTlsStream<TcpStream>> {
    socket: WebSocketStream<S>,
    channel: Session,
    token: String,
}

impl Connection {
    async fn open(offer: Offer, cli: bool) -> Result<Self> {
        let config = config();
        let _ = rustls::crypto::ring::default_provider().install_default();
        let (socket, _) = connect_async_with_config(offer.endpoint.as_str(), Some(config), true)
            .await
            .map_err(|_| anyhow!("Could not establish a WebSocket connection with the host"))?;
        Connection::handshake(socket, offer, cli).await
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Connection<S> {
    async fn handshake(socket: WebSocketStream<S>, offer: Offer, cli: bool) -> Result<Self> {
        Self::handshake_for(socket, offer, cli, Transport::Direct).await
    }
    async fn handshake_for(
        mut socket: WebSocketStream<S>,
        offer: Offer,
        cli: bool,
        transport: Transport<'_>,
    ) -> Result<Self> {
        let client = ClientHandshake::start(offer.key, transport)?;
        socket
            .send(Message::text(client.hello().to_string()))
            .await?;
        let ready = text(&mut socket).await?;
        ensure!(ready.len() <= 16 * 1024, "Unexpected handshake frame");
        let mut channel = client.accept_ready(&serde_json::from_str(&ready)?)?;
        let transcript = channel.transcript_hash_base64();
        let mut auth = json!({"type":"e2ee_auth","v":2,"transcriptHashB64":transcript,"deviceToken":offer.token});
        if cli {
            auth["clientCapabilities"] = json!(["caller.orca-cli.v1"]);
        }
        socket
            .send(Message::text(channel.seal_text(&auth.to_string())?))
            .await?;
        let response: Value = serde_json::from_str(&channel.open_text(&text(&mut socket).await?)?)?;
        ensure!(
            response == json!({"type":"e2ee_authenticated","v":2,"transcriptHashB64":transcript}),
            "Host refused this runtime credential or CLI capability"
        );

        Ok(Self {
            socket,
            channel,
            token: offer.token,
        })
    }

    async fn call(&mut self, method: &str, params: Option<Value>) -> Result<Value> {
        let socket = &mut self.socket;
        let channel = &mut self.channel;
        let id = uuid::Uuid::new_v4().to_string();
        let mut rpc = json!({"id":id,"method":method,"deviceToken":self.token});
        if let Some(params) = params {
            rpc["params"] = params;
        }
        socket
            .send(Message::text(channel.seal_text(&rpc.to_string())?))
            .await?;
        loop {
            let reply: Value = serde_json::from_str(&channel.open_text(&text(socket).await?)?)?;
            if reply["_keepalive"] == true {
                continue;
            }
            ensure!(reply["id"] == id, "Response did not match the request");
            match reply["ok"].as_bool() {
                Some(true)
                    if reply.get("result").is_some() && reply["_meta"]["runtimeId"].is_string() =>
                {
                    return Ok(reply);
                }
                Some(false)
                    if reply["error"]["code"].is_string()
                        && reply["error"]["message"].is_string()
                        && reply.get("_meta").is_none_or(|meta| {
                            meta.get("runtimeId")
                                .is_some_and(|id| id.is_null() || id.is_string())
                        }) =>
                {
                    return Ok(reply);
                }
                _ => return Err(anyhow!("Invalid Orca RPC response")),
            }
        }
    }
}
