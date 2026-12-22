//! A changed file as the file view draws it (sketch 3q): its lines with their
//! old and new numbers, added and removed ones where they were; or a picture;
//! or why there is nothing to show.
//!
//! The text comes from git's own diff of the file with all of it as context
//! (or three lines around each change), read with the same rules as the list:
//! only a listed path, a clone through the host's view of it, the working tree
//! by handle. A picture is read as bytes and is one only by its first bytes
//! (PNG, JPEG, GIF, WebP), never SVG.

use std::path::Path;

use nanosb_host::gitcmd::{At, NO_SUBMODULES};
use serde::Serialize;
use ts_rs::TS;

use crate::commands::workspace::ChangedFile;
use crate::error::{ApiError, ApiErrorCode};

/// The most text that is drawn, and the most lines.
pub const MAX_BYTES: u64 = 5 << 20;
pub const MAX_LINES: usize = 20_000;
/// The largest picture that is shown.
pub const MAX_PICTURE: u64 = 10 << 20;

/// One line of the file view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ViewLine {
    /// Its number before and after; none on the side it is not on.
    pub old: Option<u32>,
    pub new: Option<u32>,
    /// `' '`, `'+'` or `'-'`; `'@'` marks lines that are left out.
    pub kind: String,
    pub text: String,
}

/// What the view shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FileContent {
    Text {
        lines: Vec<ViewLine>,
        /// The whole file, or only the changes with lines around them.
        whole: bool,
        /// It was asked for whole but is too large for that.
        too_large: bool,
        /// More than [`MAX_LINES`] even so: the rest is left out.
        cut: bool,
    },
    /// PNG, JPEG, GIF or WebP.
    Picture { mime: String, data_base64: String },
    /// Another kind of file that is not text.
    Binary {
        what: String,
        #[ts(type = "number | null")]
        size: Option<u64>,
    },
    /// Why there is nothing to show.
    Nothing { why: String },
}

/// A changed file in the view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct FileView {
    pub path: String,
    pub status: String,
    pub added: Option<u32>,
    pub removed: Option<u32>,
    pub content: FileContent,
    /// A line over the content, such as that no earlier copy was kept.
    pub note: Option<String>,
}

impl FileView {
    pub fn of(file: &ChangedFile, content: FileContent) -> Self {
        Self {
            path: file.path.clone(),
            status: file.status.clone(),
            added: file.added,
            removed: file.removed,
            content,
            note: None,
        }
    }
}

/// The listed file `path` of `listed`, or why it is not shown.
pub fn listed<'a>(listed: &'a [ChangedFile], path: &str) -> Result<&'a ChangedFile, ApiError> {
    listed.iter().find(|f| f.path == path).ok_or_else(|| {
        ApiError::new(
            ApiErrorCode::NotFound,
            format!("{path} is not among the changes"),
        )
    })
}

/// What kind of picture `bytes` are, by their first bytes.
pub fn picture_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// `bytes` of a file that is not text.
pub fn not_text(bytes: &[u8], size: Option<u64>) -> FileContent {
    match picture_type(bytes) {
        Some(mime) if size.is_none_or(|s| s <= MAX_PICTURE) => FileContent::Picture {
            mime: mime.to_string(),
            data_base64: nanosb_protocol::base64_encode(bytes),
        },
        found => FileContent::Binary {
            what: match found {
                Some(mime) => format!("{} picture", &mime[6..]).to_uppercase(),
                None => "Binary file".to_string(),
            },
            size,
        },
    }
}

/// The regular file `rel` below `root`, by handle, at most `max` bytes: its
/// size and its bytes (`None`: larger).
pub fn read_file(root: &Path, rel: &str, max: u64) -> Result<(u64, Option<Vec<u8>>), ApiError> {
    let failed = |e: std::io::Error| {
        ApiError::new(ApiErrorCode::NotFound, format!("{rel} can't be read: {e}"))
    };
    let dir = nanosb_platform::beneath::Dir::open(root).map_err(failed)?;
    let (dir, name) = dir.parent(Path::new(rel)).map_err(failed)?;
    let file = dir.file(name).map_err(failed)?;
    let size = file.metadata().map_err(failed)?.len();
    if size > max {
        return Ok((size, None));
    }
    let mut out = Vec::new();
    std::io::Read::read_to_end(&mut std::io::Read::take(file, max + 1), &mut out)
        .map_err(failed)?;
    Ok((size, (out.len() as u64 <= max).then_some(out)))
}

