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
//! `SSL_CERT_DIR`; the Windows certificate store), so locally added and
//! corporate CAs keep working. When the OS set is empty or cannot be loaded,
//! the Mozilla root set (`webpki-root-certs`) is used instead. Load errors are
//! logged, never fatal.
//!
//! Windows gets both: it adds a root to its store only when Windows' own TLS
//! first needs it, so the store of a fresh machine is not complete (Docker
//! Hub's root is missing), and the Mozilla set is added to the OS roots. A root
//! an administrator removed is therefore trusted again through the bundled set.
//! `SSL_CERT_FILE` / `SSL_CERT_DIR` replace the OS store on every system,
//! Windows included (`rustls-native-certs` reads them first); whoever set one
//! chose the list, so the bundled roots are not added to it.

use oci_client::client::{Certificate, CertificateEncoding};
use rustls_pki_types::CertificateDer;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::sync::OnceLock;
use tracing::{debug, warn};

/// Where the trusted roots came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RootSource {
    /// The OS trust store.
    Os,
    /// The OS trust store plus the bundled Mozilla root set (Windows, see
    /// [`add_bundled`]).
    OsAndBundled,
    /// The bundled Mozilla root set (the OS set was empty or unloadable).
    Bundled,
}

static ROOTS: OnceLock<Vec<Certificate>> = OnceLock::new();

