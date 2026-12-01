//! Zero-HTTP `PRNH` pure-binary wire protocol, directional X25519 ECDH session key
//! derivation, Zstd compression, and ChaCha20-Poly1305 AEAD length-prefixed framing.

use chacha20poly1305::{
    aead::{Aead, KeyInit},
    ChaCha20Poly1305, Key, Nonce,
};
use rand_core::{OsRng, RngCore};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read};
use thiserror::Error;
use x25519_dalek::{EphemeralSecret, PublicKey, StaticSecret};

use crate::admin::{AdminCommand, AdminResponse, ReplayDaySummary};
use crate::market::{RadarFrame, StaticStockDictEntry, StockInspectorDetail};

/// 4-byte private magic prefix (`"PRNH"` = `0x50 0x52 0x4E 0x48`) required on the first packet.
pub const PRNH_MAGIC: [u8; 4] = *b"PRNH";

/// Current `PRNH` binary wire protocol version.
pub const PROTOCOL_VERSION: u8 = 1;

/// Unencrypted handshake frame header size (`4 magic + 1 version + 1 kind + 2 BE payload_len`).
pub const HANDSHAKE_HEADER_LEN: usize = 8;

/// Maximum encrypted frame ciphertext length (`16 MiB`), checked prior to heap allocation.
pub const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;

/// Maximum decompressed MsgPack payload length (`64 MiB`) to defeat Zstd zip bombs.
pub const MAX_DECOMPRESSED_LEN: usize = 64 * 1024 * 1024;

/// Default Zstd compression level balancing sub-millisecond latency and high compression ratio.
pub const ZSTD_COMPRESS_LEVEL: i32 = 3;

const CLIENT_HELLO_PAYLOAD_LEN: usize = 32;
const SERVER_CHALLENGE_PAYLOAD_LEN: usize = 64;

const C2S_DIRECTION_TAG: &[u8] = b"PRNH-v1-client-to-server";
const S2C_DIRECTION_TAG: &[u8] = b"PRNH-v1-server-to-client";

/// Wire protocol, handshake, framing, compression, and AEAD errors.
#[derive(Debug, Error)]
pub enum WireError {
    #[error("invalid PRNH magic prefix")]
    InvalidMagic,

    #[error("unsupported PRNH protocol version: {0}")]
    UnsupportedVersion(u8),

    #[error("invalid handshake packet: {0}")]
    InvalidHandshakePacket(String),

    #[error("frame length {len} exceeds maximum allowed {max} bytes")]
    FrameTooLarge { len: usize, max: usize },

    #[error("invalid zero-length encrypted frame")]
    EmptyFrame,

    #[error("truncated wire frame: expected at least {expected} bytes, got {actual}")]
    TruncatedFrame { expected: usize, actual: usize },

    #[error("non-contributory X25519 shared secret rejected")]
    WeakSharedSecret,

    #[error("ChaCha20-Poly1305 encryption failed")]
    EncryptFailed,

    #[error("ChaCha20-Poly1305 authentication or decryption failed")]
    DecryptFailed,

    #[error("Zstd compression failed: {0}")]
    CompressFailed(String),

    #[error("Zstd decompression failed: {0}")]
    DecompressFailed(String),

    #[error("MsgPack serialization failed: {0}")]
    SerializeFailed(String),

    #[error("MsgPack deserialization failed: {0}")]
    DeserializeFailed(String),
}

/// Unencrypted pre-session handshake packet discriminator (`1 byte`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum HandshakePacketKind {
    ClientHello = 1,
    ServerChallenge = 2,
}

impl HandshakePacketKind {
    pub fn from_byte(b: u8) -> Result<Self, WireError> {
        match b {
            1 => Ok(Self::ClientHello),
            2 => Ok(Self::ServerChallenge),
            other => Err(WireError::InvalidHandshakePacket(format!(
                "unknown handshake packet kind: {other}"
            ))),
        }
    }

    pub fn expected_payload_len(self) -> usize {
        match self {
            Self::ClientHello => CLIENT_HELLO_PAYLOAD_LEN,
            Self::ServerChallenge => SERVER_CHALLENGE_PAYLOAD_LEN,
        }
    }
}

/// Unencrypted handshake messages exchanged prior to switching to AEAD framing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HandshakePacket {
    ClientHello {
        client_pubkey: [u8; 32],
    },
    ServerChallenge {
        server_pubkey: [u8; 32],
        server_nonce: [u8; 32],
    },
}

/// Directional traffic tag embedded in both key derivation and deterministic 12-byte nonces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FrameDirection {
    ClientToServer = 1,
    ServerToClient = 2,
}

/// Endpoint role determining which directional key is used for `tx` vs. `rx`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionRole {
    Client,
    Server,
}

/// Single-direction ChaCha20-Poly1305 cipher bound to a fixed `FrameDirection`.
#[derive(Clone)]
pub struct DirectionalCipher {
    cipher: ChaCha20Poly1305,
    direction: FrameDirection,
}

impl std::fmt::Debug for DirectionalCipher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectionalCipher")
            .field("direction", &self.direction)
            .finish_non_exhaustive()
    }
}

/// Full-duplex directional session cipher pair derived from X25519 ECDH + server challenge nonce.
///
/// Client and Server hold complementary `tx` / `rx` ciphers so that:
/// - Client `tx` (`ClientToServer`) matches Server `rx` (`ClientToServer`)
/// - Server `tx` (`ServerToClient`) matches Client `rx` (`ServerToClient`)
/// - Reflection attacks (replaying a client packet back to the client) fail immediately.
#[derive(Clone, Debug)]
pub struct SessionCipherPair {
    tx: DirectionalCipher,
    rx: DirectionalCipher,
}

/// Ephemeral client-side X25519 handshake state machine.
pub struct ClientHandshake {
    secret: EphemeralSecret,
    client_pubkey: [u8; 32],
}

/// Stateless helper namespace for server-side X25519 challenge-response generation.
pub struct ServerHandshake;

/// Structured authentication failure code returned inside `ServerEnvelope::AuthErr`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum AuthErrorCode {
    InvalidCredentials,
    IpTemporarilyBanned,
    Unauthorized,
    SessionKicked,
}

