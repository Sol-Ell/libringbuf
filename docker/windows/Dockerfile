# escape=`
# Windows container path. This file is NOT built by compose.yaml and cannot be
# run on a Linux or macOS Docker daemon: Windows containers require a Windows
# host in Windows-containers mode (Docker Desktop) or Windows Server.
#
# Build from the repository root on a Windows host:
#   docker build -f docker/windows/Dockerfile -t libringbuf-test:windows .
#   docker run --rm libringbuf-test:windows
#
# This path is provided for completeness. The runtime gate for Windows is the
# native windows-latest CI job; see docker/README.md.
ARG RUST_VERSION=1.99

FROM mcr.microsoft.com/windows/servercore:ltsc2022

SHELL ["powershell", "-Command", "$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue';"]

ARG RUST_VERSION
ENV RUST_VERSION=${RUST_VERSION}
ENV RUSTUP_HOME=C:\rustup
ENV CARGO_HOME=C:\cargo
ENV PATH="C:\cargo\bin;${PATH}"

# rustup's MSVC toolchain needs the Visual Studio C++ build tools (link.exe).
# servercore ships no compiler; this layer installs the VC tools workload and a
# Windows SDK. It is large and slow, which is why Windows CI uses a native
# runner instead of this image.
RUN Invoke-WebRequest -UseBasicParsing -Uri https://aka.ms/vs/17/release/vs_buildtools.exe -OutFile vs_buildtools.exe; `
    Start-Process -FilePath .\vs_buildtools.exe -Wait -NoNewWindow -ArgumentList '--quiet','--wait','--norestart','--nocache','--add','Microsoft.VisualStudio.Workload.VCTools','--includeRecommended'; `
    Remove-Item .\vs_buildtools.exe -Force

RUN Invoke-WebRequest -UseBasicParsing -Uri https://win.rustup.rs/x86_64 -OutFile rustup-init.exe; `
    Start-Process -FilePath .\rustup-init.exe -Wait -NoNewWindow -ArgumentList '-y','--no-modify-path','--default-toolchain',$env:RUST_VERSION,'--profile','minimal'; `
    Remove-Item .\rustup-init.exe -Force; `
    cargo --version

WORKDIR C:\src
COPY . .

# Explicit target selection, as elsewhere: criterion benches are not tests.
CMD ["cmd", "/S", "/C", "cargo test --locked --lib --bins --tests --examples && cargo test --locked --doc"]
