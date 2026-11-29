//! In-memory history and the fuzzy scorer.

use std::collections::HashSet;

/// Unique past command lines (oldest first), most recent occurrence kept.
#[derive(Default)]
pub struct MemHistory {
    entries: Vec<String>,
}

impl MemHistory {
    /// Parse a bash history file: skips `#<timestamp>` lines, blank lines and
    /// lines starting with a space; dedupes keeping the most recent.
    pub fn parse(data: &str) -> MemHistory {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut rev: Vec<String> = Vec::new();
        for line in data.lines().rev() {
            if line.trim().is_empty() || is_timestamp(line) || line.starts_with(' ') {
                continue;
            }
            if seen.insert(line) {
                rev.push(line.to_owned());
            }
        }
        rev.reverse();
        MemHistory { entries: rev }
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    /// Entry `i` (0 = oldest).
    pub(crate) fn get(&self, i: usize) -> &str {
        &self.entries[i]
    }

    /// Record a submitted line.
    pub(crate) fn add(&mut self, line: &str) {
        if line.trim().is_empty() || line.starts_with(' ') {
            return;
        }
        if let Some(p) = self.entries.iter().rposition(|e| e == line) {
            let e = self.entries.remove(p);
            self.entries.push(e);
        } else {
            self.entries.push(line.to_owned());
        }
    }

    /// Index of the most recent single-line entry older than `before` that
    /// strictly extends `prefix` (scans backwards with early exit).
    pub(crate) fn suggest_before(&self, prefix: &str, before: usize) -> Option<usize> {
        if prefix.is_empty() {
            return None;
        }
        let p = prefix.as_bytes();
        self.entries[..before.min(self.entries.len())]
            .iter()
            .rposition(|e| {
                let b = e.as_bytes();
                b.len() > p.len() && b[0] == p[0] && b.starts_with(p) && !e.contains('\n')
            })
    }

    /// Nearest entry before index `before` starting with `prefix` and != `skip`.
    pub(crate) fn prev_matching(&self, before: usize, prefix: &str, skip: &str) -> Option<usize> {
        let end = before.min(self.entries.len());
        let hit = |e: &String| e.starts_with(prefix) && e != skip;
        self.entries[..end].iter().rposition(hit)
    }

    /// Nearest entry after index `after` starting with `prefix` and != `skip`.
    pub(crate) fn next_matching(&self, after: usize, prefix: &str, skip: &str) -> Option<usize> {
        let from = (after + 1).min(self.entries.len());
        let hit = |e: &String| e.starts_with(prefix) && e != skip;
        self.entries[from..].iter().position(hit).map(|i| i + from)
    }

    /// Single-line entries among `pool` (`None` = all) that match the non-empty
    /// `query` as a subsequence, and the best `k` of them, best first. Newer
    /// entries score up to 24 more.
    pub(crate) fn rank(
        &self,
        query: &str,
        k: usize,
        pool: Option<Vec<usize>>,
    ) -> (Vec<usize>, Vec<usize>) {
        let ci = !query.bytes().any(|b| b.is_ascii_uppercase());
        let n = self.entries.len();
        let candidates: Box<dyn Iterator<Item = usize>> = match pool {
            Some(p) => Box::new(p.into_iter()),
            None => Box::new(0..n),
        };
        let mut matched = Vec::new();
        let mut top: Vec<(i32, usize)> = Vec::with_capacity(k + 1);
        for i in candidates {
            let e = &self.entries[i];
            if e.contains('\n') {
                continue;
            }
            if let Some(m) = fuzzy(query.as_bytes(), e.as_bytes(), ci, None) {
                matched.push(i);
                let s = m + (i * 24 / n.max(1)) as i32;
                if top.len() == k && (s, i) <= *top.last().unwrap_or(&(i32::MIN, 0)) {
                    continue;
                }
                let at = top.partition_point(|&(ts, ti)| (ts, ti) > (s, i));
                top.insert(at, (s, i));
                top.truncate(k);
            }
        }
        (matched, top.into_iter().map(|(_, i)| i).collect())
    }
}

fn is_timestamp(l: &str) -> bool {
    l.strip_prefix('#')
        .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
}

fn eq(a: u8, b: u8, ci: bool) -> bool {
    if ci {
        a.eq_ignore_ascii_case(&b)
    } else {
        a == b
    }
}

/// Subsequence match with bonuses for contiguous runs and word starts.
/// Byte based (smart-case); `positions` receives matched byte offsets.
pub fn fuzzy(q: &[u8], c: &[u8], ci: bool, positions: Option<&mut Vec<usize>>) -> Option<i32> {
    if q.is_empty() {
        return Some(0);
    }
    let mut qi = 0;
    let mut end = 0;
    for (i, &b) in c.iter().enumerate() {
        if eq(b, q[qi], ci) {
            qi += 1;
            if qi == q.len() {
                end = i;
                break;
            }
        }
    }
    if qi < q.len() {
        return None;
    }
    // Tighten: walk back from the end to find the latest start.
    let mut start = 0;
    let mut qi = q.len();
    for i in (0..=end).rev() {
        if eq(c[i], q[qi - 1], ci) {
            qi -= 1;
            if qi == 0 {
                start = i;
                break;
            }
        }
    }
    let mut score = 0i32;
    let mut prev: Option<usize> = None;
    let mut qi = 0;
    let mut pos = positions;
    if let Some(p) = pos.as_deref_mut() {
        p.clear();
    }
    for (i, &b) in c.iter().enumerate().take(end + 1).skip(start) {
        if qi < q.len() && eq(b, q[qi], ci) {
            score += 16;
            if prev.is_some_and(|p| p + 1 == i) {
                score += 20;
            }
            if i == 0 || !c[i - 1].is_ascii_alphanumeric() {
                score += 14;
            }
            if let Some(p) = pos.as_deref_mut() {
                p.push(i);
            }
            prev = Some(i);
            qi += 1;
        }
    }
    score -= (start as i32).min(12);
    score -= ((end - start + 1 - q.len()) as i32).min(30);
    score -= (c.len() / 16) as i32;
    Some(score)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn suggest<'a>(h: &'a MemHistory, q: &str) -> Option<&'a str> {
        h.suggest_before(q, h.len()).map(|i| h.get(i))
    }

    #[test]
    fn parse_dedupes_keeps_recent_skips_timestamps() {
        let h = MemHistory::parse("#1700000000\nls\ngit st\n#1700000001\nls\n\n  hidden\ncd /\n");
        let v: Vec<_> = (0..h.len()).map(|i| h.get(i)).collect();
        assert_eq!(v, ["git st", "ls", "cd /"]);
    }

    #[test]
    fn suggest_prefix_most_recent() {
        let mut h = MemHistory::parse("echo hello\necho help\nls\n");
        assert_eq!(suggest(&h, "ech"), Some("echo help"));
        assert_eq!(suggest(&h, "echo help"), None);
        assert_eq!(suggest(&h, ""), None);
        h.add("echo hello");
        assert_eq!(suggest(&h, "echo h"), Some("echo hello"));
        assert_eq!(h.len(), 3);
    }

    #[test]
    fn prefix_navigation() {
        let h = MemHistory::parse("git a\nls\ngit b\n");
        let i = h.prev_matching(3, "git", "git").unwrap();
        assert_eq!(h.get(i), "git b");
        let j = h.prev_matching(i, "git", "git").unwrap();
        assert_eq!(h.get(j), "git a");
        assert_eq!(h.prev_matching(j, "git", ""), None);
        assert_eq!(h.next_matching(j, "git", ""), Some(i));
    }

    #[test]
    fn fuzzy_ranking() {
        let h =
            MemHistory::parse("cargo build --release\nfoo bar baz\ngit commit -m x\ncat config\n");
        let (pool, top) = h.rank("gc", 8, None);
        assert_eq!(h.get(top[0]), "git commit -m x");
        assert!(pool.contains(&top[0]));
        assert!(h.rank("zzz", 8, None).1.is_empty());
        let mut pos = vec![];
        assert!(fuzzy(b"cb", b"cargo build", true, Some(&mut pos)).is_some());
        assert_eq!(pos, vec![0, 6]);
        // Smart case: uppercase query is case sensitive.
        assert!(fuzzy(b"G", b"git", false, None).is_none());
        assert!(fuzzy(b"g", b"Git", true, None).is_some());
        // contiguous beats scattered
        let a = fuzzy(b"abc", b"xabcx", true, None).unwrap();
        let b = fuzzy(b"abc", b"xaxbxc", true, None).unwrap();
        assert!(a > b);
    }

    #[test]
    fn suggest_speed_100k() {
        let mut data = String::new();
        for i in 0..100_000 {
            data.push_str(&format!("command-number {i} --flag value{}\n", i % 97));
        }
        let h = MemHistory::parse(&data);
        let t = std::time::Instant::now();
        let mut hits = 0;
        for q in ["zzz", "command-number 9999", "q", "command-number 1"] {
            hits += suggest(&h, q).is_some() as u32;
        }
        let us = t.elapsed().as_micros() / 4;
        eprintln!("suggest avg {us} us over 100k entries ({hits} hits)");
        assert!(us < 5000);
    }
}
