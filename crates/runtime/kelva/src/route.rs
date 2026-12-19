use std::collections::BTreeMap;

pub fn percent_decode_segment(input: &str) -> String {
    let bytes = input.as_bytes();
    if !bytes.contains(&b'%') {
        return input.to_owned();
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn path_segments(trimmed: &str) -> impl Iterator<Item = &str> {
    (!trimmed.is_empty())
        .then(|| trimmed.split('/'))
        .into_iter()
        .flatten()
}

pub fn match_route_path(pattern: &str, path: &str) -> Option<BTreeMap<String, String>> {
    let pat_trimmed = pattern.trim_matches('/');
    let path_trimmed = path.trim_matches('/');
    let pat_iter = path_segments(pat_trimmed);
    let mut path_iter = path_segments(path_trimmed);
    let mut params = BTreeMap::new();

    for pat in pat_iter {
        if let Some(name) = pat.strip_prefix('*') {
            let mut rest = String::new();
            for (idx, seg) in path_iter.enumerate() {
                if idx > 0 {
                    rest.push('/');
                }
                rest.push_str(&percent_decode_segment(seg));
            }
            params.insert(name.to_owned(), rest);
            return Some(params);
        }
        let seg = path_iter.next()?;
        if let Some(name) = pat.strip_prefix(':') {
            params.insert(name.to_owned(), percent_decode_segment(seg));
        } else if pat != seg {
            return None;
        }
    }

    if path_iter.next().is_none() {
        Some(params)
    } else {
        None
    }
}

pub fn match_not_found_prefix(prefix: &str, path: &str) -> bool {
    let p = prefix.trim_matches('/');
    if p.is_empty() {
        return true;
    }
    let target = path.trim_matches('/');
    target == p || (target.starts_with(p) && target.as_bytes().get(p.len()) == Some(&b'/'))
}
