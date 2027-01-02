//! Where the app keeps things: the folder `AppData\Local\scopsy` in the user's home
//! folder. Everything the app saves by itself belongs here.

use std::path::{Path, PathBuf};
use std::{fs, io};

use serde_json::Value;

/// The app's folder, and why it is still the one of earlier versions, if so. `None`
/// if the system does not say where the home folder is.
pub fn folder() -> Option<(PathBuf, Option<String>)> {
    let user = std::env::home_dir().filter(|h| !h.as_os_str().is_empty())?;
    Some(move_home(user.join("Scopsy"), user.join("AppData").join("Local").join("scopsy")))
}

/// Everything used to be in another folder. Move it as a whole, or else go on
/// using it, so that nothing is ever split over two folders.
fn move_home(old: PathBuf, new: PathBuf) -> (PathBuf, Option<String>) {
    let _ = fs::remove_dir(&new); // only if it is empty
    if new.exists() || !old.is_dir() {
        return (new, None);
    }
    let parent = new.parent().map_or(Ok(()), fs::create_dir_all);
    match parent.and_then(|()| fs::rename(&old, &new)) {
        Ok(()) => (new, None),
        Err(e) => {
            let text = format!(
                "Still using {}, as it could not be moved to {}. Close every Scopsy and what \
                 else uses the folder, then start again: {e}",
                old.display(),
                new.display()
            );
            (old, Some(text))
        }
    }
}

/// The signing key: in `folder`, or else next to the exe, where it was kept
/// before. If there is none, the place where it should be.
pub fn key_file(folder: Option<&Path>, beside_exe: PathBuf) -> PathBuf {
    match folder.map(|f| f.join("seestar.pem")) {
        Some(path) if path.is_file() || !beside_exe.is_file() => path,
        _ => beside_exe,
    }
}

/// A file name, without extension, that Windows accepts and that stays inside
/// its folder.
pub fn file_stem(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '_' } else { c })
        .take(120)
        .collect();
    let clean = clean.trim_start().trim_end_matches([' ', '.']);
    // Names of devices, with or without an extension.
    let device = clean.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let numbered = |prefix: &str| {
        device.strip_prefix(prefix).is_some_and(|n| n.chars().count() == 1 && n != "0")
    };
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&device.as_str());
    match clean {
        "" => "Plan".into(),
        _ if reserved || numbered("COM") || numbered("LPT") => format!("_{clean}"),
        _ => clean.into(),
    }
}

/// Where the plans are, in the app's folder.
pub fn plans_folder(home: &Path) -> PathBuf {
    home.join("plans")
}

/// Plans used to be in the app's folder itself. One that cannot be moved, or that
/// would replace another, stays there.
pub fn move_plans(home: &Path) {
    let folder = plans_folder(home);
    for (stem, content) in read_json(home) {
        let name = format!("{stem}.json");
        let new = folder.join(&name);
        if content["blocks"].is_array() && !new.exists() && fs::create_dir_all(&folder).is_ok() {
            let _ = fs::rename(home.join(&name), new);
        }
    }
}

pub fn plan_path(folder: &Path, name: &str) -> PathBuf {
    folder.join(format!("{}.json", file_stem(name)))
}

/// Every plan in the folder as (name, content). A file renamed by hand renames
/// its plan. Files that are not plans are left alone.
pub fn read_plans(folder: &Path) -> Vec<(String, Value)> {
    let plans = read_json(folder).into_iter().filter(|(_, plan)| plan["blocks"].is_array());
    let named = plans.map(|(stem, plan)| match plan["name"].as_str() {
        Some(name) if file_stem(name).to_lowercase() == stem.to_lowercase() => {
            (name.to_owned(), plan)
        }
        _ => (stem, plan),
    });
    named.collect()
}

/// Every JSON file in the folder as (name without extension, content).
/// Unreadable ones are left out.
pub fn read_json(folder: &Path) -> Vec<(String, Value)> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        let json = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json"));
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()).filter(|_| json) else {
            continue;
        };
        let Ok(text) = fs::read_to_string(&path) else { continue };
        let text = text.trim_start_matches('\u{feff}'); // as some editors add
        if let Ok(content) = serde_json::from_str(text) {
            found.push((stem.to_owned(), content));
        }
    }
    found
}

pub fn write_plan(folder: &Path, name: &str, plan: &Value) -> io::Result<()> {
    write_json(&plan_path(folder, name), plan)
}

pub fn write_json(path: &Path, content: &Value) -> io::Result<()> {
    write_file(path, &(serde_json::to_string_pretty(content)? + "\n"))
}

/// Write a file so that a crash leaves either the old one or the new one.
pub fn write_file(path: &Path, text: &str) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut partial = path.as_os_str().to_owned();
    partial.push(".part");
    fs::write(&partial, text)?;
    fs::rename(&partial, path)
}

/// The list of targets. No plan can have this name.
pub const TARGETS: &str = "My Targets.json";
/// What it was called at first.
const OLD_TARGETS: &str = "My Targets.txt";

