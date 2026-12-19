use std::io::Write;

const BASE36_DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";

const ESCAPE_TABLE: [u8; 256] = {
    let mut table = [0u8; 256];
    table[b'&' as usize] = 1;
    table[b'<' as usize] = 2;
    table[b'>' as usize] = 3;
    table[b'"' as usize] = 4;
    table[b'\'' as usize] = 5;
    table
};

const ESCAPE_REPLACEMENTS: [&[u8]; 6] = [b"", b"&amp;", b"&lt;", b"&gt;", b"&quot;", b"&#39;"];

pub fn write_escaped(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    let mut last = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let esc = ESCAPE_TABLE[usize::from(b)];
        if esc != 0 {
            if last < i {
                out.extend_from_slice(&bytes[last..i]);
            }
            out.extend_from_slice(ESCAPE_REPLACEMENTS[usize::from(esc)]);
            last = i + 1;
        }
    }
    if last < bytes.len() {
        out.extend_from_slice(&bytes[last..]);
    }
}

pub fn escape_html_bytes(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    write_escaped(&mut out, s);
    out
}

pub fn try_utf16_len(s: &str) -> Option<u16> {
    let mut units: usize = 0;
    let mut prev: u8 = 0;
    for &b in s.as_bytes() {
        if b == b'\n' && prev == b'\r' {
            prev = b;
            continue;
        }
        if (b & 0xC0) != 0x80 {
            units += 1 + usize::from(b >= 0xF0);
        }
        prev = b;
    }
    u16::try_from(units).ok()
}

pub fn utf16_len(s: &str) -> u16 {
    try_utf16_len(s).unwrap_or(u16::MAX)
}

pub fn format_fixed(val: f64, digits: u8) -> String {
    if val.is_nan() {
        return "NaN".to_owned();
    }
    if val.is_infinite() {
        return if val.is_sign_negative() {
            "-Infinity".to_owned()
        } else {
            "Infinity".to_owned()
        };
    }
    let normalized = if val == 0.0 { 0.0 } else { val };
    let precision = usize::from(digits.min(20));
    format!("{normalized:.precision$}")
}

pub fn write_base36_u32(out: &mut Vec<u8>, mut n: u32) {
    if n == 0 {
        out.push(b'0');
        return;
    }
    let mut buf = [0u8; 7];
    let mut i = buf.len();
    while n > 0 {
        i -= 1;
        buf[i] = BASE36_DIGITS[(n % 36) as usize];
        n /= 36;
    }
    out.extend_from_slice(&buf[i..]);
}

pub fn write_u32(out: &mut Vec<u8>, n: u32) -> usize {
    write_u64_decimal(out, u64::from(n))
}

pub fn write_i32(out: &mut Vec<u8>, n: i32) -> usize {
    write_i64(out, i64::from(n))
}

pub fn write_i64(out: &mut Vec<u8>, n: i64) -> usize {
    let mut written = 0;
    if n < 0 {
        out.push(b'-');
        written = 1;
    }
    written + write_u64_decimal(out, n.unsigned_abs())
}

pub fn write_f64(out: &mut Vec<u8>, n: f64) -> usize {
    let start = out.len();
    if n.is_nan() {
        out.extend_from_slice(b"NaN");
    } else if n.is_infinite() {
        if n.is_sign_negative() {
            out.extend_from_slice(b"-Infinity");
        } else {
            out.extend_from_slice(b"Infinity");
        }
    } else if n == 0.0 {
        out.push(b'0');
    } else {
        let _ = write!(out, "{n}");
    }
    out.len() - start
}

pub fn write_bool(out: &mut Vec<u8>, b: bool) -> usize {
    let slice = if b {
        b"true".as_slice()
    } else {
        b"false".as_slice()
    };
    out.extend_from_slice(slice);
    slice.len()
}

fn write_u64_decimal(out: &mut Vec<u8>, mut n: u64) -> usize {
    if n == 0 {
        out.push(b'0');
        return 1;
    }
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    while n > 0 {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    let slice = &buf[i..];
    out.extend_from_slice(slice);
    slice.len()
}
