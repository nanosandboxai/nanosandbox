//! Without all three switches no connection is opened: not to the API, and not to the
//! storage. The place of the API is taken by a listener that counts who connects.

use std::net::TcpListener;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use nanosb_host::sharing::{Device, Link, Sharing};
use nanosb_protocol::VolumeSpec;
use nanosb_volume_sync::client::{self, Ask};
use nanosb_volume_sync::credential::Credentials;
use nanosb_volume_sync::error::{Error, Result};
use nanosb_volume_sync::process;
use nanosb_volume_sync::secret::Secret;
use nanosb_volume_sync::transfer::Sync;
use uuid::Uuid;

struct Known;

impl Credentials for Known {
    fn get(&self, _: Uuid) -> Result<Option<Secret>> {
        Ok(Some(Secret::new("nsd_x".into())))
    }

    fn set(&self, _: Uuid, _: &Secret) -> Result<()> {
        unreachable!("nothing is registered here")
    }
}

fn listener() -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let count = Arc::new(AtomicUsize::new(0));
    let counts = Arc::clone(&count);
    std::thread::spawn(move || {
        for _ in listener.incoming() {
            counts.fetch_add(1, Ordering::SeqCst);
        }
    });
    (url, count)
}

fn sync(home: &Path) -> Sync {
    Sync::new(home, Box::new(Known), Vec::new())
}

fn volume(sync: &Sync, name: &str) {
    let spec = VolumeSpec {
        name: name.into(),
        dir: None,
        disk_image: None,
        fstype: None,
        quota_bytes: Some(64 << 20),
        managed: true,
    };
    sync.registry.create(&spec).unwrap();
}

#[test]
fn no_connection_is_opened_unless_all_switches_are_on() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let (api_url, connections) = listener();
    let sync = sync(home);
    let device = Device {
        api_url,
        id: Uuid::from_u128(1),
        name: "laptop".into(),
    };
    for name in ["linked", "plain"] {
        volume(&sync, name);
    }
    let linked = sync.registry.shared("linked").unwrap();
    linked
        .set_link(&Link::new(Uuid::from_u128(2), device.id))
        .unwrap();
    // A sandbox stops: there is something to send.
    linked.begin_writing().unwrap();
    assert_eq!(linked.end_writing(home, &sync.registry).unwrap(), None);

    let is_off = |result: Result<()>| assert!(matches!(result, Err(Error::Off(_))), "{result:?}");
    for (on, device) in [(false, None), (true, None), (false, Some(device.clone()))] {
        Sharing { on, device }.save(home).unwrap();
        for name in ["linked", "plain"] {
            is_off(sync.push(name, &|_| {}).map(drop));
            is_off(sync.pull(name, None, false, &|_| {}).map(drop));
            is_off(sync.unlink(name));
        }
        is_off(sync.link("plain", "plain", Vec::new()));
        is_off(
            sync.pull(&Uuid::from_u128(3).to_string(), None, true, &|_| {})
                .map(drop),
        );
        // Nor is there a process that could.
        process::run(home, Box::new(Known), Vec::new()).unwrap();
        client::wake(home).unwrap();
        client::ask(home, &Ask::Wake, &mut |_| {}).unwrap_err();
        assert!(!home.join("sync.sock").exists());
        assert!(!home.join("cloud/sync.lock").exists());
    }

    // On, but the volume is not linked.
    let on = Sharing {
        on: true,
        device: Some(device),
    };
    on.save(home).unwrap();
    is_off(sync.push("plain", &|_| {}).map(drop));
    is_off(sync.pull("plain", None, false, &|_| {}).map(drop));
    assert_eq!(connections.load(Ordering::SeqCst), 0);

    // The listener does count: with all three on, this device tries.
    sync.push("linked", &|_| {}).unwrap_err();
    assert!(connections.load(Ordering::SeqCst) > 0);
    // What could not be sent waits, and the user is told why.
    let link = linked.link().unwrap().unwrap();
    assert!(link.waiting.is_some() && link.problem.is_some());
}

#[test]
fn sharing_cannot_be_turned_on_without_a_device() {
    let tmp = tempfile::tempdir().unwrap();
    let e = client::switch(tmp.path(), true).unwrap_err();
    assert!(e.to_string().contains("not signed in"), "{e}");
    assert!(!Sharing::load(tmp.path()).unwrap().on);
}
