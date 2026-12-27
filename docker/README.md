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
to the Rust 1.85 job in GitHub Actions.

## What each service does

| Service | Base image | Target | Checks |
| --- | --- | --- | --- |
| `debian` | `rust:${RUST_VERSION}-bookworm` | `x86_64-unknown-linux-gnu` (glibc) | `cargo fmt --check`, `cargo clippy --locked --all-targets --all-features -- -D warnings`, debug and release `cargo test --locked --lib --bins --tests --examples`, `cargo test --locked --doc` |
| `alpine` | `rust:${RUST_VERSION}-alpine` | `x86_64-unknown-linux-musl` (musl) | Same command set, under POSIX `sh` |
| `valgrind` | `rust:${RUST_VERSION}-bookworm` | glibc | Runs the library, model, leak, map and drop tests under Valgrind |
| Windows (not in compose) | `mcr.microsoft.com/windows/servercore:ltsc2022` | `x86_64-pc-windows-msvc` | `cargo test --locked --lib --bins --tests --examples`, `cargo test --locked --doc`; **Windows host only** |

All cargo commands in these files pass `--locked`; the image copies the pinned
`Cargo.lock` and dependency resolution must not change inside the container.

### Why test targets are listed explicitly

Clippy checks the Criterion benchmarks with the required `bytes` feature enabled.
The test commands select the library, integration tests, examples and doctests
so the containers never time benchmarks.

### Valgrind flags

```text
--leak-check=full
--show-leak-kinds=definite
--errors-for-leak-kinds=definite
--error-exitcode=1
```

Valgrind fails the run on memory errors and definite leaks. Cargo runs each
selected test binary through Valgrind with one test thread at a time.
`--no-fail-fast` lets the other binaries run if one fails.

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
