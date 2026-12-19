use crate::slot::HEADER_LEN;

pub const HANDLE_FLAG_BIND_USER_ID: u16 = 0x0001;
pub const KEY_LEN: usize = 32;
pub const ACTOR_HASH_LEN: usize = 32;

const HANDLE_TABLE_HEADER_OFF: usize = 0x28;

pub const fn handle_schema_id(name: &str) -> u16 {
    let bytes = name.as_bytes();
    let mut hash: u32 = 0x811C_9DC5;
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u32;
        hash = hash.wrapping_mul(0x0100_0193);
        i += 1;
    }
    let folded = ((hash >> 16) ^ (hash & 0xFFFF)) as u16;
    if folded == 0 { 1 } else { folded }
}

pub fn compute_rpc_id(source_file: &str, name: &str) -> u32 {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"KLVA-RPC-V1\0");
    hasher.update(source_file.as_bytes());
    hasher.update(b"\0");
    hasher.update(name.as_bytes());
    let digest = hasher.finalize();
    let b = digest.as_bytes();
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

pub fn derive_key(context: &str, input: &[u8]) -> [u8; KEY_LEN] {
    blake3::derive_key(context, input)
}

pub fn actor_hash(input: &[u8]) -> [u8; ACTOR_HASH_LEN] {
    *blake3::hash(input).as_bytes()
}

pub fn client_actor_hash(cid: &[u8]) -> [u8; ACTOR_HASH_LEN] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"cid:");
    hasher.update(cid);
    *hasher.finalize().as_bytes()
}

pub fn user_actor_hash(user_id: &[u8]) -> [u8; ACTOR_HASH_LEN] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"uid:");
    hasher.update(user_id);
    *hasher.finalize().as_bytes()
}

pub fn extract_kbp_handles(frame: &[u8]) -> Vec<&[u8]> {
    if frame.len() < HEADER_LEN {
        return Vec::new();
    }
    let table_off = u32::from_le_bytes([
        frame[HANDLE_TABLE_HEADER_OFF],
        frame[HANDLE_TABLE_HEADER_OFF + 1],
        frame[HANDLE_TABLE_HEADER_OFF + 2],
        frame[HANDLE_TABLE_HEADER_OFF + 3],
    ]) as usize;
    if table_off == 0 {
        return Vec::new();
    }
    let Some(dir_start) = table_off.checked_add(8) else {
        return Vec::new();
    };
    if dir_start > frame.len() {
        return Vec::new();
    }
    let count = u32::from_le_bytes([
        frame[table_off],
        frame[table_off + 1],
        frame[table_off + 2],
        frame[table_off + 3],
    ]) as usize;
    let Some(dir_bytes) = count.checked_mul(8) else {
        return Vec::new();
    };
    let Some(dir_end) = dir_start.checked_add(dir_bytes) else {
        return Vec::new();
    };
    if dir_end > frame.len() {
        return Vec::new();
    }

    let mut out = Vec::with_capacity(count);
    for idx in 0..count {
        let pos = dir_start + idx * 8;
        let rel_off =
            u32::from_le_bytes([frame[pos], frame[pos + 1], frame[pos + 2], frame[pos + 3]])
                as usize;
        let blob_len = u32::from_le_bytes([
            frame[pos + 4],
            frame[pos + 5],
            frame[pos + 6],
            frame[pos + 7],
        ]) as usize;
        let slice = table_off
            .checked_add(rel_off)
            .and_then(|start| start.checked_add(blob_len).map(|end| (start, end)))
            .and_then(|(start, end)| frame.get(start..end))
            .unwrap_or(&[]);
        out.push(slice);
    }
    out
}
