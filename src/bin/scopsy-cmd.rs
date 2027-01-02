//! Sends one command to the telescope, for the user's scripts. It is next to the app, which
//! tells its scripts where it is, and it uses the same signing key.
//!
//! The exit code is 0 when the command is done, 2 if the telescope did not complete it, and 1
//! for anything else.

#[allow(dead_code)]
#[path = "../sky.rs"]
mod sky;
#[allow(dead_code)]
#[path = "../store.rs"]
mod store;

use std::process::ExitCode;
use std::time::Duration;

use seestar::{Error, Event, Options, Outcome, Seestar, SigningKey, Status};
use serde_json::Value;

/// Closer than this to the Sun needs `--near-sun`, as the app asks there.
const SUN_LIMIT_DEG: f64 = 20.0;

const USAGE: &str = "\
Sends one command to a Seestar telescope.

scopsy-cmd [--host ADDRESS] COMMAND

  status                What the telescope is doing
  open                  Open the arm
  park                  Fold the arm
  goto NAME RA DEC      Go to a target: RA in hours, Dec in degrees, such as
                        goto \"M 31\" 00:42:44 +41:16:09
      --lp              With the light pollution filter
      --near-sun        Also within 20 degrees of the Sun. Needs a solar filter
  focus                 Autofocus
  stop                  Stop what it is doing, also a plan
  heater POWER          Dew heater, from 0 (off) to 100
  restart               Restart the telescope
  shutdown              Power off. It has to be switched on by hand again
      --force           Also during a plan or while stacking (restart, shutdown)
  discover              List the telescopes on the network

Without --host it is the address in the variable SCOPEIP, which Scopsy sets for
its scripts, or else the only telescope on the network.

Exit code: 0 done, 2 not completed by the telescope, 1 any other problem.";

#[derive(Debug, PartialEq)]
enum Command {
    Help,
    Discover,
    Status,
    Open,
    Park,
    Goto { name: String, ra: f64, dec: f64, lp: bool, near_sun: bool },
    Focus,
    Stop,
    Heater(u8),
    Restart { force: bool },
    Shutdown { force: bool },
}

/// The address, if there is one, and the command.
fn parse(args: impl Iterator<Item = String>) -> Result<(Option<String>, Command), String> {
    let (mut host, mut words, mut flags) = (None, Vec::new(), Vec::new());
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--host" => {
                let address = args.next().filter(|a| !a.trim().is_empty() && !a.starts_with('-'));
                host = Some(address.ok_or("--host needs an address")?);
            }
            "--help" | "-h" | "/?" => return Ok((None, Command::Help)),
            // Not a negative declination.
            _ if arg.starts_with("--") => flags.push(arg),
            _ => words.push(arg),
        }
    }
    let mut flag = |name: &str| {
        let before = flags.len();
        flags.retain(|f| f != name);
        flags.len() < before
    };
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let command = match words[..] {
        [] | ["help"] => Command::Help,
        ["discover"] => Command::Discover,
        ["status"] => Command::Status,
        ["open"] => Command::Open,
        ["park"] => Command::Park,
        ["goto", name, ra, dec] => {
            let (ra, dec) = sky::parse_target(ra, dec)?;
            let (lp, near_sun) = (flag("--lp"), flag("--near-sun"));
            Command::Goto { name: name.into(), ra, dec, lp, near_sun }
        }
        ["goto", ..] => {
            return Err("goto needs a name, RA and Dec, in quotes if they have spaces".into())
        }
        ["focus"] => Command::Focus,
        ["stop"] => Command::Stop,
        ["heater", power] => match power.parse() {
            Ok(power @ 0..=100) => Command::Heater(power),
            _ => return Err("The power of the heater is a number from 0 to 100".into()),
        },
        ["restart"] => Command::Restart { force: flag("--force") },
        ["shutdown"] => Command::Shutdown { force: flag("--force") },
        _ => return Err(format!("Unknown command: {}", words.join(" "))),
    };
    match flags.first() {
        Some(unknown) => Err(format!("{unknown} does not belong to this command")),
        None => Ok((host, command)),
    }
}

fn search() -> Result<Vec<seestar::Discovered>, String> {
    seestar::discover(Duration::from_secs(2)).map_err(|e| e.to_string())
}

