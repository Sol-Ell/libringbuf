# `libringbuf` — `RingBuf` API cleanup and hardening design

**Status:** approved
**Date:** 2026-10-25
**Supersedes:** the fork-guard, `capacity_granularity`, and public-documentation
parts of `2026-10-24-generic-ring-buffer-design.md`. The mirrored-mapping
concept, ownership model, and OS backends remain as described there except where
amended below.

## 1. Intent

Make `RingBuf<T>` a coherent, conservative public API before anyone depends on
it:

1. every directional operation has an opposite-end counterpart;
2. sensitive buffers can be erased with an optional `zeroize` integration;
3. unsafe code is removed wherever safe slice operations are equally efficient,
   without contorting the hot paths that fundamentally need raw element moves;
4. the debug-only `getpid()` guard leaves the hot accessors, and the fork
   restriction becomes a documented lifetime rule instead of a per-call syscall;
5. public documentation states only contracts users can rely on, not the
   implementation's current geometry or strategy;
6. `capacity_granularity` and its mechanics stop being *documented* public API,
   while the function itself stays available to the test and benchmark suites;
   and
7. `map`'s allocation fallback is made cheaper if a safe, quality-preserving
   change actually helps.

## 2. Goals

- Add `truncate_front`, `prepend`, `prepend_from_slice`, `split_off_front`,
  `resize_front`, and `resize_front_with`, each the front-side counterpart of an
  existing back-side method.
- Add a default-off `zeroize` feature with a `zeroize::Zeroize` implementation
  for `RingBuf<T: Zeroize>` that erases readable elements and the whole backing
  storage.
- Remove the debug pid field and every runtime process check. `RingBuf<T>` is
  four machine words in every build, and `as_slice`/`as_mut_slice`/`Deref`/
  `DerefMut` perform no syscall and no fork panic.
- Hide `RingBuf::capacity_granularity` from the generated docs instead of
  removing it, because the test and benchmark suites use it. Keep it callable
  with `#[doc(hidden)]`.
- Remove unsafe code from accessors and removal/push helpers where a safe slice
  operation is available at the same complexity.
- Rewrite rustdoc and the README to state behavior, panics, safety, complexity,
  and observable capacity guarantees only.
- Make `map`'s allocation fallback write directly into spare capacity instead
  of calling the full `push_back` path once per element, if benchmarks show a
  gain.

## 3. Non-goals

- Changing the mirrored-mapping design, the OS backends, or ownership rules.
- Adding concurrent, cross-process, or shared-memory queue APIs.
- Fork support. Fork remains unsupported; the runtime guard is removed, not
  replaced with a weaker one.
- Adding `try_*` variants for the new partner methods. They follow the existing
  infallible/panicking style of `append`, `split_off`, `resize`, and
  `extend_from_slice`.
- Making `zeroize`, `bytes`, or `serde` default features.
- Exposing the mapping granularity, alignment arithmetic, or mapping strategy as
  documented public API. The hidden `capacity_granularity` helper may remain for
  tests and benches, but it is not part of the documented surface.
- Preserving the old debug layout or any debug-only panic behavior.

## 4. Anti-goals

- A public API where one end has an operation and the other end does not.
- A zeroize implementation that clears only the length and leaves stale element
  bytes in spare capacity.
- Removing unsafe code by replacing O(n) memmoves with O(n) element swaps or by
  allocating temporary buffers on hot paths.
- Documenting exact capacity values, `start`/`len` updates, allocation reuse, or
  debug/release implementation differences that users could turn into
  compatibility requirements.
- A runtime fork check that stays on the slice access path.
- A `map` optimization that changes ownership, panic behavior, or safety.

## 5. Constraints

- Rust edition 2024, stable, MSRV 1.85.
- `#![no_std]` core; `zeroize` must build with `default-features = false`.
- The crate remains a single-owner buffer. The four-word layout is a design
  invariant in all builds after the pid field is removed.
- Existing public names stay unless this document names a change. Only
  `capacity_granularity` changes status: it stays callable but becomes
  `#[doc(hidden)]`.
