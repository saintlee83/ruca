//! Orca paired E2EE v2. Each socket starts a fresh handshake. The caller
//! owns WebSocket limits, credential storage, timeouts and the device-token
//! exchange (e2ee_auth / e2ee_authenticated) before allowing any RPC.
use crate::{BINARY_LIMIT, TEXT_LIMIT, invalid};
use base64::{Engine, engine::general_purpose::STANDARD};
pub use libsodium_rs::crypto_box::KeyPair;
use libsodium_rs::{
    crypto_box, crypto_hash::sha256, crypto_kdf::hkdf, crypto_secretbox as secretbox, ensure_init,
    random, utils,
};
use serde_json::{Value, json};
use std::io;
use zeroize::Zeroizing;

#[derive(Clone, Copy)]
pub enum Transport<'a> {
    Direct,
    Relay(&'a str),
}

impl Transport<'_> {
    fn context(self) -> io::Result<Value> {
        let mut context = json!({"protocol":"orca-mobile-e2ee","initiator":"mobile","responder":"desktop","transport":"direct"});
        if let Self::Relay(host) = self {
            if host.len() != 16
                || !host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            {
                return Err(invalid("invalid relay host ID"));
            }
            context["transport"] = json!("relay");
            context["relayHostId"] = json!(host);
        }
        Ok(context)
    }
}

struct Handshake {
    context: Value,
    client_key: [u8; 32],
    client_nonce: [u8; 32],
    desktop_key: [u8; 32],
}

fn nonce() -> [u8; 32] {
    let mut bytes = [0; 32];
    random::fill_bytes(&mut bytes);
    bytes
}

fn read_key(message: &Value, name: &str) -> io::Result<[u8; 32]> {
    let s = message[name]
        .as_str()
        .filter(|s| s.len() == 44)
        .ok_or_else(|| invalid("expected a 32-byte base64 field"))?;
    STANDARD
        .decode(s)
        .ok()
        .and_then(|v| v.try_into().ok())
        .ok_or_else(|| invalid("invalid 32-byte base64 field"))
}

impl Handshake {
    fn hello(&self) -> Value {
        json!({"type":"e2ee_hello","v":2,"clientPublicKeyB64":STANDARD.encode(self.client_key),
            "clientNonceB64":STANDARD.encode(self.client_nonce),"capabilities":{"framing":[2],"payloadKinds":["text","binary"]},"context":self.context})
    }

    fn ready(&self, desktop_nonce: &[u8; 32]) -> Value {
        json!({"type":"e2ee_ready","v":2,"desktopPublicKeyB64":STANDARD.encode(self.desktop_key),
            "clientNonceB64":STANDARD.encode(self.client_nonce),"desktopNonceB64":STANDARD.encode(desktop_nonce),
            "selection":{"framing":2,"payloadKinds":["text","binary"]},"context":self.context})
    }

    fn transcript(&self, desktop_nonce: &[u8; 32]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut field = |name: &str, data: &[u8]| {
            for value in [name.as_bytes(), data] {
                bytes.extend_from_slice(&(value.len() as u32).to_be_bytes());
                bytes.extend_from_slice(value);
            }
        };
        field("domain", b"orca-mobile-e2ee/v2/transcript");
        let version = 2u32.to_be_bytes();
        let kinds = b"\0\0\0\x02\0\0\0\x04text\0\0\0\x06binary";
        for (prefix, msg) in [
            ("mobile-to-desktop", "e2ee_hello"),
            ("desktop-to-mobile", "e2ee_ready"),
        ] {
            let mut emit = |name: &str, data: &[u8]| field(&format!("{prefix}.{name}"), data);
            emit("type", msg.as_bytes());
            emit("version", &version);
            if msg == "e2ee_hello" {
                emit("client-public-key", &self.client_key);
                emit("client-nonce", &self.client_nonce);
                emit("capabilities.framing", b"\0\0\0\x01\0\0\0\x02");
                emit("capabilities.payload-kinds", kinds);
            } else {
                emit("desktop-public-key", &self.desktop_key);
                emit("client-nonce-echo", &self.client_nonce);
                emit("desktop-nonce", desktop_nonce);
                emit("selection.framing", &version);
                emit("selection.payload-kinds", kinds);
            }
            for key in ["protocol", "initiator", "responder", "transport"] {
                emit(
                    &format!("context.{key}"),
                    self.context[key].as_str().unwrap().as_bytes(),
                );
            }
            emit(
                "context.relay-host-id",
                self.context["relayHostId"]
                    .as_str()
                    .unwrap_or("")
                    .as_bytes(),
            );
        }
        bytes
    }

