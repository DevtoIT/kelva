use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;

use chacha20poly1305::aead::{Aead, AeadInOut, Payload};
use chacha20poly1305::{Key, KeyInit, XChaCha20Poly1305, XNonce};
use subtle::ConstantTimeEq;

use crate::hex::{decode_hex_array, is_lowercase_hex, push_hex};
use crate::util::{ACTOR_HASH_LEN, HANDLE_FLAG_BIND_USER_ID, KEY_LEN, derive_key};

pub const NONCE_LEN: usize = 24;
pub const TAG_LEN: usize = 16;
pub const STATELESS_HEADER_LEN: usize = 16;
pub const STATELESS_OVERHEAD: usize = STATELESS_HEADER_LEN + NONCE_LEN + TAG_LEN;
pub const HANDLE_UUID_LEN: usize = 16;
pub const MAC_LEN: usize = 32;
pub const VAULT_HANDLE_LEN: usize = 64;

const MODE1_DOMAIN: &[u8; 7] = b"KLVA-H1";
const MODE2_DOMAIN: &[u8; 7] = b"KLVA-H2";
const MODE1_KEY_CTX: &str = "kelva-kbp v1 stateless-xchacha20poly1305";
const MODE2_KEY_CTX: &str = "kelva-kbp v1 vault-blake3-mac";
const COOKIE_KEY_CTX: &str = "kelva-kbp v1 client-id-mac";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandleError {
    RngFailed,
    InvalidLength,
    InvalidFormat,
    UnknownKeyId(u16),
    SchemaMismatch { expected: u16, actual: u16 },
    Expired { expires_unix: i64 },
    AuthenticationFailed,
}

impl fmt::Display for HandleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RngFailed => f.write_str("failed to generate random nonce"),
            Self::InvalidLength => f.write_str("invalid handle token length"),
            Self::InvalidFormat => f.write_str("invalid handle header format"),
            Self::UnknownKeyId(id) => write!(f, "unknown handle key_id: {id}"),
            Self::SchemaMismatch { expected, actual } => {
                write!(
                    f,
                    "handle schema mismatch: expected {expected}, got {actual}"
                )
            }
            Self::Expired { expires_unix } => {
                write!(f, "handle expired at unix timestamp {expires_unix}")
            }
            Self::AuthenticationFailed => f.write_str("handle authentication failed"),
        }
    }
}

impl Error for HandleError {}

#[derive(Clone)]
struct KeyEntry {
    master: [u8; KEY_LEN],
    aead_key: [u8; KEY_LEN],
    vault_key: [u8; KEY_LEN],
    cookie_key: [u8; KEY_LEN],
}

impl KeyEntry {
    fn from_master(master: [u8; KEY_LEN]) -> Self {
        Self {
            aead_key: derive_key(MODE1_KEY_CTX, &master),
            vault_key: derive_key(MODE2_KEY_CTX, &master),
            cookie_key: derive_key(COOKIE_KEY_CTX, &master),
            master,
        }
    }
}

#[derive(Clone)]
pub struct Keyring {
    active_key_id: u16,
    keys: BTreeMap<u16, KeyEntry>,
}

impl fmt::Debug for Keyring {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let key_ids: Vec<u16> = self.keys.keys().copied().collect();
        f.debug_struct("Keyring")
            .field("active_key_id", &self.active_key_id)
            .field("key_ids", &key_ids)
            .finish_non_exhaustive()
    }
}

impl Keyring {
    pub fn new(active_key_id: u16, active_key: [u8; KEY_LEN]) -> Self {
        let mut keys = BTreeMap::new();
        keys.insert(active_key_id, KeyEntry::from_master(active_key));
        Self {
            active_key_id,
            keys,
        }
    }

    pub fn add_key(&mut self, key_id: u16, key: [u8; KEY_LEN]) {
        self.keys.insert(key_id, KeyEntry::from_master(key));
    }

    pub fn rotate(&mut self, new_key_id: u16, new_key: [u8; KEY_LEN]) {
        self.keys.insert(new_key_id, KeyEntry::from_master(new_key));
        self.active_key_id = new_key_id;
    }

