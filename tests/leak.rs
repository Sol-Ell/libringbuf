//! Linux mapping-leak check.
//!
//! Every non-empty `RingBuf<T>` reserves a `2 * capacity` virtual mapping.
//! Creating and dropping many buffers must release those mappings, so the
//! number of lines in `/proc/self/maps` must stay flat instead of growing with
//! the number of buffers. The tolerance of four lines absorbs unrelated VMA
//! churn (for example, lazy loader or allocator bookkeeping) without hiding a
//! per-buffer leak, which would add hundreds of lines. The same cycle must not
//! leak file descriptors: the live entries in `/proc/self/fd` are counted
//! before and after as well.
//!
//! Zero-sized types are also checked: they report `usize::MAX` capacity but
//! must never allocate a mapping.

/// Counts the current process's virtual memory areas.
#[cfg(target_os = "linux")]
fn maps() -> usize {
    std::fs::read_to_string("/proc/self/maps")
        .unwrap()
        .lines()
        .count()
}

#[cfg(target_os = "linux")]
#[test]
fn repeated_create_drop_does_not_grow_maps_or_fds() {
    use libringbuf::RingBuf;
    type ByteRingBuf = RingBuf<u8>;

    let gran = ByteRingBuf::capacity_granularity();
    let fds = || std::fs::read_dir("/proc/self/fd").unwrap().count();
    let before_maps = maps();
    let before_fds = fds();
    for _ in 0..100 {
        drop(ByteRingBuf::with_capacity(gran));
    }
    let after_maps = maps();
    let after_fds = fds();
    assert!(
        after_maps <= before_maps + 4,
        "mapping leak: {before_maps} -> {after_maps}"
    );
    assert!(
        after_fds <= before_fds,
        "file-descriptor leak: {before_fds} -> {after_fds}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn zst_creation_does_not_grow_maps() {
    use libringbuf::RingBuf;

    let before = maps();
    for _ in 0..1000 {
        let mut b = RingBuf::<()>::with_capacity(1024);
        b.push_back(());
        assert_eq!(b.capacity(), usize::MAX);
    }
    let after = maps();
    assert!(
        after <= before + 4,
        "zero-sized buffer allocated a mapping: {before} -> {after}"
    );
}