- The optional features remain default-off and additive.
- Every remaining unsafe block keeps a `// SAFETY:` justification.

## 6. Decisions

The approach choices were made in conversation; this document records them:

- **Fork guard:** remove the pid field and every `assert_process()` call.
  Document the fork restriction in the type-level docs and README.
- **Partners:** use the symmetric `*_front`/`prepend_*` names in §7.1, not std's
  `retain_back` spelling. `truncate_front` has the behavior of
  `VecDeque::retain_back`; `prepend_from_slice` follows the `prepend_*` naming
  precedent of `VecDeque::prepend_from_within`.
- **Zeroize:** implement `Zeroize` only. Do not implement `ZeroizeOnDrop`, and
  document `Zeroizing<RingBuf<T>>` for automatic wipe-on-drop.
- **Unsafe:** remove unsafe where safe slice operations are equally efficient;
  keep raw moves/drops where they are the only way to preserve ownership and
  O(n) memmove behavior.
- **`map`:** optimize only the allocation fallback with direct spare-capacity
  writes; keep the same three-path semantics and benchmark before keeping it.
- **Docs:** contract-only rustdoc and README rewrite.
- **Granularity:** keep `capacity_granularity` as a `#[doc(hidden)]` public
  function so tests and benches keep working, but do not document it or its
  mechanics.
- **`resize_front*`:** reserve room, then write the new `k`-element block
  directly into the free slots immediately before the old front, with a
  publish/drop guard for panic safety. This keeps the clone/generator order and
  the owned-value placement, and makes growth O(`k`) plus the usual reallocation
  cost instead of O(`len`).

## 7. Public API changes

### 7.1 New partner methods

All six methods are added to `impl<T> RingBuf<T>`. They preserve the buffer's
ownership and panic-safety rules and work for zero-sized `T`.

```rust
impl<T> RingBuf<T> {
    /// Keeps the last `len` readable elements, dropping the rest.
    pub fn truncate_front(&mut self, len: usize);

    /// Moves every element of `other` to the front of `self`.
    pub fn prepend(&mut self, other: &mut Self);

    /// Clones every element of `src` to the front of `self`, preserving order.
    pub fn prepend_from_slice(&mut self, src: &[T])
    where
        T: Clone;

    /// Splits off the first `at` elements, leaving the rest in `self`.
    pub fn split_off_front(&mut self, at: usize) -> Self;

    /// Resizes to `new_len`, growing or shrinking at the front.
    pub fn resize_front(&mut self, new_len: usize, value: T)
    where
        T: Clone;

    /// Resizes to `new_len` at the front, calling `f` once per new element.
    pub fn resize_front_with<F>(&mut self, new_len: usize, f: F)
    where
        F: FnMut() -> T;
}
```

Semantics and contracts:

- **`truncate_front(len)`** keeps the last `len` readable elements and drops the
  rest. If `len >= self.len()`, it does nothing. It never reallocates. This is
  the front-side counterpart of `truncate` and has the effect of
  `VecDeque::retain_back`. Dropping the removed elements is O(n) in the removed
  count; the removal itself is O(1). If an element destructor panics, the length
  has already been reduced and the buffer remains valid.
- **`prepend(other)`** reserves room for `other.len()` elements first, then moves
  every element of `other` to the front of `self`, preserving order. `other`
  becomes empty and keeps its capacity. A failed reservation leaves both buffers
  unchanged and panics. For a zero-sized `T`, the combined length is checked
  before any element is moved; overflow panics. Complexity is O(`other.len()`)
  moves plus the reservation.
- **`prepend_from_slice(src)`** reserves room for `src.len()` elements and
  clones `src` to the front in order. If `src` is empty it does nothing. If a
  clone panics, some elements may have been prepended and the buffer remains
  valid; it panics on allocation failure as `extend_from_slice` does. For a
  zero-sized `T`, the combined length is checked before cloning begins.
  Complexity is O(`src.len()`) clones plus the reservation.
