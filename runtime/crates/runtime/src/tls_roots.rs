//! The TLS trust store image pulls verify registries against.
//!
//! Every OCI client gets an explicit root store (`tls_certs_only`), so
//! `reqwest` verifies with rustls' WebPKI verifier and never builds the
//! platform verifier. On macOS that verifier calls `SecPolicyCreateSSL` per
//! handshake, and `security-framework` panics ("Attempted to create a NULL
//! object.") when it returns NULL, which crashed every pull in the
//! desktop-started helper.
//!
//! Roots: the OS trust store (`rustls-native-certs`: the macOS keychains with
//! their trust settings, or the Linux CA bundle / `SSL_CERT_FILE` /
//! `SSL_CERT_DIR`), so locally added and corporate CAs keep working. When the
//! OS set is empty or cannot be loaded, the Mozilla root set
//! (`webpki-root-certs`) is used instead. Load errors are logged, never fatal.

use oci_client::client::{Certificate, CertificateEncoding};
use rustls_pki_types::CertificateDer;
use std::sync::OnceLock;
use tracing::{debug, warn};

/// Where the trusted roots came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RootSource {
    /// The OS trust store.
    Os,
    /// The bundled Mozilla root set (the OS set was empty or unloadable).
    Bundled,
}

static ROOTS: OnceLock<Vec<Certificate>> = OnceLock::new();

/// The roots every image-pull client trusts (DER), loaded on first use.
/// Never empty.
pub fn registry_roots() -> Vec<Certificate> {
    roots_in(&ROOTS, load_roots)
}

/// The roots in `cell`, loading them with `load` on first use. Until the
/// cell is set, the whole access runs off the async worker
/// ([`load_off_the_worker`]): also a caller that only waits for a load
/// another thread (the warm-up) has under way, since `get_or_init` blocks
/// it until that load ends.
fn roots_in(
    cell: &OnceLock<Vec<Certificate>>,
    load: impl FnOnce() -> Vec<Certificate>,
) -> Vec<Certificate> {
    if let Some(roots) = cell.get() {
        return roots.clone();
    }
    load_off_the_worker(|| cell.get_or_init(load).clone())
}

/// Load the OS roots (bundled ones as the fallback).
fn load_roots() -> Vec<Certificate> {
    let os = std::panic::catch_unwind(load_os_roots).unwrap_or_else(|_| {
        warn!("Loading the OS trust store panicked; using the bundled roots");
        Vec::new()
    });
    let (source, certs) = choose_roots(os);
    debug!(
        "Image pulls trust {} root certificates ({:?})",
        certs.len(),
        source
    );
    certs
}

/// Loads the roots in the background so the first pull finds them ready.
/// Call at process start (helper `serve`, the `__supervise` supervisor
/// process that pulls the image); harmless to call again.
pub fn warm_registry_roots() {
    if ROOTS.get().is_none() {
        std::thread::spawn(|| {
            let _ = registry_roots();
        });
    }
}

/// Runs the (blocking, keychain / disk) load without stalling an async
/// worker: on a multi-thread tokio runtime the worker hands its other tasks
/// off (`block_in_place`); elsewhere (no runtime, or a current-thread one,
/// where `block_in_place` would panic) it runs inline.
fn load_off_the_worker<T>(load: impl FnOnce() -> T) -> T {
    use tokio::runtime::{Handle, RuntimeFlavor};
    match Handle::try_current() {
        Ok(h) if h.runtime_flavor() == RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(load)
        }
        _ => load(),
    }
}

/// The OS roots that rustls accepts as trust anchors; load errors are logged.
fn load_os_roots() -> Vec<CertificateDer<'static>> {
    let result = rustls_native_certs::load_native_certs();
    for e in &result.errors {
        warn!("Could not load an OS root certificate: {e}");
    }
    result.certs
}

