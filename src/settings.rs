//! The settings: `settings.json` in the app's folder, in groups that a person can read.

use std::path::{Path, PathBuf};
use std::{fs, io};

use serde_json::{json, Map, Value};

use crate::store;

const FILE: &str = "settings.json";
/// Written by eframe in earlier versions.
const OLD_FILE: &str = "settings.cfg";

pub fn path(home: &Path) -> PathBuf {
    home.join(FILE)
}

/// The settings, and what the user should know about them. `beside_exe` is the
/// folder where the first versions had them.
pub fn read(home: &Path, beside_exe: &Path) -> (Value, Option<String>) {
    let path = path(home);
    match fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str(text.trim_start_matches('\u{feff}')) {
            Ok(settings) => (settings, None),
            Err(e) => {
                // It is about to be replaced, and may have been edited by hand.
                let _ = fs::rename(&path, home.join("settings damaged.json"));
                let text = format!("Could not understand {FILE}, now \"settings damaged.json\"");
                (Value::Null, Some(format!("{text}: {e}")))
            }
        },
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            (Value::Null, Some(format!("Could not read {FILE}: {e}")))
        }
        Err(_) => (adopt(home, beside_exe).unwrap_or_default(), None),
    }
}

/// Take over the settings of an earlier version.
fn adopt(home: &Path, beside_exe: &Path) -> Option<Value> {
    let old = home.join(OLD_FILE);
    let text = fs::read_to_string(&old).or_else(|_| fs::read_to_string(beside_exe.join(OLD_FILE)));
    let settings = convert(&text.ok()?)?;
    if store::write_json(&path(home), &settings).is_ok() {
        let _ = fs::remove_file(old);
    }
    Some(settings)
}

/// The old file has a line `"key": "value",` for each setting.
fn convert(text: &str) -> Option<Value> {
    let mut old = Map::new();
    for line in text.lines() {
        let Some((key, value)) = line.trim().trim_end_matches(',').split_once(": ") else {
            continue;
        };
        if let (Some(key), Some(value)) = (unquote(key), unquote(value)) {
            old.insert(key, value.into());
        }
    }
    if old.is_empty() {
        return None;
    }
    let text = |key: &str| old.get(key).and_then(Value::as_str).filter(|v| !v.is_empty());
    let flag = |key: &str| text(key).map(|v| v == "true");
    let access: Vec<&str> = text("web_access").unwrap_or_default().split(' ').collect();
    let plan: Value =
        text("tonight").and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default();
    Some(tidy(json!({
        "captures": {"download_to": text("save_dir")},
        "log": {"show": flag("show_log")},
        "phone_page": {
            "on": flag("web"),
            "pin": access.first().filter(|p| !p.is_empty()),
            "token": access.get(1),
            "ask_for_pin": access.get(2) != Some(&"open"),
        },
        "plan": plan,
        "star_measurement_minutes": text("star_minutes").and_then(|m| m.parse::<u64>().ok()),
        "telescope": {
            "address": text("host"),
            "connect_at_start": flag("auto_connect"),
            "serial": text("serial"),
        },
        "theme": text("view"),
    })))
}

/// The content of a quoted text with its escapes.
fn unquote(text: &str) -> Option<String> {
    let mut chars = text.strip_prefix('"')?.strip_suffix('"')?.chars();
    let mut plain = String::new();
    while let Some(c) = chars.next() {
        plain.push(match c {
            '\\' => match chars.next()? {
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                '0' => '\0',
                'u' => {
                    let code: String = chars.by_ref().take_while(|c| *c != '}').collect();
                    let code = u32::from_str_radix(code.trim_start_matches('{'), 16).ok()?;
                    char::from_u32(code)?
                }
                other => other,
            },
            c => c,
        });
    }
    Some(plain)
}

/// Leave out what has no value.
pub fn tidy(mut settings: Value) -> Value {
    if let Some(all) = settings.as_object_mut() {
        for group in all.values_mut().filter_map(Value::as_object_mut) {
            group.retain(|_, v| !v.is_null());
        }
        all.retain(|_, v| !v.is_null() && v.as_object().is_none_or(|group| !group.is_empty()));
    }
    settings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::Temp;

    const OLD: &str = r#"{
    "egui": "(options:(theme_preference:Dark))",
    "web_access": "4321 0123456789abcdef0123456789abcdef open",
    "window": "(fullscreen:false)",
    "host": "192.0.2.5",
    "auto_connect": "true",
    "save_dir": "D:\\Jos\u{e9}\'s \"best\"",
    "serial": "",
    "tonight": "{\"lat\":\"53.654\",\"min_altitude\":20.0}",
    "star_minutes": "5",
    "target": "",
}"#;

    #[test]
    fn earlier_settings_are_taken_over_once() {
        let t = Temp::new("settings");
        let (home, exe) = (t.0.join("home"), t.0.join("exe"));
        assert_eq!(read(&home, &exe), (Value::Null, None));
        for folder in [&home, &exe] {
            fs::create_dir_all(folder).unwrap();
            fs::write(folder.join(OLD_FILE), OLD).unwrap();
        }
        let expected = json!({
            "captures": {"download_to": "D:\\José's \"best\""},
            "phone_page": {"pin": "4321", "token": "0123456789abcdef0123456789abcdef",
                           "ask_for_pin": false},
            "plan": {"lat": "53.654", "min_altitude": 20.0},
            "star_measurement_minutes": 5,
            "telescope": {"address": "192.0.2.5", "connect_at_start": true},
        });
        assert_eq!(read(&home, &exe), (expected.clone(), None));
        assert!(path(&home).exists() && !home.join(OLD_FILE).exists());
        assert!(exe.join(OLD_FILE).exists());
        assert_eq!(read(&home, &exe), (expected.clone(), None));
        fs::remove_file(path(&home)).unwrap();
        assert_eq!(read(&home, &exe), (expected, None), "from beside the exe");
    }

    #[test]
    fn a_typing_mistake_does_not_cost_the_file() {
        let t = Temp::new("settings-damaged");
        fs::write(path(&t.0), "{\"theme\": ").unwrap();
        let (settings, problem) = read(&t.0, &t.0);
        assert!(settings.is_null() && problem.unwrap().contains("damaged"));
        let kept = fs::read_to_string(t.0.join("settings damaged.json")).unwrap();
        assert_eq!(kept, "{\"theme\": ");
    }
}
