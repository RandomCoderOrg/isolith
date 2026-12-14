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
isolith plan image.iso --source ubuntu-desktop

isolith extract image.iso --path casper/minimal.squashfs --out root.squashfs
isolith extract image.iso --path .disk/info --out -
isolith extract image.iso --path casper --out casper --recursive

isolith squashfs list root.squashfs
isolith squashfs list root.squashfs --json
isolith squashfs extract root.squashfs --out rootfs

isolith ext4 extract rootfs.img --out rootfs
isolith erofs extract rootfs.img --out rootfs

isolith install image.iso --out rootfs
isolith install image.iso --out rootfs --dry-run
isolith install image.iso --out rootfs --progress
```

`--progress` prints extracted byte counts on stderr once per second, for
front-ends that show a progress bar during a long extraction. Both `plan` and
`install` accept `--source <id>` to pick a casper install source; without it
the ISO's default source is used. Ubuntu 26.04 desktop ISOs ship a minimized
default source and a full desktop source, so apps should list the sources and
choose explicitly.

Use `--session all|active|N` to choose how multi-session images are merged.
`all` is the default; `active` shows only the final session.

`inspect` and `plan` only read directory metadata; they do not extract the
filesystem. `extract` and `install` stream sectors, and SquashFS extraction is
handled by `backhand`. JSON reports carry `schema_version: 1`.

### Whiteouts

Layered live images use `char 0:0` entries as overlay whiteouts. `install`
applies members in plan order and removes lower-layer paths for those entries.
For example, the Ubuntu English layer whiteouts non-English font assets from
the base image.

## Current layout support

Detected layouts:

- `casper` — Ubuntu/Mint/Pop style `casper/filesystem.squashfs`
- `casper-layered` — Ubuntu 26.04+ `install-sources.yaml` with
  `minimal.squashfs` and locale/standard layers
- `debian-live` — `live/filesystem.squashfs`
- `fedora-live` — `LiveOS/squashfs.img`, either SquashFS containing an ext4
  rootfs or an EROFS filesystem (Fedora 43+)
- `opensuse-live` — openSUSE `LiveOS/rootfs.img` ext4 disk image
- `live-disk` — any other `LiveOS/rootfs.img` ext4 disk image
- `archiso` — `arch/.../airootfs.sfs`

`install` materializes supported SquashFS members, including layered casper
images, Fedora nested `squashfs.img` → ext4, Fedora EROFS live images, and
openSUSE ext4/EROFS disk images.
UDF-only media and installer-only images are still detected as unsupported
instead of producing a broken rootfs.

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

Build all three ABIs with the Android NDK:

```sh
ANDROID_NDK_HOME=$HOME/Library/Android/sdk/ndk/28.2.13676358 \
  ./scripts/build-android.sh
```

Current outputs:

```
dist/isolith-arm64-v8a     ELF aarch64, linker64
dist/isolith-armeabi-v7a   ELF ARM, linker
dist/isolith-x86_64        ELF x86-64, linker64
```

The same Bionic binary runs in Termux and can be bundled in uDroid. The app
invokes it through its existing linker/`ProcessBuilder` path, like `proot` and
`tar`.

## Verified on the local Ubuntu 26.04 arm64 ISO

```sh
isolith install ubuntu-26.04.1-desktop-arm64.iso --out rootfs
```

Base member:

```
134,624 files, 16,549 directories, 28,792 symlinks, 8,630,782,006 bytes
```

English locale layer:

```
3,924 files, 163 directories, 16 symlinks, 3,900 whiteouts
```

The tool was also cross-compiled and run on a physical Pixel (arm64 Android):
`inspect`, `ls`, `plan`, `squashfs extract`, `ext4 extract`, and full `install`
runs for casper, nested Fedora, and openSUSE fixtures all succeeded through the
Android linker.

The resulting Ubuntu tree was chrooted in an arm64 Linux container:

```
chroot rootfs /bin/true          -> OK
chroot rootfs /usr/bin/env       -> OK
chroot rootfs /bin/sh -c ...
PRETTY_NAME="Ubuntu 26.04.1 LTS"
uname -m                         -> aarch64
```

## Tests

```sh
cargo test
```

A tiny generated ISO fixture lives in `testdata/tiny.iso`. An optional smoke
test against a real image:

```sh
ISOLITH_TEST_ISO=$HOME/Downloads/ubuntu-26.04.1-desktop-arm64.iso cargo test -- --nocapture
```
