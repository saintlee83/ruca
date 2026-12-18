//! Local HTTP transcripts for service contract tests. Every emitted request is checked by the caller.
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    thread,
};
pub(crate) struct Request {
    pub method: String,
    pub target: String,
    pub headers: String,
    pub payload: Value,
    pub bytes: Vec<u8>,
}
pub(crate) fn serve<T>(
    steps: Vec<(u16, String)>,
    call: impl FnOnce(&str) -> T,
) -> (T, Vec<Request>) {
    serve_raw(
        steps
            .into_iter()
            .map(|(status, s)| (status, vec![], s.into_bytes()))
            .collect(),
        call,
    )
}
pub(crate) type Reply = (u16, Vec<(String, String)>, Vec<u8>);
pub(crate) fn serve_raw<T>(steps: Vec<Reply>, call: impl FnOnce(&str) -> T) -> (T, Vec<Request>) {
    serve_at(|_| steps, call)
}
pub(crate) fn serve_at<T>(
    replies: impl FnOnce(&str) -> Vec<Reply>,
    call: impl FnOnce(&str) -> T,
) -> (T, Vec<Request>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let steps = replies(&format!("http://{addr}"));
    // Keep the port bound until the wakeup connection can no longer reach a different fixture.
    let _binding = listener.try_clone().unwrap();
    let server = thread::spawn(move || {
        let mut requests = Vec::new();
        for (status, response_headers, reply) in steps {
            let (mut stream, _) = listener.accept().unwrap();
            let mut r = BufReader::new(&mut stream);
            let mut line = String::new();
            assert!(
                r.read_line(&mut line).unwrap() > 0,
                "missing expected service request"
            );
            let mut words = line.split_whitespace();
            let method = words.next().unwrap().to_owned();
            let target = words.next().unwrap().to_owned();
            let mut length = 0;
            let mut headers = String::new();
            loop {
                line.clear();
                assert!(r.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                let (k, v) = line.split_once(':').unwrap();
                if k.eq_ignore_ascii_case("content-length") {
                    length = v.trim().parse().unwrap();
                }
                headers.push_str(&line.to_lowercase());
            }
            let mut body = vec![0; length];
            r.read_exact(&mut body).unwrap();
            let payload = if body.is_empty()
                || headers.contains("content-type: multipart/")
                || headers.contains("content-type: application/octet-stream")
            {
                Value::Null
            } else {
                serde_json::from_slice(&body).unwrap()
            };
            requests.push(Request {
                method,
                target,
                headers,
                payload,
                bytes: body,
            });
            write!(
                stream,
                "HTTP/1.1 {status} Response\r\nContent-Length: {}\r\nConnection: close\r\n",
                reply.len()
            )
            .unwrap();
            for (k, v) in response_headers {
                write!(stream, "{k}: {v}\r\n").unwrap();
            }
            stream.write_all(b"\r\n").unwrap();
            stream.write_all(&reply).unwrap();
        }
        requests
    });
    let result = call(&format!("http://{addr}"));
    let _ = TcpStream::connect(addr);
    (result, server.join().unwrap())
}
