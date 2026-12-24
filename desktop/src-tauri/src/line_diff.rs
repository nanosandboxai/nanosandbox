//! A line diff of two texts (Myers' algorithm), for files that have no git
//! history: a folder's earlier copy against the file now.

use crate::file_view::{FileContent, ViewLine, MAX_LINES};

/// Past this many differing lines the diff is not worked out (its memory
/// grows with the square of it: about 16 MB at this many).
pub const MAX_EDITS: usize = 2_000;

/// One step from the old text to the new: `' '` both, `'-'` old only, `'+'` new only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Same(usize, usize),
    Old(usize),
    New(usize),
}

/// The steps from `a` to `b`, or `None` past [`MAX_EDITS`] differences.
/// Lines the two share at the start and the end are not searched.
pub fn steps(a: &[&str], b: &[&str]) -> Option<Vec<Step>> {
    steps_until(a, b, None)
}

/// [`steps`], given up (`None`) once `until` has passed.
pub fn steps_until(a: &[&str], b: &[&str], until: Option<std::time::Instant>) -> Option<Vec<Step>> {
    let head = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (ma, mb) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    // At least this many lines differ: past the limit, nothing is allocated.
    if ma.len().abs_diff(mb.len()) > MAX_EDITS {
        return None;
    }
    let middle = match ma.is_empty() && mb.is_empty() {
        true => Vec::new(),
        false => myers(ma, mb, until)?,
    };
    let mut out: Vec<Step> = (0..head).map(|i| Step::Same(i, i)).collect();
    out.extend(middle.into_iter().map(|s| match s {
        Step::Same(i, j) => Step::Same(i + head, j + head),
        Step::Old(i) => Step::Old(i + head),
        Step::New(j) => Step::New(j + head),
    }));
    let (ea, eb) = (a.len() - tail, b.len() - tail);
    out.extend((0..tail).map(|t| Step::Same(ea + t, eb + t)));
    Some(out)
}

/// Myers' diff, keeping of each step only the cells the walk back reads.
fn myers(a: &[&str], b: &[&str], until: Option<std::time::Instant>) -> Option<Vec<Step>> {
    let (n, m) = (a.len() as i64, b.len() as i64);
    let limit = ((n + m) as usize).min(MAX_EDITS) as i64;
    let off = limit + 1;
    let mut v = vec![0i32; (2 * limit + 3) as usize];
    // trace[d]: v[-d ..= d] before step d.
    let mut trace: Vec<Vec<i32>> = Vec::new();
    let mut found = None;
    'outer: for d in 0..=limit {
        // Out of time: no diff (checked every few steps).
        if d % 64 == 0 && until.is_some_and(|t| std::time::Instant::now() > t) {
            return None;
        }
        trace.push(v[(off - d) as usize..=(off + d) as usize].to_vec());
        let mut k = -d;
        while k <= d {
            let i = (k + off) as usize;
            let mut x = if k == -d || (k != d && v[i - 1] < v[i + 1]) {
                v[i + 1] as i64
            } else {
                v[i - 1] as i64 + 1
            };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[i] = x as i32;
            if x >= n && y >= m {
                found = Some(d);
                break 'outer;
            }
            k += 2;
        }
    }
    let d_end = found?;
    let mut out = Vec::new();
    let (mut x, mut y) = (n, m);
    for d in (1..=d_end).rev() {
        let t = &trace[d as usize];
        let at = |k: i64| t[(k + d) as usize] as i64;
        let k = x - y;
        let prev_k = if k == -d || (k != d && at(k - 1) < at(k + 1)) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = at(prev_k);
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
            out.push(Step::Same(x as usize, y as usize));
        }
        if x == prev_x {
            y -= 1;
            out.push(Step::New(y as usize));
        } else {
            x -= 1;
            out.push(Step::Old(x as usize));
        }
    }
    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        out.push(Step::Same(x as usize, y as usize));
    }
    out.reverse();
    Some(out)
}

/// Lines added and removed from `old` to `new`, `None` past [`MAX_EDITS`].
pub fn counts(old: &str, new: &str) -> Option<(u32, u32)> {
    counts_until(old, new, None)
}

/// [`counts`], given up (`None`) once `until` has passed.
pub fn counts_until(old: &str, new: &str, until: Option<std::time::Instant>) -> Option<(u32, u32)> {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let s = steps_until(&a, &b, until)?;
    let added = s.iter().filter(|s| matches!(s, Step::New(_))).count();
    let removed = s.iter().filter(|s| matches!(s, Step::Old(_))).count();
    Some((added as u32, removed as u32))
}

