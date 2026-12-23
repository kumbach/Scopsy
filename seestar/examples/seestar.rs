//! Command-line control of a Seestar, and a tour of the library.
//!
//!     cargo run --release --example seestar -- probe

use std::path::PathBuf;
use std::time::Duration;

use clap::{Parser, Subcommand};
use seestar::{discover, plan, stream, Camera, Event, Notice, Outcome, Result, Seestar};
use serde_json::Value;

#[derive(Parser)]
#[command(about = "Control a ZWO Seestar telescope")]
struct Cli {
    /// Telescope address. Found automatically if left out.
    #[arg(long)]
    host: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List telescopes on the network.
    Discover,
    /// Check that everything read-only works. Never moves the telescope.
    Probe,
    /// Show a snapshot of the telescope's state.
    Status,
    /// Print events as they arrive.
    Watch,
    /// Open the arm.
    Open,
    /// Fold the arm.
    Park,
    /// Slew to a named target and centre it.
    Goto {
        name: String,
        /// RA in decimal hours. Looked up online if left out.
        #[arg(long, requires = "dec")]
        ra: Option<f64>,
        #[arg(long, requires = "ra", allow_negative_numbers = true)]
        dec: Option<f64>,
        /// Use the light pollution filter.
        #[arg(long)]
        lp: bool,
    },
    /// Run autofocus.
    Focus,
    /// Start stacking the current target.
    Stack,
    /// Stop whatever is running.
    Stop,
    /// Save the current image (.png or .fits).
    Snap {
        file: PathBuf,
        #[arg(long)]
        wide: bool,
    },
    /// List image folders, or the files in one.
    Files { folder: Option<String> },
    /// Download the files in a folder.
    Download {
        folder: String,
        dest: PathBuf,
        /// Only names ending in this.
        #[arg(long, default_value = ".fit")]
        suffix: String,
    },
    /// Send any command, with parameters as JSON.
    Call { method: String, params: Option<String> },
}

fn main() {
    if let Err(e) = run(Cli::parse()) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    if let Command::Discover = cli.command {
        for d in discover(Duration::from_secs(2))? {
            println!("{}  {}  {}", d.ip, d.model, d.serial);
        }
        return Ok(());
    }
    let host = match cli.host {
        Some(host) => host,
        None => match discover(Duration::from_secs(2))?.first() {
            Some(d) => {
                println!("Found {} at {}", d.model, d.ip);
                d.ip.to_string()
            }
            None => {
                return Err(seestar::Error::NotFound(
                    "no telescope answered; try --host with its address".into(),
                ))
            }
        },
    };
    let scope = Seestar::connect(&host)?;

    match cli.command {
        Command::Discover => unreachable!("handled above"),
        Command::Probe => probe(&scope),
        Command::Status => println!("{:#?}", scope.status()?),
        Command::Watch => {
            for notice in scope.subscribe() {
                match notice {
                    Notice::Event(e) => println!("{}", e.data),
                    other => println!("{other:?}"),
                }
            }
        }
        Command::Open => finish(scope.open_arm(progress)?),
        Command::Park => finish(scope.park(progress)?),
        Command::Goto { name, ra, dec, lp } => {
            let (ra, dec) = match ra.zip(dec) {
                Some(coords) => coords,
                None => plan::resolve_name(&name)?,
            };
            println!("{name}: RA {ra:.4} h, Dec {dec:.4} deg");
            finish(scope.goto_target(&name, ra, dec, lp, progress)?)
        }
        Command::Focus => finish(scope.autofocus(progress)?),
        Command::Stack => drop(scope.iscope_start_stack(true)?),
        Command::Stop => drop(scope.iscope_stop_view(None)?),
        Command::Snap { file, wide } => {
            let camera = if wide { Camera::Wide } else { Camera::Tele };
            let image = stream::grab_image(scope.ip(), camera)?.decode()?;
            match file.extension().and_then(|e| e.to_str()) {
                Some("fit" | "fits") => image.save_fits(&file)?,
                _ => image.save_png(&file)?,
            }
            println!("{} x {} saved to {}", image.width, image.height, file.display());
        }
        Command::Files { folder: None } => {
            for (name, count) in scope.list_folders()? {
                println!("{count:6}  {name}");
            }
        }
        Command::Files { folder: Some(folder) } => {
            for f in scope.list_files(&folder)? {
                println!("{:10}  {}", f.size, f.name);
            }
        }
        Command::Download { folder, dest, suffix } => {
            let files = scope.list_files(&folder)?;
            for f in files.iter().filter(|f| f.name.ends_with(&suffix)) {
                println!("{}", scope.download_file(&folder, &f.name, &dest)?.display());
            }
        }
        Command::Call { method, params } => {
            let params = match params {
                Some(p) => serde_json::from_str(&p)
                    .map_err(|e| seestar::Error::InvalidArgument(e.to_string()))?,
                None => Value::Null,
            };
            println!("{:#}", scope.call_raw(&method, params)?);
        }
    }
    Ok(())
}

/// Exercise the read-only side. Leaves out Wi-Fi details, serial number and
/// location, so the output is safe to share.
fn probe(scope: &Seestar) {
    fn line<T: std::fmt::Debug>(what: &str, r: Result<T>) {
        match r {
            Ok(v) => println!("ok    {what:<14} {v:?}"),
            Err(e) => println!("FAIL  {what:<14} {e}"),
        }
    }
    line("connect", Ok("authenticated"));
    line(
        "device",
        scope.device_info().map(|d| (d.model, d.firmware, d.firmware_int, d.focal_length_mm)),
    );
    line("capabilities", scope.capabilities().map(Value::Object));
    line("coordinates", scope.coords().map(|_| "readable"));
    line("status", scope.status().map(|s| (s.mode, s.state, s.parked, s.battery_percent)));
    line("exposure", scope.exposure_ms());
    line("dither", scope.dither());
    line("folders", scope.list_folders().map(|f| f.len()));
    let events = scope.subscribe();
    std::thread::sleep(Duration::from_secs(6));
    let mut names: Vec<String> = events
        .try_iter()
        .filter_map(|n| match n {
            Notice::Event(e) => Some(e.name),
            _ => None,
        })
        .collect();
    names.sort();
    names.dedup();
    line("events in 6 s", Ok(names));
    for camera in [Camera::Tele, Camera::Wide] {
        let image = scope.grab_image(camera).and_then(|f| Ok((f.kind, f.decode()?)));
        line(&format!("{camera:?} image"), image.map(|(k, i)| (k, i.width, i.height)));
    }
    println!("\nImage checks fail when no view is running; that is expected.");
}

fn progress(event: &Event) {
    const QUIET: [&str; 4] = ["PiStatus", "Exposure", "ContinuousExposure", "BalanceSensor"];
    if !QUIET.contains(&event.name.as_str()) {
        let state = event.state().unwrap_or("");
        println!("  {:<20} {state:<10} {}", event.name, event.error().unwrap_or(""));
    }
}

fn finish(outcome: Outcome) {
    println!("{:?} {}", outcome.state, outcome.error().unwrap_or(""));
    if !outcome.is_complete() {
        std::process::exit(2);
    }
}