/// Encrypted client-to-server protocol envelope.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ClientEnvelope {
    /// Argon2id credential login sent immediately after X25519 handshake completes.
    Login {
        username: String,
        password: String,
        device_name: String,
    },
    /// Subscribe or update real-time `RadarFrame` push preferences.
    SubscribeRadar {
        filter_st: bool,
        velocity_window_secs: u16,
    },
    /// Stop receiving real-time `RadarFrame` pushes on this session.
    UnsubscribeRadar,
    /// Query full intraday curve, five-level book, and gene profile for `InspectorDock`.
    QueryStockInspector {
        req_id: u64,
        code: String,
    },
    /// List available archived trading days in the Time-Machine store.
    QueryTimeMachineDays {
        req_id: u64,
    },
    /// Fetch a historical `RadarFrame` at or immediately preceding `time_hhmmss` / `ts_ms`.
    QueryTimeMachineFrame {
        req_id: u64,
        trading_date: String,
        time_hhmmss: String,
        ts_ms: Option<i64>,
    },
    /// Upload static stock dictionary collected via client residential IP to cloud server.
    UploadStaticDict {
        req_id: u64,
        sync_date: String,
        entries: Vec<StaticStockDictEntry>,
    },
    /// Execute one of the 6-module Server Admin Console RPC commands.
    AdminRpc {
        req_id: u64,
        command: AdminCommand,
    },
    /// Sub-second latency heartbeat probe.
    Ping {
        client_ts_ms: i64,
    },
}

/// Encrypted server-to-client protocol envelope.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ServerEnvelope {
    /// Successful Argon2id authentication response.
    AuthOk {
        session_id: String,
        server_version: String,
        node_name: String,
    },
    /// Authentication rejection or IP brute-force lockout notice.
    AuthErr {
        code: AuthErrorCode,
        message: String,
    },
    /// Real-time 500ms/1s radar frame broadcast.
    RadarPush(Box<RadarFrame>),
    /// Reply to `QueryStockInspector`.
    StockInspectorReply {
        req_id: u64,
        detail: Option<Box<StockInspectorDetail>>,
    },
    /// Reply to `QueryTimeMachineDays`.
    TimeMachineDaysReply {
        req_id: u64,
        days: Vec<ReplayDaySummary>,
    },
    /// Reply to `QueryTimeMachineFrame`.
    TimeMachineFrameReply {
        req_id: u64,
        frame: Option<Box<RadarFrame>>,
    },
    /// Reply to residential-IP `UploadStaticDict`.
    StaticDictUploadReply {
        req_id: u64,
        accepted_count: u32,
        message: String,
    },
    /// Reply to `AdminRpc`.
    AdminReply {
        req_id: u64,
        response: AdminResponse,
    },
    /// Sub-second heartbeat reply carrying echoed client timestamp and server timestamp.
    Pong {
        client_ts_ms: i64,
        server_ts_ms: i64,
    },
}

/// Verifies the 4-byte `"PRNH"` magic prefix without allocating memory.
///
/// Any HTTP (`"GET "`, `"POST"`, `"HTTP"`), TLS (`0x16 0x03 ...`), or port-scanner probe
/// fails immediately with `Err(WireError::InvalidMagic)` so `piranha-server` can drop the
/// socket with zero response bytes.
#[inline]
pub fn verify_magic_prefix(header4: &[u8]) -> Result<(), WireError> {
    if header4.len() < 4 || header4[..4] != PRNH_MAGIC {
        return Err(WireError::InvalidMagic);
    }
    Ok(())
}

/// Constructs a deterministic 12-byte ChaCha20-Poly1305 nonce:
/// `[direction_byte, 0, 0, 0, seq_be_bytes (8 bytes)]`.
#[inline]
pub fn build_directional_nonce(direction: FrameDirection, seq: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[0] = direction as u8;
    nonce[4..12].copy_from_slice(&seq.to_be_bytes());
    nonce
}

fn derive_directional_key(
    shared_secret: &[u8; 32],
    client_pub: &[u8; 32],
    server_pub: &[u8; 32],
    server_nonce: &[u8; 32],
    direction_tag: &[u8],
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(shared_secret);
    hasher.update(client_pub);
    hasher.update(server_pub);
    hasher.update(server_nonce);
    hasher.update(direction_tag);
    hasher.finalize().into()
}

impl DirectionalCipher {
    pub fn from_key_bytes(key_bytes: &[u8; 32], direction: FrameDirection) -> Self {
        let key = Key::from_slice(key_bytes);
        Self {
            cipher: ChaCha20Poly1305::new(key),
            direction,
        }
    }

    pub fn direction(&self) -> FrameDirection {
        self.direction
    }

    /// Serializes `msg` with MsgPack, compresses with Zstd level 3, encrypts with directional
    /// ChaCha20-Poly1305, and wraps as `[4-byte BE ciphertext_len][ciphertext]`.
    pub fn encode_frame<T: Serialize>(&self, seq: u64, msg: &T) -> Result<Vec<u8>, WireError> {
        let msgpack_bytes =
            rmp_serde::to_vec_named(msg).map_err(|e| WireError::SerializeFailed(e.to_string()))?;
        let compressed =
            zstd::stream::encode_all(Cursor::new(&msgpack_bytes), ZSTD_COMPRESS_LEVEL)
                .map_err(|e| WireError::CompressFailed(e.to_string()))?;

        let nonce_bytes = build_directional_nonce(self.direction, seq);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ciphertext = self
            .cipher
            .encrypt(nonce, compressed.as_ref())
            .map_err(|_| WireError::EncryptFailed)?;

        if ciphertext.len() > MAX_FRAME_LEN {
            return Err(WireError::FrameTooLarge {
                len: ciphertext.len(),
                max: MAX_FRAME_LEN,
            });
        }

        let mut frame = Vec::with_capacity(4 + ciphertext.len());
        frame.extend_from_slice(&(ciphertext.len() as u32).to_be_bytes());
        frame.extend_from_slice(&ciphertext);
        Ok(frame)
    }

    /// Validates the `[4-byte BE ciphertext_len]` header (rejecting `> MAX_FRAME_LEN` before
    /// allocation), then decrypts, decompresses, and deserializes `T`.
    pub fn decode_frame<T: DeserializeOwned>(
        &self,
        seq: u64,
        frame: &[u8],
    ) -> Result<T, WireError> {
        if frame.len() < 4 {
            return Err(WireError::TruncatedFrame {
                expected: 4,
                actual: frame.len(),
            });
        }
        let ciphertext_len = decode_frame_len([frame[0], frame[1], frame[2], frame[3]])?;
        if frame.len() < 4 + ciphertext_len {
            return Err(WireError::TruncatedFrame {
                expected: 4 + ciphertext_len,
                actual: frame.len(),
            });
        }
        self.decode_payload(seq, &frame[4..4 + ciphertext_len])
    }

