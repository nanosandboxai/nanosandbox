//! Holds each sign-in's tokens and hands out a fresh bearer token, refreshing
//! at most once at a time per entry.

use crate::tokens::{now_ms, refresh};
use crate::{BrokerError, ClientCreds, TokenSet};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;
use url::Url;

/// Refresh when less than this is left on the access token.
const REFRESH_MARGIN_MS: u64 = 60_000;
/// At most one refresh forced by [`Keeper::invalidate`] per entry in this
/// time, so a sandbox can't make the app refresh without end.
pub const FORCED_REFRESH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

/// What [`Keeper::invalidate`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalidated {
    /// The next `bearer` refreshes (just scheduled, or already pending).
    Refresh,
    /// The refused token is no longer the current one (another request
    /// already refreshed, or a new sign-in): `bearer` gives the current one.
    Changed,
    /// A forced refresh happened less than [`FORCED_REFRESH_INTERVAL`] ago:
    /// nothing changes.
    TooSoon,
    /// No stored sign-in (or it can't be read): nothing changes.
    NoGrant,
}

/// Everything stored for one signed-in server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub issuer: Url,
    pub token_endpoint: Url,
    pub resource: Url,
    pub client: ClientCreds,
    pub tokens: TokenSet,
}

/// Where grants live (the desktop backs this with its secret store).
pub trait GrantStore: Send + Sync {
    fn load(&self, entry_id: &str) -> Result<Option<Grant>, String>;
    fn save(&self, entry_id: &str, g: &Grant) -> Result<(), String>;
    fn delete(&self, entry_id: &str) -> Result<(), String>;
}

/// The sign-in status of one entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthState {
    SignedOut,
    SignedIn {
        expires_ms: u64,
    },
    /// The server no longer accepts the sign-in; the person must sign in again.
    Expired,
    /// The sign-in is kept, but refreshing it failed (the server or the
    /// network had a problem): trying again may work.
    RefreshFailed(String),
    /// No usable sign-in can be read (the store failed), or a refreshed
    /// one can't be saved.
    Error(String),
}

/// The wire form: serde can't put a tag on a bare string, so `Error(msg)`
/// goes out as `{"state":"error","message":msg}`.
#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum Wire<'a> {
    SignedOut,
    SignedIn { expires_ms: u64 },
    Expired,
    RefreshFailed { message: &'a str },
    Error { message: &'a str },
}

impl Serialize for AuthState {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            AuthState::SignedOut => Wire::SignedOut,
            AuthState::SignedIn { expires_ms } => Wire::SignedIn {
                expires_ms: *expires_ms,
            },
            AuthState::Expired => Wire::Expired,
            AuthState::RefreshFailed(m) => Wire::RefreshFailed { message: m },
            AuthState::Error(m) => Wire::Error { message: m },
        }
        .serialize(s)
    }
}

struct Inner {
    /// Refresh on the next call even if the token is not near expiry.
    force: bool,
    /// A refreshed grant the store has not accepted yet (the refresh token
    /// may have rotated, so it must not be lost).
    /// Tagged with the generation that produced it.
    pending: Option<(u64, Grant)>,
    /// When `invalidate` last forced a refresh.
    last_forced: Option<std::time::Instant>,
    /// The stored grant (`None`: none stored) as last loaded or saved here,
    /// tagged with the generation it belongs to: every request would
    /// otherwise read (and decrypt) the store. A sign-in or sign-out moves
    /// the generation, so it is read again after either.
    cached: Option<(u64, Option<Grant>)>,
}

struct Entry {
    /// Held across load, refresh and save.
    lock: Arc<tokio::sync::Mutex<Inner>>,
    /// `None` until the entry has been seen.
    state: Mutex<Option<AuthState>>,
    /// Bumped by `signed_in` and `forget`; a refresh in flight compares it
    /// before saving, so it cannot undo either.
    generation: Mutex<u64>,
}

struct Shared {
    store: Arc<dyn GrantStore>,
    http: reqwest::Client,
    entries: Mutex<HashMap<String, Arc<Entry>>>,
    events: broadcast::Sender<(String, AuthState)>,
}

pub struct Keeper {
    shared: Arc<Shared>,
}

impl Shared {
    /// Entry `id`'s stored grant for generation `gen0`: the cached one,
    /// else read from the store (and cached; a failed read is not).
    fn load(&self, id: &str, gen0: u64, inner: &mut Inner) -> Result<Option<Grant>, String> {
        if let Some((g, grant)) = &inner.cached {
            if *g == gen0 {
                return Ok(grant.clone());
            }
        }
        let loaded = self.store.load(id)?;
        inner.cached = Some((gen0, loaded.clone()));
        Ok(loaded)
    }

