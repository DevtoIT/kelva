use crate::ssr::context::{SsrContext, TrustedHtml};

const UPPER_HEX: &[u8; 16] = b"0123456789ABCDEF";

fn sanitize_dynamic_tag(raw: &str) -> &str {
    if !raw.is_empty()
        && raw.as_bytes()[0].is_ascii_alphabetic()
        && raw.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        raw
    } else {
        "div"
    }
}

fn is_void_tag(tag: &str) -> bool {
    const VOID_TAGS: [&str; 14] = [
        "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param",
        "source", "track", "wbr",
    ];
    VOID_TAGS.iter().any(|&v| tag.eq_ignore_ascii_case(v))
}

pub fn open_dynamic_tag(ctx: &mut SsrContext, raw_tag: &str) {
    let tag = sanitize_dynamic_tag(raw_tag);
    ctx.write_raw(b"<");
    ctx.write_raw(tag.as_bytes());
}

pub fn close_dynamic_tag(ctx: &mut SsrContext, raw_tag: &str) {
    let tag = sanitize_dynamic_tag(raw_tag);
    if !is_void_tag(tag) {
        ctx.write_raw(b"</");
        ctx.write_raw(tag.as_bytes());
        ctx.write_raw(b">");
    }
}

pub trait DynamicAttrValue {
    fn write_dynamic_attr(&self, ctx: &mut SsrContext, name: &str);
}

impl DynamicAttrValue for bool {
    fn write_dynamic_attr(&self, ctx: &mut SsrContext, name: &str) {
        if *self {
            ctx.write_raw(b" ");
            ctx.write_raw(name.as_bytes());
        }
    }
}

impl DynamicAttrValue for str {
    fn write_dynamic_attr(&self, ctx: &mut SsrContext, name: &str) {
        ctx.write_raw(b" ");
        ctx.write_raw(name.as_bytes());
        ctx.write_raw(b"=\"");
        ctx.write_escaped(self);
        ctx.write_raw(b"\"");
    }
}

impl DynamicAttrValue for String {
    fn write_dynamic_attr(&self, ctx: &mut SsrContext, name: &str) {
        self.as_str().write_dynamic_attr(ctx, name);
    }
}

impl DynamicAttrValue for TrustedHtml {
    fn write_dynamic_attr(&self, ctx: &mut SsrContext, name: &str) {
        self.as_str().write_dynamic_attr(ctx, name);
    }
}

impl DynamicAttrValue for i32 {
    fn write_dynamic_attr(&self, ctx: &mut SsrContext, name: &str) {
        ctx.write_raw(b" ");
        ctx.write_raw(name.as_bytes());
        ctx.write_raw(b"=\"");
        ctx.write_i32(*self);
        ctx.write_raw(b"\"");
    }
}

impl DynamicAttrValue for i64 {
    fn write_dynamic_attr(&self, ctx: &mut SsrContext, name: &str) {
        ctx.write_raw(b" ");
        ctx.write_raw(name.as_bytes());
        ctx.write_raw(b"=\"");
        ctx.write_i64(*self);
        ctx.write_raw(b"\"");
    }
}

impl DynamicAttrValue for u32 {
    fn write_dynamic_attr(&self, ctx: &mut SsrContext, name: &str) {
        ctx.write_raw(b" ");
        ctx.write_raw(name.as_bytes());
        ctx.write_raw(b"=\"");
        ctx.write_u32(*self);
        ctx.write_raw(b"\"");
    }
}

impl DynamicAttrValue for f64 {
    fn write_dynamic_attr(&self, ctx: &mut SsrContext, name: &str) {
        ctx.write_raw(b" ");
        ctx.write_raw(name.as_bytes());
        ctx.write_raw(b"=\"");
        ctx.write_f64(*self);
        ctx.write_raw(b"\"");
    }
}

