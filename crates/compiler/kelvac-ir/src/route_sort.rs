use std::cmp::Ordering;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SegRank {
    Static = 0,
    Param = 1,
    CatchAll = 2,
}

pub fn route_segments(path: &str) -> Vec<&str> {
    let trimmed = path.trim_matches('/');
    if trimmed.is_empty() {
        Vec::new()
    } else {
        trimmed.split('/').collect()
    }
}

fn seg_rank(seg: &str) -> SegRank {
    if seg.starts_with('*') {
        SegRank::CatchAll
    } else if seg.starts_with(':') {
        SegRank::Param
    } else {
        SegRank::Static
    }
}

pub fn compare_route_specificity(a: &str, b: &str) -> Ordering {
    let a_segs = route_segments(a);
    let b_segs = route_segments(b);
    let a_catch = a_segs.iter().any(|s| s.starts_with('*'));
    let b_catch = b_segs.iter().any(|s| s.starts_with('*'));

    a_catch
        .cmp(&b_catch)
        .then_with(|| {
            for (sa, sb) in a_segs.iter().zip(b_segs.iter()) {
                let ord = seg_rank(sa).cmp(&seg_rank(sb));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            b_segs.len().cmp(&a_segs.len())
        })
        .then_with(|| a.cmp(b))
}

pub fn compare_not_found_specificity(a: &str, b: &str) -> Ordering {
    b.len().cmp(&a.len()).then_with(|| a.cmp(b))
}
