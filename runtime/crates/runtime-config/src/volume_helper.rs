//! What the host and the volume helper say to each other: a short-lived VM whose
//! only program is the guest agent (`exec-agent volume JOB ...`), and whose
//! disks are a private copy of a volume and at most one more
//! (`docs/decisions/shared-volumes.md`, "The helper VM").
//!
//! The answer comes from a guest that read an untrusted file system, so the host
//! reads at most [`MAX_ANSWER`] bytes of it and takes nothing but [`Answer`].

use serde::{Deserialize, Serialize};

/// What comes before the answer on the line that has it. The guest's init can
/// write to the same stream.
pub const ANSWER_MARK: &str = "nanosb-volume-answer ";
/// The most the host reads of what the helper writes.
pub const MAX_ANSWER: usize = 2 << 20;
/// The most paths one answer lists.
pub const MAX_PATHS: usize = 200;
/// The longest path it lists, in bytes; the end of a longer one is left out.
pub const MAX_PATH_BYTES: usize = 1024;

/// Block ids (virtio-blk serials) of the helper's disks on macOS and Linux.
pub const VOLUME_BLOCK_ID: &str = "nsb-volume";
pub const SOURCE_BLOCK_ID: &str = "nsb-source";

/// What the helper does with the volume's disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    /// List the files that look like secrets.
    Secrets,
    /// Replay the journal and free the blocks no file uses.
    Clean,
    /// Make the file system as large as its disk.
    Grow,
    /// Copy into the empty volume what the second disk holds, of this file system.
    Copy { fstype: String },
}

impl Job {
    /// Its word on the agent's command line.
    pub fn word(&self) -> &'static str {
        match self {
            Job::Secrets => "secrets",
            Job::Clean => "clean",
            Job::Grow => "grow",
            Job::Copy { .. } => "copy",
        }
    }
}

/// Files of a volume that look like secrets, by their names alone.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretFiles {
    /// From the root of the volume, without a slash before them.
    pub paths: Vec<String>,
    /// There are more than [`MAX_PATHS`].
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Done,
    Secrets(SecretFiles),
    Failed(String),
}

impl Answer {
    /// The line that says it.
    pub fn line(&self) -> Result<String, String> {
        let json = serde_json::to_string(self).map_err(|e| e.to_string())?;
        Ok(format!("{ANSWER_MARK}{json}\n"))
    }

    /// The answer in `line`; `None`: the line is something else. `Err`: it is
    /// one that no guest agent gives.
    pub fn read(line: &[u8]) -> Option<Result<Self, String>> {
        let json = line.strip_prefix(ANSWER_MARK.as_bytes())?;
        let answer: Self = match serde_json::from_slice(json) {
            Ok(a) => a,
            Err(e) => return Some(Err(format!("an answer that is none: {e}"))),
        };
        if let Answer::Secrets(found) = &answer {
            // A byte that is no UTF-8 comes as a character of three.
            let long = found.paths.iter().any(|p| p.len() > MAX_PATH_BYTES * 3);
            if found.paths.len() > MAX_PATHS || long {
                return Some(Err("an answer that is too long".into()));
            }
        }
        Some(Ok(answer))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_read_as_it_was_said() {
        let found = SecretFiles {
            paths: vec![".ssh/id\n\u{1b}[2J".into()],
            more: true,
        };
        for a in [
            Answer::Done,
            Answer::Secrets(found),
            Answer::Failed("no".into()),
        ] {
            let line = a.line().unwrap();
            assert_eq!(line.matches('\n').count(), 1, "one line: {line:?}");
            assert_eq!(Answer::read(line.as_bytes()).unwrap().unwrap(), a);
        }
    }

    #[test]
    fn nothing_else_is_an_answer() {
        assert!(Answer::read(b"Couldn't mount\n").is_none());
        assert!(Answer::read(b"").is_none());
        let read = |json: &str| Answer::read(format!("{ANSWER_MARK}{json}").as_bytes()).unwrap();
        for bad in [
            "",
            "{}",
            "\"done\" x",
            "\"gone\"",
            r#"{"secrets":{"paths":[],"more":false,"run":"x"}}"#,
            r#"{"secrets":{"paths":"x","more":false}}"#,
            r#"{"failed":1}"#,
        ] {
            assert!(read(bad).is_err(), "{bad}");
        }
        let many = SecretFiles {
            paths: vec!["a".into(); MAX_PATHS + 1],
            more: false,
        };
        let long = SecretFiles {
            paths: vec!["a".repeat(MAX_PATH_BYTES * 3 + 1)],
            more: false,
        };
        for found in [many, long] {
            let line = Answer::Secrets(found).line().unwrap();
            assert!(Answer::read(line.as_bytes()).unwrap().is_err());
        }
    }
}
