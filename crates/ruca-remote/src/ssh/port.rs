//! Owner-requested port forwarding. Ruca binds one loopback listener and
//! uses OpenSSH's stdio connection for each client. No remote shell is
//! started and no other forwards from the SSH configuration are enabled.
use std::{
    io,
    net::{Ipv4Addr, SocketAddrV4},
    path::PathBuf,
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncWriteExt, copy},
    net::{TcpListener, TcpStream},
    process::Command,
    sync::{oneshot, watch},
    task::JoinSet,
};

const CLIENTS: usize = 16;
const FAILED: &str = "The SSH connection failed. Check the SSH host key, login and remote service.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Forward {
    destination: String,
    local: u16,
    remote: u16,
}

#[derive(Default, Clone, Copy, PartialEq)]
pub struct Status {
    pub listening: bool,
    pub connections: usize,
    pub failed: bool,
}

impl Forward {
    /// Only an explicit address and two TCP ports. The local side never
    /// needs permission to bind a privileged port.
    pub fn new(destination: &str, local: u16, remote: u16) -> io::Result<Self> {
        let destination = destination.trim();
        if super::registered_address(destination).is_none()
            || destination.matches('@').count() > 1
            || destination.starts_with('@')
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Enter an SSH alias, user@host or ssh://user@host:port.",
            ));
        }
        if local < 1024 || remote == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Choose a local port from 1024 to 65535 and a remote port from 1 to 65535.",
            ));
        }
        Ok(Self {
            destination: destination.into(),
            local,
            remote,
        })
    }

    pub fn local(&self) -> u16 {
        self.local
    }
    pub fn address(&self) -> String {
        format!("http://127.0.0.1:{}", self.local)
    }
    pub fn target(&self) -> String {
        format!("{} · 127.0.0.1:{}", self.destination, self.remote)
    }

    fn command(&self) -> io::Result<Command> {
        let (configured, alias) = super::command(&self.destination).map_err(io::Error::other)?;
        // A project may have a program named ssh on its PATH.
        let mut ssh = Command::new(system_ssh()?);
        ssh.args(configured.as_std().get_args());
        ssh.args([
            "-x",
            "-o",
            "ClearAllForwardings=yes",
            "-o",
            "RemoteCommand=none",
            "-o",
            "ConnectTimeout=15",
            "-o",
            "UpdateHostKeys=no",
            "-o",
            "ExitOnForwardFailure=yes",
            "-W",
            &format!("127.0.0.1:{}", self.remote),
            "--",
            &alias,
        ]);
        ssh.env("SSH_ASKPASS_REQUIRE", "never");
        #[cfg(windows)]
        ssh.creation_flags(0x08000000);
        Ok(ssh)
    }

    /// A new client gets its own SSH process. Closing the listener stops
    /// existing streams as well. No credentials or SSH output enter the UI.
    pub async fn run(
        self,
        stop: oneshot::Receiver<()>,
        status: impl FnMut(Status),
    ) -> io::Result<()> {
        if !system_ssh()?.is_file() {
            return Err(io::Error::other("Install the system OpenSSH client first."));
        }
        let listener =
            TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, self.local)).await?;
        serve(listener, stop, status, move || self.command()).await
    }
}

#[cfg(unix)]
fn system_ssh() -> io::Result<PathBuf> {
    Ok(PathBuf::from("/usr/bin/ssh"))
}

#[cfg(windows)]
fn system_ssh() -> io::Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut path = vec![0u16; 32768];
    // SAFETY: path has exactly the advertised capacity. The returned length
    // excludes the terminator only when the buffer is large enough.
    let n = unsafe { GetSystemDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
    if n == 0 || n >= path.len() {
        return Err(io::Error::other("Could not locate Windows OpenSSH."));
    }
    let dir = PathBuf::from(std::ffi::OsString::from_wide(&path[..n]));
    Ok(dir.join("OpenSSH/ssh.exe"))
}

async fn serve(
    listener: TcpListener,
    mut stop: oneshot::Receiver<()>,
    mut notify: impl FnMut(Status),
    command: impl Fn() -> io::Result<Command>,
) -> io::Result<()> {
    let (end, ending) = watch::channel(());
    let mut clients = JoinSet::new();
    let mut status = Status {
        listening: true,
        ..Default::default()
    };
    let result = loop {
        status.connections = clients.len();
        notify(status);
        tokio::select! {
            biased;
            _ = &mut stop => break Ok(()),
            Some(done) = clients.join_next(), if !clients.is_empty() => {
                status.failed = !matches!(done, Ok(Ok(())));
            }
            next = listener.accept(), if clients.len() < CLIENTS => {
                let (stream, addr) = match next {
                    Ok(connection) => connection,
                    Err(e) => break Err(e),
                };
                if !addr.ip().is_loopback() {
                    continue;
                }
                let ssh = match command() {
                    Ok(cmd) => cmd,
                    Err(e) => break Err(e),
                };
                clients.spawn(relay(stream, ssh, ending.clone()));
            }
        }
    };
    drop(listener);
    drop(end);
    while clients.join_next().await.is_some() {}
    result
}

