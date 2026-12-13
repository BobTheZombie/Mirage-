use super::*;
use std::sync::{atomic::Ordering, mpsc};
use std::time::Duration;

// Like the target SharedQfs, this test mount only accepts a Sync device.
// Keep this wrapper private to the tests so local-only devices stay local.
struct SharedMount(QfsFileSystem);

// SAFETY: new always supplies a MemBlockDevice (all mutation locked or
// atomic). All other shared mutable state is inside the QFS locks.
unsafe impl Sync for SharedMount {}

impl SharedMount {
    fn new(device: &'static MemBlockDevice) -> Self {
        let fs = QfsFileSystem::new_on_block_device(false, device);
        fs.refresh_from_block_device().unwrap();
        Self(fs)
    }

    fn fs(&self) -> &QfsFileSystem {
        &self.0
    }
}

fn open_file(fs: &QfsFileSystem, name: &str) -> File {
    fs.open(
        path(name),
        OpenFlags::RDWR.union(OpenFlags::CREATE),
        Credentials::kernel(),
    )
    .unwrap()
}

// Hold the first writer inside a device transfer. A second inode should
// allocate, prepare and commit even before the first transfer returns.
fn overlap(background: bool) {
    let device = Box::leak(Box::new(MemBlockDevice::new(2049)));
    initialize_image(device, 2049).unwrap();
    let shared = SharedMount::new(device);
    let fs = shared.fs();
    // Slots two and three share an inode sector.
    fs.close(open_file(fs, "/pad")).unwrap();
    let first = open_file(fs, "/a");
    let second = open_file(fs, "/b");
    let cred = Credentials::kernel();
    fs.link(path("/a"), path("/also-a"), cred).unwrap();
    let alias = open_file(fs, "/also-a");
    let len = if background { 8192 } else { 2048 };
    let tx = fs.state.lock().next_transaction_id;
    if background {
        // Large contiguous EOF write qualifies for sequential staging.
        fs.pwrite(&first, &vec![0x71; len], 0).unwrap();
        assert_eq!(fs.state.lock().next_transaction_id, tx);
    }
    let (entered, wait) = mpsc::channel();
    *device.pause_write.lock().unwrap() = Some(entered);
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            #[cfg(feature = "qfs-performance")]
            if background {
                shared.fs().service_writeback(u128::MAX);
                return;
            }
            assert_eq!(shared.fs().pwrite(&first, &vec![0x71; len], 0), Ok(len));
        });
        let resume = wait.recv_timeout(Duration::from_secs(5)).unwrap();
        // Reads, sync, and same-inode writers must wait for the reservation.
        assert!(fs.operation.try_lock().is_none());
        assert!(fs.try_prepare_write(&alias, b"overlap", Some(0)).is_none());
        assert_eq!(fs.pwrite(&second, &[0x37; 1024], 0), Ok(1024));
        assert_eq!(fs.state.lock().next_transaction_id, tx + 1);
        assert_eq!(fs.lookup_inode_record(first.inode()).unwrap().size, 0);
        resume.send(()).unwrap();
        writer.join().unwrap();
    });
    fs.sync_volume().unwrap();
    assert_eq!(fs.state.lock().next_transaction_id, tx + 2);
    assert!(fs.state.lock().journal.iter().all(Option::is_none));
    let again = SharedMount::new(device);
    let mut read = vec![0; len];
    for (name, count, expected) in [
        ("/a", len, 0x71),
        ("/also-a", len, 0x71),
        ("/b", 1024, 0x37),
    ] {
        let file = again
            .fs()
            .open(path(name), OpenFlags::RDONLY, cred)
            .unwrap();
        assert_eq!(again.fs().pread(&file, &mut read, 0), Ok(count));
        assert!(read[..count].iter().all(|&byte| byte == expected));
    }
}

#[test]
fn independent_preparations_commit_in_reverse_order() {
    overlap(false);
}

#[cfg(feature = "qfs-performance")]
#[test]
fn background_preparation_overlaps_foreground_writer() {
    overlap(true);
}

#[test]
fn failed_preparation_releases_run_without_begin() {
    let device = Box::leak(Box::new(MemBlockDevice::new(2049)));
    initialize_image(device, 2049).unwrap();
    let mounted = SharedMount::new(device);
    let fs = mounted.fs();
    let a = open_file(fs, "/a");
    let b = open_file(fs, "/b");
    let before = fs.state.lock().next_transaction_id;
    device.fail_writes.store(true, Ordering::Relaxed);
    assert!(fs.pwrite(&a, &[0x55; 2000], 0).is_err());
    device.fail_writes.store(false, Ordering::Relaxed);
    assert!(fs.operation.try_lock().is_some());
    assert_eq!(fs.state.lock().next_transaction_id, before);
    assert_eq!(fs.lookup_inode_record(a.inode()).unwrap().size, 0);
    assert_eq!(fs.pwrite(&b, &[0x33; 1000], 0), Ok(1000));
    assert_eq!(
        QfsFileSystem::extent_start(fs.lookup_inode_record(b.inode()).unwrap()),
        Some(0)
    );
}
