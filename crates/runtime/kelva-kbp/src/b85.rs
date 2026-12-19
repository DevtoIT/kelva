use std::error::Error;
use std::fmt;

pub const ALPHABET: &[u8; 85] =
    b"!#$%()*+,.0123456789:;=?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[]^_abcdefghijklmnopqrstuvwxyz{|}~";

const INVALID: u8 = 0xFF;

const DECODE_TABLE: [u8; 256] = {
    let mut table = [INVALID; 256];
    let mut i = 0;
    while i < 85 {
        table[ALPHABET[i] as usize] = i as u8;
        i += 1;
    }
    table
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum B85Error {
    InvalidLength(usize),
    InvalidByte { offset: usize, byte: u8 },
    Overflow { offset: usize },
}

impl fmt::Display for B85Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLength(len) => write!(f, "invalid kelva-b85 length: {len}"),
            Self::InvalidByte { offset, byte } => {
                write!(f, "invalid kelva-b85 byte 0x{byte:02X} at offset {offset}")
            }
            Self::Overflow { offset } => {
                write!(f, "kelva-b85 u32 overflow at offset {offset}")
            }
        }
    }
}

impl Error for B85Error {}

pub const fn encoded_len(input_len: usize) -> usize {
    let full_blocks = input_len / 4;
    let rem = input_len % 4;
    full_blocks * 5 + if rem == 0 { 0 } else { rem + 1 }
}

fn encode_u32_be(mut v: u32) -> [u8; 5] {
    let d4 = (v % 85) as usize;
    v /= 85;
    let d3 = (v % 85) as usize;
    v /= 85;
    let d2 = (v % 85) as usize;
    v /= 85;
    let d1 = (v % 85) as usize;
    let d0 = (v / 85) as usize;
    [
        ALPHABET[d0],
        ALPHABET[d1],
        ALPHABET[d2],
        ALPHABET[d3],
        ALPHABET[d4],
    ]
}

fn decode_b85_digits(bytes: &[u8], offset: usize) -> Result<u64, B85Error> {
    let mut acc: u64 = 0;
    for (i, &byte) in bytes.iter().enumerate() {
        let digit = DECODE_TABLE[usize::from(byte)];
        if digit == INVALID {
            return Err(B85Error::InvalidByte {
                offset: offset + i,
                byte,
            });
        }
        acc = acc * 85 + u64::from(digit);
    }
    Ok(acc)
}

pub fn encode_into(input: &[u8], out: &mut Vec<u8>) {
    out.reserve(encoded_len(input.len()));

    let (chunks, rem) = input.as_chunks::<4>();
    for chunk in chunks {
        out.extend_from_slice(&encode_u32_be(u32::from_be_bytes(*chunk)));
    }

    if !rem.is_empty() {
        let mut padded = [0u8; 4];
        padded[..rem.len()].copy_from_slice(rem);
        let digits = encode_u32_be(u32::from_be_bytes(padded));
        out.extend_from_slice(&digits[..=rem.len()]);
    }
}

pub fn encode(input: &[u8]) -> String {
    let mut out = Vec::with_capacity(encoded_len(input.len()));
    encode_into(input, &mut out);
    String::from_utf8(out).expect("kelva-b85 alphabet is valid ASCII")
}

pub fn decode(input: &[u8]) -> Result<Vec<u8>, B85Error> {
    let rem_len = input.len() % 5;
    if rem_len == 1 {
        return Err(B85Error::InvalidLength(input.len()));
    }

    let full_blocks = input.len() / 5;
    let out_len = full_blocks * 4 + if rem_len == 0 { 0 } else { rem_len - 1 };
    let mut out = Vec::with_capacity(out_len);

    let mut offset = 0;
    let (chunks, rem) = input.as_chunks::<5>();
    for chunk in chunks {
        let acc = decode_b85_digits(chunk, offset)?;
        let val = u32::try_from(acc).map_err(|_| B85Error::Overflow { offset })?;
        out.extend_from_slice(&val.to_be_bytes());
        offset += 5;
    }

    if !rem.is_empty() {
        let mut acc = decode_b85_digits(rem, offset)?;
        for _ in rem.len()..5 {
            acc = acc * 85 + 84;
        }
        let val = u32::try_from(acc).map_err(|_| B85Error::Overflow { offset })?;
        let bytes = val.to_be_bytes();
        out.extend_from_slice(&bytes[..rem.len() - 1]);
    }

    Ok(out)
}
