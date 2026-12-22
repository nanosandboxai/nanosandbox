//! A line diff of two texts (Myers' algorithm), for files that have no git
//! history: a folder's earlier copy against the file now.

use crate::file_view::{FileContent, ViewLine, MAX_LINES};

/// Past this many differing lines the diff is not worked out.
pub const MAX_EDITS: usize = 4_000;

/// One step from the old text to the new: `' '` both, `'-'` old only, `'+'` new only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Same(usize, usize),
    Old(usize),
    New(usize),
}

/// The steps from `a` to `b`, or `None` past [`MAX_EDITS`] differences.
pub fn steps(a: &[&str], b: &[&str]) -> Option<Vec<Step>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let max = (n + m) as usize;
    let limit = max.min(MAX_EDITS);
    let off = limit as isize + 1;
    let mut v = vec![0isize; 2 * limit + 3];
    let mut trace: Vec<Vec<isize>> = Vec::new();
    let mut found = None;
    'outer: for d in 0..=limit as isize {
        trace.push(v.clone());
        let mut k = -d;
        while k <= d {
            let i = (k + off) as usize;
            let mut x = if k == -d || (k != d && v[i - 1] < v[i + 1]) {
                v[i + 1]
            } else {
                v[i - 1] + 1
            };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[i] = x;
            if x >= n && y >= m {
                found = Some(d);
                break 'outer;
            }
            k += 2;
        }
    }
    let d_end = found?;
    // Walk back through the trace.
    let mut out = Vec::new();
    let (mut x, mut y) = (n, m);
    for d in (1..=d_end).rev() {
        let v = &trace[d as usize];
        let k = x - y;
        let i = (k + off) as usize;
        let prev_k = if k == -d || (k != d && v[i - 1] < v[i + 1]) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = v[(prev_k + off) as usize];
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
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let s = steps(&a, &b)?;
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
    fn too_many_differences_are_not_worked_out() {
        let old: String = (0..MAX_EDITS).map(|n| format!("a{n}\n")).collect();
        let new: String = (0..MAX_EDITS).map(|n| format!("b{n}\n")).collect();
        assert_eq!(counts(&old, &new), None);
    }
}
