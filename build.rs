use std::path::Path;
use std::{env, fs};

const CATALOG: &str = "catalog.sqlite";

fn main() {
    println!("cargo:rerun-if-changed=icon.ico");
    println!("cargo:rerun-if-changed={CATALOG}");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("icon.ico");
        res.compile().expect("Failed to compile Windows resources");
    }

    // The app looks for it next to the exe, in the folder that has `build`. How
    // deep OUT_DIR is in there depends on the version of cargo.
    let out = env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    let build = Path::new(&out).ancestors().find(|p| p.ends_with("build"));
    let folder = build.and_then(Path::parent).expect("OUT_DIR is in the build folder");
    let copy = folder.join(CATALOG);
    // Also when somebody has deleted it.
    println!("cargo:rerun-if-changed={}", copy.display());
    let new = fs::read(CATALOG).expect("catalog.sqlite belongs in the repository");
    if fs::read(&copy).ok().as_ref() != Some(&new) {
        fs::write(&copy, new).expect("Failed to copy catalog.sqlite next to the exe");
    }
}
