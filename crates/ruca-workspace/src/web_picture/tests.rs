//! No test leaves this computer: names and other hosts are only ever refused.
use super::*;
use std::{
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    sync::mpsc,
};

/// This computer and plain HTTP, which the real rules refuse.
const LOCAL: Rules = Rules {
    scheme: "http",
    reachable: |ip| ip.is_loopback(),
    time: Duration::from_secs(60),
};

/// Answers each request by its path. Gives the address and the heads of the requests.
fn server(
    answer: impl Fn(&str, &mut TcpStream) -> io::Result<()> + Send + 'static,
) -> (String, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (heads, asked) = mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut head = String::new();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            while reader.read_line(&mut head).is_ok_and(|read| read > 2) {}
            if head.is_empty() {
                continue;
            }
            let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
            if heads.send(head).is_err() {
                return;
            }
            // The client may have had enough before the end.
            let _ = answer(&path, &mut stream);
        }
    });
    (address, asked)
}

fn reply(stream: &mut TcpStream, status: &str, headers: &str, body: &[u8]) -> io::Result<()> {
    let length = body.len();
    write!(
        stream,
        "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {length}\r\n{headers}\r\n"
    )?;
    stream.write_all(body)
}

fn why(result: io::Result<Vec<u8>>) -> String {
    result.expect_err("a refusal").to_string()
}

#[test]
fn a_request_names_nobody_and_follows_a_few_redirects() {
    let (address, asked) = server(|path, stream| match path {
        "/a" => reply(
            stream,
            "302 Found",
            "Set-Cookie: id=1\r\nLocation: b?c\r\n",
            b"",
        ),
        "/b?c" => reply(stream, "200 OK", "Content-Type: text/plain\r\n", b"bytes"),
        _ => reply(stream, "302 Found", "Location: /round\r\n", b""),
    });
    // By name first, so the address comes from the lookup.
    let named = address.replace("127.0.0.1", "localhost");
    assert_eq!(fetch_by(&format!("{named}/a"), LOCAL).unwrap(), b"bytes");
    let heads: Vec<_> = asked.try_iter().collect();
    assert_eq!(heads.len(), 2);
    for head in heads {
        let head = head.to_lowercase();
        let mut names: Vec<_> = head
            .lines()
            .skip(1)
            .filter_map(|line| line.split_once(':'))
            .map(|(name, _)| name)
            .collect();
        names.sort_unstable();
        // No cookie, no referrer, no authorization, no language.
        assert_eq!(names, ["accept", "host", "user-agent"], "{head}");
        assert!(head.contains("user-agent: ruca\r\n"), "{head}");
    }
    assert_eq!(
        why(fetch_by(&format!("{address}/round"), LOCAL)),
        "It was moved too many times."
    );
    assert_eq!(asked.try_iter().count(), MAX_REDIRECTS + 1);
}

#[test]
fn a_redirect_is_checked_as_the_first_address_is() {
    let (address, asked) = server(|path, stream| {
        let to = match path {
            "/file" => "file:///etc/passwd",
            "/tls" => "https://127.0.0.1/",
            "/name" => "http://user:secret@127.0.0.1/",
            "/net" => "http://192.168.0.1/admin",
            _ => "http://[::ffff:10.0.0.1]/",
        };
        reply(stream, "301 Moved", &format!("Location: {to}\r\n"), b"")
    });
    for (path, refusal) in [
        ("file", "Only https addresses are loaded."),
        ("tls", "Only https addresses are loaded."),
        ("name", "Its address holds a sign-in."),
        ("net", NOT_PUBLIC),
        ("mapped", NOT_PUBLIC),
    ] {
        let began = Instant::now();
        assert_eq!(why(fetch_by(&format!("{address}/{path}"), LOCAL)), refusal);
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "{path} was asked for"
        );
        assert_eq!(asked.try_iter().count(), 1);
    }
}

#[test]
fn the_real_rules_refuse_this_computer_however_it_is_written() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    for host in [
        "127.0.0.1",
        "127.1",
        "2130706433",
        "0x7f.0.0.1",
        "0.0.0.0",
        "127.0.0.1.",
        "１２７.0.0.1",
        "[::1]",
        "[::]",
        "[::ffff:127.0.0.1]",
        "[64:ff9b::7f00:1]",
        "[2002:7f00:1::]",
        // A name, whose address is only known once it is looked up.
        "localhost",
    ] {
        assert_eq!(
            why(fetch(&format!("https://{host}:{port}/a.png"))),
            NOT_PUBLIC,
            "{host}"
        );
    }
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    for (address, refusal) in [
        (
            "http://example.com/a.png",
            "Only https addresses are loaded.",
        ),
        (
            "https://me@example.com/a.png",
            "Its address holds a sign-in.",
        ),
        ("a.png", "Its address is not valid."),
    ] {
        assert_eq!(why(fetch(address)), refusal);
    }
}

