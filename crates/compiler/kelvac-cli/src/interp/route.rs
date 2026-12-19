use kelvac_ir::{
    IrRoute, compare_not_found_specificity, compare_route_specificity, route_segments,
};

pub(super) fn sort_route_indices(routes: &[IrRoute]) -> (Vec<usize>, Vec<usize>) {
    let mut regular: Vec<usize> = routes
        .iter()
        .enumerate()
        .filter(|(_, r)| !r.not_found)
        .map(|(i, _)| i)
        .collect();
    regular.sort_by(|&a, &b| compare_route_specificity(&routes[a].path, &routes[b].path));

    let mut not_found: Vec<usize> = routes
        .iter()
        .enumerate()
        .filter(|(_, r)| r.not_found)
        .map(|(i, _)| i)
        .collect();
    not_found.sort_by(|&a, &b| compare_not_found_specificity(&routes[a].path, &routes[b].path));

    (regular, not_found)
}

pub(super) fn match_sorted_route<'a>(
    routes: &'a [IrRoute],
    sorted_regular: &[usize],
    sorted_not_found: &[usize],
    path: &str,
) -> Option<&'a IrRoute> {
    let raw_segs = route_segments(path);
    let decoded_segs: Vec<String> = raw_segs.iter().map(|s| percent_decode(s)).collect();

    for &idx in sorted_regular {
        let route = &routes[idx];
        if route_pattern_matches(&route.path, &decoded_segs) {
            return Some(route);
        }
    }

    let decoded_joined = decoded_segs.join("/");
    for &idx in sorted_not_found {
        let route = &routes[idx];
        let p = route.path.trim_matches('/');
        if p.is_empty()
            || decoded_joined == p
            || decoded_joined
                .strip_prefix(p)
                .is_some_and(|rest| rest.starts_with('/'))
        {
            return Some(route);
        }
    }

    None
}

fn route_pattern_matches(pattern: &str, path_segs: &[String]) -> bool {
    let pat_segs = route_segments(pattern);
    let mut i = 0;
    while i < pat_segs.len() {
        let pat = pat_segs[i];
        if pat.starts_with('*') {
            return true;
        }
        if i >= path_segs.len() {
            return false;
        }
        if !pat.starts_with(':') && pat != path_segs[i] {
            return false;
        }
        i += 1;
    }
    i == path_segs.len()
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    if !bytes.contains(&b'%') {
        return input.to_owned();
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

const fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
