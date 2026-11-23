use std::num::TryFromIntError;

pub const PUSH_HOST_PROOF_TRANSCRIPT_DOMAIN: &str = "orca-push-host-proof/v1";
pub const PUSH_HOST_CHALLENGE_PLAINTEXT_DOMAIN: &str = "orca-push-host-challenge/v1";
pub const PUSH_HOST_CHALLENGE_BOX_ALGORITHM: &str = "Curve25519-XSalsa20-Poly1305";
pub const PUSH_HOST_PROOF_ALGORITHM: &str = "HMAC-SHA-256";
pub const PUSH_HOST_PROOF_TRANSCRIPT_FIELD_COUNT: usize = 10;

pub struct PushHostProofTranscriptInput<'a> {
    pub gateway_origin: &'a str,
    pub gateway_ephemeral_public_key: &'a [u8; 32],
    pub challenge_nonce: &'a [u8; 24],
    pub challenge_id: &'a str,
    pub issued_at: u64,
    pub expires_at: u64,
    pub host_fingerprint: &'a str,
    pub host_public_key: &'a [u8; 32],
}

pub fn build_push_host_proof_transcript(
    input: &PushHostProofTranscriptInput,
) -> Result<Vec<u8>, TryFromIntError> {
    let issued = input.issued_at.to_be_bytes();
    let expires = input.expires_at.to_be_bytes();
    let fields: [(&str, &[u8]); PUSH_HOST_PROOF_TRANSCRIPT_FIELD_COUNT] = [
        ("protocol", PUSH_HOST_PROOF_TRANSCRIPT_DOMAIN.as_bytes()),
        ("version", &[1]),
        ("gatewayOrigin", input.gateway_origin.as_bytes()),
        (
            "gatewayEphemeralPublicKey",
            input.gateway_ephemeral_public_key,
        ),
        ("challengeNonce", input.challenge_nonce),
        ("challengeId", input.challenge_id.as_bytes()),
        ("issuedAt", &issued),
        ("expiresAt", &expires),
        ("hostFingerprint", input.host_fingerprint.as_bytes()),
        ("hostPublicKey", input.host_public_key),
    ];
    let mut bytes = Vec::new();
    for (key, data) in fields {
        for part in [key.as_bytes(), data] {
            bytes.extend(u32::try_from(part.len())?.to_be_bytes());
            bytes.extend_from_slice(part);
        }
    }
    Ok(bytes)
}

pub fn build_push_host_challenge_plaintext(
    transcript: &[u8],
    secret: &[u8; 32],
) -> Result<Vec<u8>, TryFromIntError> {
    let len = u32::try_from(transcript.len())?.to_be_bytes();
    Ok([
        PUSH_HOST_CHALLENGE_PLAINTEXT_DOMAIN.as_bytes(),
        b"\0",
        &len,
        transcript,
        secret,
    ]
    .concat())
}

pub fn build_push_host_proof_mac_input(transcript: &[u8]) -> Vec<u8> {
    [
        PUSH_HOST_PROOF_TRANSCRIPT_DOMAIN.as_bytes(),
        b"\0ack\0",
        transcript,
    ]
    .concat()
}
