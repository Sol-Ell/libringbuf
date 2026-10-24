//! Linux mapping-leak check.
//!
//! Every non-empty `ByteRingBuf` reserves a `2 * capacity` virtual mapping. Creating
//! and dropping many buffers must release those mappings, so the number of lines
//! in `/proc/self/maps` must stay flat instead of growing with the number of
//! buffers. The tolerance of four lines absorbs unrelated VMA churn (for
//! example, lazy loader or allocator bookkeeping) without hiding a per-buffer
//! leak, which would add hundreds of lines. The same cycle must not leak file
//! descriptors: the live entries in `/proc/self/fd` are counted before and
//! after as well.

#[cfg(target_os = "linux")]
#[test]
fn repeated_create_drop_does_not_grow_maps_or_fds() {
    use libringbuf::ByteRingBuf;
    let gran = ByteRingBuf::capacity_granularity();
    let maps = || {
        std::fs::read_to_string("/proc/self/maps")
            .unwrap()
            .lines()
            .count()
    };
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