/// `None` if there is no file yet.
pub fn read_targets(folder: &Path) -> io::Result<Option<Vec<Value>>> {
    let (path, old) = (folder.join(TARGETS), folder.join(OLD_TARGETS));
    if !path.exists() && old.exists() {
        fs::rename(old, &path)?;
    }
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(serde_json::from_str(text.trim_start_matches('\u{feff}'))?)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn write_targets(folder: &Path, targets: &[Value]) -> io::Result<()> {
    write_json(&folder.join(TARGETS), &targets.into())
}

pub fn delete_plan(folder: &Path, name: &str) -> io::Result<()> {
    fs::remove_file(plan_path(folder, name))
}

/// Rename the file of a plan. Its content still has the old name.
pub fn rename_plan(folder: &Path, old: &str, new: &str) -> io::Result<()> {
    fs::rename(plan_path(folder, old), plan_path(folder, new))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::json;

    /// An empty folder that is removed again.
    pub struct Temp(pub PathBuf);

    impl Temp {
        pub fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("scopsy-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Temp(path)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn names_become_safe_files() {
        for (name, want) in [
            ("23 December 2026", "23 December 2026"),
            ("M 31 / M 33: both?", "M 31 _ M 33_ both_"),
            ("../../x", ".._.._x"),
            ("ends with dot. ", "ends with dot"),
            ("nul", "_nul"),
            ("COM1.old", "_COM1.old"),
            ("Comet", "Comet"),
            ("...", "Plan"),
            ("Étoiles 🌟", "Étoiles 🌟"),
        ] {
            assert_eq!(file_stem(name), want, "{name}");
        }
    }

    #[test]
    fn plans_are_written_and_read() {
        let t = Temp::new("store");
        let folder = t.0.join("new"); // made when needed
        for text in ["one", "two"] {
            write_plan(&folder, "A: b", &json!({"name": "A: b", "notes": text, "blocks": []}))
                .unwrap();
        }
        fs::write(folder.join("other.json"), "{\"a\": 1}").unwrap();
        fs::write(folder.join("broken.json"), "{").unwrap();
        let plans = read_plans(&folder);
        assert_eq!(plans.len(), 1);
        assert_eq!((plans[0].0.as_str(), &plans[0].1["notes"]), ("A: b", &json!("two")));
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 3, "no partial file is left");
        fs::rename(plan_path(&folder, "A: b"), folder.join("Mine.json")).unwrap();
        assert_eq!(read_plans(&folder)[0].0, "Mine");
    }

    #[test]
    fn earlier_plans_are_moved() {
        let t = Temp::new("move");
        move_plans(&t.0);
        assert!(!plans_folder(&t.0).exists(), "nothing to move");
        let plan = |notes: &str| json!({"blocks": [], "notes": notes});
        write_plan(&t.0, "One", &plan("old")).unwrap();
        write_plan(&t.0, "Two", &plan("old")).unwrap();
        write_plan(&plans_folder(&t.0), "Two", &plan("new")).unwrap();
        write_targets(&t.0, &[json!({"name": "M 31"})]).unwrap();
        fs::write(t.0.join("other.json"), "{}").unwrap();
        move_plans(&t.0);
        let mut plans = read_plans(&plans_folder(&t.0));
        plans.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(plans, [("One".into(), plan("old")), ("Two".into(), plan("new"))]);
        assert!(!t.0.join("One.json").exists());
        for left in ["Two.json", TARGETS, "other.json"] {
            assert!(t.0.join(left).exists(), "{left}");
        }
    }

    #[test]
    fn the_key_in_the_folder_comes_first() {
        let t = Temp::new("key");
        let (home, exe) = (t.0.join("seestar.pem"), t.0.join("exe.pem"));
        let find = || key_file(Some(&t.0), exe.clone());
        assert_eq!(find(), home, "where it should be");
        fs::write(&exe, "").unwrap();
        assert_eq!(find(), exe);
        fs::write(&home, "").unwrap();
        assert_eq!(find(), home);
        assert_eq!(key_file(None, exe.clone()), exe);
    }

    #[test]
    fn the_whole_folder_is_moved_once() {
        let t = Temp::new("home");
        let (old, new) = (t.0.join("Scopsy"), t.0.join("AppData/Local/scopsy"));
        let moved = || move_home(old.clone(), new.clone());
        assert_eq!(moved(), (new.clone(), None), "a new user");
        fs::create_dir_all(old.join("plans")).unwrap();
        fs::write(old.join("plans/a.json"), "1").unwrap();
        fs::create_dir_all(&new).unwrap(); // empty
        assert_eq!(moved(), (new.clone(), None));
        assert!(new.join("plans/a.json").exists() && !old.exists());
        // An earlier version has made it again.
        fs::create_dir_all(&old).unwrap();
        assert_eq!(moved(), (new.clone(), None));
        assert!(new.join("plans/a.json").exists() && old.exists());
    }

    #[test]
    #[cfg(windows)]
    fn a_folder_in_use_is_moved_later() {
        let t = Temp::new("home-busy");
        let (old, new) = (t.0.join("Scopsy"), t.0.join("new"));
        fs::create_dir_all(&old).unwrap();
        let log = fs::File::create(old.join("log")).unwrap();
        let (used, problem) = move_home(old.clone(), new.clone());
        assert!(used == old && problem.is_some() && !new.exists());
        drop(log);
        assert_eq!(move_home(old, new.clone()), (new, None));
    }
}
