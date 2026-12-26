# seestar

A Rust library for controlling ZWO Seestar smart telescopes over the local
network. It is a port of the control core of
[seestarpy](https://github.com/astronomyk/seestarpy) (v0.8.0 plus unreleased
firmware 10.03 support, commit 32dae06) by Kieran Leschinski.

**Not yet run against a real telescope.** Commands, encryption, mosaics and
image stretching are tested against the original Python code, and the S50 Pro is
not mentioned anywhere in that project. Start with `probe`.

## First run

Firmware 7.18 and later requires a signing key, which is not included here.
seestarpy's [authentication guide](https://seestarpy.readthedocs.io/en/latest/info/authentication.html)
explains how to obtain it. This library looks in the same places:
`SEESTAR_KEY_PATH`, `./seestar.pem`, then `~/.seestarpy/seestar.pem`.

```
cargo run --release -p seestar --example seestar -- discover
cargo run --release -p seestar --example seestar -- probe      # read-only, never moves
cargo run --release -p seestar --example seestar -- --help
```

No telescope to hand? `cargo run --release -p seestar --example simulator` pretends to be one on this
computer; connect to `127.0.0.1`. Its event sequences are an approximation.

## Use

```toml
[dependencies]
seestar = { path = "../seestar" }
```

```rust
let scope = seestar::Seestar::connect("192.168.1.55")?;
let (ra, dec) = (0.7123, 41.269);                          // RA in hours, Dec in degrees
let outcome = scope.goto_target("M 31", ra, dec, false, |event| {
    println!("{} {:?}", event.name, event.state());
})?;
if outcome.is_complete() {
    scope.iscope_start_stack(true)?;
}
```

In egui, make calls from a worker thread (they block), and drain
`scope.subscribe()` with `try_recv` each frame for live state.
`Image::to_rgb8` gives pixels ready for `ColorImage::from_rgb`.

Anything without a wrapper: `scope.call("method_name", json!({...}))`.

## Differences from seestarpy

- One connection carries commands and events, pings itself and reconnects.
- A command that moves the telescope is never resent after a dropped
  connection. seestarpy retries every command once.
- Error codes from the telescope become `Err`. Coordinates, speeds and similar
  values are checked before anything is sent.
- There is no global default telescope; make one `Seestar` per device.

Not ported: the web dashboard, CrowdSky, photometry helpers, plan sharing,
matplotlib plots, and SMB file access (upload, folder delete). Downloads use
HTTP. `delete_image` works on firmware 9+.

## Tests

`cargo test` needs no telescope. `tests/data/generate.py` rebuilds the
reference data from seestarpy. `tests/data/test_key.pem` is a throwaway key.

## Licence

GPL-3.0-only, because it is derived from seestarpy. Programs you distribute
that use this library must be released under the GPL too.

Not affiliated with ZWO.