- **`split_off_front(at)`** requires `at <= self.len()` and returns a new buffer
  containing elements `0..at` in order; `self` keeps `at..len()` in order. The
  returned buffer has capacity for at least `at` elements. A failed allocation
  panics before `self` is changed. It panics if `at > len()`. The moved elements
  are not cloned or dropped. Complexity is O(`at`) moves plus the allocation;
  the split itself is O(1).
- **`resize_front(new_len, value)`** grows or shrinks at the front. When growing,
  it prepends clones of `value`; the owned `value` occupies the last new slot
  (the one next to the old front), matching `resize`'s "clones except the last,
  owned value last" convention. When shrinking, it behaves as
  `truncate_front(new_len)`. Growth costs O(`k`) element moves when the existing
  capacity suffices, plus the usual reallocation cost when the buffer must grow;
  zero-sized elements are counted without element moves. It panics if growth or
  a clone fails. If a clone panics, the buffer remains valid; for a
  non-zero-sized `T`, the new elements created so far are dropped and the
  original elements remain. For a zero-sized `T`, some new elements may remain.
- **`resize_front_with(new_len, f)`** grows or shrinks at the front. When
  growing, `f` is called once per new element in front-to-back order and the
  results appear at the front in that order. When shrinking, it behaves as
  `truncate_front(new_len)`. Growth costs O(`k`) element moves when the existing
  capacity suffices, plus the usual reallocation cost when the buffer must grow;
  zero-sized elements are counted without element moves. It panics if growth or
  `f` fails. If `f` panics, the buffer remains valid; for a non-zero-sized `T`,
  the new elements created so far are dropped and the original elements remain.
  For a zero-sized `T`, some new elements may remain.

No new `try_*` variants are added. `prepend`, `prepend_from_slice`,
`split_off_front`, `resize_front`, and `resize_front_with` panic on allocation
failure exactly like their back-side counterparts.

### 7.2 Hidden and removed API

- Keep `RingBuf::capacity_granularity()` as `#[doc(hidden)] pub fn`. It remains
  callable by the test and benchmark suites, but it does not appear in generated
  documentation and is not mentioned in the README. Its body and semantics stay
  as they are.
- Remove the debug pid field, `Mapping::assert_process`,
  `RingBuf::assert_process`, and the associated private test helpers.
- Remove `current_pid` from the Windows backend. Unix keeps it only because
  macOS/BSD shared-memory names are derived from the pid.
- Reword `TryReserveError`'s unsupported-element message so it no longer names
  the platform granularity. The new message is along the lines of "element type
  alignment is not supported for a ring buffer". The other display messages
  stay.
- Remove the public documentation of capacity rounding, mapping granularity,
  alignment limits expressed in granularities, and debug pid checks.

Tests and benches keep using `capacity_granularity`; no page-size helper is
needed. Internal unit tests may also use `crate::os::granularity()` directly.

### 7.3 Names that stay

`truncate`, `append`, `extend_from_slice`, `split_off`, `resize`,
`resize_with`, `push_*`, `pop_*`, `try_*`, `drain`, `retain*`, `insert`,
`remove`, `swap_remove_*`, and `map` keep their names. The new methods sit next
to their back-side counterpart in the source and in rustdoc order.

## 8. Hot path, layout, and fork

- Removing the pid field makes `RingBuf<T>` four machine words in both debug and
  release builds: `Mapping<T>` is two words (`NonNull<T>` + element capacity),
  plus `start` and `len`.
- `as_slice`, `as_mut_slice`, `spare_capacity_mut`, `Deref`, `DerefMut`, and
  every accessor no longer call `getpid()` or panic on a pid mismatch. They keep
  only the slice construction that the mirrored mapping requires.
- Fork remains unsupported. The `RingBuf` type docs and README say that a buffer
  must be created and used in one process, and that using one buffer in both
  parent and child is not supported. No runtime detection is promised.
- `tests/size.rs` asserts four words for every `T` in all builds. The
  debug-pid layout test is deleted.
- The Windows `Win32_System_Threading` dependency feature is removed if
  `GetCurrentProcessId` was its only user.

## 9. Optional `zeroize` feature

Add:

