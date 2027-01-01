//! Makes `licenses/acknowledgements.txt`, the text in Help > About: what
//! Scopsy is built with and from, with the notices their licences ask for. Run it
//! after changing the dependencies (a test fails if they do not match):
//!
//! cargo run --example acknowledgements

use std::collections::BTreeSet;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

const TARGET: &str = "x86_64-pc-windows-msvc";
/// What crates allow besides MIT, which is the choice here.
const OTHERS: [&str; 6] = ["APACHE", "ZLIB", "UNLICENSE", "0BSD", "ISC", "BSD"];

struct Notice {
    of: Vec<String>,
    text: String,
}

fn cargo(args: &[&str]) -> Result<String, Box<dyn Error>> {
    let out = Command::new(env!("CARGO")).args(args).output()?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into());
    }
    Ok(String::from_utf8(out.stdout)?)
}

fn read(path: &Path) -> Result<String, Box<dyn Error>> {
    let text = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let text = String::from_utf8_lossy(&text).replace('\r', "");
    Ok(text.trim_start_matches('\u{feff}').trim_matches('\n').trim_end().to_owned())
}

/// The files with the licence that is used, `license` being all that are offered.
fn files(folder: &Path, license: &str) -> Result<Vec<PathBuf>, Box<dyn Error>> {
    let name = |p: &PathBuf| p.file_name().unwrap().to_string_lossy().to_uppercase();
    let mut all: Vec<_> = fs::read_dir(folder)?.flatten().map(|f| f.path()).collect();
    all.retain(|p| {
        let name = name(p);
        p.is_file() && ["LICEN", "COPY", "NOTICE"].iter().any(|s| name.contains(s))
    });
    all.sort();
    let choice = license.contains(" OR ") || license.contains('/');
    if choice && all.iter().any(|p| name(p).contains("MIT")) {
        all.retain(|p| {
            let name = name(p);
            let other = OTHERS.iter().any(|o| name.contains(o));
            !other && !["LICENSE", "COPYING"].contains(&name.as_str())
        });
    } else if choice && all.len() > 1 {
        all.retain(|p| !name(p).contains("APACHE"));
    }
    Ok(all)
}

fn main() -> Result<(), Box<dyn Error>> {
    let licenses = Path::new("licenses");
    let tree =
        cargo(&["tree", "-e", "normal", "--target", TARGET, "--prefix", "none", "-f", "{p}"])?;
    let used: BTreeSet<(&str, &str)> = tree
        .lines()
        .filter_map(|l| l.split_once(" v"))
        .map(|(name, rest)| (name, rest.split(' ').next().unwrap()))
        .filter(|(name, _)| !["scopsy", "seestar"].contains(name))
        .collect();
    let metadata: Value = serde_json::from_str(&cargo(&["metadata", "--format-version", "1"])?)?;
    let packages = metadata["packages"].as_array().ok_or("no packages")?;

    let mut list = String::new();
    let mut notices: Vec<Notice> = Vec::new();
    let mut add = |of: String, text: String| {
        let same = |a: &str, b: &str| a.split_whitespace().eq(b.split_whitespace());
        match notices.iter_mut().find(|n| same(&n.text, &text)) {
            Some(n) if n.of.contains(&of) => {}
            Some(n) => n.of.push(of),
            None => notices.push(Notice { of: vec![of], text }),
        }
    };
    add("Rust standard library".into(), read(&licenses.join("rust.txt"))?);
    add("d3-celestial".into(), read(&licenses.join("d3-celestial.txt"))?);
    for (name, version) in used {
        let package = packages.iter().find(|p| p["name"] == name && p["version"] == version);
        let package = package.ok_or_else(|| format!("no {name} {version}"))?;
        let license = package["license"].as_str().unwrap_or("see below");
        list += &format!("{name} {version} ({license})\n");
        let folder = Path::new(package["manifest_path"].as_str().unwrap()).parent().unwrap();
        let mut found = files(folder, license)?;
        if found.is_empty() {
            // Not in the package, so these are from the repository.
            let repository = package["repository"].as_str().unwrap_or_default();
            let file = match name {
                "accesskit_winit" => "apache-2.0.txt",
                "clipboard-win" => "boost.txt",
                "qrcodegen" => "qrcodegen.txt",
                _ if repository.contains("emilk/egui") => "egui.txt",
                _ if repository.contains("AccessKit/") => "accesskit.txt",
                _ => return Err(format!("{name} {version} has no licence file").into()),
            };
            found.push(licenses.join(file));
        }
        for file in found {
            add(name.into(), read(&file)?);
        }
        if name == "epaint_default_fonts" {
            for (font, file) in [
                ("Ubuntu Light, Copyright (c) Canonical Ltd. (font)", "UFL.txt"),
                ("Noto Emoji, Copyright (c) Google Inc. (font)", "OFL.txt"),
                ("Hack (font)", "Hack-Regular.txt"),
                ("emoji-icon-font (font)", "emoji-icon-font-mit-license.txt"),
            ] {
                add(font.into(), read(&folder.join("fonts").join(file))?);
            }
        }
    }

    let mut out = read(&licenses.join("data.txt"))?;
    out += "\n\n=== d3-celestial\nThe stars and the figures of the constellations are from \
            d3-celestial by Olaf Frohn, whose stars are from XHIP: An Extended Hipparcos \
            Compilation (Anderson and Francis, 2012).\nhttps://github.com/ofrohn/d3-celestial\n\
            BSD licence, below\n";
    out += "\n=== Libraries\nScopsy is written in Rust and contains the Rust standard library and \
            these libraries. Where there is a choice of licences, MIT is used if it is offered.\n\n";
    out += &list;
    for n in &notices {
        // A line that starts like a heading would be taken for one.
        assert!(!n.text.lines().any(|l| l.starts_with("=== ")), "{:?}", n.of);
        out += &format!("\n=== Licence of {}\n{}\n", n.of.join(", "), n.text);
    }
    out += &format!("\n=== GNU General Public License\n{}\n", read(Path::new("LICENSE"))?);
    fs::write(licenses.join("acknowledgements.txt"), &out)?;
    println!("{} libraries, {} notices, {} bytes", list.lines().count(), notices.len(), out.len());
    Ok(())
}
