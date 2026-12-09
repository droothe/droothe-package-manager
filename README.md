# Droothe Package Manager

`dpm` is a small Debian package manager MVP for `x86_64-unknown-linux-musl`.
It downloads package indexes and archives from Debian-style repositories,
resolves package dependencies, verifies archive SHA256 hashes, and tracks
installed package files for removal.

## Build

Install the Rust target and a musl cross-compilation toolchain, then build with:

```sh
rustup target add x86_64-unknown-linux-musl
cargo build --release --target x86_64-unknown-linux-musl
```

The binary uses system locations under `/etc/dpm`, `/var/cache/dpm`, and
`/var/lib/dpm`; run it with permissions to write to those locations and install
files under `/`.

## Commands

```text
dpm update
dpm search <query>
dpm install <packages...>
dpm remove <packages...>
dpm list
dpm clean
```

On first run, `dpm` creates `/etc/dpm/sources.list` with the default Debian
Bookworm `main` repository. Source entries use the format
`<mirror> <suite> <component...>`.