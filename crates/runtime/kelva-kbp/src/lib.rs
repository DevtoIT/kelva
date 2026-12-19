pub mod b85;
pub mod format;
pub mod stream;

mod builder;
#[cfg(feature = "handles")]
mod handle;
mod hex;
mod rpc;
mod slot;
mod util;

pub use b85::B85Error;
pub use builder::KbpBuilder;
#[cfg(feature = "handles")]
pub use handle::{
    HANDLE_UUID_LEN, HandleCodec, HandleError, Keyring, MAC_LEN, NONCE_LEN, OpenedStateless,
    STATELESS_HEADER_LEN, STATELESS_OVERHEAD, StatelessHeader, TAG_LEN, VAULT_HANDLE_LEN,
    VerifiedVaultHandle,
};
pub use hex::{decode_hex_array, encode_hex, is_lowercase_hex, push_hex};
pub use rpc::{KVRQ_HEADER_LEN, KVRQ_MAGIC, RpcError, RpcMap, RpcRequest, RpcSlotArray};
pub use slot::{
    BindingKind, FLAG_DELTA_FRAME, FLAG_LITTLE_ENDIAN, HEADER_LEN, HandleMode, KBP_MAGIC,
    LEXICAL_SCOPE_SENTINEL, NO_PARENT_SCOPE, STR_LEN_PREFIX_SENTINEL, ServerHandle, Tag,
    TaggedSlot, WIRE_VERSION, pack_id, unpack_id,
};
pub use util::{
    ACTOR_HASH_LEN, HANDLE_FLAG_BIND_USER_ID, KEY_LEN, actor_hash, client_actor_hash,
    compute_rpc_id, derive_key, extract_kbp_handles, handle_schema_id, user_actor_hash,
};
