//! Linux mapping-leak check.
//!
//! Every `RingBuf` reserves a `2 * capacity` virtual mapping. Creating and
//! dropping many buffers must release those mappings, so the number of lines in
//! `/proc/self/maps` must stay flat instead of growing with the number of
//! buffers. The tolerance of four lines absorbs unrelated VMA churn (for
//! example, lazy loader or allocator bookkeeping) without hiding a per-buffer
//! leak, which would add hundreds of lines.

#[cfg(target_os = "linux")]
#[test]
fn repeated_create_drop_does_not_grow_maps() {
    use libringbuf::RingBuf;
    let gran = RingBuf::capacity_granularity();
    let maps = || {
        std::fs::read_to_string("/proc/self/maps")
            .unwrap()
            .lines()
            .count()
    };
    let before = maps();
    for _ in 0..100 {
        drop(RingBuf::with_capacity(gran));
    }
    let after = maps();
    assert!(after <= before + 4, "mapping leak: {before} -> {after}");
}