/// Keeps the OS roots rustls can use; falls back to the bundled set when none
/// are left.
fn choose_roots(os: Vec<CertificateDer<'static>>) -> (RootSource, Vec<Certificate>) {
    let usable: Vec<Certificate> = os.into_iter().filter_map(usable_root).collect();
    if !usable.is_empty() {
        return (RootSource::Os, usable);
    }
    warn!("No usable OS root certificates; using the bundled Mozilla roots");
    let bundled = webpki_root_certs::TLS_SERVER_ROOT_CERTS
        .iter()
        .cloned()
        .filter_map(usable_root)
        .collect();
    (RootSource::Bundled, bundled)
}

/// `Some` when rustls accepts `der` as a trust anchor. One bad OS certificate
/// must not fail the client build: `reqwest` rejects the whole list then, and
/// `oci-client` would fall back to a default client (platform verifier).
fn usable_root(der: CertificateDer<'static>) -> Option<Certificate> {
    let mut probe = rustls::RootCertStore::empty();
    match probe.add(der.clone()) {
        Ok(()) => Some(Certificate {
            encoding: CertificateEncoding::Der,
            data: der.as_ref().to_vec(),
        }),
        Err(e) => {
            debug!("Skipping an OS root certificate rustls cannot use: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn roots_load_inside_a_multi_thread_runtime() {
        assert!(!registry_roots().is_empty());
    }

    /// A task that finds the load under way (the warm-up's thread) waits
    /// off the worker: with one worker, a second task still runs meanwhile
    /// (here it is what lets the load finish).
    #[test]
    fn waiting_for_a_load_under_way_does_not_block_the_worker() {
        static CELL: OnceLock<Vec<Certificate>> = OnceLock::new();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let (started, has_started) = std::sync::mpsc::channel::<()>();
        // The "warm-up": holds the cell's init until released.
        std::thread::spawn(move || {
            roots_in(&CELL, || {
                started.send(()).ok();
                released.recv().ok();
                Vec::new()
            })
        });
        has_started.recv().unwrap();
        let (done, is_done) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .build()
                .unwrap();
            rt.block_on(async move {
                let waiter = tokio::spawn(async { roots_in(&CELL, Vec::new).len() });
                tokio::task::yield_now().await;
                // Runs only if the waiter does not hold the one worker.
                tokio::spawn(async move { release.send(()).ok() })
                    .await
                    .unwrap();
                waiter.await.unwrap();
            });
            done.send(()).ok();
        });
        assert!(
            is_done
                .recv_timeout(std::time::Duration::from_secs(10))
                .is_ok(),
            "a task waiting for the roots blocked the worker"
        );
    }

    #[tokio::test]
    async fn roots_load_inside_a_current_thread_runtime() {
        assert!(!registry_roots().is_empty());
    }

    #[test]
    fn roots_are_never_empty() {
        assert!(!registry_roots().is_empty());
    }

    #[test]
    fn an_empty_os_store_falls_back_to_the_bundled_roots() {
        let (source, certs) = choose_roots(Vec::new());
        assert_eq!(source, RootSource::Bundled);
        assert_eq!(certs.len(), webpki_root_certs::TLS_SERVER_ROOT_CERTS.len());
    }

    #[test]
    fn unusable_os_certificates_are_skipped_not_fatal() {
        let garbage = CertificateDer::from(vec![0x30, 0x03, 0x02, 0x01, 0x00]);
        let good = webpki_root_certs::TLS_SERVER_ROOT_CERTS[0].clone();
        let (source, certs) = choose_roots(vec![garbage, good.clone()]);
        assert_eq!(source, RootSource::Os);
        assert_eq!(certs.len(), 1);
        assert_eq!(certs[0].data, good.as_ref());
    }

    #[test]
    fn only_garbage_from_the_os_falls_back_to_the_bundled_roots() {
        let garbage = CertificateDer::from(vec![0x01, 0x02]);
        let (source, certs) = choose_roots(vec![garbage]);
        assert_eq!(source, RootSource::Bundled);
        assert!(!certs.is_empty());
    }
}
