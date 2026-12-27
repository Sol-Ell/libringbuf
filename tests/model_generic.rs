//! Differential model tests for a non-`u8` element type: `RingBuf<Item>` against
//! `std::collections::VecDeque<Item>`.
//!
//! `randomized_generic_against_vecdeque` drives deterministic PRNG operations
//! over a 24-byte `Item` and checks the exact length and contents after every
//! operation. It covers push/pop at both ends, `insert`/`remove`,
//! `swap_remove_front`/`swap_remove_back`, `drain`, `retain`,
//! `resize`/`resize_with`, `split_off`/`append`, `reserve`/`shrink`,
//! `truncate`/`truncate_front`/`clear`, `prepend`, `extend_from_slice`,
//! `spare_capacity_mut` + `set_len`, and a forced wrap cycle. A deterministic
//! companion test pins `retain` on a wrapped ring.
//!
//! The byte model in `tests/model.rs` stays separate so the `u8` coverage keeps
//! its own operation mix.

use std::collections::VecDeque;
use std::mem::size_of;
use std::panic::{AssertUnwindSafe, catch_unwind};

use libringbuf::RingBuf;

/// A 24-byte payload: the generic element path, not the `u8` specialization.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Item([u8; 24]);

impl Item {
    /// Builds an item whose bytes depend on `seed`.
    fn new(seed: u64) -> Self {
        let mut bytes = [0u8; 24];
        for (chunk, lane) in bytes
            .chunks_exact_mut(8)
            .zip(seed.to_le_bytes().iter().cycle())
        {
            for (byte, offset) in chunk.iter_mut().zip(0u8..) {
                *byte = lane.wrapping_add(offset).wrapping_mul(17);
            }
        }
        Self(bytes)
    }

    /// The tag used by the random `retain` predicate.
    fn tag(self) -> u8 {
        self.0[0]
    }
}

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

    fn item(&mut self) -> Item {
        Item::new(self.next())
    }
}

