//! Differential model tests: `ByteRingBuf` against `std::collections::VecDeque<u8>`.
//!
//! `randomized_against_vecdeque` drives 20,000 deterministic PRNG operations
//! against the same operation sequence on a `VecDeque<u8>` and checks the
//! buffer's observable state after every step.
//!
//! `every_reachable_start_len_boundary` walks the wrap boundary shapes
//! (`len == 0`, `len == cap`, `start + len == cap`, `start + len > cap`) through
//! the raw span API and verifies that the readable and writable spans are
//! contiguous, correct, and disjoint.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};

use libringbuf::RingBuf;

/// The model tests exercise the byte specialization of the generic buffer.
type ByteRingBuf = RingBuf<u8>;

/// Deterministic xorshift64 PRNG (the test must not depend on `rand`).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() as usize) % n
    }
}

/// Fixed seed: every failure is reproducible from this value and the step.
const SEED: u64 = 0x1234_5678_9abc_def0;
/// Number of randomized operations in the differential run.
const OPERATIONS: usize = 20_000;
/// How many recent operations are kept for failure diagnostics.
const HISTORY: usize = 32;

/// Extracts the message from a caught panic payload.
fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_owned()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "<non-string panic payload>".to_owned()
    }
}

/// Formats the state and recent operation history for a failure message.
fn failure_context(
    step: usize,
    op: &str,
    buf: &ByteRingBuf,
    model: &VecDeque<u8>,
    history: &VecDeque<String>,
) -> String {
    let mut out = format!(
        "differential model failed at step {step} ({op})\n\
         seed = 0x{SEED:016x}, operations = {OPERATIONS}\n\
         buffer: len = {}, capacity = {}\n\
         model:  len = {}\n\
         recent operations, oldest first:",
        buf.len(),
        buf.capacity(),
        model.len(),
    );
    for entry in history {
        out.push('\n');
        out.push_str("  ");
        out.push_str(entry);
    }
    out
}

/// Describes the first content difference between the buffer and the model.
fn first_content_mismatch(slice: &[u8], model: &VecDeque<u8>) -> Option<String> {
    for (index, (&actual, &expected)) in slice.iter().zip(model.iter()).enumerate() {
        if actual != expected {
            let lo = index.saturating_sub(8);
            let hi = (index + 9).min(slice.len().min(model.len()));
            let model_window: Vec<u8> = model.iter().skip(lo).take(hi - lo).copied().collect();
            return Some(format!(
                "first content mismatch at index {index}: buffer = {:?}, model = {:?}",
                &slice[lo..hi],
                model_window,
            ));
        }
    }
    if slice.len() != model.len() {
        return Some(format!(
            "contents agree on the common prefix, but lengths differ: buffer = {}, model = {}",
            slice.len(),
            model.len(),
        ));
    }
    None
}

/// Runs one operation under `catch_unwind` so a panic raised inside the library
/// is reported together with the step and the operation history instead of as
/// an isolated panic message.
fn guarded<T>(
    step: usize,
    op: &str,
    history: &mut VecDeque<String>,
    buf: &mut ByteRingBuf,
    model: &mut VecDeque<u8>,
    body: impl FnOnce(&mut ByteRingBuf, &mut VecDeque<u8>) -> T,
) -> T {
    history.push_back(format!(
        "step {step}: {op} [before: len = {}, capacity = {}]",
        buf.len(),
        buf.capacity(),
    ));
    if history.len() > HISTORY {
        history.pop_front();
    }
    match catch_unwind(AssertUnwindSafe(|| body(buf, model))) {
        Ok(value) => value,
        Err(payload) => {
            let message = panic_message(payload);
            panic!(
                "{}\noperation panicked: {message}",
                failure_context(step, op, buf, model, history),
            );
        }
    }
}