#[test]
fn only_addresses_of_the_public_internet_are_public() {
    for (address, expected) in [
        ("8.8.8.8", true),
        ("100.63.255.255", true),
        ("100.64.0.1", false),
        ("100.128.0.1", true),
        ("168.63.129.16", false),
        ("169.254.169.254", false),
        ("172.15.0.1", true),
        ("172.31.0.1", false),
        ("192.0.0.8", false),
        ("192.0.1.1", true),
        ("198.18.0.1", false),
        ("203.0.113.9", false),
        ("224.0.0.1", false),
        ("255.255.255.255", false),
        ("2606:4700::1111", true),
        ("2001:4860:4860::8888", true),
        ("2001::1", false),
        ("2001:db8::1", false),
        ("fc00::1", false),
        ("fd00:ec2::254", false),
        ("fe80::1", false),
        ("fec0::1", false),
        ("ff02::1", false),
        ("::8.8.8.8", false),
        ("::ffff:8.8.8.8", true),
        ("::ffff:192.168.1.1", false),
        ("64:ff9b::808:808", true),
        ("64:ff9b::a00:1", false),
        ("64:ff9b:1::808:808", false),
    ] {
        assert_eq!(public(address.parse().unwrap()), expected, "{address}");
    }
}

#[test]
fn size_and_time_have_a_limit_and_a_refusal_says_why() {
    let (address, asked) = server(|path, stream| match path {
        "/gone" => reply(stream, "404 Not Found", "", b""),
        "/broken" => reply(stream, "500 Oops", "", b""),
        "/named" => {
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                MAX_BYTES + 1
            )
        }
        "/most" => reply(stream, "200 OK", "", &vec![1; MAX_BYTES as usize]),
        "/more" => {
            // Its length is not told before.
            stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")?;
            loop {
                stream.write_all(&[1; 64 * 1024])?;
            }
        }
        _ => {
            stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")?;
            loop {
                stream.write_all(b"a")?;
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    });
    let ask = |path: &str, rules| fetch_by(&format!("{address}/{path}"), rules);
    assert!(why(ask("gone", LOCAL)).contains("needs a sign-in"));
    assert_eq!(
        why(ask("broken", LOCAL)),
        "The server answered with HTTP 500."
    );
    assert_eq!(why(ask("named", LOCAL)), "It is larger than 10 MB.");
    assert_eq!(ask("most", LOCAL).unwrap().len() as u64, MAX_BYTES);
    assert_eq!(why(ask("more", LOCAL)), "It is larger than 10 MB.");
    let short = Rules {
        time: Duration::from_secs(1),
        ..LOCAL
    };
    let began = Instant::now();
    assert_eq!(why(ask("drip", short)), SLOW);
    assert!(began.elapsed() < Duration::from_secs(20));
    drop(asked);
}

#[test]
fn only_a_known_schema_is_requested_and_no_redirect_is_followed() {
    let file = Schema::named("package.json").unwrap();
    assert_eq!(file.address(), "https://www.schemastore.org/package.json");
    assert_eq!(
        Schema::named("https://json.schemastore.org/package.json"),
        Some(file)
    );
    for name in [
        "http://www.schemastore.org/package.json",
        "https://other.example/package.json",
        "package.json?private",
        "package.json#private",
        "https://www.schemastore.org/not-a-schema",
    ] {
        assert!(Schema::named(name).is_none());
    }
    let (url, asked) = server(|_, stream| reply(stream, "302 Found", "Location: /other\r\n", b""));
    assert_eq!(
        why(request(&url, LOCAL, Kind::Schema)),
        "The schema moved to another address."
    );
    let heads: Vec<_> = asked.try_iter().collect();
    assert_eq!(heads.len(), 1);
    assert!(heads[0].contains("application/schema+json"));
}

#[test]
fn previews_read_only_the_start_of_html_and_never_follow_links() {
    let (base, heads) = server(|path, s| match path {
        "/large" => reply(
            s,
            "200 OK",
            "Content-Type: text/html; charset=UTF-8\r\n",
            &vec![b'x'; 100_000],
        ),
        "/go" => reply(s, "301 Moved", "Location: /large\r\n", b""),
        _ => reply(s, "200 OK", "Content-Type: image/png\r\n", b"<html>"),
    });
    let get = |path: &str| request(&format!("{base}/{path}"), LOCAL, Kind::Page);
    assert_eq!(get("large").unwrap().len(), 64 * 1024);
    assert!(get("image").is_err());
    assert!(get("go").is_err());
    assert_eq!(heads.try_iter().count(), 3);
    assert!(page_head("https://127.0.0.1/").is_err());
    assert!(page_head("https://example.com/?token=a").is_err());
}