/// Fixed seed: every failure is reproducible from this value and the step.
const SEED: u64 = 0x0ddc_0ffe_e15e_beef;
/// Number of randomized operations in the differential run.
const OPERATIONS: usize = 12_000;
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
    buf: &RingBuf<Item>,
    model: &VecDeque<Item>,
    history: &VecDeque<String>,
) -> String {
    let mut out = format!(
        "generic differential model failed at step {step} ({op})\n\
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
fn first_content_mismatch(slice: &[Item], model: &VecDeque<Item>) -> Option<String> {
    for (index, (actual, expected)) in slice.iter().zip(model.iter()).enumerate() {
        if actual != expected {
            let lo = index.saturating_sub(4);
            let hi = (index + 5).min(slice.len().min(model.len()));
            let model_window: Vec<Item> = model.iter().skip(lo).take(hi - lo).copied().collect();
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
    buf: &mut RingBuf<Item>,
    model: &mut VecDeque<Item>,
    body: impl FnOnce(&mut RingBuf<Item>, &mut VecDeque<Item>) -> T,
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
    buf: &mut RingBuf<Item>,
    model: &VecDeque<Item>,
    history: &VecDeque<String>,
    granularity: usize,
) {
    // `spare_capacity_mut` needs `&mut`, so read it before the shared-borrow
    // checks below.
    let spare_len = buf.spare_capacity_mut().len();
    let buf = &*buf;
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
    if !buf.iter().eq(model.iter()) {
        panic!("{}\niter() contents differ from the model", context());
    }
    if spare_len != buf.capacity() - buf.len() {
        panic!(
            "{}\nspare length = {}, expected {}",
            context(),
            spare_len,
            buf.capacity() - buf.len(),
        );
    }
    if buf.capacity() != 0 && (buf.capacity() * size_of::<Item>()) % granularity != 0 {
        panic!(
            "{}\nbyte capacity {} is not a multiple of granularity {granularity}",
            context(),
            buf.capacity() * size_of::<Item>(),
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
    buf: &RingBuf<Item>,
    model: &VecDeque<Item>,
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

#[test]
fn randomized_generic_against_vecdeque() {
    assert_eq!(
        size_of::<Item>(),
        24,
        "the model must use a 24-byte element"
    );
    let g = RingBuf::<Item>::capacity_granularity();
    assert!(
        g > 0 && g.is_power_of_two(),
        "invalid capacity granularity {g}"
    );

    let mut rng = Rng(SEED);
    let mut buf = RingBuf::<Item>::with_capacity(1);
    assert!(
        buf.capacity() >= 1,
        "initial capacity {} is below the requested 1",
        buf.capacity(),
    );
    assert_eq!((buf.capacity() * size_of::<Item>()) % g, 0);
    let cap = buf.capacity();
    let mut model: VecDeque<Item> = VecDeque::new();
    let mut history = VecDeque::with_capacity(HISTORY);
    let mut saw_wrap = false;

    check_state(0, "initial state", &mut buf, &model, &history, g);

    for step in 1..=OPERATIONS {
        let mut kind = rng.below(26);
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
                let value = rng.item();
                op = format!("push_back({value:?})");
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
                let value = rng.item();
                op = format!("push_front({value:?})");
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
                let n = rng.below(cap / 2 + 1) + 1;
                let added: Vec<Item> = (0..n).map(|_| rng.item()).collect();
                op = format!("extend_from_slice({n} items)");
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
                let n = rng.below(cap / 2 + 1);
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
                let n = rng.below(cap / 2 + 1);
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
                let min_capacity = rng.below(cap + 1);
                let before = buf.capacity();
                op = format!("shrink_to({min_capacity})");
                guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, _model| buf.shrink_to(min_capacity),
                );
                assert!(buf.capacity() <= before, "shrink_to grew the buffer");
                capacity_floor = Some(min_capacity.min(before));
            }
            10 => {
                op = "try_reserve(usize::MAX)".to_owned();
                let capacity_before = buf.capacity();
                let contents_before: Vec<Item> = buf.as_slice().to_vec();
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
                if buf.as_slice() != &contents_before[..] {
                    panic!(
                        "{}\ntry_reserve(usize::MAX) changed contents",
                        failure_context(step, &op, &buf, &model, &history),
                    );
                }
            }
            11 => {
                let new_len = rng.below(2 * cap + 1);
                let value = rng.item();
                op = format!("resize({new_len}, {value:?})");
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
                let new_len = rng.below(2 * cap + 1);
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
                            Item::new(buf_state)
                        });
                        model.resize_with(new_len, || {
                            model_state = model_state
                                .wrapping_mul(6364136223846793005)
                                .wrapping_add(1);
                            Item::new(model_state)
                        });
                    },
                );
            }
            13 => {
                let index = rng.below(model.len() + 1);
                let value = rng.item();
                op = format!("insert({index}, {value:?})");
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
                        "{}\nremove({index}) mismatch: buffer returned {got:?}, model returned {want:?}",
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
                        "{}\nswap_remove_front({index}) mismatch: buffer returned {got:?}, model returned {want:?}",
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
                        "{}\nswap_remove_back({index}) mismatch: buffer returned {got:?}, model returned {want:?}",
                        failure_context(step, &op, &buf, &model, &history),
                    );
                }
            }
            17 => {
                let value = rng.item();
                let from_back = rng.next() & 1 == 0;
                if from_back {
                    op = format!("try_push_back({value:?})");
                } else {
                    op = format!("try_push_front({value:?})");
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
                                panic!("try_push_back failed to grow for {value:?}")
                            });
                            model.push_back(value);
                            observed
                        } else {
                            let observed = *buf.try_push_front(value).unwrap_or_else(|_| {
                                panic!("try_push_front failed to grow for {value:?}")
                            });
                            model.push_front(value);
                            observed
                        }
                    },
                );
                if observed != value {
                    panic!(
                        "{}\ntry_push returned the wrong value: {observed:?} != {value:?}",
                        failure_context(step, &op, &buf, &model, &history),
                    );
                }
            }
            18 => {
                let value = rng.item();
                let from_back = rng.next() & 1 == 0;
                if from_back {
                    op = format!("try_push_back_within_capacity({value:?})");
                } else {
                    op = format!("try_push_front_within_capacity({value:?})");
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
                        "{}\nwithin-capacity push returned the wrong value: {observed:?} != {value:?}",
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
                        buf.append(&mut tail);
                        model.append(&mut model_tail);
                        assert!(tail.is_empty(), "append left elements in the source");
                        assert!(
                            model_tail.is_empty(),
                            "VecDeque::append left elements in the source",
                        );
                        assert_eq!(tail.spare_capacity_mut().len(), tail.capacity());
                    },
                );
            }
            20 => {
                let old_len = buf.len();
                let spare = buf.spare_capacity_mut().len();
                let k = rng.below(spare.min(cap / 4) + 1);
                let values: Vec<Item> = (0..k).map(|_| rng.item()).collect();
                op = format!("spare_capacity_mut + set_len({old_len} + {k})");
                guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, model| {
                        for (slot, value) in buf
                            .spare_capacity_mut()
                            .iter_mut()
                            .zip(values.iter().copied())
                        {
                            slot.write(value);
                        }
                        // SAFETY: the loop wrote exactly `k` spare slots and
                        // `old_len + k` is at most the capacity.
                        unsafe { buf.set_len(old_len + k) };
                        model.extend(values);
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
                op = "retain(|item| item.tag() % 3 != 0)".to_owned();
                let capacity_before = buf.capacity();
                guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, model| {
                        buf.retain(|item| item.tag() % 3 != 0);
                        model.retain(|item| item.tag() % 3 != 0);
                    },
                );
                if buf.capacity() != capacity_before {
                    panic!(
                        "{}\nretain changed capacity from {} to {}",
                        failure_context(step, &op, &buf, &model, &history),
                        capacity_before,
                        buf.capacity(),
                    );
                }
            }
            23 => {
                // Fill the buffer, advance the front and refill the last slot.
                op = "force wrapped span".to_owned();
                guarded(
                    step,
                    &op,
                    &mut history,
                    &mut buf,
                    &mut model,
                    |buf, model| {
                        // If shrink_to keeps the allocation, repeated fills and
                        // pushes can grow the test exponentially. Start fresh
                        // once the capacity exceeds the model's working range.
                        if buf.capacity() > 4 * cap {
                            *buf = RingBuf::with_capacity(2);
                            model.clear();
                        }
                        if buf.capacity() == 0 {
                            buf.reserve(2);
                        }
                        for index in buf.len()..buf.capacity() {
                            let value = Item::new(0xABCD_0000 + index as u64);
                            buf.push_back(value);
                            model.push_back(value);
                        }
                        assert_eq!(buf.len(), buf.capacity());
                        let front = buf.pop_front().expect("the buffer is full");
                        assert_eq!(Some(front), model.pop_front());
                        let value = Item::new(0xABCD_FFFF);
                        buf.push_back(value);
                        model.push_back(value);
                        assert_eq!(buf.len(), buf.capacity());
                    },
                );
                saw_wrap = true;
            }
            24 => {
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
            25 => {
                let value = rng.item();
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
            _ => unreachable!("rng.below(26) returned {kind}"),
        }

        check_state(step, &op, &mut buf, &model, &history, g);
        if let Some(floor) = capacity_floor {
            check_capacity_floor(step, &op, &buf, &model, &history, floor);
        }
    }

    assert!(
        saw_wrap,
        "the randomized run never exercised a wrapped live span",
    );
}

