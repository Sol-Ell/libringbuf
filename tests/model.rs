//! Differential model tests: `RingBuf<u8>` against `std::collections::VecDeque<u8>`.
//!
//! `randomized_against_vecdeque` drives 20,000 deterministic PRNG operations
//! against the same operation sequence on a `VecDeque<u8>` and checks the
//! buffer's observable state after every step. Besides the core push/pop and
//! capacity operations it exercises the inspection and manipulation surface:
//! `front`/`back`/`get`, the iterators, `resize`/`resize_with`, the fallible
//! pushes, `split_off`/`append`, `insert`/`remove`, the `swap_remove_*` pair,
//! `truncate_front`, `prepend`, and partially consumed `drain` ranges in both
//! directions.
//!
//! `every_reachable_start_len_boundary` walks the wrap boundary shapes
//! (`len == 0`, `len == cap`, `start + len == cap`, `start + len > cap`) through
//! `spare_capacity_mut`/`set_len` and `pop_front`, and verifies that the
//! readable and spare spans are contiguous, correct, and disjoint.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};

use libringbuf::RingBuf;

/// The `u8` buffer used by the byte model.
type U8RingBuf = RingBuf<u8>;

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
    buf: &U8RingBuf,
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
    buf: &mut U8RingBuf,
    model: &mut VecDeque<u8>,
    body: impl FnOnce(&mut U8RingBuf, &mut VecDeque<u8>) -> T,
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
    buf: &U8RingBuf,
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
    if buf.front() != model.front() {
        panic!(
            "{}\nfront mismatch: buffer = {:?}, model = {:?}",
            context(),
            buf.front(),
            model.front(),
        );
    }
    if buf.back() != model.back() {
        panic!(
            "{}\nback mismatch: buffer = {:?}, model = {:?}",
            context(),
            buf.back(),
            model.back(),
        );
    }
    let probes = [
        0,
        buf.len() / 2,
        buf.len().saturating_sub(1),
        buf.len(),
        buf.len() + 1,
    ];
    for index in probes {
        if buf.get(index) != model.get(index) {
            panic!(
                "{}\nget({index}) mismatch: buffer = {:?}, model = {:?}",
                context(),
                buf.get(index),
                model.get(index),
            );
        }
    }
    if !buf.iter().copied().eq(model.iter().copied()) {
        panic!("{}\niter() contents differ from the model", context());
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
    buf: &U8RingBuf,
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
    let g = U8RingBuf::capacity_granularity();
    assert!(
        g > 0 && g.is_power_of_two(),
        "invalid capacity granularity {g}"
    );

    let mut rng = Rng(SEED);
    let mut buf = U8RingBuf::with_capacity(2 * g);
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
        let mut kind = rng.below(24);
        // The value-returning removal operations need a live element; when the
        // buffer is empty, fall back to a push instead of testing a panic here
        // (surface.rs pins the panic behavior directly).
        if model.is_empty() && matches!(kind, 14..=16) {
            kind = 0;
        }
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
            11 => {
                let new_len = rng.below(2 * g);
                let value = rng.next() as u8;
                op = format!("resize({new_len}, {value:#04x})");
                guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, model| {
                        buf.resize(new_len, value);
                        model.resize(new_len, value);
                    },
                );
            }
            12 => {
                let new_len = rng.below(2 * g);
                let seed = rng.next();
                op = format!("resize_with({new_len}, ..)");
                guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, model| {
                        let mut buf_state = seed;
                        let mut model_state = seed;
                        buf.resize_with(new_len, || {
                            buf_state = buf_state.wrapping_mul(6364136223846793005).wrapping_add(1);
                            buf_state as u8
                        });
                        model.resize_with(new_len, || {
                            model_state = model_state
                                .wrapping_mul(6364136223846793005)
                                .wrapping_add(1);
                            model_state as u8
                        });
                    },
                );
            }
            13 => {
                let index = rng.below(model.len() + 1);
                let value = rng.next() as u8;
                op = format!("insert({index}, {value:#04x})");
                guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, model| {
                        buf.insert(index, value);
                        model.insert(index, value);
                    },
                );
            }
            14 => {
                let index = rng.below(model.len());
                op = format!("remove({index})");
                let (got, want) = guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, model| (buf.remove(index), model.remove(index).unwrap()),
                );
                if got != want {
                    panic!(
                        "{}\nremove({index}) mismatch: buffer returned {got:#04x}, model returned {want:#04x}",
                        failure_context(step, &op, &buf, &model, &history),
                    );
                }
            }
            15 => {
                let index = rng.below(model.len());
                op = format!("swap_remove_front({index})");
                let (got, want) = guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, model| {
                        (
                            buf.swap_remove_front(index),
                            model.swap_remove_front(index).unwrap(),
                        )
                    },
                );
                if got != want {
                    panic!(
                        "{}\nswap_remove_front({index}) mismatch: buffer returned {got:#04x}, model returned {want:#04x}",
                        failure_context(step, &op, &buf, &model, &history),
                    );
                }
            }
            16 => {
                let index = rng.below(model.len());
                op = format!("swap_remove_back({index})");
                let (got, want) = guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, model| {
                        (
                            buf.swap_remove_back(index),
                            model.swap_remove_back(index).unwrap(),
                        )
                    },
                );
                if got != want {
                    panic!(
                        "{}\nswap_remove_back({index}) mismatch: buffer returned {got:#04x}, model returned {want:#04x}",
                        failure_context(step, &op, &buf, &model, &history),
                    );
                }
            }
            17 => {
                let value = rng.next() as u8;
                let from_back = rng.next() & 1 == 0;
                if from_back {
                    op = format!("try_push_back({value:#04x})");
                } else {
                    op = format!("try_push_front({value:#04x})");
                }
                let observed = guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, model| {
                        if from_back {
                            let observed = *buf.try_push_back(value).unwrap_or_else(|_| {
                                panic!("try_push_back failed to grow for {value:#04x}")
                            });
                            model.push_back(value);
                            observed
                        } else {
                            let observed = *buf.try_push_front(value).unwrap_or_else(|_| {
                                panic!("try_push_front failed to grow for {value:#04x}")
                            });
                            model.push_front(value);
                            observed
                        }
                    },
                );
                if observed != value {
                    panic!(
                        "{}\ntry_push returned the wrong value: {observed:#04x} != {value:#04x}",
                        failure_context(step, &op, &buf, &model, &history),
                    );
                }
            }
            18 => {
                let value = rng.next() as u8;
                let from_back = rng.next() & 1 == 0;
                if from_back {
                    op = format!("try_push_back_within_capacity({value:#04x})");
                } else {
                    op = format!("try_push_front_within_capacity({value:#04x})");
                }
                let capacity_before = buf.capacity();
                let was_full = buf.len() == capacity_before;
                let (succeeded, observed) = guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, model| {
                        let result = if from_back {
                            buf.try_push_back_within_capacity(value)
                        } else {
                            buf.try_push_front_within_capacity(value)
                        };
                        match result {
                            Ok(stored) => {
                                let observed = *stored;
                                if from_back {
                                    model.push_back(value);
                                } else {
                                    model.push_front(value);
                                }
                                (true, observed)
                            }
                            Err(returned) => (false, returned),
                        }
                    },
                );
                if was_full && succeeded {
                    panic!(
                        "{}\nwithin-capacity push succeeded on a full buffer",
                        failure_context(step, &op, &buf, &model, &history),
                    );
                }
                if !was_full && !succeeded {
                    panic!(
                        "{}\nwithin-capacity push failed with {} spare slots",
                        failure_context(step, &op, &buf, &model, &history),
                        capacity_before - buf.len(),
                    );
                }
                if observed != value {
                    panic!(
                        "{}\nwithin-capacity push returned the wrong value: {observed:#04x} != {value:#04x}",
                        failure_context(step, &op, &buf, &model, &history),
                    );
                }
                if buf.capacity() != capacity_before {
                    panic!(
                        "{}\nwithin-capacity push changed capacity from {} to {}",
                        failure_context(step, &op, &buf, &model, &history),
                        capacity_before,
                        buf.capacity(),
                    );
                }
            }
            19 => {
                let at = rng.below(model.len() + 1);
                op = format!("split_off({at}) then append");
                guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, model| {
                        let mut tail = buf.split_off(at);
                        let mut model_tail = model.split_off(at);
                        assert_eq!(
                            tail.len(),
                            model_tail.len(),
                            "split_off length mismatch (at = {at})",
                        );
                        assert_eq!(
                            tail.as_slice(),
                            model_tail.iter().copied().collect::<Vec<_>>().as_slice(),
                            "split_off contents mismatch (at = {at})",
                        );
                        assert!(
                            tail.capacity() >= tail.len(),
                            "split_off capacity {} is below len {}",
                            tail.capacity(),
                            tail.len(),
                        );
                        let tail_capacity = tail.capacity();
                        buf.append(&mut tail);
                        model.append(&mut model_tail);
                        assert!(tail.is_empty(), "append left elements in the source");
                        assert!(
                            model_tail.is_empty(),
                            "VecDeque::append left elements in the source",
                        );
                        assert_eq!(
                            tail.capacity(),
                            tail_capacity,
                            "append changed the source capacity",
                        );
                    },
                );
            }
            20 => {
                let sub = if model.is_empty() { 5 } else { rng.below(5) };
                let index = if sub == 0 {
                    rng.below(model.len())
                } else {
                    rng.below(model.len() + 1)
                };
                op = format!("mutable accessors (case {sub}, index {index})");
                guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, model| match sub {
                        0 => {
                            *buf.get_mut(index).unwrap() ^= 0x5A;
                            *model.get_mut(index).unwrap() ^= 0x5A;
                        }
                        1 => {
                            *buf.front_mut().unwrap() ^= 0x5A;
                            *model.front_mut().unwrap() ^= 0x5A;
                        }
                        2 => {
                            *buf.back_mut().unwrap() ^= 0x5A;
                            *model.back_mut().unwrap() ^= 0x5A;
                        }
                        3 => {
                            for (actual, expected) in buf.iter_mut().zip(model.iter_mut()) {
                                *actual ^= 0x5A;
                                *expected ^= 0x5A;
                            }
                        }
                        4 => {
                            assert!(buf.iter().copied().eq(model.iter().copied()));
                        }
                        _ => {
                            assert!(buf.front_mut().is_none());
                            assert!(buf.back_mut().is_none());
                            assert!(buf.get_mut(0).is_none());
                            assert!(buf.iter_mut().next().is_none());
                        }
                    },
                );
            }
            21 => {
                let start = rng.below(model.len() + 1);
                let end = start + rng.below(model.len() - start + 1);
                let take_front = rng.below(end - start + 1);
                let take_back = rng.below(end - start - take_front + 1);
                op =
                    format!("drain({start}..{end}) taking {take_front} front and {take_back} back");
                let capacity_before = buf.capacity();
                guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, model| {
                        let mut drained = buf.drain(start..end);
                        let mut expected = model.drain(start..end);
                        let mut got = Vec::new();
                        let mut want = Vec::new();
                        for _ in 0..take_front {
                            got.push(drained.next().expect("drain yielded too few front items"));
                            want.push(
                                expected
                                    .next()
                                    .expect("model drain yielded too few front items"),
                            );
                        }
                        for _ in 0..take_back {
                            got.push(
                                drained
                                    .next_back()
                                    .expect("drain yielded too few back items"),
                            );
                            want.push(
                                expected
                                    .next_back()
                                    .expect("model drain yielded too few back items"),
                            );
                        }
                        // The unyielded remainder is dropped here (and by the
                        // model's drain), which must leave both sides in sync.
                        drop(drained);
                        drop(expected);
                        assert_eq!(got, want, "drain contents mismatch");
                    },
                );
                if buf.capacity() != capacity_before {
                    panic!(
                        "{}\ndrain changed capacity from {} to {}",
                        failure_context(step, &op, &buf, &model, &history),
                        capacity_before,
                        buf.capacity(),
                    );
                }
            }
            22 => {
                let n = rng.below(model.len() + 1);
                op = format!("truncate_front({n})");
                let capacity_before = buf.capacity();
                guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, model| {
                        buf.truncate_front(n);
                        if n < model.len() {
                            model.drain(..model.len() - n);
                        }
                    },
                );
                if buf.capacity() != capacity_before {
                    panic!(
                        "{}\ntruncate_front changed capacity from {} to {}",
                        failure_context(step, &op, &buf, &model, &history),
                        capacity_before,
                        buf.capacity(),
                    );
                }
            }
            23 => {
                let value = rng.next() as u8;
                let mut other = RingBuf::with_capacity(1);
                let mut other_model = VecDeque::new();
                for _ in 0..rng.below(8) {
                    other.push_back(value);
                    other_model.push_back(value);
                }
                op = "prepend".to_owned();
                guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, model| {
                        buf.prepend(&mut other);
                        let mut combined = other_model;
                        combined.append(model);
                        *model = combined;
                    },
                );
                assert!(other.is_empty(), "prepend left elements in the source");
            }
            _ => unreachable!("rng.below(24) returned {kind}"),
        }

        check_state(step, &op, &buf, &model, &history, g);
        if let Some(floor) = capacity_floor {
            check_capacity_floor(step, &op, &buf, &model, &history, floor);
        }
    }
}

#[test]
fn every_reachable_start_len_boundary() {
    let g = U8RingBuf::capacity_granularity();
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

            let mut b = U8RingBuf::with_capacity(cap);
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
            // `pop_front` advances the start when shortening, while `set_len`
            // growth keeps it. Derive the resulting start from those public
            // contracts. When the target length exceeds the current one, the
            // initial fill already initialized the newly published suffix and
            // the requested start survives.
            let final_start = if len > current {
                start
            } else {
                (start + (current - len)) % cap
            };
            // The initial fill wrote `pat(physical_index)` everywhere, and
            // neither `pop_front` nor `set_len` writes data, so the readable
            // bytes must be the physical pattern starting at the final start.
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
                    "readable/spare overlap at start = {start}, len = {len}, final_start = {final_start}",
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
                    "published spare byte at logical index {} is {:#04x}, expected 0xee \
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
