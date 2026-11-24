#![cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
use std::{
    io::{Read, Write},
    net::{Shutdown, TcpListener},
    process::{Command, Stdio},
    time::Duration,
};

#[test]
fn real_guest_binary_pumps_binary_frames_and_honors_half_close() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let data = b"\x00\xff websocket\r\n\x80".to_vec();
    let mut child = Command::new(env!("CARGO_BIN_EXE_orca-remote"))
        .args(["wsl-stdio", &listener.local_addr().unwrap().to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(&data).unwrap();
    drop(input);
    let (mut conn, _) = listener.accept().unwrap();
    conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut from_windows = Vec::new();
    conn.read_to_end(&mut from_windows).unwrap();
    assert_eq!(from_windows, data);
    conn.write_all(&data).unwrap();
    conn.shutdown(Shutdown::Write).unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success());
    assert_eq!(result.stdout, data);
}

#[test]
fn guest_binary_refuses_external_socket_and_transport_combinations() {
    let exe = env!("CARGO_BIN_EXE_orca-remote");
    for target in [
        "192.0.2.1:80",
        "example.invalid:443",
        "127.0.0.1:0",
        "::1:80",
    ] {
        let output = Command::new(exe)
            .args(["wsl-stdio", target])
            .output()
            .unwrap();
        assert!(!output.status.success(), "{target}");
        assert!(output.stdout.is_empty());
    }
    for other in ["--ssh=x", "--relay-mobile"] {
        let out = Command::new(exe)
            .args(["--wsl=Ubuntu", other, "status"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
    }
}
