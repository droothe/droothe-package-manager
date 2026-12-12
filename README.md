# ranix-dpm

`dpm` is a lightweight, static package manager built in Rust for Ranix OS. It
reads Debian `Packages.gz` indexes, resolves dependencies recursively, verifies
Debian archives with SHA256, creates and installs native `.dro` packages, and
records installed files so packages can be removed cleanly.

Repository: <https://github.com/droothe/ranix-dpm> (v0.2.0)

## Features

- Index and search Debian package repositories.
- Resolve and install dependencies recursively.
- Install local `.deb` archives and resolve their dependencies from the local index.
- Create and install native `.dro` packages containing a JSON manifest and root filesystem data.
- Inspect package metadata and installation status with `dpm info`.
- Upgrade installed packages by comparing Debian package versions.
- Verify downloaded `.deb` archives against repository SHA256 checksums.
- Extract `ar` archives and `tar` payloads compressed with gzip, xz, or zstd.
- Track installed files for package removal and clear downloaded archives.
- Build as a static `x86_64-unknown-linux-musl` executable.

## Ranix OS compatibility

The full `update` → `search` → `install` → `remove` → `clean` lifecycle has been
verified on `ranix-try-0.9.3-2-x86_64` running in QEMU, using `tree v2.1.0` as
the test package.

## Build

Install the Rust musl target and a suitable musl linker/toolchain, then run:

```sh
rustup target add x86_64-unknown-linux-musl
cargo build --release --target x86_64-unknown-linux-musl
```

The resulting executable is at
`target/x86_64-unknown-linux-musl/release/dpm`.

## Include in a Ranix initramfs

Copy the release binary into the Ranix initramfs staging root at
`usr/bin/dpm` (create the parent directory if needed), ensure it has executable
permissions, and rebuild `initramfs.cpio` with the Ranix image build process.
For example, from a staging root named `initramfs-root`:

```sh
install -D -m 0755 target/x86_64-unknown-linux-musl/release/dpm \
  initramfs-root/usr/bin/dpm
```

Use the Ranix build's existing initramfs packaging step to create and include
the updated `initramfs.cpio`.

## Usage

```text
dpm update
dpm pack <source-dir> [-o <output.dro>]
dpm search <pkg> [--all]
dpm install <pkg>
dpm install <path/to/file.deb>
dpm install <path/to/file.dro>
dpm info <pkg>
dpm upgrade [pkg]
dpm remove <pkg>
dpm list
dpm clean
dpm about
```

On first run, `dpm` creates `/etc/dpm/sources.list` with the default Debian
Bookworm `main` repository. Source entries use the format
`<mirror> <suite> <component...>`. Package indexes and archives are stored
under `/var/lib/dpm` and `/var/cache/dpm`; installing and removing packages
requires permission to write to the target filesystem.
Search results are ranked by relevance and limited to 25 by default; use
`dpm search <pkg> --all` to list every match.

Native `.dro` source directories contain a `manifest.json` file (`name`,
`version`, `arch`, `description`, and `depends`) and a `data/` directory whose
contents are installed relative to `/`. Create an archive with
`dpm pack <source-dir>` or specify its output path with `-o`. Install `.dro`
packages from a local path or an HTTP(S) URL.

## Author & License

Created by **Yavuz Selim Aydın** (Droothe Design,
[droothedesign.com.tr](https://droothedesign.com.tr)).
Licensed under the [MIT License](LICENSE).