    fn entry(&self, id: &str) -> Arc<Entry> {
        self.entries
            .lock()
            .unwrap()
            .entry(id.to_string())
            .or_insert_with(|| {
                Arc::new(Entry {
                    lock: Arc::new(tokio::sync::Mutex::new(Inner {
                        force: false,
                        pending: None,
                        last_forced: None,
                        cached: None,
                    })),
                    state: Mutex::new(None),
                    generation: Mutex::new(0),
                })
            })
            .clone()
    }

    /// Record a state; tell subscribers only when it changed.
    fn set_state(&self, id: &str, entry: &Entry, new: AuthState) -> AuthState {
        let mut cur = entry.state.lock().unwrap();
        if cur.as_ref() != Some(&new) {
            *cur = Some(new.clone());
            let _ = self.events.send((id.to_string(), new.clone()));
        }
        new
    }

    /// Record `new` unless a sign-in or sign-out happened since `gen0`.
    fn settle(&self, id: &str, entry: &Entry, gen0: u64, new: AuthState) -> Option<AuthState> {
        let generation = entry.generation.lock().unwrap();
        (*generation == gen0).then(|| self.set_state(id, entry, new))
    }

    /// Load, maybe refresh, save. Runs detached and owns the entry lock, so a
    /// caller that goes away cannot lose a rotated refresh token. A sign-in or
    /// sign-out that lands meanwhile (the entry's generation moves) discards
    /// the result and starts over from the store.
    async fn run(
        self: Arc<Self>,
        id: String,
        entry: Arc<Entry>,
        mut inner: tokio::sync::OwnedMutexGuard<Inner>,
        upstream: Option<Url>,
    ) -> Result<String, AuthState> {
        'again: loop {
            let gen0 = *entry.generation.lock().unwrap();
            if inner.pending.as_ref().is_some_and(|(g, _)| *g != gen0) {
                // Left over from before a sign-in or sign-out.
                inner.pending = None;
                inner.force = false;
            }
            macro_rules! fail {
                ($s:expr) => {
                    match self.settle(&id, &entry, gen0, $s) {
                        Some(s) => return Err(s),
                        None => {
                            inner.pending = None;
                            inner.force = false;
                            continue 'again;
                        }
                    }
                };
            }
            let mut grant = match inner.pending.clone() {
                Some((_, g)) => {
                    // Retry the save that failed last time; the grant is good
                    // either way.
                    let generation = entry.generation.lock().unwrap();
                    if *generation != gen0 {
                        drop(generation);
                        inner.pending = None;
                        continue 'again;
                    }
                    if self.store.save(&id, &g).is_ok() {
                        inner.pending = None;
                        inner.cached = Some((gen0, Some(g.clone())));
                    }
                    drop(generation);
                    g
                }
                None => match self.load(&id, gen0, &mut inner) {
                    Ok(Some(g)) => g,
                    Ok(None) => fail!(AuthState::SignedOut),
                    Err(e) => fail!(AuthState::Error(e)),
                },
            };
            // The token is for the server it was issued for, and nowhere
            // else (a server whose URL changed must be signed in again).
            if let Some(u) = &upstream {
                if u.origin() != grant.resource.origin() {
                    return Err(AuthState::SignedOut);
                }
            }
            let t = &grant.tokens;
            if !inner.force && t.expires_ms > now_ms().saturating_add(REFRESH_MARGIN_MS) {
                let state = AuthState::SignedIn {
                    expires_ms: t.expires_ms,
                };
                let token = t.access_token.clone();
                self.settle(&id, &entry, gen0, state);
                return Ok(token);
            }
            let Some(old_refresh) = t.refresh_token.clone() else {
                fail!(AuthState::Expired)
            };
            let mut fresh = match refresh(
                &self.http,
                &grant.token_endpoint,
                &grant.client,
                &old_refresh,
                &grant.resource,
            )
            .await
            {
                Ok(t) => t,
                Err(BrokerError::Revoked(_)) => fail!(AuthState::Expired),
                Err(e) => fail!(AuthState::RefreshFailed(e.to_string())),
            };
            if fresh.scope.is_empty() {
                fresh.scope = grant.tokens.scope.clone();
            }
            grant.tokens = fresh;
            inner.force = false;
            let generation = entry.generation.lock().unwrap();
            if *generation != gen0 {
                drop(generation);
                inner.pending = None;
                continue 'again;
            }
            if let Err(e) = self.store.save(&id, &grant) {
                inner.pending = Some((gen0, grant.clone()));
                let s = self.set_state(&id, &entry, AuthState::Error(e));
                return Err(s);
            }
            inner.pending = None;
            inner.cached = Some((gen0, Some(grant.clone())));
            self.set_state(
                &id,
                &entry,
                AuthState::SignedIn {
                    expires_ms: grant.tokens.expires_ms,
                },
            );
            drop(generation);
            return Ok(grant.tokens.access_token);
        }
    }
}

impl Keeper {
    pub fn new(store: Arc<dyn GrantStore>, http: reqwest::Client) -> Self {
        let (events, _) = broadcast::channel(64);
        Keeper {
            shared: Arc::new(Shared {
                store,
                http,
                entries: Mutex::new(HashMap::new()),
                events,
            }),
        }
    }

