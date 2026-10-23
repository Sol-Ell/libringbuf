# Docker test matrix

Reproducible Linux checks for `libringbuf` plus a Windows-container path.
Docker verifies **Linux only**; it does not and cannot verify macOS or Win32
runtime behavior. See [Platform coverage](#platform-coverage) for the split.

## Quick start

From the repository root:

```bash
# Parse and resolve compose.yaml without a daemon (safe everywhere).
docker compose config --quiet

# Build all Linux images (no tests run at build time).
docker compose build

# Run the checks; each service exits non-zero on failure.
docker compose run --rm debian
docker compose run --rm alpine
docker compose run --rm valgrind
```

`docker compose run` starts a fresh container, compiles the crate, runs the
checks, and removes the container. Images are tagged `libringbuf-test:debian`,
`:alpine`, `:valgrind`. Compose's default bridge network is used for crates.io
access; no host networking or host bind mounts are declared.

Pin a different toolchain with the `RUST_VERSION` variable (default `1.99`):

```bash
RUST_VERSION=1.99 docker compose build
RUST_VERSION=1.99 docker compose run --rm debian
```

`RUST_VERSION` is an image/toolchain selector only. It is not an MSRV gate:
these images run tests, benches compile under clippy, and dev-dependencies may
require a newer Rust than the crate's `rust-version`. MSRV verification belongs
to native CI's `cargo test --lib` job.

## What each service does

| Service | Base image | Target | Checks |
| --- | --- | --- | --- |
| `debian` | `rust:${RUST_VERSION}-bookworm` | `x86_64-unknown-linux-gnu` (glibc) | `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, debug and release `cargo test --locked --lib --bins --tests --examples`, `cargo test --locked --doc` |
| `alpine` | `rust:${RUST_VERSION}-alpine` | `x86_64-unknown-linux-musl` (musl) | Same command set, under POSIX `sh` |
| `valgrind` | `rust:${RUST_VERSION}-bookworm` | glibc | Builds all test binaries with `cargo test --no-run --locked`, then runs the `libringbuf-*`, `model-*`, and `leak-*` executables under valgrind |
| Windows (not in compose) | `mcr.microsoft.com/windows/servercore:ltsc2022` | `x86_64-pc-windows-msvc` | `cargo test --locked --lib --bins --tests --examples`, `cargo test --locked --doc`; **Windows host only** |

All cargo commands in these files pass `--locked`; the image copies the pinned
`Cargo.lock` and dependency resolution must not change inside the container.

### Why test targets are listed explicitly

The crate declares a criterion benchmark with `harness = false`. A bare
`cargo test`/`cargo test --all-targets` can try to execute benchmark targets as
tests, which is not what this matrix checks. Every command that runs tests
therefore names `--lib --bins --tests --examples` (and `--doc` separately).
`clippy --all-targets` still **compiles** the bench target, which is why
`.dockerignore` keeps `benches/`; compiling is fine, executing is not. The
valgrind image only builds test binaries with `cargo test --no-run`; it does not
run them through the Cargo test harness.

### Valgrind flags

```text
--leak-check=full
--show-leak-kinds=definite
--errors-for-leak-kinds=definite
--error-exitcode=1
```

Rust's runtime and the test harness leave some allocations reachable at exit.
Those are reported but do **not** fail the run; only `definite` leaks set the
exit code. Each test binary runs with `--test-threads=1` so valgrind sees a
linear execution. `cargo test --no-run` builds the unit, `model`, and `leak`
binaries under `target/debug/deps/`; the Dockerfile runs every executable whose
name starts with `libringbuf-`, `model-`, or `leak-`, and fails if none was
found.

## Platform coverage

| Platform | Verified by this matrix? | How it is actually verified |
| --- | --- | --- |
| Linux glibc (Debian) | Yes | `debian` service |
| Linux musl (Alpine) | Yes | `alpine` service |
| Linux glibc leaks | Yes | `valgrind` service |
| macOS (x86_64 / aarch64) | **No** | Not containerizable. Docker on macOS runs a Linux VM, so a container sees Linux syscalls (`shm_open`, `mmap`), not the Darwin/Mach VM backend. Native macOS CI is the runtime gate; cross-target `cargo check` only compiles. |
| Windows (MSVC) | **No, not here** | Windows containers require a Windows host (Docker Desktop in Windows-containers mode, or Windows Server). The Dockerfile is provided for that host, but native `windows-latest` CI is the runtime gate. A Linux/macOS daemon cannot build or run it. |

In short: **Docker verifies Linux glibc, Linux musl, and valgrind only.** It does
not imply any runtime verification of the macOS or Windows backends. Those are
compile-checked by cross-target builds and runtime-tested by native CI.

## Windows container path

On a Windows host with Windows containers enabled, from the repository root:

```powershell
docker build -f docker/windows/Dockerfile -t libringbuf-test:windows .
docker run --rm libringbuf-test:windows
```

The Dockerfile installs the Visual Studio C++ build tools (the MSVC toolchain
needs `link.exe`; `servercore` has no compiler), then Rust via `rustup-init.exe`
at the pinned `RUST_VERSION`, then copies the crate and runs the explicit test
targets. It is intentionally **not** part of `compose.yaml`, because a compose
project cannot mix Linux and Windows containers on one daemon. The image is
large and slow to build; native Windows CI remains the gate.

## buildx / QEMU notes

Images default to the host architecture. To build or run the other Linux
architecture (for example arm64 Alpine on an amd64 machine), register QEMU
binfmt handlers and use buildx:

```bash
docker run --privileged --rm tonistiigi/binfmt --install all
docker buildx create --name libringbuf --use

# Build both architectures. Checks run at container start, not build time.
docker buildx build --platform linux/amd64,linux/arm64 \
  -f docker/Dockerfile.alpine -t libringbuf-test:alpine .

# Run the arm64 image under emulation.
docker run --rm --platform linux/arm64 libringbuf-test:alpine
```

A multi-platform build without `--push` or `--load` is a build check only
(`--load` does not support multiple platforms). Emulated runs are slower and
do not replace the native architecture CI legs; they are for catching
endianness/word-size and toolchain issues.

## Local daemon availability

The authoring environment for this matrix had the Docker CLI and Compose v5 but
**no accessible daemon**:

```text
permission denied while trying to connect to the docker API at
unix:///var/run/docker.sock
```

Therefore only `docker compose config --quiet` was run locally. No image was
built and no service was run: the Dockerfiles and `compose.yaml` are CI-only
until a daemon is reachable. Treat the build/run commands above as the intended
verification path, not as evidence that they already passed. `docker compose
config --quiet` parses the file without contacting the daemon and is the
verification that can be performed here.

## Files

| File | Purpose |
| --- | --- |
| `compose.yaml` | Services `debian`, `alpine`, `valgrind`; build context `.`; `working_dir: /src` |
| `.dockerignore` | Excludes `target/`, `.git/`, `.github/`, `docs/`, `.worktrees/`, `.superpowers/`; keeps `benches/`, `tests/`, `Cargo.lock` |
| `docker/Dockerfile.debian` | glibc checks |
| `docker/Dockerfile.alpine` | musl checks |
| `docker/Dockerfile.valgrind` | valgrind leak check |
| `docker/windows/Dockerfile` | Windows-container path (Windows host only) |
