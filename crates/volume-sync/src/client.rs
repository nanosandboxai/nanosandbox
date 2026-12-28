//! How other programs of this device talk to the process that syncs. They hold no
//! credential of the cloud.

use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use nanosb_host::sharing::{cloud_dir, waiting, Sharing};
use nanosb_host::volumes::{volumes_in, VolumeRegistry};
use nanosb_platform::local::LocalStream;
use nanosb_platform::{process, sys};
use nanosb_protocol::write_message;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::cloud::UserSession;

/// The argument that makes a program of ours the sync process.
pub const ARGUMENT: &str = "__volume-sync";

/// The second argument of a process that only registers this device ([`register`]).
pub const REGISTER: &str = "register";

/// How long the process may take to answer after it was started.
const STARTS: Duration = Duration::from_secs(10);
/// How long one that runs may take to answer that it is awake.
const WAKES: Duration = Duration::from_secs(2);
/// How long it may take to end after sharing was turned off.
const ENDS: Duration = Duration::from_secs(5);

/// What the sync process is asked to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Ask {
    /// Look for versions that wait to be sent.
    Wake,
    /// `secrets`: the files that look like secrets, which the user was told of.
    Link {
        volume: String,
        cloud_name: String,
        secrets: Vec<String>,
    },
    Unlink {
        volume: String,
    },
    /// Send the version that waits. With `hand_over` the right to write goes back after it.
    Push {
        volume: String,
        hand_over: bool,
    },
    Pull {
        volume: String,
        new_name: Option<String>,
        take_over: bool,
    },
}

/// What it answers: any number of `Progress`, then one of the others.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum Answer {
    /// Bytes that have passed so far.
    Progress {
        bytes: u64,
    },
    Done {
        text: String,
    },
    Failed {
        text: String,
    },
}

pub(crate) fn socket(home: &Path) -> PathBuf {
    // Short, as the address of a socket must be.
    home.join("sync.sock")
}

/// Locked by the process for its life.
pub(crate) fn lock_file(home: &Path) -> PathBuf {
    cloud_dir(home).join("sync.lock")
}

pub(crate) fn log_file(home: &Path) -> PathBuf {
    cloud_dir(home).join("sync.log")
}

/// What a process that registers this device reads from its standard input.
#[derive(Serialize, Deserialize)]
pub(crate) struct Registration {
    pub api_url: String,
    pub cookie: String,
    pub name: String,
}

/// Make this device known to the cloud ([`crate::cloud::register`]), in a process like
/// the one that syncs: so the credential is never in this one, and the key store knows
/// the program that asks for it later.
pub fn register(
    home: &Path,
    api_url: &str,
    session: &UserSession,
    name: &str,
) -> anyhow::Result<()> {
    let exe = nanosb_host::agent::supervisor_exe_default()?;
    let mut child = Command::new(exe)
        .args([ARGUMENT, REGISTER])
        .env("NANOSB_HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let registration = Zeroizing::new(serde_json::to_vec(&Registration {
        api_url: api_url.into(),
        cookie: session.cookie.reveal().into(),
        name: name.into(),
    })?);
    let written = child
        .stdin
        .take()
        .map_or(Ok(()), |mut input| input.write_all(&registration));
    let out = child.wait_with_output()?;
    if !out.status.success() {
        anyhow::bail!(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(written?)
}

/// Start the sync process. When one runs already, the new one ends at once.
fn start(home: &Path) -> io::Result<()> {
    let exe = nanosb_host::agent::supervisor_exe_default().map_err(io::Error::other)?;
    let log = std::fs::File::options()
        .create(true)
        .append(true)
        .open(log_file(home))?;
    sys::restrict_to_user(&log_file(home), false)?;
    let mut cmd = Command::new(exe);
    cmd.arg(ARGUMENT)
        .env("NANOSB_HOME", home)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    process::configure_detached(&mut cmd);
    process::no_inherited_fds(&mut cmd);
    let mut child = cmd.spawn()?;
    // Whoever lives longer than it leaves no dead process behind.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// A connection to the process, which is started when none answers.
fn connect(home: &Path) -> io::Result<LocalStream> {
    if let Ok(stream) = LocalStream::connect(&socket(home)) {
        return Ok(stream);
    }
    start(home)?;
    let until = Instant::now() + STARTS;
    loop {
        match LocalStream::connect(&socket(home)) {
            Ok(stream) => return Ok(stream),
            Err(e) if Instant::now() >= until => {
                return Err(io::Error::new(
                    e.kind(),
                    format!(
                        "the process that syncs volumes did not start ({e}); its log is {}",
                        log_file(home).display()
                    ),
                ))
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Ask the sync process, and wait for the end. Sharing must be on: without it there is
/// no such process, and none is started.
pub fn ask(home: &Path, ask: &Ask, progress: &mut dyn FnMut(u64)) -> anyhow::Result<String> {
    crate::cloud::active(home)?;
    // One that was just ending may take the connection and not answer.
    for _ in 0..3 {
        let mut stream = connect(home)?;
        if write_message(&mut stream, ask).is_err() {
            continue;
        }
        let mut answers = BufReader::new(stream);
        let mut line = String::new();
        let mut any = false;
        loop {
            line.clear();
            match answers.read_line(&mut line) {
                Ok(0) | Err(_) if any => {
                    crate::cloud::active(home)?;
                    anyhow::bail!(
                        "the process that syncs volumes has ended; its log is {}",
                        log_file(home).display()
                    )
                }
                Ok(0) | Err(_) => break,
                Ok(_) => any = true,
            }
            match serde_json::from_str(&line)? {
                Answer::Progress { bytes } => progress(bytes),
                Answer::Done { text } => return Ok(text),
                Answer::Failed { text } => anyhow::bail!(text),
            }
        }
        crate::cloud::active(home)?;
    }
    anyhow::bail!("the process that syncs volumes does not answer")
}

/// Have the versions sent that wait, if this device shares and there are any. Does not
/// wait for that, nor for the process to start.
pub fn wake(home: &Path) -> anyhow::Result<()> {
    if Sharing::load(home)?.active().is_none()
        || waiting(&VolumeRegistry::with_root(volumes_in(home))).is_empty()
    {
        return Ok(());
    }
    if let Ok(mut stream) = LocalStream::connect(&socket(home)) {
        stream.set_read_timeout(Some(WAKES))?;
        let mut line = String::new();
        let woken = write_message(&mut stream, &Ask::Wake).is_ok()
            && BufReader::new(stream)
                .read_line(&mut line)
                .is_ok_and(|n| n > 0);
        if woken {
            return Ok(());
        }
    }
    // It looks for them when it starts.
    Ok(start(home)?)
}

/// Turn sharing on or off. Off, it returns when no process is left that could send.
pub fn switch(home: &Path, on: bool) -> anyhow::Result<()> {
    let mut sharing = Sharing::load(home)?;
    if on && sharing.device.is_none() {
        anyhow::bail!("this device is not signed in to Nanosandbox Cloud");
    }
    sharing.on = on;
    sharing.save(home)?;
    if on {
        return wake(home);
    }
    let until = Instant::now() + ENDS;
    while sys::is_locked(&lock_file(home))? {
        if Instant::now() >= until {
            anyhow::bail!(
                "sharing is off, but the process that syncs volumes has not ended yet ({})",
                lock_file(home).display()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}