fn connect(host: Option<String>) -> Result<Seestar, String> {
    let given = host.or_else(|| std::env::var("SCOPEIP").ok().filter(|ip| !ip.is_empty()));
    let host = match given {
        Some(host) => host,
        None => match &search()?[..] {
            [only] => only.ip.to_string(),
            [] => return Err("No telescope was found. Give its address with --host".into()),
            _ => return Err("There are several telescopes. Choose one with --host".into()),
        },
    };
    let beside_exe = std::env::current_exe().unwrap_or_default().with_file_name("seestar.pem");
    let path = store::key_file(store::folder().map(|f| f.0).as_deref(), beside_exe);
    // Older firmware works without a key.
    let key = path.is_file().then(|| SigningKey::from_file(&path)).transpose();
    let key = key.map_err(|e| e.to_string())?;
    match Seestar::connect_with(&host, Options { key, ..Options::default() }) {
        Err(Error::KeyRequired) => {
            Err(format!("This firmware needs the signing key, which belongs in {}", path.display()))
        }
        other => other.map_err(|e| format!("Could not connect to {host}: {e}")),
    }
}

/// What a movement would spoil, or a restart.
fn busy(status: &Status) -> Option<&'static str> {
    match () {
        _ if status.plan_state.as_deref() == Some("working") => Some("a plan is running"),
        _ if status.running_stage() == Some("Stack") => Some("the telescope is stacking"),
        _ => None,
    }
}

fn near_sun(ra: f64, dec: f64, now: f64) -> Option<f64> {
    let distance = sky::separation((ra, dec), sky::sun_position(now));
    (distance < SUN_LIMIT_DEG).then_some(distance)
}

/// The telescope may be gone before it answers.
fn gone(answer: seestar::Result<Value>) -> seestar::Result<()> {
    match answer {
        Err(Error::ConnectionLost { .. }) => Ok(()),
        other => other.map(drop),
    }
}

fn progress(event: &Event) {
    const QUIET: [&str; 4] = ["PiStatus", "Exposure", "ContinuousExposure", "BalanceSensor"];
    if !QUIET.contains(&event.name.as_str()) {
        let parts = [event.name.as_str(), event.state().unwrap_or(""), event.error().unwrap_or("")];
        let parts: Vec<_> = parts.into_iter().filter(|p| !p.is_empty()).collect();
        println!("{}", parts.join(" "));
    }
}

fn describe(s: &Status) -> String {
    let mut text = String::new();
    let mut line = |name: &str, value: Option<String>| {
        text += &format!("{name}: {}\n", value.as_deref().unwrap_or("unknown"));
    };
    let yes = |b: bool| if b { "yes" } else { "no" }.to_owned();
    line("model", s.device.model.clone());
    line("firmware", s.device.firmware.clone());
    line("stage", Some(s.running_stage().unwrap_or("none").into()));
    line("plan", Some(s.plan_state.clone().unwrap_or("none".into())));
    line("target", Some(s.target_name.clone().unwrap_or("none".into())));
    line("parked", s.parked.map(yes));
    line("battery", s.battery_percent.map(|b| format!("{b:.0}%")));
    line("charging", s.charging.map(yes));
    line("heater", s.dew_heater.map(|on| if on { "on" } else { "off" }.into()));
    text.trim_end().into()
}