impl<T: DynamicAttrValue> DynamicAttrValue for Option<T> {
    fn write_dynamic_attr(&self, ctx: &mut SsrContext, name: &str) {
        if let Some(inner) = self {
            inner.write_dynamic_attr(ctx, name);
        }
    }
}

impl<T: DynamicAttrValue + ?Sized> DynamicAttrValue for &T {
    fn write_dynamic_attr(&self, ctx: &mut SsrContext, name: &str) {
        (**self).write_dynamic_attr(ctx, name);
    }
}

pub fn write_dynamic_attrs<'a, K, V, I>(ctx: &mut SsrContext, attrs: I)
where
    I: IntoIterator<Item = (&'a K, &'a V)>,
    K: AsRef<str> + ?Sized + 'a,
    V: DynamicAttrValue + ?Sized + 'a,
{
    for (raw_key, val) in attrs {
        let key = raw_key.as_ref();
        let name = if key == "className" { "class" } else { key };
        if !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':'))
        {
            val.write_dynamic_attr(ctx, name);
        }
    }
}

fn resolve_slice_bounds(len: usize, start: i32, end: Option<i32>) -> (usize, usize) {
    let len_i64 = i64::try_from(len).unwrap_or(i64::MAX);
    let raw_start = i64::from(start);
    let raw_end = end.map_or(len_i64, i64::from);

    let s = if raw_start < 0 {
        (len_i64 + raw_start).max(0)
    } else {
        raw_start.min(len_i64)
    };
    let e = if raw_end < 0 {
        (len_i64 + raw_end).max(0)
    } else {
        raw_end.min(len_i64)
    };
    (s as usize, e as usize)
}

pub fn js_str_slice(s: &str, start: i32, end: Option<i32>) -> String {
    if s.is_ascii() {
        let (st, en) = resolve_slice_bounds(s.len(), start, end);
        return if st < en {
            s[st..en].to_owned()
        } else {
            String::new()
        };
    }

    let units: Vec<u16> = s.encode_utf16().collect();
    let (st, en) = resolve_slice_bounds(units.len(), start, end);
    if st < en {
        String::from_utf16_lossy(&units[st..en])
    } else {
        String::new()
    }
}

pub fn js_arr_slice<T: Clone>(items: &[T], start: i32, end: Option<i32>) -> Vec<T> {
    let (st, en) = resolve_slice_bounds(items.len(), start, end);
    if st < en {
        items[st..en].to_vec()
    } else {
        Vec::new()
    }
}

pub fn js_arr_at<T: Clone>(items: &[T], index: i32) -> Option<T> {
    let len = i64::try_from(items.len()).ok()?;
    let raw = i64::from(index);
    let resolved = if raw < 0 { len + raw } else { raw };
    if resolved < 0 || resolved >= len {
        None
    } else {
        items.get(resolved as usize).cloned()
    }
}

pub fn js_to_number(s: &str) -> f64 {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return 0.0;
    }
    match trimmed {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        return parse_unsigned_radix(hex, 16);
    }
    if let Some(bin) = trimmed
        .strip_prefix("0b")
        .or_else(|| trimmed.strip_prefix("0B"))
    {
        return parse_unsigned_radix(bin, 2);
    }
    if let Some(oct) = trimmed
        .strip_prefix("0o")
        .or_else(|| trimmed.strip_prefix("0O"))
    {
        return parse_unsigned_radix(oct, 8);
    }
    trimmed
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .unwrap_or(f64::NAN)
}

fn parse_unsigned_radix(digits: &str, radix: u32) -> f64 {
    if digits.starts_with(['+', '-']) {
        return f64::NAN;
    }
    u64::from_str_radix(digits, radix).map_or(f64::NAN, |v| v as f64)
}

pub fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        let unescaped = b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            );
        if unescaped {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(UPPER_HEX[usize::from(b >> 4)] as char);
            out.push(UPPER_HEX[usize::from(b & 0x0F)] as char);
        }
    }
    out
}