    /// Decrypts, Zstd-decompresses (bounded by `MAX_DECOMPRESSED_LEN`), and MsgPack-deserializes
    /// an already length-delimited `ciphertext` slice.
    pub fn decode_payload<T: DeserializeOwned>(
        &self,
        seq: u64,
        ciphertext: &[u8],
    ) -> Result<T, WireError> {
        if ciphertext.is_empty() {
            return Err(WireError::EmptyFrame);
        }
        if ciphertext.len() > MAX_FRAME_LEN {
            return Err(WireError::FrameTooLarge {
                len: ciphertext.len(),
                max: MAX_FRAME_LEN,
            });
        }

        let nonce_bytes = build_directional_nonce(self.direction, seq);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let compressed = self
            .cipher
            .decrypt(nonce, ciphertext)
            .map_err(|_| WireError::DecryptFailed)?;

        let decoder = zstd::stream::Decoder::new(Cursor::new(&compressed))
            .map_err(|e| WireError::DecompressFailed(e.to_string()))?;
        let mut decompressed = Vec::new();
        decoder
            .take((MAX_DECOMPRESSED_LEN + 1) as u64)
            .read_to_end(&mut decompressed)
            .map_err(|e| WireError::DecompressFailed(e.to_string()))?;
        if decompressed.len() > MAX_DECOMPRESSED_LEN {
            return Err(WireError::FrameTooLarge {
                len: decompressed.len(),
                max: MAX_DECOMPRESSED_LEN,
            });
        }

        rmp_serde::from_slice(&decompressed)
            .map_err(|e| WireError::DeserializeFailed(e.to_string()))
    }
}

impl SessionCipherPair {
    /// Derives distinct 32-byte ChaCha20-Poly1305 keys for Client->Server and Server->Client
    /// directions via SHA-256 over `shared_secret + client_pub + server_pub + server_nonce + direction_tag`.
    pub fn derive_for_role(
        role: SessionRole,
        shared_secret: &[u8; 32],
        client_pub: &[u8; 32],
        server_pub: &[u8; 32],
        server_nonce: &[u8; 32],
    ) -> Self {
        let c2s_key = derive_directional_key(
            shared_secret,
            client_pub,
            server_pub,
            server_nonce,
            C2S_DIRECTION_TAG,
        );
        let s2c_key = derive_directional_key(
            shared_secret,
            client_pub,
            server_pub,
            server_nonce,
            S2C_DIRECTION_TAG,
        );

        match role {
            SessionRole::Client => Self {
                tx: DirectionalCipher::from_key_bytes(&c2s_key, FrameDirection::ClientToServer),
                rx: DirectionalCipher::from_key_bytes(&s2c_key, FrameDirection::ServerToClient),
            },
            SessionRole::Server => Self {
                tx: DirectionalCipher::from_key_bytes(&s2c_key, FrameDirection::ServerToClient),
                rx: DirectionalCipher::from_key_bytes(&c2s_key, FrameDirection::ClientToServer),
            },
        }
    }

    /// Derives a `SessionCipherPair` from deterministic `StaticSecret` keys (useful for tests
    /// or pinned key workflows) while rejecting non-contributory curve25519 points.
    pub fn from_static_secrets(
        role: SessionRole,
        local_secret: &StaticSecret,
        peer_public: &PublicKey,
        client_pub: &[u8; 32],
        server_pub: &[u8; 32],
        server_nonce: &[u8; 32],
    ) -> Result<Self, WireError> {
        let shared = local_secret.diffie_hellman(peer_public);
        if !shared.was_contributory() {
            return Err(WireError::WeakSharedSecret);
        }
        Ok(Self::derive_for_role(
            role,
            shared.as_bytes(),
            client_pub,
            server_pub,
            server_nonce,
        ))
    }

    pub fn tx(&self) -> &DirectionalCipher {
        &self.tx
    }

    pub fn rx(&self) -> &DirectionalCipher {
        &self.rx
    }

    pub fn split(self) -> (DirectionalCipher, DirectionalCipher) {
        (self.tx, self.rx)
    }
}

impl ClientHandshake {
    /// Generates a fresh single-use X25519 keypair and initial `ClientHello` handshake packet.
    pub fn new() -> (Self, HandshakePacket) {
        let secret = EphemeralSecret::random_from_rng(OsRng);
        let pubkey = PublicKey::from(&secret).to_bytes();
        (
            Self {
                secret,
                client_pubkey: pubkey,
            },
            HandshakePacket::ClientHello {
                client_pubkey: pubkey,
            },
        )
    }

    /// Consumes the ephemeral client secret upon receiving `ServerChallenge` and derives the
    /// forward-secret `SessionCipherPair`.
    pub fn complete(self, challenge: &HandshakePacket) -> Result<SessionCipherPair, WireError> {
        match challenge {
            HandshakePacket::ServerChallenge {
                server_pubkey,
                server_nonce,
            } => {
                let peer_public = PublicKey::from(*server_pubkey);
                let shared = self.secret.diffie_hellman(&peer_public);
                if !shared.was_contributory() {
                    return Err(WireError::WeakSharedSecret);
                }
                Ok(SessionCipherPair::derive_for_role(
                    SessionRole::Client,
                    shared.as_bytes(),
                    &self.client_pubkey,
                    server_pubkey,
                    server_nonce,
                ))
            }
            HandshakePacket::ClientHello { .. } => Err(WireError::InvalidHandshakePacket(
                "expected ServerChallenge, got ClientHello".to_string(),
            )),
        }
    }
}

impl ServerHandshake {
    /// Processes `ClientHello`, generates a fresh ephemeral server X25519 keypair and 32-byte
    /// CSPRNG challenge nonce, and returns `(ServerChallenge, SessionCipherPair)`.
    pub fn respond(
        hello: &HandshakePacket,
    ) -> Result<(HandshakePacket, SessionCipherPair), WireError> {
        match hello {
            HandshakePacket::ClientHello { client_pubkey } => {
                let server_secret = EphemeralSecret::random_from_rng(OsRng);
                let server_pubkey = PublicKey::from(&server_secret).to_bytes();
                let mut server_nonce = [0u8; 32];
                OsRng.fill_bytes(&mut server_nonce);

                let peer_public = PublicKey::from(*client_pubkey);
                let shared = server_secret.diffie_hellman(&peer_public);
                if !shared.was_contributory() {
                    return Err(WireError::WeakSharedSecret);
                }

                let cipher = SessionCipherPair::derive_for_role(
                    SessionRole::Server,
                    shared.as_bytes(),
                    client_pubkey,
                    &server_pubkey,
                    &server_nonce,
                );
                let challenge = HandshakePacket::ServerChallenge {
                    server_pubkey,
                    server_nonce,
                };
                Ok((challenge, cipher))
            }
            HandshakePacket::ServerChallenge { .. } => Err(WireError::InvalidHandshakePacket(
                "expected ClientHello, got ServerChallenge".to_string(),
            )),
        }
    }
}

