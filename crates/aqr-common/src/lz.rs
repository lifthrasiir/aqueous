//! What the LZ parsers and their records share (aqr-lzo, aqr-azo, aqr-lha, aqr-bvx, aqr-lzma,
//! aqr-rar, aqr-lzx): the length of a match, and the length-limited Huffman code of aqr-lzx and
//! aqr-xpress.

/// The length of the common prefix of `d[a..]` and `d[b..]`, `a < b`, up to the end of `d`.
#[inline]
pub fn lcp(d: &[u8], a: usize, b: usize) -> usize {
    lcp_up(d, a, b, usize::MAX)
}

/// [`lcp`] up to `cap` bytes.
// (inlined natively, where its callers' loops are hot; called in Wasm, whose modules grow by
// some kilobytes each otherwise)
#[cfg_attr(not(target_arch = "wasm32"), inline)]
#[cfg_attr(target_arch = "wasm32", inline(never))]
pub fn lcp_up(d: &[u8], a: usize, b: usize, cap: usize) -> usize {
    let n = cap.min(d.len() - b);
    // (both sides cut to `n` bytes first, so that the words within them are not checked again)
    let (x, y) = (&d[a..a + n], &d[b..b + n]);
    let mut i = 0;
    // (not `as_chunks`: the same code, but other bytes of the modules that link it, ten of them)
    #[allow(clippy::chunks_exact_to_as_chunks)]
    for (p, q) in x.chunks_exact(8).zip(y.chunks_exact(8)) {
        let w = u64::from_le_bytes(p.try_into().unwrap()) ^ u64::from_le_bytes(q.try_into().unwrap());
        if w != 0 {
            return i + (w.trailing_zeros() / 8) as usize;
        }
        i += 8;
    }
    while i < n && x[i] == y[i] {
        i += 1;
    }
    i
}

/// Code lengths of a Huffman code of `freqs`, at most `limit` bits: the two least frequent
/// merged first (the lower symbol or the earlier merge first on ties), lengths past the limit
/// cut and the code mended by lengthening the longest codes below it. Symbols of no frequency
/// get none.
pub fn huffman(freqs: &[u32], limit: u8, out: &mut [u8]) {
    out.fill(0);
    let used: Vec<usize> = (0..freqs.len()).filter(|&s| freqs[s] > 0).collect();
    match used.len() {
        0 => return,
        1 => {
            out[used[0]] = 1;
            return;
        }
        _ => {}
    }
    // nodes: leaves then merges; each with its parent
    let n = used.len();
    let mut weight: Vec<u64> = used.iter().map(|&s| freqs[s] as u64).collect();
    let mut parent = vec![usize::MAX; 2 * n - 1];
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by_key(|&i| (weight[i], i));
    // two queues: leaves by weight, merges in the order made (their weights do not decrease)
    let (mut li, mut merges, mut mi) = (0, Vec::with_capacity(n - 1), 0);
    for _ in 0..n - 1 {
        let mut take = |weight: &Vec<u64>, merges: &Vec<usize>| {
            let leaf = order.get(li).map(|&i| weight[i]);
            let merge = merges.get(mi).map(|&i: &usize| weight[i]);
            match (leaf, merge) {
                (Some(l), Some(m)) if l <= m => {
                    li += 1;
                    order[li - 1]
                }
                (Some(_), None) => {
                    li += 1;
                    order[li - 1]
                }
                _ => {
                    mi += 1;
                    merges[mi - 1]
                }
            }
        };
        let a = take(&weight, &merges);
        let b = take(&weight, &merges);
        let node = weight.len();
        weight.push(weight[a] + weight[b]);
        parent[a] = node;
        parent[b] = node;
        merges.push(node);
    }
    let mut depth = vec![0u32; 2 * n - 1];
    for i in (0..2 * n - 2).rev() {
        depth[i] = depth[parent[i]] + 1;
    }
    let mut lens: Vec<u32> = depth[..n].to_vec();
    // past the limit: cut, then lengthen the longest codes below it until the code fits
    if lens.iter().any(|&l| l > limit as u32) {
        lens.iter_mut().for_each(|l| *l = (*l).min(limit as u32));
        let kraft = |lens: &[u32]| lens.iter().map(|&l| 1u64 << (limit as u32 - l)).sum::<u64>();
        let mut by: Vec<usize> = (0..n).collect();
        by.sort_by_key(|&i| (std::cmp::Reverse(lens[i]), weight[i], i));
        while kraft(&lens) > 1 << limit {
            let i = *by.iter().find(|&&i| lens[i] < limit as u32).expect("a code fits");
            lens[i] += 1;
            by.sort_by_key(|&i| (std::cmp::Reverse(lens[i]), weight[i], i));
        }
    }
    for (k, &s) in used.iter().enumerate() {
        out[s] = lens[k] as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_prefixes() {
        let d = b"abcdefghijk_abcdefghijk_abcdefgh!";
        assert_eq!(lcp(d, 0, 12), 20);
        assert_eq!(lcp(d, 12, 24), 8);
        assert_eq!(lcp_up(d, 0, 12, 5), 5);
        assert_eq!(lcp_up(d, 0, 12, 100), 20);
        assert_eq!(lcp(d, 0, 1), 0);
        assert_eq!(lcp(b"aaaa", 0, 1), 3);
    }
}
