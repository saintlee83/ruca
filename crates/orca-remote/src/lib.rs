//! One-shot, authenticated inspection of a directly paired Orca v2 runtime.
mod mobile;
mod offer;
pub mod relay;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod ssh;
use anyhow::{Context, Result, anyhow, ensure};
use futures_util::{SinkExt, StreamExt};
pub use mobile::MobileProfile;
pub use offer::Offer;
pub use orca_transport::catalog::{Query, Report, display_reply};
use orca_transport::catalog::{check_reply, rpc_request};
use orca_transport::paired::{ClientHandshake, Session, Transport};
use serde_json::Value;
use std::time::Duration;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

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
        socket
            .send(Message::text(channel.seal_token_auth(&offer.token, cli)?))
            .await?;
        channel.accept_token_auth(&text(&mut socket).await?)?;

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
        let rpc = rpc_request(&id, method, &self.token, params);
        socket
            .send(Message::text(channel.seal_text(&rpc.to_string())?))
            .await?;
        loop {
            let reply: Value = serde_json::from_str(&channel.open_text(&text(socket).await?)?)?;
            if reply["_keepalive"] == true {
                continue;
            }
            check_reply(&reply, &id).map_err(anyhow::Error::msg)?;
            return Ok(reply);
        }
    }
}
