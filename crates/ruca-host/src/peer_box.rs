//! Pair-authenticated envelopes for owner-initiated server messages.
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use libsodium_rs::crypto_box::{self, KeyPair, Nonce, PublicKey};
use ruca_remote::{Offer, PeerEnvelope, RuntimeRequest};
use ruca_workspace::{Environment, Store};
use serde::Serialize;
use serde_json::Value;

pub(super) fn environment(name: &str) -> Result<Environment> {
    Store::open_default()?
        .environments()?
        .remove(name)
        .context("Unknown environment")
}
pub(super) async fn exchange(env: Environment, request: RuntimeRequest) -> Result<Value> {
    let offer = Offer::read_environment(&env)?;
    match env.ssh {
        Some(alias) => ruca_remote::ssh::inspect_via_ssh(&alias, offer, request).await,
        None => ruca_remote::inspect(offer, request).await,
    }
}

pub(super) fn public_key(encoded: &str) -> Result<PublicKey> {
    ensure!(encoded.len() == 44, "Invalid host key");
    Ok(PublicKey::from_bytes(&STANDARD.decode(encoded)?)?)
}

// crypto_box is symmetric for the pair. Bind both directions and the protocol inside the MAC.
fn header(domain: &[u8], sender: &PublicKey, receiver: &PublicKey) -> Vec<u8> {
    [domain, sender.as_bytes(), receiver.as_bytes()].concat()
}

pub(super) fn seal(
    key: &KeyPair,
    recipient: &PublicKey,
    domain: &[u8],
    request: &impl Serialize,
) -> Result<PeerEnvelope> {
    ensure!(&key.public_key != recipient, "Choose a different host");
    let mut message = header(domain, &key.public_key, recipient);
    serde_json::to_writer(&mut message, request)?;
    let nonce = Nonce::generate();
    Ok(PeerEnvelope {
        sender_key: STANDARD.encode(key.public_key.as_bytes()),
        nonce: STANDARD.encode(nonce.as_bytes()),
        ciphertext: STANDARD.encode(crypto_box::seal(
            &message,
            &nonce,
            recipient,
            &key.secret_key,
        )?),
    })
}

pub(super) fn open<T: serde::de::DeserializeOwned>(
    key: &KeyPair,
    domain: &[u8],
    envelope: &PeerEnvelope,
) -> Result<T> {
    open_bounded(key, domain, envelope, 16_384)
}

/// Only the owner-side worker mail and live readers accept larger reply pages.
/// Incoming control requests retain the ordinary per-envelope limit.
pub(super) fn open_page<T: serde::de::DeserializeOwned>(
    key: &KeyPair,
    domain: &[u8],
    envelope: &PeerEnvelope,
) -> Result<T> {
    open_bounded(key, domain, envelope, 96 * 1024)
}

fn open_bounded<T: serde::de::DeserializeOwned>(
    key: &KeyPair,
    domain: &[u8],
    envelope: &PeerEnvelope,
    limit: usize,
) -> Result<T> {
    ensure!(
        envelope.nonce.len() == 32 && envelope.ciphertext.len() <= limit,
        "Invalid envelope"
    );
    let sender = public_key(&envelope.sender_key)?;
    ensure!(sender != key.public_key, "Invalid sender");
    let nonce = STANDARD
        .decode(&envelope.nonce)?
        .try_into()
        .ok()
        .context("Invalid nonce")?;
    let message = crypto_box::open(
        &STANDARD.decode(&envelope.ciphertext)?,
        &Nonce::from_bytes_exact(nonce),
        &sender,
        &key.secret_key,
    )?;
    let payload = message
        .strip_prefix(header(domain, &sender, &key.public_key).as_slice())
        .context("Invalid context")?;
    Ok(serde_json::from_slice(payload)?)
}