async fn relay(
    mut stream: TcpStream,
    mut ssh: Command,
    mut stop: watch::Receiver<()>,
) -> io::Result<()> {
    if stop.has_changed().is_err() {
        return Ok(());
    }
    let mut child = ssh
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut input = child.stdin.take().ok_or_else(|| io::Error::other(FAILED))?;
    let mut output = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other(FAILED))?;
    let (mut incoming, mut outgoing) = stream.split();
    let upload = async move {
        copy(&mut incoming, &mut input).await?;
        input.shutdown().await
    };
    let download = async move {
        copy(&mut output, &mut outgoing).await?;
        outgoing.shutdown().await
    };
    // A local client can keep its write half open after a failed login.
    // Once OpenSSH closes stdout, release its slot regardless. A client
    // half-close, however, must still let the remote reply drain.
    let transfer = async {
        tokio::pin!(download);
        tokio::select! {
            r = &mut download => r,
            r = upload => {
                r?;
                download.await
            }
        }
    };
    let result = tokio::select! {
        biased;
        _ = stop.changed() => None,
        r = transfer => Some(r),
    };
    if let Some(Ok(_)) = result
        && let Ok(status) = tokio::time::timeout(Duration::from_secs(1), child.wait()).await
    {
        return if status?.success() {
            Ok(())
        } else {
            Err(io::Error::other(FAILED))
        };
    }
    let _ = child.kill().await;
    if result.is_none() {
        Ok(())
    } else {
        Err(io::Error::other(FAILED))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_ends_are_fixed_loopback_and_the_address_is_one_argument() -> io::Result<()> {
        for name in [
            "-o",
            "bad host",
            "user@host -t",
            "ssh://user:password@host",
            "@host",
            "u@a@b",
            "ssh://host/command",
        ] {
            assert!(Forward::new(name, 8080, 80).is_err(), "{name}");
        }
        assert!(Forward::new("dev", 80, 8080).is_err());
        assert!(Forward::new("dev", 8080, 0).is_err());
        let f = Forward::new("ssh://developer@example.invalid:2222", 8080, 80)?;
        assert_eq!(f.address(), "http://127.0.0.1:8080");
        let command = f.command()?;
        let args = command
            .as_std()
            .get_args()
            .map(|s| s.to_str().unwrap())
            .collect::<Vec<_>>();
        assert!(args.starts_with(&["-p", "2222"]));
        assert!(args.ends_with(&["-W", "127.0.0.1:80", "--", "developer@example.invalid"]));
        for option in [
            "ForwardAgent=no",
            "BatchMode=yes",
            "PermitLocalCommand=no",
            "ClearAllForwardings=yes",
            "StrictHostKeyChecking=yes",
        ] {
            assert!(args.contains(&option), "{args:?}");
        }
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_child_does_not_need_the_local_client_to_close() -> io::Result<()> {
        use tokio::io::AsyncReadExt;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let at = listener.local_addr()?;
        let (stop, rx) = oneshot::channel();
        let (sent, mut heard) = tokio::sync::mpsc::channel(8);
        let worker = tokio::spawn(serve(
            listener,
            rx,
            move |status| {
                let _ = sent.try_send(status);
            },
            || Ok(Command::new("/usr/bin/false")),
        ));
        let mut stream = TcpStream::connect(at).await?;
        let failed = async {
            while let Some(report) = heard.recv().await {
                if report.failed && report.connections == 0 {
                    return true;
                }
            }
            false
        };
        assert!(tokio::time::timeout(Duration::from_secs(15), failed).await?);
        assert_eq!(stream.read(&mut [0; 1]).await?, 0);
        stop.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(15), worker).await???;
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stop_ends_an_open_stream_and_releases_the_port() -> io::Result<()> {
        use tokio::io::AsyncReadExt;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let at = listener.local_addr()?;
        let (stop, rx) = oneshot::channel();
        let worker = tokio::spawn(serve(listener, rx, |_| {}, || Ok(Command::new("/bin/cat"))));
        let mut stream = TcpStream::connect(at).await?;
        stream.write_all(b"test").await?;
        let mut reply = [0; 4];
        tokio::time::timeout(Duration::from_secs(15), stream.read_exact(&mut reply)).await??;
        assert_eq!(&reply, b"test");
        stop.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(15), worker).await???;
        let eof = tokio::time::timeout(Duration::from_secs(15), stream.read(&mut reply)).await??;
        assert_eq!(eof, 0);
        // A concurrent test can briefly hold a copy of the listening socket
        // between fork and exec. Require a real bind to this same address
        // while the client is still open, and still fail on a leaked listener.
        let rebind = async {
            loop {
                match TcpListener::bind(at).await {
                    Err(e) if e.kind() == io::ErrorKind::AddrInUse => {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    result => return result,
                }
            }
        };
        let again = tokio::time::timeout(Duration::from_secs(2), rebind).await??;
        assert_eq!(again.local_addr()?, at);
        drop(stream);
        Ok(())
    }
}
