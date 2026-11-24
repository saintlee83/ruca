use anyhow::{Result, ensure};
use http_body_util::{BodyExt, Empty};
use hyper::{Request, body::Bytes, client::conn::http1, header};
use hyper_util::rt::TokioIo;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
    task::JoinSet,
};
use url::Url;

pub(super) struct Response {
    pub status: u16,
    pub mime: String,
    pub location: Option<String>,
    pub body: Vec<u8>,
}
pub(super) async fn get(
    socket: TcpStream,
    url: &Url,
    cert: Option<[u8; 32]>,
    limit: usize,
) -> Result<Response> {
    if url.scheme() == "https" {
        let name = url
            .host_str()
            .unwrap()
            .trim_matches(['[', ']'])
            .to_owned()
            .try_into()?;
        let stream =
            super::tls::connector(cert.ok_or_else(|| anyhow::anyhow!("Missing certificate pin"))?)?
                .connect(name, socket)
                .await?;
        read(stream, url, limit).await
    } else {
        read(socket, url, limit).await
    }
}
async fn read<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    io: S,
    url: &Url,
    limit: usize,
) -> Result<Response> {
    let (mut sender, connection) = http1::Builder::new()
        .max_buf_size(16 * 1024)
        .max_headers(48)
        .handshake(TokioIo::new(io))
        .await?;
    // Dropping the set closes the driver and socket on timeout, early bound, or error.
    let mut driver = JoinSet::new();
    driver.spawn(connection);
    let authority = &url[url::Position::BeforeHost..url::Position::AfterPort];
    let request = Request::get(url.path())
        .header(header::HOST, authority)
        .header(header::CONNECTION, "close")
        .header(header::ACCEPT, "text/html,image/*;q=0.9,*/*;q=0.8")
        .body(Empty::<Bytes>::new())?;
    let response = sender.send_request(request).await?;
    let (parts, mut stream) = response.into_parts();
    let status = parts.status.as_u16();
    let mime = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let location = parts
        .headers
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let mut body = Vec::new();
    if (200..300).contains(&status) {
        ensure!(
            !parts.headers.contains_key(header::CONTENT_ENCODING)
                || parts.headers[header::CONTENT_ENCODING] == "identity",
            "Unsupported content encoding"
        );
        while body.len() < limit {
            let Some(frame) = stream.frame().await else {
                break;
            };
            if let Ok(chunk) = frame?.into_data() {
                body.extend_from_slice(&chunk[..chunk.len().min(limit - body.len())]);
            }
        }
    }
    Ok(Response {
        status,
        mime,
        location,
        body,
    })
}
