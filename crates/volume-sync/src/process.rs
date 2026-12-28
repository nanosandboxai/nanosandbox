//! The process that syncs volumes. It runs only while sharing is on (V15): it ends
//! when the switch goes off, and when nothing is left to do.

use std::collections::{HashMap, HashSet};
use std::io::{BufReader, Read};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use nanosb_host::sharing::{waiting, Sharing};
use nanosb_platform::local::{LocalListener, LocalStream};
use nanosb_platform::sys;
use nanosb_protocol::{read_message, write_message};

use zeroize::Zeroizing;

use crate::client::{lock_file, log_file, socket, Answer, Ask, Registration};
use crate::cloud::{Roots, UserSession};
use crate::credential::Credentials;
use crate::error::Result;
use crate::secret::Secret;
use crate::transfer::{Pushed, Sync};

/// How often the switch is looked at.
const LOOK: Duration = Duration::from_millis(200);
/// How long the process stays when there is nothing to do.
const IDLE: Duration = Duration::from_secs(10);
/// How long it waits for one that is just ending.
const TAKES_OVER: Duration = Duration::from_secs(5);
/// The waits after a save did not get through: from the first to the longest.
const RETRY: (Duration, Duration) = (Duration::from_secs(5), Duration::from_secs(300));
/// Progress is told this often.
const TELL: Duration = Duration::from_millis(250);
/// A log that is larger is begun anew.
const MAX_LOG: u64 = 1 << 20;

/// Something in what is said may be from a sandbox or the cloud: one line, no controls.
fn say(what: &str) {
    let what: String = what
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    eprintln!("{} {what}", now.map(|d| d.as_secs()).unwrap_or_default());
}

/// What is added to the words about a save that sent new files which look like secrets.
fn about_secrets(paths: &[String]) -> String {
    match paths.is_empty() {
        true => String::new(),
        false => format!(". New files in it look like secrets: {}", paths.join(", ")),
    }
}

struct Process {
    sync: Sync,
    /// One transfer at a time for each volume.
    volumes: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// Goes up when there may be something to send.
    woken: Mutex<u64>,
    wake: Condvar,
    clients: AtomicUsize,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Register this device with what standard input says ([`crate::client::register`]).
pub fn register(home: &Path, credentials: &dyn Credentials, roots: &Roots) -> anyhow::Result<()> {
    let mut text = Zeroizing::new(Vec::new());
    std::io::stdin().read_to_end(&mut text)?;
    let asked: Registration = serde_json::from_slice(&text)?;
    let session = UserSession {
        cookie: Secret::new(asked.cookie),
    };
    let (api_url, name) = (&asked.api_url, &asked.name);
    crate::cloud::register(home, credentials, roots, api_url, &session, name)?;
    Ok(())
}

/// Run until there is nothing left to do, or sharing is turned off.
pub fn run(home: &Path, credentials: Box<dyn Credentials>, roots: Roots) -> anyhow::Result<()> {
    if Sharing::load(home)?.active().is_none() {
        return Ok(());
    }
    // Held to the end. A process that runs already does the work.
    let until = Instant::now() + TAKES_OVER;
    let _only = loop {
        match sys::try_lock_exclusive(&lock_file(home))? {
            Some(only) => break only,
            None if Instant::now() >= until => return Ok(()),
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    let log = log_file(home);
    if std::fs::metadata(&log).is_ok_and(|m| m.len() > MAX_LOG) {
        std::fs::File::create(&log)?;
    }
    end_with_the_switch(home);
    crate::transfer::remove_copies(home)?;
    nanosb_platform::process::lower_priority();
    let listener = LocalListener::bind(&socket(home))?;
    let process = Arc::new(Process {
        sync: Sync::new(home, credentials, roots),
        volumes: Mutex::default(),
        woken: Mutex::new(0),
        wake: Condvar::new(),
        clients: AtomicUsize::new(0),
    });
    let serves = Arc::clone(&process);
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let process = Arc::clone(&serves);
            match client {
                Ok(client) => {
                    process.clients.fetch_add(1, Ordering::SeqCst);
                    std::thread::spawn(move || {
                        process.serve(client);
                        process.clients.fetch_sub(1, Ordering::SeqCst);
                    });
                }
                Err(e) => {
                    say(&format!("a client could not connect: {e}"));
                    std::thread::sleep(LOOK);
                }
            }
        }
    });
    process.send_what_waits();
    Ok(())
}

/// End this process as soon as sharing is off, whatever it is doing: an upload that is
/// cut short changes nothing in the cloud.
fn end_with_the_switch(home: &Path) {
    let home = home.to_path_buf();
    std::thread::spawn(move || loop {
        match Sharing::load(&home) {
            Ok(sharing) if sharing.active().is_some() => std::thread::sleep(LOOK),
            Ok(_) => {
                say("sharing is off");
                std::process::exit(0);
            }
            Err(e) => {
                say(&format!("the switch cannot be read: {e}"));
                std::process::exit(1);
            }
        }
    });
}