/// The roots every image-pull client trusts (DER), loaded on first use.
/// Never empty.
pub fn registry_roots() -> Vec<Certificate> {
    roots_in(&ROOTS, || load_roots().1)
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

/// Load the OS roots (with the bundled ones: see [`choose_roots`]).
fn load_roots() -> (RootSource, Vec<Certificate>) {
    let os = std::panic::catch_unwind(load_os_roots).unwrap_or_else(|_| {
        warn!("Loading the OS trust store panicked; using the bundled roots");
        Vec::new()
    });
    let file = std::env::var_os("SSL_CERT_FILE");
    let dir = std::env::var_os("SSL_CERT_DIR");
    let add = add_bundled(cfg!(windows), file.as_deref(), dir.as_deref());
    let (source, certs) = choose_roots(os, add);
    debug!(
        "Image pulls trust {} root certificates ({:?})",
        certs.len(),
        source
    );
    (source, certs)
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

/// Whether the bundled roots join the OS ones: on Windows, unless
/// `SSL_CERT_FILE` or `SSL_CERT_DIR` replaced its store. Set as
/// `rustls-native-certs` takes it: any `SSL_CERT_FILE` value, or an
/// `SSL_CERT_DIR` that names at least one directory.
fn add_bundled(windows: bool, cert_file: Option<&OsStr>, cert_dir: Option<&OsStr>) -> bool {
    let names_a_dir =
        cert_dir.is_some_and(|dirs| std::env::split_paths(dirs).any(|d| !d.as_os_str().is_empty()));
    windows && cert_file.is_none() && !names_a_dir
}

/// Keeps the OS roots rustls can use and, with `add_bundled`, adds the bundled
/// roots they lack; falls back to the bundled set when no OS root is left.
fn choose_roots(
    os: Vec<CertificateDer<'static>>,
    add_bundled: bool,
) -> (RootSource, Vec<Certificate>) {
    let mut usable: Vec<Certificate> = os.into_iter().filter_map(usable_root).collect();
    if usable.is_empty() {
        warn!("No usable OS root certificates; using the bundled Mozilla roots");
        return (RootSource::Bundled, bundled_roots().collect());
    }
    if !add_bundled {
        return (RootSource::Os, usable);
    }
    let os_ders: HashSet<&[u8]> = usable.iter().map(|c| c.data.as_slice()).collect();
    let missing: Vec<Certificate> = bundled_roots()
        .filter(|c| !os_ders.contains(c.data.as_slice()))
        .collect();
    usable.extend(missing);
    (RootSource::OsAndBundled, usable)
}

/// The bundled Mozilla roots rustls can use.
fn bundled_roots() -> impl Iterator<Item = Certificate> {
    webpki_root_certs::TLS_SERVER_ROOT_CERTS
        .iter()
        .cloned()
        .filter_map(usable_root)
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

    /// A self-signed CA that is not in the Mozilla set, as a company CA is
    /// not (P-256, `CN=Nanosandbox test CA`, DER).
    const COMPANY_CA: &[u8] = &[
        0x30, 0x82, 0x01, 0x57, 0x30, 0x81, 0xfe, 0xa0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x09, 0x00,
        0xc7, 0xd8, 0x5a, 0x2c, 0xd2, 0xcc, 0x2b, 0x76, 0x30, 0x0a, 0x06, 0x08, 0x2a, 0x86, 0x48,
        0xce, 0x3d, 0x04, 0x03, 0x02, 0x30, 0x1e, 0x31, 0x1c, 0x30, 0x1a, 0x06, 0x03, 0x55, 0x04,
        0x03, 0x0c, 0x13, 0x4e, 0x61, 0x6e, 0x6f, 0x73, 0x61, 0x6e, 0x64, 0x62, 0x6f, 0x78, 0x20,
        0x74, 0x65, 0x73, 0x74, 0x20, 0x43, 0x41, 0x30, 0x20, 0x17, 0x0d, 0x32, 0x36, 0x31, 0x32,
        0x32, 0x36, 0x31, 0x34, 0x30, 0x30, 0x34, 0x35, 0x5a, 0x18, 0x0f, 0x32, 0x31, 0x32, 0x36,
        0x31, 0x32, 0x30, 0x32, 0x31, 0x34, 0x30, 0x30, 0x34, 0x35, 0x5a, 0x30, 0x1e, 0x31, 0x1c,
        0x30, 0x1a, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0c, 0x13, 0x4e, 0x61, 0x6e, 0x6f, 0x73, 0x61,
        0x6e, 0x64, 0x62, 0x6f, 0x78, 0x20, 0x74, 0x65, 0x73, 0x74, 0x20, 0x43, 0x41, 0x30, 0x59,
        0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86,
        0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00, 0x04, 0xf6, 0x92, 0xe3, 0xf3, 0x6e,
        0x41, 0x4f, 0x1b, 0x7f, 0xe9, 0x47, 0x74, 0xd5, 0x38, 0x55, 0x2f, 0xc8, 0xa1, 0xbe, 0x8d,
        0x8b, 0x19, 0x91, 0x21, 0x02, 0xcc, 0x57, 0x9d, 0xea, 0x9b, 0x5f, 0x82, 0xfb, 0x3b, 0x5d,
        0xe9, 0xf5, 0x5b, 0xd4, 0x2a, 0xa4, 0x7f, 0x98, 0x68, 0xc9, 0x64, 0x46, 0x9d, 0x63, 0xff,
        0xdc, 0xa9, 0x2f, 0x27, 0xd0, 0x73, 0xd2, 0x5b, 0x54, 0x52, 0x0a, 0x32, 0x90, 0x77, 0xa3,
        0x23, 0x30, 0x21, 0x30, 0x0f, 0x06, 0x03, 0x55, 0x1d, 0x13, 0x01, 0x01, 0xff, 0x04, 0x05,
        0x30, 0x03, 0x01, 0x01, 0xff, 0x30, 0x0e, 0x06, 0x03, 0x55, 0x1d, 0x0f, 0x01, 0x01, 0xff,
        0x04, 0x04, 0x03, 0x02, 0x02, 0x04, 0x30, 0x0a, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d,
        0x04, 0x03, 0x02, 0x03, 0x48, 0x00, 0x30, 0x45, 0x02, 0x21, 0x00, 0x91, 0xc2, 0x08, 0x0d,
        0x93, 0x3a, 0xbe, 0xd3, 0x27, 0x29, 0x9b, 0x9c, 0xed, 0x5a, 0xdc, 0xde, 0xd2, 0xab, 0x8c,
        0x14, 0x56, 0xbd, 0x5c, 0x98, 0x4b, 0xee, 0x11, 0x8f, 0x4c, 0xd4, 0x49, 0xd1, 0x02, 0x20,
        0x32, 0x69, 0x19, 0x88, 0xb2, 0xe6, 0xc7, 0xd7, 0x6c, 0xf9, 0x81, 0x46, 0xff, 0xfe, 0xe6,
        0x7b, 0x13, 0x28, 0xb4, 0xeb, 0x68, 0x4e, 0x72, 0xef, 0x36, 0xd8, 0xbe, 0xed, 0x74, 0xfb,
        0x10, 0xaa,
    ];

    fn bundled() -> &'static [CertificateDer<'static>] {
        webpki_root_certs::TLS_SERVER_ROOT_CERTS
    }

    /// The guard of the wiring: what `load_roots` itself hands the pulls on
    /// this system.
    #[test]
    fn only_windows_adds_the_bundled_roots_to_the_os_store() {
        let (source, certs) = load_roots();
        let file = std::env::var_os("SSL_CERT_FILE");
        let dir = std::env::var_os("SSL_CERT_DIR");
        if add_bundled(cfg!(windows), file.as_deref(), dir.as_deref()) {
            let ders: HashSet<&[u8]> = certs.iter().map(|c| c.data.as_slice()).collect();
            assert!(bundled().iter().all(|c| ders.contains(c.as_ref())));
        } else {
            assert_ne!(source, RootSource::OsAndBundled);
        }
    }

    /// `SSL_CERT_FILE` / `SSL_CERT_DIR` replace the OS store: whoever set one
    /// chose the list, so nothing is added to it. What counts as set is what
    /// `rustls-native-certs` takes as set.
    #[test]
    fn a_chosen_certificate_list_gets_no_bundled_roots() {
        let empty = OsStr::new("");
        let path = OsStr::new("company-ca.pem");
        let separators = std::env::join_paths(["", ""]).unwrap();
        assert!(add_bundled(true, None, None));
        assert!(add_bundled(true, None, Some(empty)));
        assert!(add_bundled(true, None, Some(&separators)));
        assert!(!add_bundled(true, Some(path), None));
        assert!(!add_bundled(true, None, Some(path)));
        assert!(!add_bundled(true, Some(path), Some(path)));
        // An empty file name still replaces the store (and loads nothing).
        assert!(!add_bundled(true, Some(empty), None));
        for file in [None, Some(path)] {
            assert!(!add_bundled(false, file, None));
        }
    }

    #[test]
    fn windows_adds_the_bundled_roots() {
        let company = CertificateDer::from(COMPANY_CA);
        assert!(!bundled().contains(&company));
        // As on a real machine, the store also holds a root of the bundled set.
        let os = vec![company.clone(), bundled()[0].clone()];
        let (source, certs) = choose_roots(os, true);
        assert_eq!(source, RootSource::OsAndBundled);
        let ders: HashSet<&[u8]> = certs.iter().map(|c| c.data.as_slice()).collect();
        assert_eq!(ders.len(), certs.len(), "a root is listed twice");
        assert!(ders.contains(company.as_ref()));
        assert!(bundled().iter().all(|c| ders.contains(c.as_ref())));
        assert_eq!(certs.len(), bundled().len() + 1);
    }

    #[test]
    fn elsewhere_the_os_store_alone_is_used() {
        let company = CertificateDer::from(COMPANY_CA);
        let (source, certs) = choose_roots(vec![company.clone()], false);
        assert_eq!(source, RootSource::Os);
        assert_eq!(certs.len(), 1);
        assert_eq!(certs[0].data, company.as_ref());
    }

    #[test]
    fn an_empty_os_store_falls_back_to_the_bundled_roots() {
        for add_bundled in [false, true] {
            let (source, certs) = choose_roots(Vec::new(), add_bundled);
            assert_eq!(source, RootSource::Bundled);
            assert_eq!(certs.len(), bundled().len());
        }
    }

    #[test]
    fn unusable_os_certificates_are_skipped_not_fatal() {
        let garbage = CertificateDer::from(vec![0x30, 0x03, 0x02, 0x01, 0x00]);
        let good = bundled()[0].clone();
        let (source, certs) = choose_roots(vec![garbage, good.clone()], false);
        assert_eq!(source, RootSource::Os);
        assert_eq!(certs.len(), 1);
        assert_eq!(certs[0].data, good.as_ref());
    }

    #[test]
    fn only_garbage_from_the_os_falls_back_to_the_bundled_roots() {
        for add_bundled in [false, true] {
            let garbage = CertificateDer::from(vec![0x01, 0x02]);
            let (source, certs) = choose_roots(vec![garbage], add_bundled);
            assert_eq!(source, RootSource::Bundled);
            assert!(!certs.is_empty());
        }
    }
}