    fn schedule(&self, desktop_nonce: &[u8; 32], shared: &[u8; 32]) -> io::Result<Keys> {
        let transcript_hash = sha256::hash(&self.transcript(desktop_nonce));
        let salt = sha256::hash(
            &[
                b"orca-mobile-e2ee/v2/salt\0".as_slice(),
                &self.client_nonce,
                desktop_nonce,
            ]
            .concat(),
        );
        let info = [
            b"orca-mobile-e2ee/v2/session\0".as_slice(),
            &transcript_hash,
        ]
        .concat();
        let prk = hkdf::sha256::extract(Some(&salt), shared).map_err(io::Error::other)?;
        let out =
            Zeroizing::new(hkdf::sha256::expand(96, Some(&info), &prk).map_err(io::Error::other)?);
        Ok(Keys {
            mobile_to_desktop: secretbox::Key::from_bytes(&out[..32]).map_err(io::Error::other)?,
            desktop_to_mobile: secretbox::Key::from_bytes(&out[32..64])
                .map_err(io::Error::other)?,
            session_id: out[64..].try_into().unwrap(),
            transcript_hash,
        })
    }
}

pub struct ClientHandshake {
    handshake: Handshake,
    secret: crypto_box::SecretKey,
}

impl ClientHandshake {
    pub fn start(pinned_desktop_key: [u8; 32], transport: Transport<'_>) -> io::Result<Self> {
        ensure_init().map_err(io::Error::other)?;
        let context = transport.context()?;
        let keypair = KeyPair::generate();
        Ok(Self {
            handshake: Handshake {
                context,
                client_key: *keypair.public_key.as_bytes(),
                client_nonce: nonce(),
                desktop_key: pinned_desktop_key,
            },
            secret: keypair.secret_key,
        })
    }

    pub fn hello(&self) -> Value {
        self.handshake.hello()
    }

    pub fn accept_ready(self, message: &Value) -> io::Result<Session> {
        let h = self.handshake;
        let desktop_nonce = read_key(message, "desktopNonceB64")?;
        if *message != h.ready(&desktop_nonce) {
            return Err(invalid("ready does not match the pinned desktop and hello"));
        }
        let peer = crypto_box::PublicKey::from_bytes(&h.desktop_key).map_err(io::Error::other)?;
        let shared = crypto_box::beforenm(&peer, &self.secret).map_err(io::Error::other)?;
        Ok(Session::new(
            h.schedule(&desktop_nonce, shared.as_bytes())?,
            Direction::ToDesktop,
        ))
    }
}

/// Validate an incoming hello against the listener's actual transport and generate the ready response.
pub fn accept_hello(
    message: &Value,
    identity: &KeyPair,
    transport: Transport<'_>,
) -> io::Result<(Value, Session)> {
    ensure_init().map_err(io::Error::other)?;
    let h = Handshake {
        context: transport.context()?,
        client_key: read_key(message, "clientPublicKeyB64")?,
        client_nonce: read_key(message, "clientNonceB64")?,
        desktop_key: *identity.public_key.as_bytes(),
    };
    if *message != h.hello() {
        return Err(invalid("invalid hello or transport mismatch"));
    }
    let desktop_nonce = nonce();
    let peer = crypto_box::PublicKey::from_bytes(&h.client_key).map_err(io::Error::other)?;
    let shared = crypto_box::beforenm(&peer, &identity.secret_key).map_err(io::Error::other)?;
    let session = Session::new(
        h.schedule(&desktop_nonce, shared.as_bytes())?,
        Direction::ToMobile,
    );
    Ok((h.ready(&desktop_nonce), session))
}