/// Encodes an unencrypted handshake packet using wire layout:
/// `[4-byte PRNH_MAGIC][1-byte version][1-byte packet_kind][2-byte BE payload_len][payload]`.
pub fn encode_handshake_packet(pkt: &HandshakePacket) -> Vec<u8> {
    match pkt {
        HandshakePacket::ClientHello { client_pubkey } => {
            let mut out = Vec::with_capacity(HANDSHAKE_HEADER_LEN + CLIENT_HELLO_PAYLOAD_LEN);
            out.extend_from_slice(&PRNH_MAGIC);
            out.push(PROTOCOL_VERSION);
            out.push(HandshakePacketKind::ClientHello as u8);
            out.extend_from_slice(&(CLIENT_HELLO_PAYLOAD_LEN as u16).to_be_bytes());
            out.extend_from_slice(client_pubkey);
            out
        }
        HandshakePacket::ServerChallenge {
            server_pubkey,
            server_nonce,
        } => {
            let mut out = Vec::with_capacity(HANDSHAKE_HEADER_LEN + SERVER_CHALLENGE_PAYLOAD_LEN);
            out.extend_from_slice(&PRNH_MAGIC);
            out.push(PROTOCOL_VERSION);
            out.push(HandshakePacketKind::ServerChallenge as u8);
            out.extend_from_slice(&(SERVER_CHALLENGE_PAYLOAD_LEN as u16).to_be_bytes());
            out.extend_from_slice(server_pubkey);
            out.extend_from_slice(server_nonce);
            out
        }
    }
}

/// Validates and parses the 8-byte handshake header, returning `(kind, payload_len)`.
///
/// Always checks the 4-byte `PRNH_MAGIC` prefix first so HTTP/TLS probes are rejected
/// immediately with `WireError::InvalidMagic`.
pub fn decode_handshake_header(header8: &[u8]) -> Result<(HandshakePacketKind, usize), WireError> {
    verify_magic_prefix(header8)?;
    if header8.len() < HANDSHAKE_HEADER_LEN {
        return Err(WireError::TruncatedFrame {
            expected: HANDSHAKE_HEADER_LEN,
            actual: header8.len(),
        });
    }
    let version = header8[4];
    if version != PROTOCOL_VERSION {
        return Err(WireError::UnsupportedVersion(version));
    }
    let kind = HandshakePacketKind::from_byte(header8[5])?;
    let payload_len = u16::from_be_bytes([header8[6], header8[7]]) as usize;
    let expected = kind.expected_payload_len();
    if payload_len != expected {
        return Err(WireError::InvalidHandshakePacket(format!(
            "handshake {kind:?} expected payload_len {expected}, got {payload_len}"
        )));
    }
    Ok((kind, payload_len))
}

/// Parses a handshake packet payload given its validated `HandshakePacketKind`.
pub fn decode_handshake_payload(
    kind: HandshakePacketKind,
    payload: &[u8],
) -> Result<HandshakePacket, WireError> {
    let expected = kind.expected_payload_len();
    if payload.len() != expected {
        return Err(WireError::InvalidHandshakePacket(format!(
            "handshake {kind:?} payload length mismatch: expected {expected}, got {}",
            payload.len()
        )));
    }
    match kind {
        HandshakePacketKind::ClientHello => {
            let mut client_pubkey = [0u8; 32];
            client_pubkey.copy_from_slice(&payload[..32]);
            Ok(HandshakePacket::ClientHello { client_pubkey })
        }
        HandshakePacketKind::ServerChallenge => {
            let mut server_pubkey = [0u8; 32];
            let mut server_nonce = [0u8; 32];
            server_pubkey.copy_from_slice(&payload[..32]);
            server_nonce.copy_from_slice(&payload[32..64]);
            Ok(HandshakePacket::ServerChallenge {
                server_pubkey,
                server_nonce,
            })
        }
    }
}

/// Decodes a complete `[8-byte header][payload]` unencrypted handshake packet.
pub fn decode_handshake_packet(bytes: &[u8]) -> Result<HandshakePacket, WireError> {
    let (kind, payload_len) = decode_handshake_header(bytes)?;
    let total_len = HANDSHAKE_HEADER_LEN + payload_len;
    if bytes.len() < total_len {
        return Err(WireError::TruncatedFrame {
            expected: total_len,
            actual: bytes.len(),
        });
    }
    decode_handshake_payload(kind, &bytes[HANDSHAKE_HEADER_LEN..total_len])
}

/// Validates a 4-byte big-endian encrypted frame length header before allocating buffers.
#[inline]
pub fn decode_frame_len(len_bytes: [u8; 4]) -> Result<usize, WireError> {
    let len = u32::from_be_bytes(len_bytes) as usize;
    if len == 0 {
        return Err(WireError::EmptyFrame);
    }
    if len > MAX_FRAME_LEN {
        return Err(WireError::FrameTooLarge {
            len,
            max: MAX_FRAME_LEN,
        });
    }
    Ok(len)
}

/// Serializes `msg` with MsgPack, compresses with Zstd level 3, encrypts with directional
/// ChaCha20-Poly1305 (`cipher.tx()`), and frames as `[4-byte BE ciphertext_len][ciphertext]`.
pub fn encode_encrypted_frame<T: Serialize>(
    cipher: &SessionCipherPair,
    seq: u64,
    msg: &T,
) -> Result<Vec<u8>, WireError> {
    cipher.tx.encode_frame(seq, msg)
}

/// Validates the `[4-byte BE ciphertext_len]` header (rejecting `> MAX_FRAME_LEN` before
/// allocating), decrypts with directional ChaCha20-Poly1305 (`cipher.rx()`), decompresses
/// Zstd, and deserializes MsgPack into `T`.
pub fn decode_encrypted_frame<T: DeserializeOwned>(
    cipher: &SessionCipherPair,
    seq: u64,
    frame: &[u8],
) -> Result<T, WireError> {
    cipher.rx.decode_frame(seq, frame)
}

/// Decrypts, decompresses, and deserializes an already length-delimited `ciphertext` slice
/// using `cipher.rx()`.
pub fn decode_encrypted_payload<T: DeserializeOwned>(
    cipher: &SessionCipherPair,
    seq: u64,
    ciphertext: &[u8],
) -> Result<T, WireError> {
    cipher.rx.decode_payload(seq, ciphertext)
}