    /// A valid access token for `entry_id`, refreshed first when it has less
    /// than 60 s left. Concurrent callers share one refresh.
    pub async fn bearer(&self, entry_id: &str) -> Result<String, AuthState> {
        self.bearer_inner(entry_id, None).await
    }

    /// Like [`Keeper::bearer`], for a request to `upstream`: refused
    /// (`SignedOut`, nothing refreshed or changed) unless `upstream` has the
    /// origin of the grant's `resource`.
    pub async fn bearer_for(&self, entry_id: &str, upstream: &Url) -> Result<String, AuthState> {
        self.bearer_inner(entry_id, Some(upstream.clone())).await
    }

    async fn bearer_inner(
        &self,
        entry_id: &str,
        upstream: Option<Url>,
    ) -> Result<String, AuthState> {
        let entry = self.shared.entry(entry_id);
        let guard = entry.lock.clone().lock_owned().await;
        let task = tokio::spawn(self.shared.clone().run(
            entry_id.to_string(),
            entry,
            guard,
            upstream,
        ));
        match task.await {
            Ok(r) => r,
            Err(e) => Err(AuthState::Error(format!("the token refresh failed: {e}"))),
        }
    }

    /// The server refused `rejected` (401): refresh on the next `bearer`,
    /// but only while `rejected` is still the current access token (so a late
    /// 401 can't throw away a token that was just refreshed) and at most once
    /// per [`FORCED_REFRESH_INTERVAL`].
    pub async fn invalidate(&self, entry_id: &str, rejected: &str) -> Invalidated {
        let entry = self.shared.entry(entry_id);
        // The entry lock is held across a refresh, so the token read here is
        // settled; the generation tells a pending grant from an old one.
        let mut inner = entry.lock.lock().await;
        let gen0 = *entry.generation.lock().unwrap();
        let current = match &inner.pending {
            Some((g, grant)) if *g == gen0 => Some(grant.tokens.access_token.clone()),
            _ => match self.shared.load(entry_id, gen0, &mut inner) {
                Ok(Some(g)) => Some(g.tokens.access_token),
                _ => None,
            },
        };
        let Some(current) = current else {
            return Invalidated::NoGrant;
        };
        if !crate::token_eq(&current, rejected) {
            return Invalidated::Changed;
        }
        if inner.force {
            return Invalidated::Refresh;
        }
        if inner
            .last_forced
            .is_some_and(|t| t.elapsed() < FORCED_REFRESH_INTERVAL)
        {
            return Invalidated::TooSoon;
        }
        inner.force = true;
        inner.last_forced = Some(std::time::Instant::now());
        Invalidated::Refresh
    }

    /// Store a new sign-in and announce it.
    pub fn signed_in(&self, entry_id: &str, grant: Grant) -> Result<(), String> {
        let entry = self.shared.entry(entry_id);
        let mut generation = entry.generation.lock().unwrap();
        self.shared.store.save(entry_id, &grant)?;
        *generation += 1;
        if let Ok(mut inner) = entry.lock.try_lock() {
            inner.force = false;
            inner.pending = None;
            inner.cached = Some((*generation, Some(grant.clone())));
        }
        self.shared.set_state(
            entry_id,
            &entry,
            AuthState::SignedIn {
                expires_ms: grant.tokens.expires_ms,
            },
        );
        Ok(())
    }

    /// Sign out: delete the grant and announce it.
    pub fn forget(&self, entry_id: &str) -> Result<(), String> {
        let entry = self.shared.entry(entry_id);
        let mut generation = entry.generation.lock().unwrap();
        self.shared.store.delete(entry_id)?;
        *generation += 1;
        if let Ok(mut inner) = entry.lock.try_lock() {
            inner.force = false;
            inner.pending = None;
            inner.cached = Some((*generation, None));
        }
        self.shared
            .set_state(entry_id, &entry, AuthState::SignedOut);
        Ok(())
    }

    /// The current state. Before the entry has been used, it is read from the
    /// store: a stored grant counts as signed in while it is fresh or can be
    /// refreshed.
    pub fn state(&self, entry_id: &str) -> AuthState {
        let entry = self.shared.entry(entry_id);
        if let Some(s) = entry.state.lock().unwrap().clone() {
            return s;
        }
        match self.shared.store.load(entry_id) {
            Ok(Some(g)) => {
                let t = g.tokens;
                if t.expires_ms > now_ms() || t.refresh_token.is_some() {
                    AuthState::SignedIn {
                        expires_ms: t.expires_ms,
                    }
                } else {
                    AuthState::Expired
                }
            }
            Ok(None) => AuthState::SignedOut,
            Err(e) => AuthState::Error(e),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<(String, AuthState)> {
        self.shared.events.subscribe()
    }
}