    pub fn remove_key(&mut self, key_id: u16) -> bool {
        if key_id == self.active_key_id {
            return false;
        }
        self.keys.remove(&key_id).is_some()
    }

    pub const fn active_key_id(&self) -> u16 {
        self.active_key_id
    }

    pub fn get(&self, key_id: u16) -> Option<&[u8; KEY_LEN]> {
        self.keys.get(&key_id).map(|entry| &entry.master)
    }

    pub fn active_key(&self) -> (u16, &[u8; KEY_LEN]) {
        let entry = &self.keys[&self.active_key_id];
        (self.active_key_id, &entry.master)
    }

    fn get_entry(&self, key_id: u16) -> Option<&KeyEntry> {
        self.keys.get(&key_id)
    }

    fn active_entry(&self) -> (u16, &KeyEntry) {
        (self.active_key_id, &self.keys[&self.active_key_id])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatelessHeader {
    pub key_id: u16,
    pub schema_id: u16,
    pub flags: u16,
    pub expires_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedStateless {
    pub key_id: u16,
    pub schema_id: u16,
    pub flags: u16,
    pub expires_unix: i64,
    pub plaintext: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifiedVaultHandle {
    pub key_id: u16,
    pub schema_id: u16,
    pub origin_node_id: u32,
    pub expires_unix: i64,
    pub handle_uuid: [u8; HANDLE_UUID_LEN],
}

#[derive(Clone)]
pub struct HandleCodec {
    keyring: Keyring,
}

impl fmt::Debug for HandleCodec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HandleCodec")
            .field("keyring", &self.keyring)
            .finish()
    }
}

impl HandleCodec {
    pub const fn new(keyring: Keyring) -> Self {
        Self { keyring }
    }

    pub const fn keyring(&self) -> &Keyring {
        &self.keyring
    }

    pub const fn keyring_mut(&mut self) -> &mut Keyring {
        &mut self.keyring
    }

    pub fn peek_stateless_header(token: &[u8]) -> Result<StatelessHeader, HandleError> {
        if token.len() < STATELESS_OVERHEAD {
            return Err(HandleError::InvalidLength);
        }
        let key_id = u16::from_le_bytes([token[0], token[1]]);
        let schema_id = u16::from_le_bytes([token[2], token[3]]);
        let flags = u16::from_le_bytes([token[4], token[5]]);
        let reserved = u16::from_le_bytes([token[6], token[7]]);
        if reserved != 0 {
            return Err(HandleError::InvalidFormat);
        }
        let expires_unix = i64::from_le_bytes([
            token[8], token[9], token[10], token[11], token[12], token[13], token[14], token[15],
        ]);
        Ok(StatelessHeader {
            key_id,
            schema_id,
            flags,
            expires_unix,
        })
    }

    pub fn seal_stateless(
        &self,
        schema_id: u16,
        flags: u16,
        expires_unix: i64,
        actor_hash: &[u8; ACTOR_HASH_LEN],
        plaintext: &[u8],
    ) -> Result<Vec<u8>, HandleError> {
        let (key_id, entry) = self.keyring.active_entry();
        let mut nonce_bytes = [0u8; NONCE_LEN];
        getrandom::fill(&mut nonce_bytes).map_err(|_| HandleError::RngFailed)?;

        let aad = build_mode1_aad(key_id, schema_id, flags, expires_unix, actor_hash);
        let cipher = XChaCha20Poly1305::new(&Key::from(entry.aead_key));

        let mut out = Vec::with_capacity(STATELESS_OVERHEAD + plaintext.len());
        out.extend_from_slice(&key_id.to_le_bytes());
        out.extend_from_slice(&schema_id.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&expires_unix.to_le_bytes());
        out.extend_from_slice(&nonce_bytes);
        let ct_start = out.len();
        out.extend_from_slice(plaintext);

        let tag = cipher
            .encrypt_inout_detached(
                &XNonce::from(nonce_bytes),
                &aad,
                (&mut out[ct_start..]).into(),
            )
            .map_err(|_| HandleError::AuthenticationFailed)?;
        out.extend_from_slice(&tag);
        Ok(out)
    }

    pub fn open_stateless(
        &self,
        token: &[u8],
        expected_schema_id: u16,
        now_unix: i64,
        actor_hash: &[u8; ACTOR_HASH_LEN],
    ) -> Result<OpenedStateless, HandleError> {
        let header = Self::peek_stateless_header(token)?;
        if (header.flags & HANDLE_FLAG_BIND_USER_ID) != 0 && actor_hash == &[0u8; ACTOR_HASH_LEN] {
            return Err(HandleError::AuthenticationFailed);
        }
        let entry = self
            .keyring
            .get_entry(header.key_id)
            .ok_or(HandleError::UnknownKeyId(header.key_id))?;

        let mut nonce_bytes = [0u8; NONCE_LEN];
        nonce_bytes.copy_from_slice(&token[STATELESS_HEADER_LEN..STATELESS_HEADER_LEN + NONCE_LEN]);
        let ct_and_tag = &token[STATELESS_HEADER_LEN + NONCE_LEN..];

        let aad = build_mode1_aad(
            header.key_id,
            header.schema_id,
            header.flags,
            header.expires_unix,
            actor_hash,
        );
        let cipher = XChaCha20Poly1305::new(&Key::from(entry.aead_key));
        let plaintext = cipher
            .decrypt(
                &XNonce::from(nonce_bytes),
                Payload {
                    msg: ct_and_tag,
                    aad: &aad,
                },
            )
            .map_err(|_| HandleError::AuthenticationFailed)?;

        if header.schema_id != expected_schema_id {
            return Err(HandleError::SchemaMismatch {
                expected: expected_schema_id,
                actual: header.schema_id,
            });
        }
        if now_unix >= header.expires_unix {
            return Err(HandleError::Expired {
                expires_unix: header.expires_unix,
            });
        }

        Ok(OpenedStateless {
            key_id: header.key_id,
            schema_id: header.schema_id,
            flags: header.flags,
            expires_unix: header.expires_unix,
            plaintext,
        })
    }

    pub fn seal_vault(
        &self,
        schema_id: u16,
        origin_node_id: u32,
        expires_unix: i64,
        handle_uuid: [u8; HANDLE_UUID_LEN],
        actor_hash: &[u8; ACTOR_HASH_LEN],
    ) -> [u8; VAULT_HANDLE_LEN] {
        let (key_id, entry) = self.keyring.active_entry();
        let mac_input = build_mode2_mac_input(
            key_id,
            schema_id,
            origin_node_id,
            expires_unix,
            &handle_uuid,
            actor_hash,
        );
        let tag = blake3::keyed_hash(&entry.vault_key, &mac_input);

        let mut out = [0u8; VAULT_HANDLE_LEN];
        out[0..2].copy_from_slice(&key_id.to_le_bytes());
        out[2..4].copy_from_slice(&schema_id.to_le_bytes());
        out[4..8].copy_from_slice(&origin_node_id.to_le_bytes());
        out[8..16].copy_from_slice(&expires_unix.to_le_bytes());
        out[16..32].copy_from_slice(&handle_uuid);
        out[32..64].copy_from_slice(tag.as_bytes());
        out
    }

    pub fn verify_vault(
        &self,
        token: &[u8],
        expected_schema_id: u16,
        now_unix: i64,
        actor_hash: &[u8; ACTOR_HASH_LEN],
    ) -> Result<VerifiedVaultHandle, HandleError> {
        if token.len() != VAULT_HANDLE_LEN {
            return Err(HandleError::InvalidLength);
        }

        let key_id = u16::from_le_bytes([token[0], token[1]]);
        let schema_id = u16::from_le_bytes([token[2], token[3]]);
        let origin_node_id = u32::from_le_bytes([token[4], token[5], token[6], token[7]]);
        let expires_unix = i64::from_le_bytes([
            token[8], token[9], token[10], token[11], token[12], token[13], token[14], token[15],
        ]);
        let mut handle_uuid = [0u8; HANDLE_UUID_LEN];
        handle_uuid.copy_from_slice(&token[16..32]);
        let provided_mac = &token[32..64];

        let entry = self
            .keyring
            .get_entry(key_id)
            .ok_or(HandleError::UnknownKeyId(key_id))?;

        let mac_input = build_mode2_mac_input(
            key_id,
            schema_id,
            origin_node_id,
            expires_unix,
            &handle_uuid,
            actor_hash,
        );
        let expected_mac = blake3::keyed_hash(&entry.vault_key, &mac_input);
        if !bool::from(expected_mac.as_bytes().as_slice().ct_eq(provided_mac)) {
            return Err(HandleError::AuthenticationFailed);
        }

        if schema_id != expected_schema_id {
            return Err(HandleError::SchemaMismatch {
                expected: expected_schema_id,
                actual: schema_id,
            });
        }
        if now_unix >= expires_unix {
            return Err(HandleError::Expired { expires_unix });
        }

        Ok(VerifiedVaultHandle {
            key_id,
            schema_id,
            origin_node_id,
            expires_unix,
            handle_uuid,
        })
    }

    pub fn sign_client_id(&self, cid: &str) -> String {
        let (key_id, entry) = self.keyring.active_entry();
        let digest = blake3::keyed_hash(&entry.cookie_key, cid.as_bytes());
        let tag = &digest.as_bytes()[..16];
        let mut out = String::with_capacity(5 + cid.len() + 1 + 32);
        push_hex(&mut out, &key_id.to_be_bytes());
        out.push('.');
        out.push_str(cid);
        out.push('.');
        push_hex(&mut out, tag);
        out
    }

    pub fn verify_client_id<'a>(&self, token: &'a str) -> Option<&'a str> {
        let (key_hex, rest) = token.split_once('.')?;
        let (cid, mac_hex) = rest.split_once('.')?;
        if key_hex.len() != 4 || cid.len() != 32 || !is_lowercase_hex(cid) {
            return None;
        }
        let key_id_bytes = decode_hex_array::<2>(key_hex)?;
        let key_id = u16::from_be_bytes(key_id_bytes);
        let entry = self.keyring.get_entry(key_id)?;
        let provided_tag = decode_hex_array::<16>(mac_hex)?;
        let expected = blake3::keyed_hash(&entry.cookie_key, cid.as_bytes());
        let expected_tag = &expected.as_bytes()[..16];
        if bool::from(expected_tag.ct_eq(provided_tag.as_slice())) {
            Some(cid)
        } else {
            None
        }
    }
}