```toml
[features]
zeroize = ["dep:zeroize"]

[dependencies]
zeroize = { version = "1", optional = true, default-features = false }
```

and export nothing new besides the trait implementation:

```rust
#[cfg(feature = "zeroize")]
impl<T: zeroize::Zeroize> zeroize::Zeroize for RingBuf<T> {
    fn zeroize(&mut self) {
        // 1. zeroize every readable element in place;
        // 2. drop those elements through the normal clear path;
        // 3. overwrite the whole backing storage with zeros.
    }
}
```

Behavior:

- Live elements are zeroized with their `Zeroize` implementation, then dropped
  exactly once through the existing `clear` path. Because `[T]`'s direct
  `Zeroize` impl is bounded on `DefaultIsZeroes` rather than `Zeroize`, the
  implementation zeroizes through `as_mut_slice().iter_mut().zeroize()`. This
  keeps element invariants valid while the values are still live.
- After the live elements are dropped, the entire backing storage is overwritten
  with zeros through `zeroize`'s volatile-write path, not a plain `memset`. That
  covers spare capacity and stale bytes left by earlier pops/truncations.
  Zeroizing one mirrored view is sufficient because the two views alias the same
  backing object; the implementation still writes through the same `Mapping`
  pointer it uses for normal storage.
- After `zeroize`, `len()` is zero and capacity is unchanged. For a zero-sized
  `T`, there is no backing storage; the length is cleared.
- This is best effort with respect to earlier reallocations and values moved out
  of the buffer before the call; those cannot be reached by the buffer.
- `ZeroizeOnDrop` is deliberately not implemented, because Rust cannot
  conditionally bound `Drop for RingBuf<T>` on `T: Zeroize` without restricting
  the whole type. The docs recommend `zeroize::Zeroizing<RingBuf<T>>` when
  wipe-on-drop is wanted. `Zeroizing` is not gated on zeroize's `alloc` feature
  in zeroize 1.9.0, so the crate's `default-features = false` dependency does
  not make that recommendation unavailable.
- If an element's `Zeroize` or destructor panics, the call is not guaranteed to
  wipe the whole mapping; the buffer remains structurally valid. The docs state
  this best-effort behavior.

Tests cover: live-element zeroization before drop, drop-count accounting, spare
and stale bytes wiped, empty and zero-sized buffers, capacity retention, and
`Zeroizing`/trait-bound compilation.

## 10. Unsafe reduction

Remove unsafe from methods where a safe slice operation has the same complexity
and no meaningful performance cost:

- `get` and `get_mut` delegate to `as_slice().get` / `as_mut_slice().get_mut`.
- `swap_remove_front` and `swap_remove_back` use `as_mut_slice().swap` followed
  by `pop_front` / `pop_back`. The ZST special case disappears because slice
  swapping and popping already handle zero-sized elements.
- `push_back_mut`, `push_front_mut`, `try_push_back`, `try_push_front`,
  `try_push_back_within_capacity`, and `try_push_front_within_capacity` call the
  corresponding push method and return `last_mut`/`first_mut` from
  `as_mut_slice`. Capacity checks stay where they are needed; `_within_capacity`
  still never allocates.
- The now-unused private `get_index` helper is deleted.

Keep unsafe where it is doing real work that safe code cannot do without a
performance or ownership regression:

- constructing `&[T]` / `&mut [T]` / `&mut [MaybeUninit<T>]` over the mirrored
  mapping;
- `ptr::read`, `ptr::write`, `ptr::copy`, `ptr::copy_nonoverlapping`, and
  `drop_in_place` for moves, growth, shrink, `retain`, `Drain`, `split_off`,
  `split_off_front`, `append`, `insert`, `remove`, `resize_front*`, and `map`;
- mapping/unmapping and platform calls;
- the `Send`/`Sync` implementations and the public `set_len`.

New safe implementations are preferred for the partner methods:
`truncate_front` uses the existing `drain(..n)` and drops the iterator;
`prepend` moves elements with `pop_back`/`push_front`; `prepend_from_slice`
clones and prepends; `resize_front*` reserve room and write the new elements
directly into the free slots before the old front, with a drop guard that
removes the written prefix if the clone or generator panics, and skip the writes
for zero-sized `T`. `split_off_front` mirrors `split_off`'s allocation-first raw
move because generic `T` has no safe move primitive.