struct Keys {
    mobile_to_desktop: secretbox::Key,
    desktop_to_mobile: secretbox::Key,
    session_id: [u8; 32],
    transcript_hash: [u8; 32],
}

#[derive(Clone, Copy)]
enum Direction {
    ToDesktop = 0,
    ToMobile = 1,
}

#[derive(Clone, Copy)]
enum Kind {
    Text = 0,
    Binary = 1,
}

const HEADER: usize = 42;
const OVERHEAD: usize = 24 + secretbox::MACBYTES + HEADER;

struct Channel {
    key: secretbox::Key,
    direction: Direction,
    counter: Option<u64>,
}

impl Channel {
    fn prefixes(
        &self,
        session_id: &[u8; 32],
        kind: Kind,
    ) -> io::Result<(secretbox::Nonce, [u8; HEADER], u64)> {
        let counter = self
            .counter
            .ok_or_else(|| invalid("E2EE counter exhausted"))?;
        let mut nonce = [0; 24];
        nonce[..12].copy_from_slice(&session_id[..12]);
        nonce[12..16].copy_from_slice(&[2, self.direction as u8, kind as u8, 0]);
        nonce[16..].copy_from_slice(&counter.to_be_bytes());
        let mut header = [0; HEADER];
        header[..32].copy_from_slice(session_id);
        header[32..34].copy_from_slice(&[self.direction as u8, kind as u8]);
        header[34..].copy_from_slice(&counter.to_be_bytes());
        Ok((secretbox::Nonce::from_bytes(nonce), header, counter))
    }
}

pub struct Session {
    session_id: [u8; 32],
    transcript_hash: [u8; 32],
    send: Channel,
    receive: Channel,
}

impl Session {
    fn new(keys: Keys, outbound: Direction) -> Self {
        let to_desktop = Channel {
            key: keys.mobile_to_desktop,
            direction: Direction::ToDesktop,
            counter: Some(0),
        };
        let to_mobile = Channel {
            key: keys.desktop_to_mobile,
            direction: Direction::ToMobile,
            counter: Some(0),
        };
        let (send, receive) = match outbound {
            Direction::ToDesktop => (to_desktop, to_mobile),
            Direction::ToMobile => (to_mobile, to_desktop),
        };
        Self {
            session_id: keys.session_id,
            transcript_hash: keys.transcript_hash,
            send,
            receive,
        }
    }

    pub fn transcript_hash_base64(&self) -> String {
        STANDARD.encode(self.transcript_hash)
    }

    pub fn seal_token_auth(&mut self, token: &str, cli: bool) -> io::Result<String> {
        let mut auth = json!({"type":"e2ee_auth","v":2,"transcriptHashB64":self.transcript_hash_base64(),"deviceToken":token});
        if cli {
            auth["clientCapabilities"] = json!([
                "caller.orca-cli.v1",
                crate::catalog::SEARCH_QUALIFIED_REFS,
                crate::catalog::SEARCH_CANONICAL_REFS,
                crate::catalog::GIT_REVERT_CONFLICT
            ]);
        }
        self.seal_text(&Zeroizing::new(auth.to_string()))
    }

    pub fn accept_token_auth(&mut self, encrypted: &str) -> io::Result<()> {
        let response: Value = serde_json::from_str(&self.open_text(encrypted)?)?;
        if response
            != json!({"type":"e2ee_authenticated","v":2,"transcriptHashB64":self.transcript_hash_base64()})
        {
            return Err(invalid("Host refused the runtime credential or capability"));
        }
        Ok(())
    }