impl Process {
    /// Do `f` with a volume that no other transfer uses.
    fn alone<T>(&self, volume: &str, f: impl FnOnce() -> T) -> T {
        let one = Arc::clone(lock(&self.volumes).entry(volume.to_string()).or_default());
        let _alone = lock(&one);
        f()
    }

    fn serve(&self, client: LocalStream) {
        let asked = client
            .try_clone()
            .map_err(anyhow::Error::from)
            .and_then(|c| Ok(read_message(&mut BufReader::new(c), &mut String::new())?));
        let answer = match asked {
            Ok(None) => return,
            Ok(Some(ask)) => self.answer(ask, &client),
            Err(e) => Answer::Failed {
                text: format!("not a request: {e}"),
            },
        };
        let mut client = client;
        // One that has left does not need it.
        let _ = write_message(&mut client, &answer);
    }

    fn answer(&self, ask: Ask, client: &LocalStream) -> Answer {
        let total = std::cell::Cell::new(0);
        let told = std::cell::Cell::new(Instant::now());
        let progress = |bytes: u64| {
            total.set(total.get() + bytes);
            if told.get().elapsed() < TELL {
                return;
            }
            told.set(Instant::now());
            // A client that left does not stop a transfer.
            if let Ok(mut client) = client.try_clone() {
                let bytes = total.get();
                let _ = write_message(&mut client, &Answer::Progress { bytes });
            }
        };
        match self.act(ask, &progress) {
            Ok(text) => Answer::Done { text },
            Err(e) => Answer::Failed {
                text: e.to_string(),
            },
        }
    }

    fn act(&self, ask: Ask, progress: &dyn Fn(u64)) -> Result<String> {
        let sync = &self.sync;
        let done = match &ask {
            Ask::Wake => Ok(String::new()),
            Ask::Link {
                volume,
                cloud_name,
                secrets,
            } => self.alone(volume, || {
                sync.link(volume, cloud_name, secrets.clone())?;
                Ok(format!("volume '{volume}' is linked to the cloud"))
            }),
            Ask::Unlink { volume } => self.alone(volume, || {
                sync.unlink(volume)?;
                Ok(format!(
                    "volume '{volume}' is a volume of this device again. The one in the cloud stays"
                ))
            }),
            Ask::Push { volume, hand_over } => self.alone(volume, || {
                let text = match sync.push(volume, progress)? {
                    Pushed::Ended(why) => return Ok(why),
                    Pushed::UpToDate => format!("volume '{volume}' is saved in the cloud already"),
                    Pushed::Saved { new_secrets, .. } => format!(
                        "volume '{volume}' is saved in the cloud{}",
                        about_secrets(&new_secrets)
                    ),
                };
                if !hand_over {
                    return Ok(text);
                }
                let id = sync.hand_over(volume)?;
                Ok(format!(
                    "{text}, and can be continued there, or on another device with: nanosb volume pull {id}"
                ))
            }),
            Ask::Pull {
                volume,
                new_name,
                take_over,
            } => sync.name_here(volume).and_then(|here| {
                self.alone(here.as_deref().unwrap_or(volume), || {
                    sync.pull(volume, new_name.as_deref(), *take_over, progress)
                })
            }),
        };
        match (&ask, &done) {
            (Ask::Wake, _) => {}
            (_, Ok(text)) => say(text),
            (_, Err(e)) => say(&format!("{ask:?}: {e}")),
        }
        *lock(&self.woken) += 1;
        self.wake.notify_all();
        done
    }

    /// Send the versions that wait, until there is nothing more to do.
    fn send_what_waits(&self) {
        let mut seen = 0;
        // Volumes that need somebody to do something first.
        let mut stuck = HashSet::new();
        let mut wait = RETRY.0;
        let mut idle_since = Instant::now();
        loop {
            let mut again = false;
            for name in waiting(&self.sync.registry) {
                if stuck.contains(&name) {
                    continue;
                }
                idle_since = Instant::now();
                match self.alone(&name, || self.sync.push(&name, &|_| {})) {
                    Ok(Pushed::Saved { bytes, new_secrets }) => {
                        let secrets = about_secrets(&new_secrets);
                        say(&format!(
                            "volume '{name}' is saved, {bytes} bytes sent{secrets}"
                        ));
                        wait = RETRY.0;
                    }
                    Ok(Pushed::UpToDate) => {}
                    Ok(Pushed::Ended(why)) => say(&why),
                    Err(e) => {
                        say(&format!("volume '{name}' is not saved: {e}"));
                        if e.passes() {
                            again = true;
                        } else {
                            stuck.insert(name);
                        }
                    }
                }
            }
            let next = if again { wait } else { LOOK * 5 };
            let woken = lock(&self.woken);
            let (woken, _) = self
                .wake
                .wait_timeout_while(woken, next, |n| *n == seen)
                .unwrap_or_else(PoisonError::into_inner);
            if *woken != seen {
                seen = *woken;
                stuck.clear();
                wait = RETRY.0;
                idle_since = Instant::now();
                continue;
            }
            drop(woken);
            if again {
                wait = (wait * 2).min(RETRY.1);
            } else if self.clients.load(Ordering::SeqCst) == 0 && idle_since.elapsed() > IDLE {
                return;
            }
        }
    }
}