The unsafe-block count should fall by roughly nine blocks in the
accessor/push helper set, not by replacing bulk moves with safe element swaps.
Every remaining block keeps its `// SAFETY:` comment.

## 11. Documentation policy

Public docs answer "what does this do, what can I rely on, how can it fail?"
They do not describe how the crate currently implements it.

Removed from public docs:

- `start`/`len` manipulations and "start is reset to zero";
- mapping reuse, allocation strategies, doubling, growth targets, and exact
  capacity rounding;
- "release builds have no branch", "debug builds check the pid", and other
  build-mode-specific behavior;
- mapping granularity, stride/lcm arithmetic, and alignment limits expressed in
  page-size terms;
- bitwise moves, rotations, detach/compact details, and which internal guard
  restores state;
- per-method claims that a returned buffer "keeps the mapping" or "has exactly
  this capacity" unless that is a public guarantee.

Kept or added:

- behavior and order of elements;
- whether an operation can allocate and what happens on failure;
- panic conditions and safety contracts (`set_len`, `spare_capacity_mut`);
- complexity where users choose between methods (ends vs middle, prefix/suffix
  drain vs middle drain, swap-remove vs ordered remove, and the O(`k`) growth of
  `resize_front*` when no reallocation is needed);
- observable capacity guarantees: at least the requested number of elements,
  possibly more; no exact rounding promise;
- zero-sized-type behavior: `capacity() == usize::MAX`, no allocation, and no
  memory access;
- fork restriction;
- `map`'s result: same elements in order, capacity at least the number of
  elements, allocation may happen, and panic behavior. Do not promise mapping
  reuse or a particular capacity.

Trait impl docs (`Default`, `Clone`, `Debug`, `PartialEq`, `Deref`, `Extend`,
`FromIterator`, `IntoIterator`, `Send`, `Sync`) get the same treatment: one or
two sentences of contract.

`TryReserveError` keeps its `Display`/`Debug`/`Error` behavior; only the
alignment message loses the word "granularity".

## 12. README rewrite

Keep the README short and user-facing:

- the README stays the crate-level rustdoc through
  `#![doc = include_str!("../README.md")]`, so it also follows the contract-only
  policy in §11 and its examples remain doctested under the default and
  all-features configurations;
- title and one-sentence pitch;
- an introduction that explains the single-span read/write idea and the main
  benefits and costs without a method-by-method `VecDeque` comparison or
  `start`/`len` internals;
- install line and a feature table for `bytes`, `serde`, and `zeroize`, all
  default-off;
- the generic quick start;
- a short capacity/alignment/ZST section: capacity is in elements, a request may
  reserve more, very over-aligned element types may be rejected, ZSTs never
  allocate and report `usize::MAX` capacity;
- the fork restriction;
- platform support without backend names or architecture-specific rows:
  Linux, Android, macOS, FreeBSD, NetBSD, OpenBSD, DragonFly BSD, and Windows
  10 1803+ / Server 2016+; a concise status (Linux runtime-tested; other
  supported backends compile-checked); and unsupported targets rejected at
  compile time; do not claim anything about architecture-specific code;
- MSRV;
- license;
- the developer-documentation note about `docs/superpowers/`.

Remove the `aarch64`/`32-bit` untested rows, the backend column, the detailed
`VecDeque` surface comparison, and any claim that users need to know the mapping
granularity.

## 13. `map` performance

Keep the same public behavior and the same three internal paths. Change only the
allocation fallback so it writes mapped values directly into the destination's
spare capacity instead of calling `push_back` once per element:

- reserve the destination for `self.len()` elements;
- create the spare `MaybeUninit<U>` span once;
- clone/move the source through the existing owning iterator, writing each
  result into the next spare slot;
- a drop guard publishes the written prefix if `f` panics, so already-converted
  elements are dropped by the destination and the source remainder by the
  iterator.