/// Checks every observable invariant that must hold after every operation.
fn check_state(
    step: usize,
    op: &str,
    buf: &ByteRingBuf,
    model: &VecDeque<u8>,
    history: &VecDeque<String>,
    granularity: usize,
) {
    let context = || failure_context(step, op, buf, model, history);

    if buf.len() != model.len() {
        panic!(
            "{}\nlen mismatch: buffer = {}, model = {}",
            context(),
            buf.len(),
            model.len(),
        );
    }
    if buf.as_slice().len() != buf.len() {
        panic!(
            "{}\nas_slice().len() = {} but len() = {}",
            context(),
            buf.as_slice().len(),
            buf.len(),
        );
    }
    if let Some(mismatch) = first_content_mismatch(buf.as_slice(), model) {
        panic!("{}\n{mismatch}", context());
    }
    if buf.capacity() != 0 && buf.capacity() % granularity != 0 {
        panic!(
            "{}\ncapacity {} is neither zero nor a multiple of granularity {granularity}",
            context(),
            buf.capacity(),
        );
    }
    if buf.capacity() < buf.len() {
        panic!(
            "{}\ncapacity {} is smaller than len {}",
            context(),
            buf.capacity(),
            buf.len(),
        );
    }
    if buf.is_empty() != model.is_empty() {
        panic!(
            "{}\nis_empty mismatch: buffer = {}, model = {}",
            context(),
            buf.is_empty(),
            model.is_empty(),
        );
    }
}

/// Checks an absolute capacity floor promised by the operation that just ran.
fn check_capacity_floor(
    step: usize,
    op: &str,
    buf: &ByteRingBuf,
    model: &VecDeque<u8>,
    history: &VecDeque<String>,
    floor: usize,
) {
    if buf.capacity() < floor {
        panic!(
            "{}\ncapacity lower bound violated: capacity = {}, required >= {} (len = {})",
            failure_context(step, op, buf, model, history),
            buf.capacity(),
            floor,
            buf.len(),
        );
    }
}

/// Compares byte slices without dumping thousands of bytes on failure.
fn assert_contents_eq(actual: &[u8], expected: &[u8], context: &str) {
    if let Some(index) = actual.iter().zip(expected).position(|(a, b)| a != b) {
        panic!(
            "{context}: first mismatch at byte {index}: actual = {:#04x}, expected = {:#04x}",
            actual[index], expected[index],
        );
    }
    if actual.len() != expected.len() {
        panic!(
            "{context}: lengths differ: actual = {}, expected = {}",
            actual.len(),
            expected.len(),
        );
    }
}