    pub fn seal_text(&mut self, payload: &str) -> io::Result<String> {
        Ok(STANDARD.encode(self.seal(Kind::Text, payload.as_bytes())?))
    }
    pub fn seal_binary(&mut self, payload: &[u8]) -> io::Result<Vec<u8>> {
        self.seal(Kind::Binary, payload)
    }
    pub fn open_text(&mut self, text: &str) -> io::Result<String> {
        if text.len() > (TEXT_LIMIT + OVERHEAD).div_ceil(3) * 4 {
            return Err(invalid("E2EE text frame too large"));
        }
        let frame = STANDARD
            .decode(text)
            .map_err(|_| invalid("invalid padded base64 text frame"))?;
        let payload = self.open(Kind::Text, &frame)?;
        Ok(
            String::from_utf8_lossy(payload.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&payload))
                .into_owned(),
        )
    }
    pub fn open_binary(&mut self, frame: &[u8]) -> io::Result<Vec<u8>> {
        self.open(Kind::Binary, frame)
    }

    fn seal(&mut self, kind: Kind, payload: &[u8]) -> io::Result<Vec<u8>> {
        let limit = match kind {
            Kind::Text => TEXT_LIMIT,
            Kind::Binary => BINARY_LIMIT,
        };
        if payload.len() > limit {
            return Err(invalid("E2EE payload too large"));
        }
        let (nonce, header, counter) = self.send.prefixes(&self.session_id, kind)?;
        let plaintext = Zeroizing::new([header.as_slice(), payload].concat());
        let box_bytes = secretbox::seal(&plaintext, &nonce, &self.send.key);
        let mut frame = Vec::with_capacity(24 + box_bytes.len());
        frame.extend_from_slice(nonce.as_bytes());
        frame.extend_from_slice(&box_bytes);
        self.send.counter = counter.checked_add(1);
        Ok(frame)
    }
    fn open(&mut self, kind: Kind, frame: &[u8]) -> io::Result<Vec<u8>> {
        let limit = match kind {
            Kind::Text => TEXT_LIMIT,
            Kind::Binary => BINARY_LIMIT,
        };
        if !(OVERHEAD..=limit + OVERHEAD).contains(&frame.len()) {
            return Err(invalid("invalid E2EE frame length"));
        }
        let (nonce, header, counter) = self.receive.prefixes(&self.session_id, kind)?;
        if frame[..24] != nonce.as_bytes()[..] {
            return Err(invalid("unexpected E2EE nonce"));
        }
        let mut plaintext = secretbox::open(&frame[24..], &nonce, &self.receive.key)
            .map_err(|_| invalid("E2EE frame authentication failed"))?;
        if !utils::memcmp(&plaintext[..HEADER], &header) {
            return Err(invalid("E2EE header mismatch"));
        }
        self.receive.counter = counter.checked_add(1);
        plaintext.drain(..HEADER);
        Ok(plaintext)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upstream_relay_transcript_and_key_schedule_vector() {
        ensure_init().unwrap();
        let handshake = Handshake {
            context: Transport::Relay("AbCdEf0123_-xyZ9").context().unwrap(),
            client_key: [1; 32],
            client_nonce: [2; 32],
            desktop_key: [3; 32],
        };
        let keys = handshake.schedule(&[4; 32], &[5; 32]).unwrap();
        assert_eq!(handshake.transcript(&[4; 32]).len(), 1347);
        assert_eq!(
            hex::encode(keys.transcript_hash),
            "ca6385f8bbf64a223fdd59587bfb67e2373891ce9e6d85ab41df8b7a20a168e3"
        );
        assert_eq!(
            hex::encode(keys.mobile_to_desktop.as_bytes()),
            "df17ff534df77fd3a30999f4e6200c8fcedefbb15d369301ca62c3cdfea9559a"
        );
        assert_eq!(
            hex::encode(keys.desktop_to_mobile.as_bytes()),
            "71365fcf8212a6d63caf909ee28de3c8f689682ef298a374136055e0ab1cde4a"
        );
        assert_eq!(
            hex::encode(keys.session_id),
            "339ae1f2bdff63481857d2813c2f19dd1f5aa4824705d5e5daeb25dae7b9196e"
        );
    }

    #[test]
    fn upstream_tweetnacl_frames_match_in_both_directions() {
        ensure_init().unwrap();
        let keys = Keys {
            session_id: [8; 32],
            transcript_hash: [0; 32],
            mobile_to_desktop: secretbox::Key::from_bytes(&[7; 32]).unwrap(),
            desktop_to_mobile: secretbox::Key::from_bytes(&[7; 32]).unwrap(),
        };
        let mut session = Session::new(keys, Direction::ToDesktop);
        assert_eq!(
            hex::encode(session.seal(Kind::Text, b"e2ee-auth").unwrap()),
            "0808080808080808080808080200000000000000000000005cad72a7586d2ad6ec3e02ef17fe0d0bb622f598ce340e5fa236bdf9710f0b18a10a48c820025881e8bffef2de58f5dfac36e4425a79acee615b435cbf057226ee264e"
        );

        // Original Node key schedule and TweetNaCl, fixed test scalar bytes 11/22 and nonces 33/44.
        let client = ClientHandshake {
            handshake: Handshake {
                context: Transport::Direct.context().unwrap(),
                client_key: hex::decode(
                    "73b2d8b76aa9b53660032bc8f5d8bee3a3ae4e3b3a7fd49ade81f7347a34aa68",
                )
                .unwrap()
                .try_into()
                .unwrap(),
                desktop_key: hex::decode(
                    "7f442fb4ecc9dd6cde4635881fbe2bb433b67b004935c4330d21e36f681a0e12",
                )
                .unwrap()
                .try_into()
                .unwrap(),
                client_nonce: [33; 32],
            },
            secret: crypto_box::SecretKey::from_bytes(&[11; 32]).unwrap(),
        };
        let ready = client.handshake.ready(&[44; 32]);
        let mut session = client.accept_ready(&ready).unwrap();
        let frame = hex::decode("ee7ee28d0ba5c09df2a41a3502010100000000000000000060d0735e58d6447c376a5b1a6755d629f50997f2bd3ce860b8435b727a897afced14791c009954b46632c1adc104a5b915379c2568a6710762f5dd9754").unwrap();
        assert_eq!(session.open_binary(&frame).unwrap(), [0, 255, 4]);
    }

    #[test]
    fn pins_transport_and_identity_and_commits_only_authenticated_counters() {
        ensure_init().unwrap();
        let host = KeyPair::generate();
        let start =
            || ClientHandshake::start(*host.public_key.as_bytes(), Transport::Direct).unwrap();
        let client = start();
        let hello = client.hello();
        assert!(accept_hello(&hello, &host, Transport::Relay("AbCdEf0123_-xyZ9")).is_err());
        let (wrong, _) = accept_hello(&hello, &KeyPair::generate(), Transport::Direct).unwrap();
        assert!(client.accept_ready(&wrong).is_err());

        let client = start();
        let (ready, mut host) = accept_hello(&client.hello(), &host, Transport::Direct).unwrap();
        let mut client = client.accept_ready(&ready).unwrap();
        let text = client.seal_text("한글").unwrap();
        let binary = client.seal_binary(&[0, 255]).unwrap();
        assert!(client.open_text(&text).is_err());
        assert!(host.open_binary(&binary).is_err());
        let mut corrupt = STANDARD.decode(&text).unwrap();
        corrupt[24] ^= 1;
        assert!(host.open_text(&STANDARD.encode(&corrupt)).is_err());
        assert!(host.open_binary(&STANDARD.decode(&text).unwrap()).is_err());
        assert_eq!(host.open_text(&text).unwrap(), "한글");
        assert!(host.open_text(&text).is_err());
        assert_eq!(host.open_binary(&binary).unwrap(), [0, 255]);
        client.send.counter = Some(u64::MAX);
        host.receive.counter = Some(u64::MAX);
        let last = client.seal_binary(&[]).unwrap();
        assert!(host.open_binary(&last).unwrap().is_empty());
        assert!(client.seal_binary(&[]).is_err());
        assert!(host.open_binary(&last).is_err());
    }
}