The same-size and relocation paths are unchanged. If the existing benchmark
suite (with a small `map` benchmark added if needed) does not show a measurable
improvement, revert to the simpler loop and keep the rest of the change. This is
a performance experiment, not a correctness requirement.

Measurement note: quick criterion runs on Linux x86_64 were noisy (roughly
31–32 µs for the original loop, ~60 µs for the direct-write version, and ~72 µs
for a re-run of the original). No stable improvement was demonstrated, so the
original loop was kept and the benchmark retained.

## 14. Test and verification plan

- Unit and integration tests for each new method: empty, one element, wrapped
  buffer, multiple elements, ZST, growth, and panic boundaries.
- Randomized model tests extended with the new operations where practical,
  compared against `VecDeque` semantics (`truncate_front` vs `retain_back`-style
  behavior; `prepend` vs prepend; `split_off_front` vs drain; `resize_front*` vs
  front-side resize).
- Drop-accounting tests for `truncate_front`, `prepend`, `prepend_from_slice`,
  `split_off_front`, and `resize_front*`, including panicking clones and
  destructors.
- A near-full wrapped `resize_front*` regression where the appended block starts
  at the mirror seam and its alias overlaps the destination, a
  destination-seam-crossing write case (`0 < start < additional`), a
  reallocation case, and generator/clone-panic drop-accounting tests.
- Zeroize tests described in §9, behind `#[cfg(feature = "zeroize")]`.
- Layout test: four words in all builds; delete pid tests.
- Tests and benches keep using the hidden `capacity_granularity`; no page-size
  helper is introduced.
- Panic-boundary tests for `resize_front*` assert that the buffer remains valid,
  that the original elements are unchanged for non-zero-sized `T`, and that the
  written new elements are dropped exactly once.
- CI: add a `zeroize` feature test step, include `zeroize` in the MSRV feature
  check, and compile the cross-target checks with all features.
- Run `cargo fmt --all -- --check`, `cargo clippy --all-targets --all-features
  -- -D warnings`, the feature matrix (`--no-default-features`, `bytes`,
  `serde`, `zeroize`, `--all-features`), doctests, and `cargo doc` with
  `-D warnings`.
- Run the benchmark suite if practical; record whether the `map` fallback change
  stays.

## 15. Left to builder
- Module layout for the zeroize implementation (a new `src/zeroize_impl.rs`
  versus a `#[cfg(feature = "zeroize")]` block in `ring_buf.rs`) and the exact
  private wipe helper.
- Exact ordering of the new methods in the source and rustdoc.
- Whether to add a dedicated `map` benchmark or rely on a temporary local
  measurement.
- How much of the randomized model to extend versus covering the new methods
  with targeted tests.
- Whether the README platform table uses rows per OS family or one sentence.
- Any private helper name introduced for the zeroize wipe.

## 16. Builder-check calls

The independent builder review raised three points that were settled here rather
than left open:

- `resize_front*` growth reserves room and writes the new `k`-element block
  directly into the free slots immediately before the old front, with a drop
  guard that removes the written prefix on panic. Growth is O(`k`) when the
  existing capacity suffices, plus the usual reallocation cost when the buffer
  must grow; zero-sized `T` counts only. A panicking clone or generator leaves
  the buffer valid; for non-zero-sized `T`, the new elements are dropped and the
  original elements remain.
- The original design appended with `resize*` and moved the block with one
  `ptr::copy`. Review found that the appended block's mirror alias can overlap
  the destination when the buffer is near full, so `ptr::copy` could overwrite
  unread source values (duplicate moves and double drops). The direct-front-write
  design above replaces it; the near-full regression tests pin the fix.
- `capacity_granularity` stays as `#[doc(hidden)] pub fn` so tests and benches
  keep using it, but it is not documented and not mentioned in the README.
- The README remains the crate-level rustdoc
  (`#![doc = include_str!("../README.md")]`), so it follows the same
  contract-only policy and its examples stay doctested under the default and
  all-features configurations. It does not make claims about
  architecture-specific code.
