//! Makes `catalog.sqlite` from the deep-sky catalogue of Stellarium
//! (GPL-2.0-or-later). Download `catalog.txt` and `names.dat` from
//! https://github.com/Stellarium/stellarium/tree/master/nebulae/default, then:
//!
//! cargo run --release --example catalog -- <folder with both files> catalog.sqlite

use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::path::Path;

use rusqlite::{params, Connection};

#[path = "../src/catalog.rs"]
#[allow(dead_code)]
mod catalog;

/// Column of `catalog.txt` (from 1), how designations begin, and the prefix in
/// `names.dat`. The best known first.
const CATALOGUES: [(usize, &str, &str); 29] = [
    (19, "M ", "M"),
    (17, "NGC ", "NGC"),
    (18, "IC ", "IC"),
    (22, "Sh2-", "SH2"),
    (23, "vdB ", "VDB"),
    (21, "B ", "B"),
    (25, "LDN ", "LDN"),
    (26, "LBN ", "LBN"),
    (24, "RCW ", "RCW"),
    (27, "Cr ", "CR"),
    (28, "Mel ", "MEL"),
    (42, "Tr ", "TR"),
    (43, "St ", "ST"),
    (44, "Ru ", "RU"),
    (45, "vdB-Ha ", "VDBHA"),
    (20, "C ", "C"),
    (31, "Ced ", "CED"),
    (38, "HCG ", "HCG"),
    (37, "ACO ", "ACO"),
    (30, "UGC ", "UGC"),
    (32, "Arp ", "ARP"),
    (34, "PK ", "PK"),
    (35, "PN G", "PNG"),
    (36, "SNR G", "SNRG"),
    (41, "DWB ", "DWB"),
    (40, "vdBH ", "VDBH"),
    (33, "VV ", "VV"),
    (39, "ESO ", "ESO"),
    (29, "PGC ", "PGC"),
];

/// Is it an emission or planetary nebula, or a supernova remnant? These are best
/// with LP, everything else with IR-cut. `None` if the catalogue does not tell.
fn emits(field: &dyn Fn(usize) -> Option<&'static str>) -> Option<bool> {
    let reflection = field(23).is_some();
    Some(match field(6).unwrap_or_default() {
        // The nebula of the Pleiades only reflects their light, and so does
        // most of the Running Man.
        _ if field(19) == Some("45") || field(17) == Some("1977") => false,
        // A part of the Pelican Nebula.
        _ if field(18) == Some("5067") => true,
        "PN" | "PN?" | "PNB" | "HII" | "SNR" | "SNRG" | "SR?" | "EN" | "EmO" | "SFR" | "bub" => {
            true
        }
        "C+N" => !reflection,
        "G" | "Gx" | "AGx" | "IG" | "IG2" | "IG3" | "rG" | "ClG" | "GC" | "DN" | "RN" | "RNe" => {
            false
        }
        // Not clear from the type, but these are catalogues of such nebulae:
        // Sharpless, RCW, DWB, both of planetary nebulae, and of remnants.
        _ if reflection => false,
        _ if [22, 24, 41, 34, 35, 36].into_iter().any(|c| field(c).is_some()) => true,
        _ => return None,
    })
}

struct Object {
    /// Place of the catalogue in the list above, and the number in it.
    order: (usize, u64),
    designations: Vec<String>,
    names: Vec<String>,
    ra_hours: f64,
    dec: f64,
    emits: Option<bool>,
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [folder, output] = &args[..] else {
        return Err("needs the folder with catalog.txt and names.dat, and the file to make".into());
    };
    let read = |name: &str| std::fs::read_to_string(Path::new(folder).join(name));

    // By prefix and number; without a prefix it is the number of the object.
    let mut names: HashMap<(String, String), Vec<String>> = HashMap::new();
    for line in read("names.dat")?.lines().filter(|l| !l.starts_with('#') && l.len() > 20) {
        let name = line.split_once("_(\"").and_then(|(_, rest)| rest.split_once("\")"));
        let (Some((name, _)), Some(prefix), Some(id)) = (name, line.get(..5), line.get(5..20))
        else {
            return Err(format!("names.dat: {line}").into());
        };
        let of = (prefix.trim().to_uppercase(), id.trim().to_owned());
        names.entry(of).or_default().push(name.to_owned());
    }