#[test]
fn retain_on_a_wrapped_generic_ring_matches_vecdeque() {
    let mut buf = RingBuf::<Item>::with_capacity(3);
    let cap = buf.capacity();
    let mut model: VecDeque<Item> = VecDeque::new();
    for i in 0..cap {
        let value = Item::new(i as u64 * 31 + 7);
        buf.push_back(value);
        model.push_back(value);
    }
    // Advance the front and refill the back so the live span crosses the seam.
    for _ in 0..cap / 2 {
        assert_eq!(buf.pop_front(), model.pop_front());
    }
    for i in 0..cap / 2 {
        let value = Item::new(0xEE00 + i as u64);
        buf.push_back(value);
        model.push_back(value);
    }
    assert_eq!(buf.len(), cap);

    let before: Vec<Item> = buf.as_slice().to_vec();
    buf.retain(|item| item.tag() % 3 != 0);
    model.retain(|item| item.tag() % 3 != 0);

    assert_eq!(buf.len(), model.len());
    assert!(
        buf.iter().eq(model.iter()),
        "wrapped retain changed the surviving order or contents",
    );
    assert_eq!(
        buf.as_slice(),
        &before
            .iter()
            .copied()
            .filter(|item| item.tag() % 3 != 0)
            .collect::<Vec<_>>()[..],
    );

    // The shortened wrapped span must still accept pushes without clobbering a
    // survivor.
    let kept = buf.as_slice().to_vec();
    let value = Item::new(0xDEAD_BEEF);
    buf.push_back(value);
    model.push_back(value);
    assert_eq!(&buf.as_slice()[..kept.len()], &kept[..]);
    assert_eq!(buf.back(), model.back());
}

#[test]
fn wrapped_generic_middle_operations_match_vecdeque() {
    // A small deterministic sweep over wrapped states for insert/remove and the
    // swap removals, which the random model also reaches but not on a shape it
    // pins.
    for offset in 0..4usize {
        let mut buf = RingBuf::<Item>::with_capacity(8);
        let cap = buf.capacity();
        let mut model: VecDeque<Item> = VecDeque::new();
        let len = cap - offset;
        for i in 0..len {
            let value = Item::new(i as u64);
            buf.push_back(value);
            model.push_back(value);
        }
        let advance = offset + 1;
        for _ in 0..advance {
            assert_eq!(buf.pop_front(), model.pop_front());
        }
        for i in 0..advance {
            let value = Item::new(1_000 + i as u64);
            buf.push_back(value);
            model.push_back(value);
        }

        let at = buf.len() / 2;
        let value = Item::new(0x7777);
        buf.insert(at, value);
        model.insert(at, value);
        assert!(buf.iter().eq(model.iter()));

        let removed = buf.remove(at / 2);
        assert_eq!(Some(removed), model.remove(at / 2));
        assert!(buf.iter().eq(model.iter()));

        let index = buf.len() - 1;
        let swapped = buf.swap_remove_front(index);
        assert_eq!(Some(swapped), model.swap_remove_front(index));
        assert!(buf.iter().eq(model.iter()));

        let index = 0;
        let swapped = buf.swap_remove_back(index);
        assert_eq!(Some(swapped), model.swap_remove_back(index));
        assert!(buf.iter().eq(model.iter()));
    }
}
