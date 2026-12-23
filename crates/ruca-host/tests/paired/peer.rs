use super::*;
use anyhow::Context;
use futures_util::{SinkExt, StreamExt};
use ruca_transport::{
    offer::ParsedOffer,
    paired::{ClientHandshake, Session, Transport},
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, tungstenite::Message};
type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
pub(super) struct Peer {
    socket: Socket,
    channel: Session,
    token: String,
}
impl Peer {
    pub(super) async fn open(path: &Path) -> Result<Self> {
        Self::authenticate(ParsedOffer::runtime(fs::File::open(path)?)?, true).await
    }
    pub(super) async fn authenticate(offer: ParsedOffer, cli: bool) -> Result<Self> {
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
        Ok(Self {
            socket,
            channel,
            token: offer.token,
        })
    }
    pub(super) async fn raw_binary(&mut self, data: &[u8]) -> Result<()> {
        self.socket
            .send(Message::Binary(self.channel.seal_binary(data)?.into()))
            .await?;
        Ok(())
    }
    pub(super) async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        // Directory pages may enumerate and sort over 10,000 entries. Durable
        // mutations wait for disk sync. Manual runs also start a worker.
        // A page can require separate requests for a redirect and its icon,
        // each with process ownership checks.
        // Give these calls the one-shot client's 15-second request budget.
        let seconds = match method {
            "files.readDir"
            | "files.delete"
            | "repo.create"
            | "worktree.archive"
            | "worktree.restore"
            | "workspacePorts.probePage"
            | "orchestration.workerStart"
            | "orchestration.dispatch"
            | "orchestration.gateResolve"
            | "automation.runNow"
            | "plugins.catalogAdd"
            | "plugins.catalogRemove" => 15,
            _ => 4,
        };
        tokio::time::timeout(Duration::from_secs(seconds), async {
            let id = uuid::Uuid::new_v4().to_string();
            self.send(&id, method, params).await?;
            loop {
                let reply = self.next_frame().await?;
                if reply["_keepalive"] == true {
                    continue;
                }
                assert_eq!(reply["id"], id);
                return Ok(reply);
            }
        })
        .await
        .with_context(|| format!("Timed out waiting for {method} after {seconds}s"))?
    }
    pub(super) async fn send(&mut self, id: &str, method: &str, params: Value) -> Result<()> {
        let p = ruca_transport::catalog::rpc_request(id, method, &self.token, Some(params));
        self.socket
            .send(Message::text(self.channel.seal_text(&p.to_string())?))
            .await?;
        Ok(())
    }
    #[cfg(unix)]
    pub(super) async fn binary(
        &mut self,
        opcode: u8,
        stream: u32,
        seq: u64,
        payload: &[u8],
    ) -> Result<()> {
        let data = ruca_transport::terminal::Frame {
            opcode,
            stream,
            seq,
            payload,
        }
        .encode()?;
        self.socket
            .send(Message::Binary(self.channel.seal_binary(&data)?.into()))
            .await?;
        Ok(())
    }
    #[cfg(unix)]
    pub(super) async fn binary_reply(&mut self) -> Result<(u8, u32, u64, Vec<u8>)> {
        let message = tokio::time::timeout(Duration::from_secs(8), self.socket.next())
            .await?
            .context("Disconnected")??;
        let Message::Binary(bytes) = message else {
            anyhow::bail!("Expected a terminal frame")
        };
        let plain = self.channel.open_binary(&bytes)?;
        let frame = ruca_transport::terminal::Frame::decode(&plain)?;
        Ok((
            frame.opcode,
            frame.stream,
            frame.seq,
            frame.payload.to_owned(),
        ))
    }
    pub(super) async fn recv(&mut self) -> Result<Value> {
        tokio::time::timeout(Duration::from_secs(4), self.next_frame()).await?
    }
    async fn next_frame(&mut self) -> Result<Value> {
        let frame = self
            .socket
            .next()
            .await
            .context("Paired host closed the test connection")??;
        Ok(serde_json::from_str(
            &self.channel.open_text(frame.to_text()?)?,
        )?)
    }
}
