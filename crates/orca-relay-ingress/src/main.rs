mod config;
mod proxy;

use std::{
    convert::Infallible,
    sync::{Arc, RwLock},
    time::Duration,
};

use anyhow::Result;
use hyper::{server::conn::http1, service::service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::json;
use tokio::{
    net::TcpListener,
    sync::watch,
    time::{interval, sleep, timeout},
};
use tokio_rustls::{TlsAcceptor, rustls::ServerConfig};

use config::Config;
use proxy::Proxy;

fn server() -> http1::Builder {
    let mut builder = http1::Builder::new();
    builder
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(65))
        .max_buf_size(16384);
    builder
}

async fn serve_public(
    listener: TcpListener,
    proxy: Arc<Proxy>,
    tls: Arc<RwLock<Arc<ServerConfig>>>,
    stop: watch::Receiver<bool>,
) -> Result<()> {
    loop {
        let (stream, peer) = listener.accept().await?;
        let socket = socket2::SockRef::from(&stream);
        let keepalive = socket2::TcpKeepalive::new().with_time(Duration::from_secs(30));
        if stream.set_nodelay(true).is_err() || socket.set_tcp_keepalive(&keepalive).is_err() {
            continue;
        }
        let accept = TlsAcceptor::from(tls.read().unwrap().clone());
        let proxy = proxy.clone();
        let mut stop = stop.clone();
        tokio::spawn(async move {
            let Ok(Ok(tls)) = timeout(Duration::from_secs(15), accept.accept(stream)).await else {
                return;
            };
            let service = service_fn(move |req| {
                let proxy = proxy.clone();
                async move { Ok::<_, Infallible>(proxy.forward(req, peer.ip()).await) }
            });
            let conn = server()
                .serve_connection(TokioIo::new(tls), service)
                .with_upgrades();
            tokio::pin!(conn);
            tokio::select! {
                _ = &mut conn => {},
                _ = stop.changed() => {
                    conn.as_mut().graceful_shutdown();
                    let _ = conn.await;
                },
            }
        });
    }
}

async fn serve_health(listener: TcpListener, proxy: Arc<Proxy>) -> Result<()> {
    loop {
        let (stream, _) = listener.accept().await?;
        let proxy = proxy.clone();
        tokio::spawn(async move {
            let service = service_fn(move |req: hyper::Request<_>| {
                std::future::ready(Ok::<_, Infallible>(proxy.health(req.uri())))
            });
            let _ = server()
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let config = Config::read()?;
    let tls = Arc::new(RwLock::new(Arc::new(config.server_tls()?)));
    let public = TcpListener::bind((&*config.public_addr.0, config.public_addr.1)).await?;
    let health = TcpListener::bind((&*config.health_addr.0, config.health_addr.1)).await?;
    let port = public.local_addr()?.port();
    let health_port = health.local_addr()?.port();
    let proxy = Proxy::new(config)?;
    let (stop, receiver) = watch::channel(false);
    let mut public_task = tokio::spawn(serve_public(public, proxy.clone(), tls.clone(), receiver));
    let mut health_task = tokio::spawn(serve_health(health, proxy.clone()));

    #[cfg(unix)]
    let (mut hup, mut term) = {
        use tokio::signal::unix::{SignalKind, signal};
        (
            signal(SignalKind::hangup())?,
            signal(SignalKind::terminate())?,
        )
    };
    let terminate = async {
        #[cfg(unix)]
        tokio::select! { _ = term.recv() => (), _ = tokio::signal::ctrl_c() => () }
        #[cfg(not(unix))]
        tokio::signal::ctrl_c().await?;
        Ok::<_, std::io::Error>(())
    };
    tokio::pin!(terminate);
    let mut timer = interval(Duration::from_secs(60));
    timer.tick().await;
    println!(
        "{}",
        json!({"event":"listening","name":proxy.config.name,"port":port,"healthPort":health_port})
    );
    loop {
        let reload = async {
            #[cfg(unix)]
            hup.recv().await;
            #[cfg(not(unix))]
            std::future::pending::<()>().await;
        };
        tokio::select! {
            result = &mut terminate => { result?; break; }
            result = &mut public_task => return result?,
            result = &mut health_task => return result?,
            _ = reload => {
                let event = match proxy.config.server_tls() {
                    Ok(new) => { *tls.write().unwrap() = Arc::new(new); "tls_reloaded" },
                    Err(_) => "tls_reload_failed",
                };
                println!("{}",json!({"event":event}));
            }
            _ = timer.tick() => {
                let mut stats = serde_json::to_value(&*proxy.stats.lock().unwrap())?;
                stats["event"] = "stats".into();
                println!("{stats}");
            }
        }
    }
    {
        let mut stats = proxy.stats.lock().unwrap();
        stats.draining = true;
        println!("{}", json!({"event":"drain_start","tunnels":stats.tunnels}));
    }
    sleep(proxy.config.drain_delay).await;
    public_task.abort();
    let _ = public_task.await;
    stop.send_replace(true);
    let _ = timeout(proxy.config.drain, async {
        while proxy.stats.lock().unwrap().tunnels != 0 {
            proxy.closed.notified().await;
        }
    })
    .await;
    println!(
        "{}",
        json!({"event":"drain_done","cut":proxy.stats.lock().unwrap().tunnels})
    );
    Ok(())
}
