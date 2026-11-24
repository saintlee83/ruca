use super::*;
use futures_util::{SinkExt, StreamExt};
use orca_transport::{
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
    pub(super) async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = uuid::Uuid::new_v4().to_string();
        self.send(&id, method, params).await?;
        let reply = self.recv().await?;
        assert_eq!(reply["id"], id);
        Ok(reply)
    }
    pub(super) async fn send(&mut self, id: &str, method: &str, params: Value) -> Result<()> {
        let p = orca_transport::catalog::rpc_request(id, method, &self.token, Some(params));
        self.socket
            .send(Message::text(self.channel.seal_text(&p.to_string())?))
            .await?;
        Ok(())
    }
    pub(super) async fn recv(&mut self) -> Result<Value> {
        let frame = tokio::time::timeout(Duration::from_secs(4), self.socket.next())
            .await?
            .unwrap()?;
        Ok(serde_json::from_str(
            &self.channel.open_text(frame.to_text()?)?,
        )?)
    }
}