    let mut objects = Vec::new();
    let mut used = 0;
    let text: &'static str = read("catalog.txt")?.leak();
    for line in text.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
        let fields: Vec<&'static str> = line.split('\t').map(str::trim).collect();
        if fields.len() != 45 {
            return Err(format!("catalog.txt: {line}").into());
        }
        let field = |column: usize| Some(fields[column - 1]).filter(|v| !v.is_empty() && *v != "0");
        let mut o = Object {
            order: (CATALOGUES.len(), fields[0].parse()?),
            designations: Vec::new(),
            names: Vec::new(),
            // One is a little above 360 degrees.
            ra_hours: (fields[1].parse::<f64>()? / 15.0).rem_euclid(24.0),
            dec: fields[2].parse()?,
            emits: emits(&field),
        };
        let mut add_names = |prefix: &str, id: &str, to: &mut Vec<String>| {
            for name in names.get(&(prefix.to_owned(), id.to_owned())).into_iter().flatten() {
                used += 1;
                if !to.contains(name) {
                    to.push(name.clone());
                }
            }
        };
        for (i, (column, prefix, names_prefix)) in CATALOGUES.into_iter().enumerate() {
            let Some(id) = field(column) else { continue };
            if o.designations.is_empty() {
                let digits = id.split(|c: char| !c.is_ascii_digit()).next().unwrap_or_default();
                o.order = (i, digits.parse().unwrap_or(0));
            }
            o.designations.push(format!("{prefix}{id}"));
            add_names(names_prefix, id, &mut o.names);
        }
        add_names("", fields[0], &mut o.names);
        if o.designations.is_empty() {
            // Such as the star clouds. A few have nothing to find them by.
            if o.names.is_empty() {
                continue;
            }
            o.designations.push(o.names.remove(0));
        }
        if !(0.0..24.0).contains(&o.ra_hours) || o.dec.abs() > 90.0 {
            return Err(format!("not in the sky: {line}").into());
        }
        objects.push(o);
    }
    // Parts of a nebula, such as the cluster in the Rosette, are like the whole.
    let nebulae = |o: &Object| o.names.iter().filter(|n| n.ends_with("Nebula")).cloned().collect();
    let known = objects.iter().filter(|o| o.emits == Some(true));
    let known: HashSet<String> = known.flat_map(|o| -> Vec<String> { nebulae(o) }).collect();
    for o in objects.iter_mut().filter(|o| o.emits.is_none()) {
        let names: Vec<String> = nebulae(o);
        o.emits = Some(names.iter().any(|n| known.contains(n)));
    }
    // So that among equal matches the best known comes first.
    objects.sort_by_key(|o| o.order);

    if Path::new(output).exists() {
        std::fs::remove_file(output)?;
    }
    let mut db = Connection::open(output)?;
    db.execute_batch(
        "CREATE TABLE objects (
             id INTEGER PRIMARY KEY,
             designation TEXT NOT NULL,
             name TEXT,
             ra_hours REAL NOT NULL,
             dec_degrees REAL NOT NULL,
             best_filter TEXT NOT NULL CHECK (best_filter IN ('IR-cut', 'LP'))
         );
         -- To search by. An object can have many of both.
         CREATE TABLE designations (
             key TEXT NOT NULL, object INTEGER NOT NULL REFERENCES objects, designation TEXT NOT NULL,
             PRIMARY KEY (key, object)
         ) WITHOUT ROWID;
         CREATE TABLE names (
             key TEXT NOT NULL, object INTEGER NOT NULL REFERENCES objects, name TEXT NOT NULL,
             PRIMARY KEY (key, object)
         ) WITHOUT ROWID;",
    )?;
    let all = db.transaction()?;
    {
        let mut object = all.prepare("INSERT INTO objects VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?;
        let mut designation =
            all.prepare("INSERT OR IGNORE INTO designations VALUES (?1, ?2, ?3)")?;
        let mut name = all.prepare("INSERT OR IGNORE INTO names VALUES (?1, ?2, ?3)")?;
        for (id, o) in (1_i64..).zip(&objects) {
            let first = &o.designations[0];
            let filter = if o.emits == Some(true) { "LP" } else { "IR-cut" };
            object.execute(params![id, first, o.names.first(), o.ra_hours, o.dec, filter])?;
            for d in &o.designations {
                designation.execute(params![catalog::key(d), id, d])?;
            }
            // The ones without a designation are found by their name.
            let named = if o.order.0 == CATALOGUES.len() { Some(first) } else { None };
            for n in o.names.iter().chain(named) {
                name.execute(params![catalog::key(n), id, n])?;
            }
        }
    }
    all.commit()?;
    db.execute_batch("VACUUM")?;
    let lp = objects.iter().filter(|o| o.emits == Some(true)).count();
    let total: usize = names.values().map(Vec::len).sum();
    println!("{} objects, {lp} of them best with LP; {used} of {total} names used", objects.len());
    Ok(())
}