fn build_mode1_aad(
    key_id: u16,
    schema_id: u16,
    flags: u16,
    expires_unix: i64,
    actor_hash: &[u8; ACTOR_HASH_LEN],
) -> [u8; 53] {
    let mut aad = [0u8; 53];
    aad[0..7].copy_from_slice(MODE1_DOMAIN);
    aad[7..9].copy_from_slice(&key_id.to_le_bytes());
    aad[9..11].copy_from_slice(&schema_id.to_le_bytes());
    aad[11..13].copy_from_slice(&flags.to_le_bytes());
    aad[13..21].copy_from_slice(&expires_unix.to_le_bytes());
    aad[21..53].copy_from_slice(actor_hash);
    aad
}

fn build_mode2_mac_input(
    key_id: u16,
    schema_id: u16,
    origin_node_id: u32,
    expires_unix: i64,
    handle_uuid: &[u8; HANDLE_UUID_LEN],
    actor_hash: &[u8; ACTOR_HASH_LEN],
) -> [u8; 71] {
    let mut msg = [0u8; 71];
    msg[0..7].copy_from_slice(MODE2_DOMAIN);
    msg[7..9].copy_from_slice(&key_id.to_le_bytes());
    msg[9..11].copy_from_slice(&schema_id.to_le_bytes());
    msg[11..15].copy_from_slice(&origin_node_id.to_le_bytes());
    msg[15..23].copy_from_slice(&expires_unix.to_le_bytes());
    msg[23..39].copy_from_slice(handle_uuid);
    msg[39..71].copy_from_slice(actor_hash);
    msg
}