/// The file view's lines from `old` to `new`: all of it (`whole`) or the
/// changes with three lines around each. `None` past [`MAX_EDITS`].
pub fn view(old: &str, new: &str, whole: bool) -> Option<FileContent> {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let s = steps(&a, &b)?;
    let line = |old: Option<usize>, new: Option<usize>, kind: &str, text: &str| ViewLine {
        old: old.map(|n| n as u32 + 1),
        new: new.map(|n| n as u32 + 1),
        kind: kind.to_string(),
        text: text.to_string(),
    };
    let all: Vec<ViewLine> = s
        .iter()
        .map(|st| match *st {
            Step::Same(i, j) => line(Some(i), Some(j), " ", a[i]),
            Step::Old(i) => line(Some(i), None, "-", a[i]),
            Step::New(j) => line(None, Some(j), "+", b[j]),
        })
        .collect();
    let mut lines = if whole {
        all
    } else {
        let changed: Vec<bool> = all.iter().map(|l| l.kind != " ").collect();
        let near = |i: usize| {
            let lo = i.saturating_sub(3);
            let hi = (i + 3).min(all.len().saturating_sub(1));
            (lo..=hi).any(|j| changed[j])
        };
        let mut out = Vec::new();
        let mut gap = false;
        for (i, l) in all.iter().enumerate() {
            if near(i) {
                if gap && !out.is_empty() {
                    out.push(line(None, None, "@", ""));
                }
                gap = false;
                out.push(l.clone());
            } else {
                gap = true;
            }
        }
        out
    };
    let cut = lines.len() > MAX_LINES;
    lines.truncate(MAX_LINES);
    Some(FileContent::Text {
        lines,
        whole,
        too_large: false,
        cut,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_diff_has_the_lines_of_both_with_their_numbers() {
        let old = "a\nb\nc\nd\n";
        let new = "a\nB\nc\nd\ne\n";
        assert_eq!(counts(old, new), Some((2, 1)));
        let FileContent::Text { lines, .. } = view(old, new, true).unwrap() else {
            panic!()
        };
        let got: Vec<_> = lines
            .iter()
            .map(|l| (l.old, l.new, &*l.kind, &*l.text))
            .collect();
        assert_eq!(
            got,
            [
                (Some(1), Some(1), " ", "a"),
                (Some(2), None, "-", "b"),
                (None, Some(2), "+", "B"),
                (Some(3), Some(3), " ", "c"),
                (Some(4), Some(4), " ", "d"),
                (None, Some(5), "+", "e"),
            ]
        );
        assert_eq!(counts("", "x\ny\n"), Some((2, 0)));
        assert_eq!(counts("x\n", ""), Some((0, 1)));
        assert_eq!(counts("same\n", "same\n"), Some((0, 0)));
    }

    #[test]
    fn changes_only_keeps_three_lines_around_and_marks_the_gaps() {
        let old: String = (1..=30).map(|n| format!("{n}\n")).collect();
        let new = old
            .replacen("\n2\n", "\ntwo\n", 1)
            .replacen("\n28\n", "\n", 1);
        let FileContent::Text { lines, .. } = view(&old, &new, false).unwrap() else {
            panic!()
        };
        let kinds: String = lines.iter().map(|l| l.kind.as_str()).collect();
        assert_eq!(kinds, " -+   @   -  ");
    }

    #[test]
    fn a_change_in_a_long_file_is_found_past_what_both_share() {
        let old: String = (0..20_000).map(|n| format!("{n}\n")).collect();
        let new = old.replacen("\n10000\n", "\nten thousand\n", 1);
        assert_eq!(counts(&old, &new), Some((1, 1)));
        let FileContent::Text { lines, .. } = view(&old, &new, false).unwrap() else {
            panic!()
        };
        let got: Vec<_> = lines
            .iter()
            .map(|l| (l.old, l.new, l.kind.as_str()))
            .collect();
        assert_eq!(got[3], (Some(10_001), None, "-"));
        assert_eq!(got[4], (None, Some(10_001), "+"));
    }

    #[test]
    fn far_apart_lengths_are_refused_before_any_work() {
        let old: String = (0..MAX_EDITS + 10).map(|n| format!("{n}\n")).collect();
        let t = std::time::Instant::now();
        assert_eq!(counts(&old, ""), None);
        assert!(t.elapsed() < std::time::Duration::from_millis(100));
    }

    #[test]
    fn a_diff_past_its_time_is_given_up() {
        let old: String = (0..1500).map(|n| format!("a{n}\n")).collect();
        let new: String = (0..1500).map(|n| format!("b{n}\n")).collect();
        let past = std::time::Instant::now() - std::time::Duration::from_millis(1);
        assert_eq!(counts_until(&old, &new, Some(past)), None);
        assert!(counts_until("a\n", "b\n", Some(past)).is_none());
        assert_eq!(
            counts_until("a\n", "a\n", Some(past)),
            Some((0, 0)),
            "nothing to search"
        );
    }

    #[test]
    fn too_many_differences_are_not_worked_out() {
        let old: String = (0..MAX_EDITS).map(|n| format!("a{n}\n")).collect();
        let new: String = (0..MAX_EDITS).map(|n| format!("b{n}\n")).collect();
        assert_eq!(counts(&old, &new), None);
    }
}