#[test]
fn randomized_against_vecdeque() {
    let g = ByteRingBuf::capacity_granularity();
    assert!(
        g > 0 && g.is_power_of_two(),
        "invalid capacity granularity {g}"
    );

    let mut rng = Rng(SEED);
    let mut buf = ByteRingBuf::with_capacity(2 * g);
    assert!(
        buf.capacity() >= 2 * g,
        "initial capacity {} is below the requested {}",
        buf.capacity(),
        2 * g,
    );
    assert_eq!(buf.capacity() % g, 0);
    let mut model: VecDeque<u8> = VecDeque::new();
    let mut history = VecDeque::with_capacity(HISTORY);

    check_state(0, "initial state", &buf, &model, &history, g);

    for step in 1..=OPERATIONS {
        let kind = rng.below(11);
        let op: String;
        let mut capacity_floor = None;

        match kind {
            0 => {
                let value = rng.next() as u8;
                op = format!("push_back({value:#04x})");
                guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, model| {
                        buf.push_back(value);
                        model.push_back(value);
                    },
                );
            }
            1 => {
                let value = rng.next() as u8;
                op = format!("push_front({value:#04x})");
                guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, model| {
                        buf.push_front(value);
                        model.push_front(value);
                    },
                );
            }
            2 => {
                op = "pop_front()".to_owned();
                let (got, want) = guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, model| (buf.pop_front(), model.pop_front()),
                );
                if got != want {
                    panic!(
                        "{}\npop_front() mismatch: buffer returned {got:?}, model returned {want:?}",
                        failure_context(step, &op, &buf, &model, &history),
                    );
                }
            }
            3 => {
                op = "pop_back()".to_owned();
                let (got, want) = guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, model| (buf.pop_back(), model.pop_back()),
                );
                if got != want {
                    panic!(
                        "{}\npop_back() mismatch: buffer returned {got:?}, model returned {want:?}",
                        failure_context(step, &op, &buf, &model, &history),
                    );
                }
            }
            4 => {
                let n = rng.below(model.len() + 1);
                op = format!("truncate({n})");
                let capacity_before = buf.capacity();
                guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, model| {
                        buf.truncate(n);
                        model.truncate(n);
                    },
                );
                if buf.capacity() != capacity_before {
                    panic!(
                        "{}\ntruncate changed capacity from {} to {}",
                        failure_context(step, &op, &buf, &model, &history),
                        capacity_before,
                        buf.capacity(),
                    );
                }
            }
            5 => {
                op = "clear()".to_owned();
                let capacity_before = buf.capacity();
                guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, model| {
                        buf.clear();
                        model.clear();
                    },
                );
                if buf.capacity() != capacity_before {
                    panic!(
                        "{}\nclear changed capacity from {} to {}",
                        failure_context(step, &op, &buf, &model, &history),
                        capacity_before,
                        buf.capacity(),
                    );
                }
            }
            6 => {
                let n = rng.below(2 * g) + 1;
                let added: Vec<u8> = (0..n)
                    .map(|i| (i as u8).wrapping_add(rng.next() as u8))
                    .collect();
                op = format!("extend_from_slice({n} bytes)");
                guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, model| {
                        buf.extend_from_slice(&added);
                        model.extend(added);
                    },
                );
            }
            7 => {
                let n = rng.below(2 * g);
                op = format!("try_reserve({n})");
                let result = guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, _model| buf.try_reserve(n),
                );
                // Both outcomes are valid. On success the capacity promise is
                // checked after the generic state check; on failure the model
                // and the readable contents stay unchanged.
                if let Ok(()) = result {
                    capacity_floor = Some(buf.len() + n);
                }
            }
            8 => {
                let n = rng.below(g) + 1;
                op = format!("reserve({n})");
                guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, _model| buf.reserve(n),
                );
                capacity_floor = Some(buf.len() + n);
            }
            9 => {
                let min_capacity = rng.below(g);
                op = format!("shrink_to({min_capacity})");
                guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, _model| buf.shrink_to(min_capacity),
                );
            }
            10 => {
                op = "try_reserve(usize::MAX)".to_owned();
                let capacity_before = buf.capacity();
                let contents_before: Vec<u8> = buf.as_slice().to_vec();
                let result = guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, _model| buf.try_reserve(usize::MAX),
                );
                if result.is_ok() {
                    panic!(
                        "{}\ntry_reserve(usize::MAX) unexpectedly succeeded",
                        failure_context(step, &op, &buf, &model, &history),
                    );
                }
                if buf.capacity() != capacity_before {
                    panic!(
                        "{}\ntry_reserve(usize::MAX) changed capacity from {} to {}",
                        failure_context(step, &op, &buf, &model, &history),
                        capacity_before,
                        buf.capacity(),
                    );
                }
                assert_contents_eq(
                    buf.as_slice(),
                    &contents_before,
                    &format!(
                        "{}: try_reserve(usize::MAX) changed contents",
                        failure_context(step, &op, &buf, &model, &history),
                    ),
                );
            }
            _ => unreachable!("rng.below(11) returned {kind}"),
        }

        check_state(step, &op, &buf, &model, &history, g);
        if let Some(floor) = capacity_floor {
            check_capacity_floor(step, &op, &buf, &model, &history, floor);
        }
    }
}

