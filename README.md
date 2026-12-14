# isolith

A userspace ISO image toolkit for uDroid and Termux.

`isolith` reads ISO 9660 / Joliet / Rock Ridge images without mounting them,
reports the contents and architecture, detects live-rootfs layouts, and
extracts individual members. The same binary is intended to run from Termux and
to be bundled in the uDroid Android app.

## Why

Official Linux ISOs are not installable through PRoot. `isolith` provides the
userspace layer that can:

- inspect an ISO before anything is extracted;
- identify the architecture (arm64, x86_64, x86, arm);
- find the live root filesystem (`casper`, `live`, `LiveOS`, `airootfs`);
- extract that rootfs member for a later `unsquashfs` / disk-image step.

It does not mount the ISO, run the distribution installer, or boot a kernel.

## Build

```sh
cargo build --release
./target/release/isolith --help
```

## Commands

```sh
isolith inspect image.iso
isolith inspect image.iso --json

isolith ls image.iso
isolith ls image.iso --path casper --recursive
isolith ls image.iso --json

isolith plan image.iso
isolith plan image.iso --json

isolith extract image.iso --path casper/minimal.squashfs --out root.squashfs
isolith extract image.iso --path .disk/info --out -
```

`inspect` and `plan` only read directory metadata; they do not extract the
filesystem. `extract` streams sectors and never loads the whole file into
memory.

## Current layout support

Detected layouts:

- `casper` — Ubuntu/Mint/Pop style `casper/filesystem.squashfs`
- `casper-layered` — Ubuntu 26.04+ `install-sources.yaml` with
  `minimal.squashfs` and locale/standard layers
- `debian-live` — `live/filesystem.squashfs`
- `fedora-live` — `LiveOS/squashfs.img` (nested extraction pending)
- `opensuse-live` — `LiveOS/rootfs.img` (disk-image extraction pending)
- `archiso` — `arch/.../airootfs.sfs`

Multi-session images are merged, because the active session of an official ISO
can be a small package update while the install tree lives in an earlier
session.

## Scope

This repository is the ISO layer only. Rootfs extraction and Android UI are
separate:

- ISO parsing, member extraction, layout detection: here
- squashfs / ext4 / erofs extraction: later, using a bundled or pure-Rust
  filesystem reader
- uDroid install pipeline and UI: in the app repository

## Android and Termux

The intended deployment is a Rust binary built for `aarch64-linux-android`,
`armv7-linux-androideabi`, and `x86_64-linux-android` with the Android NDK.
Termux runs the same Bionic binary. The app bundles it per ABI and invokes it
through its existing `proot`/`tar` executable path.

## Tests

```sh
cargo test
```

A tiny generated ISO fixture lives in `testdata/tiny.iso`. An optional smoke
test against a real image:

```sh
ISOLITH_TEST_ISO=$HOME/Downloads/ubuntu-26.04.1-desktop-arm64.iso cargo test -- --nocapture
```
