//! Control ZWO Seestar smart telescopes over the local network.
//!
//! A Rust port of the control core of
//! [seestarpy](https://github.com/astronomyk/seestarpy) by Kieran Leschinski.
//!
//! ```no_run
//! use seestar::{discover, Seestar};
//! use std::time::Duration;
//!
//! # fn main() -> seestar::Result<()> {
//! let scopes = discover(Duration::from_secs(2))?;
//! let scope = Seestar::connect(&scopes[0].ip.to_string())?;
//! println!("{:#?}", scope.status()?);
//!
//! // Blocks until the goto and plate solve finish. Run it off the UI thread.
//! let outcome = scope.goto_target("M 31", 0.7123, 41.269, false, |event| {
//!     println!("{} {:?}", event.name, event.state());
//! })?;
//! if outcome.is_complete() {
//!     scope.iscope_start_stack(true)?;
//! }
//! # Ok(())
//! # }
//! ```
//!
//! Right ascension is in **decimal hours** and declination in decimal degrees
//! everywhere, as in the firmware's own protocol.
//!
//! [`Seestar`] is cheap to clone and can be shared between threads. Every call
//! blocks, so GUI programs should make them from a worker thread and read
//! [`Seestar::subscribe`] with `try_recv` once per frame.

pub mod auth;
mod client;
mod commands;
mod control;
mod discovery;
mod error;
mod event;
mod files;
pub mod plan;
pub mod stars;
mod status;
pub mod stream;

pub use auth::SigningKey;
pub use client::{Options, Seestar, CONTROL_PORT};
pub use control::{Dither, Filter, Indicator, Outcome, OutcomeState, Volume};
pub use discovery::{discover, Discovered, DISCOVERY_PORT, HOTSPOT_IP};
pub use error::{Error, Result};
pub use event::{Event, Notice};
pub use files::{picture_path, thumbnail_path, Folder, RemoteFile};
pub use status::{azimuth_to_compass, Coords, DeviceInfo, Status, Tilt};
pub use stream::Camera;