fn run(host: Option<String>, command: Command) -> Result<ExitCode, String> {
    match &command {
        Command::Help => {
            println!("{USAGE}");
            return Ok(ExitCode::SUCCESS);
        }
        Command::Discover => {
            for d in search()? {
                println!("{}  {}  {}", d.ip, d.model, d.serial);
            }
            return Ok(ExitCode::SUCCESS);
        }
        // Before anything moves.
        &Command::Goto { ra, dec, near_sun: false, .. } => {
            let now = chrono::Utc::now().timestamp() as f64;
            if let Some(distance) = near_sun(ra, dec, now) {
                return Err(format!(
                    "This is {distance:.0} degrees from the Sun, which can destroy the telescope. \
                     With a solar filter on, add --near-sun"
                ));
            }
        }
        _ => {}
    }
    let scope = connect(host)?;
    let text = |e: Error| e.to_string();
    let status = scope.status().map_err(text)?;
    let harmless = matches!(
        command,
        Command::Status
            | Command::Stop
            | Command::Heater(_)
            | Command::Restart { force: true }
            | Command::Shutdown { force: true }
    );
    if let Some(why) = busy(&status).filter(|_| !harmless) {
        return Err(format!("Not now: {why}"));
    }
    let moved = |outcome: seestar::Result<Outcome>| {
        let outcome = outcome.map_err(text)?;
        if outcome.is_complete() {
            println!("Done");
            return Ok(ExitCode::SUCCESS);
        }
        eprintln!("Not completed: {:?} {}", outcome.state, outcome.error().unwrap_or(""));
        Ok(ExitCode::from(2))
    };
    let done = |answer: seestar::Result<()>, said: &str| {
        answer.map_err(text)?;
        println!("{said}");
        Ok(ExitCode::SUCCESS)
    };
    match command {
        Command::Help | Command::Discover => unreachable!("handled above"),
        Command::Status => done(Ok(()), &describe(&status)),
        Command::Open => moved(scope.open_arm(progress)),
        Command::Park if status.parked == Some(true) => done(Ok(()), "It is parked already"),
        Command::Park => moved(scope.park(progress)),
        Command::Goto { name, ra, dec, lp, .. } => {
            moved(scope.goto_target(&name, ra, dec, lp, progress))
        }
        Command::Focus => moved(scope.autofocus(progress)),
        Command::Stop => {
            // First, or the plan could carry on with its next target.
            if busy(&status) == Some("a plan is running") {
                let _ = scope.stop_view_plan();
            }
            // This is not a view, so it has its own command.
            if status.running_stage() == Some("AutoFocus") {
                let _ = scope.stop_auto_focuse();
            }
            done(scope.iscope_stop_view(None).map(drop), "Stopped")
        }
        Command::Heater(power) => done(scope.set_dew_heater(power), "Done"),
        Command::Restart { .. } => done(gone(scope.pi_reboot()), "The telescope is restarting"),
        Command::Shutdown { .. } => {
            done(gone(scope.pi_shutdown()), "The telescope is shutting down")
        }
    }
}

fn main() -> ExitCode {
    let parsed = parse(std::env::args().skip(1));
    let result = match parsed {
        Ok((host, command)) => run(host, command),
        Err(problem) => Err(format!("{problem}. See scopsy-cmd --help")),
    };
    result.unwrap_or_else(|problem| {
        eprintln!("{problem}");
        ExitCode::FAILURE
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn given(args: &[&str]) -> Result<(Option<String>, Command), String> {
        parse(args.iter().map(|a| a.to_string()))
    }

    #[test]
    fn commands_are_understood() {
        let host = Some("10.0.0.5".to_owned());
        let off = Command::Shutdown { force: false };
        assert_eq!(given(&["--host", "10.0.0.5", "shutdown"]), Ok((host.clone(), off)));
        let off = Command::Shutdown { force: true };
        assert_eq!(given(&["shutdown", "--force", "--host", "10.0.0.5"]), Ok((host, off)));
        assert_eq!(given(&[]), Ok((None, Command::Help)));
        assert_eq!(given(&["heater", "50"]), Ok((None, Command::Heater(50))));
        match given(&["goto", "M 42", "05:30:00", "-5.5", "--lp"]).unwrap().1 {
            Command::Goto { name, ra, dec, lp: true, near_sun: false } => {
                assert_eq!((name.as_str(), ra, dec), ("M 42", 5.5, -5.5));
            }
            other => panic!("{other:?}"),
        }
        for bad in [
            &["--host"][..],
            &["--host", "", "shutdown"],
            &["--host", "--force", "shutdown"],
            &["shut"],
            &["park", "now"],
            &["park", "--force"],
            &["heater", "101"],
            &["heater", "-1"],
            &["goto", "M 42", "25", "0"],
            &["goto", "M 42", "5"],
        ] {
            assert!(given(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn it_does_not_go_near_the_sun_or_disturb_a_plan() {
        let now = 1_750_000_000.0;
        let (ra, dec) = sky::sun_position(now);
        assert!(near_sun(ra, dec + 10.0, now).is_some() && near_sun(ra, dec - 30.0, now).is_none());
        let sun = sky::sun_position(chrono::Utc::now().timestamp() as f64);
        let goto =
            Command::Goto { name: "x".into(), ra: sun.0, dec: sun.1, lp: false, near_sun: false };
        // It does not even connect.
        assert!(run(Some("none.invalid".into()), goto).unwrap_err().contains("the Sun"));
        let mut s = Status { plan_state: Some("complete".into()), ..Default::default() };
        assert_eq!(busy(&s), None);
        s.stage = Some("Stack".into());
        assert!(busy(&s).is_some());
        s.state = Some("cancel".into());
        assert_eq!(busy(&s), None);
        s.plan_state = Some("working".into());
        assert!(busy(&s).is_some());
    }
}
