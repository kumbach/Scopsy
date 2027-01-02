# Development

How to build Scopsy and try it out. For using it, see the [user guide](https://github.com/kumbach/Scopsy/wiki).

## Build and run

With [Rust](https://rustup.rs) installed:

```
cargo run --release
```

The build puts `catalog.sqlite` next to the exe, where Scopsy looks for it. If you move the exe, move both. Scripts also need `scopsy-cmd.exe` there, which sends single commands to the telescope (`scopsy-cmd --help`).

## Without a telescope

Start the simulator in another terminal, then connect to `127.0.0.1`. It only approximates the firmware.

```
cargo run --release -p seestar --example simulator
```

## Check the connection to a telescope

This reads from the telescope without moving anything. It looks for `seestar.pem` in the current directory.

```
cargo run --release -p seestar --example seestar -- probe
```

## Tests

```
cargo test --workspace
cargo clippy --workspace --all-targets
```

Some tests are ignored because they need the simulator, started with `-- --fast`.

## Build a release

These settings, for PowerShell, keep the paths of your own folders out of the exe, and make it run without the Visual C++ runtime. The first one is for Rust and the second for the C libraries.

```
$env:RUSTFLAGS = "-C target-feature=+crt-static --remap-path-prefix=$env:USERPROFILE=home --remap-path-prefix=$PWD=scopsy"
$env:CFLAGS = "-d1trimfile:$env:USERPROFILE\"
cargo build --release --locked --target-dir target\publish
```

`Select-String -Quiet -SimpleMatch "$env:USERPROFILE" target\publish\release\scopsy*.exe` has to print `False`. A release has `scopsy.exe`, `scopsy-cmd.exe` and `catalog.sqlite`.

## Layout

- `src/`: the app
- `seestar/`: the control library, usable by itself ([README](../seestar/README.md))

## Catalog

`catalog.sqlite` is made by `examples/catalog.rs`, which adds the best filter, sorts the types and corrects the angles of M 31, M 33 and M 51. The objects are from [Stellarium](https://github.com/Stellarium/stellarium) (version 3.23, commit 630fa82, GPL-2.0-or-later). The stars and constellations are from [d3-celestial](https://github.com/ofrohn/d3-celestial) (commit 7e720a3, [BSD](../licenses/d3-celestial.txt)).

## Acknowledgements

After changing the dependencies, update the list in **Help / About** and `licenses/acknowledgements.txt`:

```
cargo run --example acknowledgements
```