#[test]
fn every_reachable_start_len_boundary() {
    let g = ByteRingBuf::capacity_granularity();
    assert!(
        g > 0 && g.is_power_of_two(),
        "invalid capacity granularity {g}"
    );
    let cap = 4 * g;
    let pat = |i: usize| (i % 251) as u8;
    let starts = [0usize, 1, g / 2, g, g - 1];
    let lens = [0usize, 1, g / 2, g - 1, g, cap - g, cap - 1, cap];
    let initial: Vec<u8> = (0..cap).map(pat).collect();

    let mut saw_empty = false;
    let mut saw_full = false;
    let mut saw_start_plus_len_eq_cap = false;
    let mut saw_start_plus_len_gt_cap = false;

    for &start in &starts {
        for &len in &lens {
            assert!(
                start < cap && len <= cap,
                "invalid sweep point: start = {start}, len = {len}, cap = {cap}",
            );

            let mut b = ByteRingBuf::with_capacity(cap);
            assert_eq!(b.capacity(), cap, "with_capacity({cap}) rounded down");
            for (i, slot) in b.spare_capacity_mut().iter_mut().enumerate() {
                slot.write(pat(i));
            }
            // SAFETY: the loop above initialized every spare slot in the
            // mapping, and `cap` is exactly the capacity.
            unsafe { b.set_len(cap) };
            assert_contents_eq(
                b.as_slice(),
                &initial,
                &format!("initial fill at start = {start}, len = {len}"),
            );

            for _ in 0..start {
                assert!(b.pop_front().is_some());
            }
            let current = b.len();
            if len > current {
                // SAFETY: the initial fill initialized every physical slot, so
                // the newly published suffix already holds valid bytes.
                unsafe { b.set_len(len) };
            } else {
                for _ in 0..(current - len) {
                    assert!(b.pop_front().is_some());
                }
            }

            assert_eq!(b.len(), len, "start = {start}, len = {len}");
            // `consume` moves the start when shortening; derive the resulting
            // start from the public contract. When the target still fits, the
            // readable region ends exactly at the end of the buffer; when it
            // does not, the extra bytes are committed after the current end
            // and the requested start survives.
            let final_start = if len > current {
                start
            } else {
                (cap - len) % cap
            };
            // The initial fill wrote `pat(physical_index)` everywhere, and
            // neither consume nor commit writes data, so the readable bytes
            // must be the physical pattern starting at the final start.
            let expected: Vec<u8> = (0..len).map(|i| pat((final_start + i) % cap)).collect();
            let before: Vec<u8> = b.as_slice().to_vec();
            assert_contents_eq(
                &before,
                &expected,
                &format!(
                    "readable span at start = {start}, len = {len}, final_start = {final_start}",
                ),
            );

            let spare = b.spare_capacity_mut().len();
            assert_eq!(spare, cap - len, "start = {start}, len = {len}");
            for slot in b.spare_capacity_mut() {
                slot.write(0xEE);
            }
            assert_contents_eq(
                b.as_slice(),
                &before,
                &format!(
                    "readable/writable overlap at start = {start}, len = {len}, final_start = {final_start}",
                ),
            );

            // Publishing the whole spare span must produce exactly the old
            // readable bytes followed by the fill, in ring order.
            // SAFETY: every slot up to `cap` is initialized: the live prefix
            // by the initial fill and the rest by the loop above.
            unsafe { b.set_len(cap) };
            assert_eq!(b.len(), cap, "start = {start}, len = {len}");
            assert_eq!(b.capacity(), cap, "start = {start}, len = {len}");
            assert!(
                b.spare_capacity_mut().is_empty(),
                "full buffer still reports spare bytes at start = {start}, len = {len}",
            );
            assert_contents_eq(
                &b.as_slice()[..len],
                &expected,
                &format!(
                    "full readable prefix at start = {start}, len = {len}, final_start = {final_start}",
                ),
            );
            if let Some(index) = b.as_slice()[len..].iter().position(|&byte| byte != 0xEE) {
                panic!(
                    "committed writable byte at logical index {} is {:#04x}, expected 0xee \
                     (start = {start}, len = {len}, final_start = {final_start})",
                    len + index,
                    b.as_slice()[len + index],
                );
            }

            if len == 0 {
                saw_empty = true;
            }
            if len == cap {
                saw_full = true;
            }
            match (final_start + len).cmp(&cap) {
                std::cmp::Ordering::Equal => saw_start_plus_len_eq_cap = true,
                std::cmp::Ordering::Greater => saw_start_plus_len_gt_cap = true,
                std::cmp::Ordering::Less => {}
            }
        }
    }

    assert!(
        saw_empty && saw_full && saw_start_plus_len_eq_cap && saw_start_plus_len_gt_cap,
        "sweep did not reach all four boundary shapes: \
         len == 0: {saw_empty}, len == cap: {saw_full}, \
         start + len == cap: {saw_start_plus_len_eq_cap}, \
         start + len > cap: {saw_start_plus_len_gt_cap}",
    );
}
