# Scopsy

Windows desktop app (Rust, egui/eframe 0.29) that controls a ZWO Seestar S50 Pro
over the local network. Companion to github.com/kumbach/fitsy; same visual family.

## Layout
- `src/dome.rs` the Sky tab, the objects of the catalogue on a dome of the whole sky
- `src/app.rs` window and state, `session.rs` connection threads and messages,
  `live.rs` image stream, `sky.rs` coordinates, Sun and Moon, `style.rs` look,
  `night.rs` one night and its plan (no drawing), `tonight.rs` the Plan tab,
  `review.rs` the Observations tab and the record of stacks, `tracking.rs` the trend of star size, star count and luminance during a stack, `weather.rs` Open-Meteo (credit it, send it rounded coordinates only),
  `share.rs` the QR code of a plan for the Seestar app (uploads the plan to ZWO, only when the user asks for it),
  `scripts.rs` the user's scripts: their dialog, running them, and which ones run when a plan completes,
  `bin/scopsy-cmd.rs` the program that sends one command to the telescope, for these scripts (it shares `sky.rs` and `store.rs`; it goes next to the exe of the app),
  `files.rs` the Captures tab (tree and thumbnails, it returns what the app has to do),
  `align.rs` the level and the polar alignment for the Alignment page and dialogs (no drawing),
  `align_dialog.rs` draws these two dialogs, keep them like the page in `web.html`,
  `temperatures.rs` the lines of the last hour beside the temperatures,
  `about.rs` Help > About (its text is made by `cargo run --example acknowledgements`, run that after changing the dependencies),
  `tip.rs` tooltips clear of the mouse pointer (use `tip`, not `on_hover_text`), `settings.rs` the settings file, `window.rs` the place of the window, `logfile.rs` the log on disk and its rotation,
  `web.rs` and `web.html` the page for phones (it can watch, stop, control the mount, start a saved plan, and restart or power off the telescope; behind an optional PIN, off by default)
- `src/catalog.rs` finds objects in `catalog.sqlite` (made from Stellarium's catalogue by
  `examples/catalog.rs`, copied next to the exe by `build.rs`), `search.rs` the list of matches
- `seestar/` control library, a port of seestarpy (GPL-3.0-only, so the app is too;
  don't copy this code into MIT-licensed Fitsy)

## Commands
- `cargo test --workspace`
- `cargo clippy --workspace --all-targets`
- `cargo run --release -p seestar --example simulator`, then `cargo run --release`
  and connect to 127.0.0.1. The simulator only approximates the firmware.
- `cargo run --release -p seestar --example seestar -- probe` reads from the real
  telescope and never moves it

## Rules
- Everything the app saves by itself goes into `AppData\Local\scopsy` in the
  user's home folder (`src/store.rs`; `Scopsy` in the home folder until it is moved), never next to the exe. (`catalog.sqlite` is next to the exe, but only read.) Plans are JSON files in `plans`, named after the plan, stacks are in `Stacks`, the log is in `logs`, scripts are in `scripts`
  (the ones for the plan that is running are in `script after plan.json`; `Scripts` in the repository has examples);
  the settings are `settings.json` (`src/settings.rs`, only what a person can read, nothing of egui);
  the target list is `My Targets.json`, whose unknown properties are kept.
  Tests must use a temporary folder instead.
- `seestar.pem` is looked for in that folder first, then next to the exe.
- Scopsy has to work in both ALT/AZ and EQ mode.
- Scopsy has to work offline: no online lookups of targets. Only the weather and the QR code of a plan use the internet.
- Never block the UI thread. Requests go through `Session::run` and come back as `Msg`.
- Never resend a command that may move the telescope after a lost connection.
- Moving and focusing stay locked while stacking. STOP is always visible.
- Slews near the Sun need confirmation.
- The mount mode changes only while the arm folds, and that needs it open first.
- Never commit, print or read out `seestar.pem` (gitignored). The one exception is
  `seestar/tests/data/test_key.pem`, a throwaway key.
- Don't move the real telescope unless the user asks for that action.
- RA is in decimal hours, Dec in degrees, everywhere in the library.

## Real telescope (S50 Pro, firmware 10.03)
- While stacking, the image port sends only JPGs, of the stack and of single exposures.
  Byte 15 of the header is the id of the request, the only way to tell them apart.
  Raw exposures are only in the files under `<target>_sub`.
- During a continuous capture (`stack.cont_capt`) the stage is `Stack` too, but `View.Stack` has
  `cont_capt_frame` instead of `stacked_frame` and `dropped_frame`.
- After a goto it may start stacking by itself (setting `stack_after_goto`), so `cont_capt` is set before.
- A plan ignores `camera.exp_ms` of its targets and uses the general exposure setting, so
  that is set before the plan is sent.
- `get_setting` also has `viewplan_gohome` (park) and `plan_target_af` (refocus). It is not known
  whether they win over the same ones in a plan, so both are set.
- After a polar alignment in EQ mode it should send more `EqModePA` `complete` events by itself, from its
  gyro, about every second while the tripod moves, until a measurement is started (`align::Gyro`). This is from
  an analysis of firmware 9.31, not seen on this telescope yet: look for `Alignment update` in the log.
- After a stop, `View.stage` stays (`Stack`) and only `View.state` says `cancel`: use
  `Status::running_stage`.

## Status
- Tested against the original Python and the simulator. When this was written, it had
  not been confirmed working with a real telescope or as a Windows build. Ask the user.
- The Tonight screen is built (its tab is called Plan). Next: the other screens in `docs/design/README.md`.