/// A file that is all added (`'+'`), all removed (`'-'`) or as it is (`' '`).
pub fn all_as(kind: char, bytes: &[u8]) -> FileContent {
    let text = String::from_utf8_lossy(bytes);
    let mut lines = Vec::new();
    let mut cut = false;
    for (n, line) in text.lines().enumerate() {
        if n == MAX_LINES {
            cut = true;
            break;
        }
        let at = Some(u32::try_from(n + 1).unwrap_or(u32::MAX));
        lines.push(ViewLine {
            old: (kind != '+').then_some(at).flatten(),
            new: (kind != '-').then_some(at).flatten(),
            kind: kind.to_string(),
            text: line.to_string(),
        });
    }
    FileContent::Text {
        lines,
        whole: true,
        too_large: false,
        cut,
    }
}

/// The most a file is read to show it: a picture may be this large, text
/// at most [`MAX_BYTES`].
pub const MAX_READ: u64 = MAX_PICTURE;

/// A file read (at most [`MAX_READ`]) to show it: a picture, another
/// binary, too large, or text.
pub fn bytes_as(kind: char, size: u64, bytes: Option<Vec<u8>>) -> FileContent {
    let too_large = || FileContent::Nothing {
        why: format!("It is too large to show ({} MB).", size.div_ceil(1 << 20)),
    };
    match bytes {
        None => too_large(),
        Some(b) if picture_type(&b).is_some() || b.contains(&0) => not_text(&b, Some(size)),
        Some(_) if size > MAX_BYTES => too_large(),
        Some(b) => all_as(kind, &b),
    }
}

/// git's diff of `path` at `at` against `range` (one commit: with the working
/// tree), all of the file (`whole`) or the changes with lines around them.
pub fn git_diff(at: At<'_>, range: &str, path: &str, whole: bool) -> Result<FileContent, ApiError> {
    let run = |context: &str| -> Result<(Vec<u8>, bool), ApiError> {
        let mut cmd = at.git();
        cmd.env("GIT_LITERAL_PATHSPECS", "1").args([
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-renames",
            NO_SUBMODULES,
            context,
            range,
            "--",
            path,
        ]);
        let done = cmd
            .first(MAX_BYTES)
            .map_err(|e| ApiError::internal(format!("git diff: {e}")))?;
        if !done.cut && !done.status.success() {
            let why = String::from_utf8_lossy(&done.stderr).trim().to_string();
            return Err(ApiError::internal(format!("git diff failed: {why}")));
        }
        Ok((done.stdout, done.cut))
    };
    let (out, cut) = run(if whole { "-U100000000" } else { "-U3" })?;
    let view = parse(&out, whole, false, cut);
    // Larger than is drawn whole: its changes.
    if whole && matches!(view, FileContent::Text { cut: true, .. }) {
        let (out, cut) = run("-U3")?;
        return Ok(parse(&out, false, true, cut));
    }
    Ok(view)
}

/// A unified diff as lines with their numbers.
pub fn parse(out: &[u8], whole: bool, too_large: bool, cut: bool) -> FileContent {
    let text = String::from_utf8_lossy(out);
    if text.lines().any(|l| l.starts_with("Binary files ")) {
        return FileContent::Binary {
            what: "Binary file".to_string(),
            size: None,
        };
    }
    let mut lines = Vec::new();
    let (mut old, mut new) = (0u32, 0u32);
    let mut in_body = false;
    let mut cut = cut;
    for line in text.lines() {
        if let Some(hunk) = line.strip_prefix("@@ ") {
            // `-a,b +c,d @@`
            let mut nums = hunk.split(' ').filter_map(|p| {
                let p = p.trim_start_matches(['-', '+']);
                p.split(',').next()?.parse::<u32>().ok()
            });
            let (o, n) = (nums.next().unwrap_or(1), nums.next().unwrap_or(1));
            if in_body && !whole {
                lines.push(ViewLine {
                    old: None,
                    new: None,
                    kind: "@".to_string(),
                    text: String::new(),
                });
            }
            (old, new, in_body) = (o, n, true);
            continue;
        }
        if !in_body || line.starts_with('\\') {
            continue;
        }
        if lines.len() == MAX_LINES {
            cut = true;
            break;
        }
        let (kind, rest) = line.split_at(line.len().min(1));
        let (o, n) = match kind {
            "+" => (None, Some(new)),
            "-" => (Some(old), None),
            _ => (Some(old), Some(new)),
        };
        if o.is_some() {
            old += 1;
        }
        if n.is_some() {
            new += 1;
        }
        lines.push(ViewLine {
            old: o,
            new: n,
            kind: if kind.is_empty() { " " } else { kind }.to_string(),
            text: rest.to_string(),
        });
    }
    FileContent::Text {
        lines,
        whole,
        too_large,
        cut,
    }
}

#[cfg(test)]
#[path = "file_view_tests.rs"]
mod tests;