/// Establishes a fresh ephemeral X25519 `(client_cipher, server_cipher)` pair.
pub fn establish_ephemeral_cipher_pair() -> Result<(SessionCipherPair, SessionCipherPair), WireError>
{
    let (client_hs, hello) = ClientHandshake::new();
    let (challenge, server_cipher) = ServerHandshake::respond(&hello)?;
    let client_cipher = client_hs.complete(&challenge)?;
    Ok((client_cipher, server_cipher))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admin::{
        AdminOverview, AuditLogEntry, EngineSourceBadge, EngineWorkMode, ProviderHealthStatus,
        SessionClientInfo, StaticDictStatus, StrategyConfig,
    };
    use crate::market::*;

    fn sample_radar_frame() -> RadarFrame {
        let gene = StockGeneBadges {
            dragon_lead_count_90d: 3,
            seal_win_rate_pct: 78.5,
            next_day_premium_avg_pct: 4.2,
            is_frequent_breaker: false,
            is_negative_premium_trap: false,
            severe_abnormal_warning: false,
        };
        let card = LimitUpGeneCard {
            seq_rank: 1,
            code: "002189".to_string(),
            name: "中光学".to_string(),
            board: BoardType::Main10,
            is_st: false,
            dragon_role: DragonRole::IntradayDragon,
            continuous_boards: 2,
            first_seal_time: "09:31:12".to_string(),
            last_seal_time: "09:31:12".to_string(),
            open_count: 0,
            price_cents: 1910,
            float_mkt_cap_yi: 50.1,
            seal_amount_yuan: 186_500_000.0,
            seal_float_ratio_pct: 3.72,
            grade: SealQualityGrade::GradeA,
            industry_l3: "光学元件".to_string(),
            concepts: vec!["军工信息化".to_string(), "智能眼镜".to_string()],
            province: "河南".to_string(),
            city: "南阳".to_string(),
            reasons: vec!["兵装重组".to_string(), "汽车光电".to_string()],
            gene: gene.clone(),
        };
        let cluster = ClusterEntry {
            dimension_key: "兵装重组".to_string(),
            hit_count: 3,
            dragon_code: "601606".to_string(),
            dragon_name: "长城军工".to_string(),
            dragon_change_pct: 10.02,
            lifecycle: SectorLifecycleState::Dominance,
            lifecycle_score: 92.5,
            is_noise: false,
        };
        let noise_ngram = ClusterEntry {
            dimension_key: "股份".to_string(),
            hit_count: 18,
            dragon_code: "002246".to_string(),
            dragon_name: "北化股份".to_string(),
            dragon_change_pct: 10.01,
            lifecycle: SectorLifecycleState::Neutral,
            lifecycle_score: 10.0,
            is_noise: true,
        };
        let col = ColumnClusters {
            industries_l3: vec![cluster.clone()],
            concepts: vec![cluster.clone()],
            dark_themes_plus: vec![cluster],
            regions: vec![],
            ngrams_2: vec![noise_ngram],
            ngrams_1: vec![],
        };

        RadarFrame {
            seq: 1024,
            ts_ms: 1_764_568_200_000,
            trading_date: "2026-12-01".to_string(),
            time_str: "10:15:00".to_string(),
            session_phase: "Trading".to_string(),
            source_badge: EngineSourceBadge::CloudConnected {
                latency_ms: 3,
                node_name: "广州火山云主节点".to_string(),
            },
            sentiment: MarketSentimentSummary {
                cycle_phase: MarketCyclePhase::Fermentation,
                est_turnover_diff_pct: 14.8,
                limit_up_count: 68,
                broken_board_count: 12,
                broken_rate_pct: 15.0,
                limit_down_count: 2,
                prev_zt_premium_pct: 3.15,
                prev_continuous_premium_pct: 4.60,
                promotion_rate_pct: 38.5,
                max_space_height: 5,
                space_dragon_name: "长城军工".to_string(),
                defensive_seesaw_warning: false,
            },
            alerts: vec![SealWithdrawAlert {
                id: "alert-1".to_string(),
                ts_ms: 1_764_568_199_500,
                time_str: "10:14:59".to_string(),
                code: "002246".to_string(),
                name: "北化股份".to_string(),
                prev_seal_yuan: 142_000_000.0,
                curr_seal_yuan: 48_000_000.0,
                drop_pct: 66.2,
                message: "买一封单3秒骤减66.2%".to_string(),
            }],
            velocity_col: col.clone(),
            velocity_stocks: vec![VelocityStockRow {
                code: "300414".to_string(),
                name: "中光防雷".to_string(),
                board: BoardType::ChiNext20,
                is_st: false,
                last_cents: 1245,
                change_pct: 14.22,
                velocity_10s_pct: 2.1,
                velocity_30s_pct: 4.8,
                velocity_1m_pct: 6.5,
                velocity_3m_pct: 9.3,
                industry_l3: "军工电子".to_string(),
                concepts: vec!["军工信息化".to_string(), "电磁防护".to_string()],
                province: "四川".to_string(),
                city: "成都".to_string(),
                highlight_reasons: vec!["20cm弹性龙头".to_string()],
                gene: gene.clone(),
            }],
            seal_col: col.clone(),
            seal_stocks: vec![SealStrengthRow {
                code: "002189".to_string(),
                name: "中光学".to_string(),
                board: BoardType::Main10,
                is_st: false,
                seal_amount_yuan: 186_500_000.0,
                seal_float_ratio_pct: 3.72,
                seal_turnover_ratio: 1.85,
                withdraw_3s_pct: 0.0,
                grade: SealQualityGrade::GradeA,
                industry_l3: "光学元件".to_string(),
                concepts: vec!["军工信息化".to_string(), "智能眼镜".to_string()],
                province: "河南".to_string(),
                city: "南阳".to_string(),
                reasons: vec!["兵装重组".to_string(), "汽车光电".to_string()],
            }],
            limit_up_col: col,
            limit_up_cards: vec![card.clone()],
            elastic_pairs: vec![ElasticArbitragePair {
                theme_name: "兵装重组".to_string(),
                main_board_sealed_count: 3,
                main_dragon_code: "601606".to_string(),
                main_dragon_name: "长城军工".to_string(),
                elastic_dragon_code: "300414".to_string(),
                elastic_dragon_name: "中光防雷".to_string(),
                elastic_board: BoardType::ChiNext20,
                elastic_change_pct: 14.22,
                elastic_velocity_1m_pct: 6.5,
            }],
            auction_rows: vec![CallAuctionRow {
                code: "601606".to_string(),
                name: "长城军工".to_string(),
                board: BoardType::Main10,
                is_st: false,
                match_price_cents: 1580,
                open_change_pct: 6.76,
                matched_yuan: 96_000_000.0,
                unmatched_bid_yuan: 42_000_000.0,
                unmatched_ask_yuan: 0.0,
                retention_after_0920_pct: 94.5,
                signal_tag: "竞价抢筹".to_string(),
            }],
            board_ladder: vec![BoardLadderTier {
                board_height: 2,
                promotion_rate_pct: 40.0,
                stocks: vec![card],
            }],
            mini_hud: MiniHudSnapshot {
                sealed_pool: vec![MiniHudEntry {
                    code: "002189".to_string(),
                    name: "中光学".to_string(),
                    industry_short: "光学".to_string(),
                    board: BoardType::Main10,
                    is_st: false,
                    change_pct: 10.02,
                    tag: "2连板".to_string(),
                }],
                broken_pool: vec![],
                retreat_pool: vec![],
            },
            telegraphs: vec![TelegraphItem {
                id: "cls-99812".to_string(),
                ts_ms: 1_764_568_180_000,
                time_str: "10:14:40".to_string(),
                title: "军工装备重组预期升温".to_string(),
                content: "多家兵装系上市公司推进资产整合与光电业务协同。".to_string(),
                is_red_alert: true,
                source: "财联社".to_string(),
                matched_themes: vec!["兵装重组".to_string(), "汽车光电".to_string()],
                matched_dragons: vec![("601606".to_string(), "长城军工".to_string(), 10.02)],
            }],
            regulatory_watch: vec![RegulatoryMonitorRow {
                code: "601606".to_string(),
                name: "长城军工".to_string(),
                board: BoardType::Main10,
                is_st: false,
                last_cents: 1920,
                change_pct: 3.78,
                continuous_boards: 6,
                dev_10d_pct: 92.0,
                threshold_10d_pct: 100.0,
                dev_30d_pct: 115.0,
                threshold_30d_pct: 200.0,
                abnormal_count_10d: 3,
                abnormal_count_limit: 4,
                bottleneck_rule: "10日+100%偏离".to_string(),
                trigger_price_cents: 2000,
                headroom_from_last_pct: 4.17,
                headroom_from_prev_close_pct: 8.11,
                triggers_if_limit_up_today: true,
                risk_level: RegulatoryRiskLevel::LimitUpTriggers,
                industry_l3: "地面兵装".to_string(),
                reasons: vec!["兵装重组".to_string()],
            }],
        }
    }

    #[test]
    fn rejects_http_and_tls_probes_immediately_on_first_4_bytes() {
        for probe in [
            &b"GET / HTTP/1.1\r\n"[..],
            &b"POST /login HTTP/1.1\r\n"[..],
            &b"HTTP/1.1 200 OK\r\n"[..],
            &b"HEAD / HTTP/1.0\r\n"[..],
            &[0x16, 0x03, 0x01, 0x02, 0x00][..], // TLS 1.2/1.3 ClientHello
            &b"PRN"[..],                         // Truncated < 4 bytes
            &b""[..],
        ] {
            let prefix = &probe[..probe.len().min(4)];
            let err = verify_magic_prefix(prefix).unwrap_err();
            assert!(
                matches!(err, WireError::InvalidMagic),
                "probe {probe:?} must fail with InvalidMagic, got {err:?}"
            );

            let pkt_err = decode_handshake_packet(probe).unwrap_err();
            assert!(matches!(pkt_err, WireError::InvalidMagic));
        }

        assert!(verify_magic_prefix(&PRNH_MAGIC).is_ok());
    }

    #[test]
    fn unencrypted_handshake_packet_roundtrip_and_version_validation() {
        let (client_hs, hello) = ClientHandshake::new();
        let hello_wire = encode_handshake_packet(&hello);
        assert_eq!(&hello_wire[..4], &PRNH_MAGIC);
        assert_eq!(hello_wire[4], PROTOCOL_VERSION);
        assert_eq!(hello_wire[5], HandshakePacketKind::ClientHello as u8);
        assert_eq!(u16::from_be_bytes([hello_wire[6], hello_wire[7]]), 32);
        assert_eq!(hello_wire.len(), HANDSHAKE_HEADER_LEN + 32);

        let decoded_hello = decode_handshake_packet(&hello_wire).unwrap();
        assert_eq!(hello, decoded_hello);

        let (challenge, _server_cipher) = ServerHandshake::respond(&decoded_hello).unwrap();
        let challenge_wire = encode_handshake_packet(&challenge);
        assert_eq!(&challenge_wire[..4], &PRNH_MAGIC);
        assert_eq!(challenge_wire[4], PROTOCOL_VERSION);
        assert_eq!(challenge_wire[5], HandshakePacketKind::ServerChallenge as u8);
        assert_eq!(u16::from_be_bytes([challenge_wire[6], challenge_wire[7]]), 64);
        assert_eq!(challenge_wire.len(), HANDSHAKE_HEADER_LEN + 64);

        let decoded_challenge = decode_handshake_packet(&challenge_wire).unwrap();
        assert_eq!(challenge, decoded_challenge);

        let _client_cipher = client_hs.complete(&decoded_challenge).unwrap();

        // Corrupt protocol version -> UnsupportedVersion
        let mut bad_ver = hello_wire.clone();
        bad_ver[4] = 99;
        let err = decode_handshake_packet(&bad_ver).unwrap_err();
        assert!(matches!(err, WireError::UnsupportedVersion(99)));

        // Truncated handshake payload -> TruncatedFrame
        let trunc_err = decode_handshake_packet(&hello_wire[..20]).unwrap_err();
        assert!(matches!(
            trunc_err,
            WireError::TruncatedFrame {
                expected: 40,
                actual: 20
            }
        ));
    }

    #[test]
    fn rejects_low_order_x25519_public_key() {
        // All-zero X25519 public key yields non-contributory shared secret
        let malicious_hello = HandshakePacket::ClientHello {
            client_pubkey: [0u8; 32],
        };
        let err = ServerHandshake::respond(&malicious_hello).unwrap_err();
        assert!(matches!(err, WireError::WeakSharedSecret));

        let client_secret = StaticSecret::random_from_rng(OsRng);
        let client_pub = PublicKey::from(&client_secret).to_bytes();
        let zero_pub = PublicKey::from([0u8; 32]);
        let static_err = SessionCipherPair::from_static_secrets(
            SessionRole::Client,
            &client_secret,
            &zero_pub,
            &client_pub,
            &[0u8; 32],
            &[7u8; 32],
        )
        .unwrap_err();
        assert!(matches!(static_err, WireError::WeakSharedSecret));
    }

    #[test]
    fn rejects_oversized_frame_length_before_allocation() {
        let (client_cipher, server_cipher) = establish_ephemeral_cipher_pair().unwrap();
        let oversized_len = (MAX_FRAME_LEN as u32) + 1;
        let mut fake_header_only = Vec::from(oversized_len.to_be_bytes());
        fake_header_only.extend_from_slice(b"tiny");

        // Notice fake_header_only is only 8 bytes, yet it must fail with FrameTooLarge
        // immediately on the 4-byte length prefix before checking body bytes or allocating!
        let err =
            decode_encrypted_frame::<ClientEnvelope>(&server_cipher, 1, &fake_header_only)
                .unwrap_err();
        assert!(
            matches!(
                err,
                WireError::FrameTooLarge {
                    len,
                    max: MAX_FRAME_LEN
                } if len == oversized_len as usize
            ),
            "expected FrameTooLarge, got {err:?}"
        );

        let len_err = decode_frame_len(oversized_len.to_be_bytes()).unwrap_err();
        assert!(matches!(len_err, WireError::FrameTooLarge { .. }));

        let zero_err = decode_frame_len(0u32.to_be_bytes()).unwrap_err();
        assert!(matches!(zero_err, WireError::EmptyFrame));

        let _ = client_cipher;
    }

    #[test]
    fn directional_ecdh_zstd_msgpack_roundtrip_client_and_full_radar_frame() {
        let (client_cipher, server_cipher) = establish_ephemeral_cipher_pair().unwrap();

        // 1. Client -> Server: Login, Subscribe, Inspector, Time-Machine, StaticDictUpload, AdminRpc, Ping
        let client_messages = vec![
            ClientEnvelope::Login {
                username: "admin".to_string(),
                password: "strong-argon2id-password".to_string(),
                device_name: "MacBook-Pro-M4".to_string(),
            },
            ClientEnvelope::SubscribeRadar {
                filter_st: true,
                velocity_window_secs: 60,
            },
            ClientEnvelope::UnsubscribeRadar,
            ClientEnvelope::QueryStockInspector {
                req_id: 11,
                code: "002189".to_string(),
            },
            ClientEnvelope::QueryTimeMachineDays { req_id: 12 },
            ClientEnvelope::QueryTimeMachineFrame {
                req_id: 13,
                trading_date: "2026-12-01".to_string(),
                time_hhmmss: "10:15:00".to_string(),
                ts_ms: Some(1_764_568_200_000),
            },
            ClientEnvelope::UploadStaticDict {
                req_id: 14,
                sync_date: "2026-12-01".to_string(),
                entries: vec![StaticStockDictEntry {
                    code: "002189".to_string(),
                    name: "中光学".to_string(),
                    board: BoardType::Main10,
                    is_st: false,
                    industry_l1: "电子".to_string(),
                    industry_l2: "光学光电子".to_string(),
                    industry_l3: "光学元件".to_string(),
                    concepts: vec!["兵装重组".to_string(), "智能眼镜".to_string()],
                    province: "河南".to_string(),
                    city: "南阳".to_string(),
                    float_mkt_cap_yi: 50.1,
                }],
            },
            ClientEnvelope::AdminRpc {
                req_id: 15,
                command: AdminCommand::SwitchPrimaryProvider {
                    category: "quote".to_string(),
                    provider_id: "tdx-cmschina-sz".to_string(),
                },
            },
            ClientEnvelope::Ping {
                client_ts_ms: 1_764_568_200_999,
            },
        ];

        for (idx, msg) in client_messages.iter().enumerate() {
            let seq = (idx as u64) + 1;
            let encoded = encode_encrypted_frame(&client_cipher, seq, msg).unwrap();
            let body_len =
                decode_frame_len([encoded[0], encoded[1], encoded[2], encoded[3]]).unwrap();
            assert_eq!(encoded.len(), 4 + body_len);
            let decoded: ClientEnvelope =
                decode_encrypted_frame(&server_cipher, seq, &encoded).unwrap();
            assert_eq!(msg, &decoded);

            // Also verify split payload helper used by async TcpStream loops
            let decoded_via_payload: ClientEnvelope =
                decode_encrypted_payload(&server_cipher, seq, &encoded[4..]).unwrap();
            assert_eq!(msg, &decoded_via_payload);
        }

        // 2. Server -> Client: AuthOk, AuthErr, RadarPush, InspectorReply, TimeMachine replies, AdminReply, Pong
        let radar = sample_radar_frame();
        let raw_msgpack_len = rmp_serde::to_vec_named(&radar).unwrap().len();
        let radar_env = ServerEnvelope::RadarPush(Box::new(radar.clone()));
        let encoded_radar = encode_encrypted_frame(&server_cipher, 1, &radar_env).unwrap();
        // Verify Zstd compression shrinks repeated cluster/field structures substantially
        assert!(
            encoded_radar.len() < raw_msgpack_len,
            "encrypted Zstd frame ({}) should be smaller than uncompressed MsgPack ({})",
            encoded_radar.len(),
            raw_msgpack_len
        );
        let decoded_radar: ServerEnvelope =
            decode_encrypted_frame(&client_cipher, 1, &encoded_radar).unwrap();
        assert_eq!(radar_env, decoded_radar);

        let inspector_detail = StockInspectorDetail {
            code: "002189".to_string(),
            name: "中光学".to_string(),
            board: BoardType::Main10,
            is_st: false,
            last_cents: 1910,
            change_pct: 10.02,
            float_mkt_cap_yi: 50.1,
            industry_l3: "光学元件".to_string(),
            province_city: "河南·南阳".to_string(),
            reasons: vec!["兵装重组".to_string(), "汽车光电".to_string()],
            concepts: vec!["军工信息化".to_string(), "智能眼镜".to_string()],
            book: FiveLevelBook {
                bid_prices_cents: [1910, 1909, 1908, 1907, 1906],
                bid_vols_lots: [97_644, 3_200, 1_500, 900, 800],
                ask_prices_cents: [0, 0, 0, 0, 0],
                ask_vols_lots: [0, 0, 0, 0, 0],
            },
            gene: StockGeneBadges {
                dragon_lead_count_90d: 3,
                seal_win_rate_pct: 78.5,
                next_day_premium_avg_pct: 4.2,
                is_frequent_breaker: false,
                is_negative_premium_trap: false,
                severe_abnormal_warning: false,
            },
            points: vec![IntradayPoint {
                minute_hhmm: "09:31".to_string(),
                price_cents: 1910,
                vwap_cents: 1875,
                vol_lots: 46_000,
            }],
            regulatory_headroom: Some(RegulatoryMonitorRow {
                code: "002189".to_string(),
                name: "中光学".to_string(),
                board: BoardType::Main10,
                is_st: false,
                last_cents: 1910,
                change_pct: 10.02,
                continuous_boards: 2,
                dev_10d_pct: 52.0,
                threshold_10d_pct: 100.0,
                dev_30d_pct: 64.0,
                threshold_30d_pct: 200.0,
                abnormal_count_10d: 1,
                abnormal_count_limit: 4,
                bottleneck_rule: "10日+100%偏离".to_string(),
                trigger_price_cents: 2513,
                headroom_from_last_pct: 31.57,
                headroom_from_prev_close_pct: 44.76,
                triggers_if_limit_up_today: false,
                risk_level: RegulatoryRiskLevel::Safe,
                industry_l3: "光学元件".to_string(),
                reasons: vec!["兵装重组".to_string(), "汽车光电".to_string()],
            }),
        };

        let server_messages = vec![
            ServerEnvelope::AuthOk {
                session_id: "sess-01".to_string(),
                server_version: "0.1.0".to_string(),
                node_name: "广州火山云主节点".to_string(),
            },
            ServerEnvelope::AuthErr {
                code: AuthErrorCode::IpTemporarilyBanned,
                message: "连续5次密码错误，IP已临时封禁30分钟".to_string(),
            },
            ServerEnvelope::StockInspectorReply {
                req_id: 11,
                detail: Some(Box::new(inspector_detail)),
            },
            ServerEnvelope::StockInspectorReply {
                req_id: 110,
                detail: None,
            },
            ServerEnvelope::TimeMachineDaysReply {
                req_id: 12,
                days: vec![ReplayDaySummary {
                    trading_date: "2026-11-30".to_string(),
                    frame_count: 14_400,
                    compressed_bytes: 28_500_000,
                }],
            },
            ServerEnvelope::TimeMachineFrameReply {
                req_id: 13,
                frame: Some(Box::new(radar)),
            },
            ServerEnvelope::StaticDictUploadReply {
                req_id: 14,
                accepted_count: 5360,
                message: "住宅IP静态基因库上传覆盖成功".to_string(),
            },
            ServerEnvelope::AdminReply {
                req_id: 99,
                response: AdminResponse::Overview(AdminOverview {
                    cpu_usage_pct: 12.4,
                    mem_used_mb: 418,
                    mem_total_mb: 4096,
                    disk_free_gb: 34.5,
                    uptime_secs: 86_400,
                    session_phase: "Trading".to_string(),
                    engine_work_mode: EngineWorkMode::Auto,
                    telegraph_enabled: true,
                    sessions: vec![SessionClientInfo {
                        session_id: "sess-01".to_string(),
                        username: "admin".to_string(),
                        device_name: "MacBook-Pro-M4".to_string(),
                        remote_ip: "113.108.12.34".to_string(),
                        connected_at_ms: 1_764_560_000_000,
                        latency_ms: 3,
                    }],
                    providers: vec![ProviderHealthStatus {
                        provider_id: "tdx-cmschina-sz".to_string(),
                        category: "quote".to_string(),
                        name: "招商深圳主站".to_string(),
                        enabled: true,
                        is_active_primary: true,
                        healthy: true,
                        latency_ms: 2,
                        error_count: 0,
                        last_ok_time: "10:15:00".to_string(),
                    }],
                    dict_status: StaticDictStatus {
                        last_sync_date: "2026-12-01".to_string(),
                        last_sync_time: "08:50:04".to_string(),
                        stock_count: 5360,
                        industry_l3_count: 312,
                        concept_count: 428,
                        ths_cookie_configured: true,
                        ths_cookie_valid: true,
                    },
                    replay_days: vec![ReplayDaySummary {
                        trading_date: "2026-11-30".to_string(),
                        frame_count: 14_400,
                        compressed_bytes: 28_500_000,
                    }],
                    strategy: StrategyConfig::default(),
                    recent_logs: vec![AuditLogEntry {
                        ts_ms: 1_764_560_000_000,
                        time_str: "08:50:04".to_string(),
                        level: "INFO".to_string(),
                        message: "08:50 静态基因库同步完成".to_string(),
                    }],
                }),
            },
            ServerEnvelope::Pong {
                client_ts_ms: 1_764_568_200_999,
                server_ts_ms: 1_764_568_201_001,
            },
        ];

        for (idx, msg) in server_messages.iter().enumerate() {
            let seq = (idx as u64) + 2;
            let encoded = encode_encrypted_frame(&server_cipher, seq, msg).unwrap();
            let decoded: ServerEnvelope =
                decode_encrypted_frame(&client_cipher, seq, &encoded).unwrap();
            assert_eq!(msg, &decoded);
        }
    }

    #[test]
    fn tampered_ciphertext_wrong_seq_or_reflected_direction_rejected() {
        let (client_cipher, server_cipher) = establish_ephemeral_cipher_pair().unwrap();
        let msg = ClientEnvelope::Ping {
            client_ts_ms: 1_764_568_200_123,
        };
        let encoded = encode_encrypted_frame(&client_cipher, 42, &msg).unwrap();

        // 1. Wrong sequence number -> DecryptFailed
        let wrong_seq_err =
            decode_encrypted_frame::<ClientEnvelope>(&server_cipher, 43, &encoded).unwrap_err();
        assert!(matches!(wrong_seq_err, WireError::DecryptFailed));

        // 2. Reflection attack (feeding client->server frame back to client) -> DecryptFailed
        let reflected_err =
            decode_encrypted_frame::<ClientEnvelope>(&client_cipher, 42, &encoded).unwrap_err();
        assert!(matches!(reflected_err, WireError::DecryptFailed));

        // 3. Bit-flipped ciphertext -> DecryptFailed
        let mut tampered = encoded.clone();
        let last_idx = tampered.len() - 1;
        tampered[last_idx] ^= 0x55;
        let tampered_err =
            decode_encrypted_frame::<ClientEnvelope>(&server_cipher, 42, &tampered).unwrap_err();
        assert!(matches!(tampered_err, WireError::DecryptFailed));

        // 4. Truncated ciphertext body -> TruncatedFrame
        let truncated = &encoded[..encoded.len() - 2];
        let trunc_err =
            decode_encrypted_frame::<ClientEnvelope>(&server_cipher, 42, truncated).unwrap_err();
        assert!(matches!(trunc_err, WireError::TruncatedFrame { .. }));
    }

    #[test]
    fn deterministic_directional_nonce_layout_matches_spec() {
        let c2s_nonce =
            build_directional_nonce(FrameDirection::ClientToServer, 0x0102_0304_0506_0708);
        assert_eq!(
            c2s_nonce,
            [1, 0, 0, 0, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]
        );

        let s2c_nonce = build_directional_nonce(FrameDirection::ServerToClient, 1);
        assert_eq!(s2c_nonce, [2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
    }
}
