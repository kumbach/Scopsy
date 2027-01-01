//! Makes `catalog.sqlite` from the deep-sky catalogue of Stellarium
//! (GPL-2.0-or-later). Download `catalog.txt` and `names.dat` from
//! https://github.com/Stellarium/stellarium/tree/master/nebulae/default, and
//! `constellations.json`, `constellations.lines.json` and `stars.6.json` from
//! https://github.com/ofrohn/d3-celestial/tree/master/data (BSD), then:
//!
//! cargo run --release --example catalog -- <folder with the files> catalog.sqlite

use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::path::Path;

use rusqlite::{params, Connection};
use serde_json::Value;

#[path = "../src/catalog.rs"]
#[allow(dead_code)]
mod catalog;
use catalog::Kind;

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

/// What it is, from the type or else from the catalogues that have it.
fn kind(field: &dyn Fn(usize) -> Option<&'static str>, emits: Option<bool>) -> Kind {
    let any = |columns: &[usize]| columns.iter().any(|&c| field(c).is_some());
    match field(6).unwrap_or_default() {
        // The Pleiades, "cluster with nebulosity".
        _ if field(19) == Some("45") => Kind::OpenCluster,
        "G" | "Gx" | "AGx" | "GiG" | "rG" | "RG" | "PoG" | "IG" | "IG2" | "IG3" | "CGb" | "Sy*"
        | "QSO" | "Q?" | "Bla" | "BLL" => Kind::Galaxy,
        "ClG" | "CGG" | "SCG" | "MGr" => Kind::GalaxyCluster,
        "OC" | "OpC" | "CL" | "Cl" | "SA" | "SC" => Kind::OpenCluster,
        "GC" | "GxCL" => Kind::GlobularCluster,
        "PN" | "PN?" | "PNB" | "PPN" | "pA*" | "pA?" => Kind::PlanetaryNebula,
        "SNR" | "SNRG" | "SR?" | "s?r" | "sr*" => Kind::SupernovaRemnant,
        "DN" | "DNe" | "MoC" | "PoC" => Kind::DarkNebula,
        "RN" | "RNe" => Kind::ReflectionNebula,
        "HII" | "EN" | "EmO" | "SFR" | "bub" | "ISM" => Kind::EmissionNebula,
        "C+N" | "NB" | "BN" | "GNe" if emits == Some(false) => Kind::ReflectionNebula,
        "C+N" | "NB" | "BN" | "GNe" => Kind::EmissionNebula,
        _ if any(&[34, 35]) => Kind::PlanetaryNebula,
        _ if any(&[36]) => Kind::SupernovaRemnant,
        _ if any(&[22, 24, 41]) => Kind::EmissionNebula,
        _ if any(&[21, 25]) => Kind::DarkNebula,
        _ if any(&[27, 28, 42, 43, 44, 45]) => Kind::OpenCluster,
        _ => Kind::Other,
    }
}

/// Visual, or else blue. 99 and 0 mean that it is not known, and the dark nebulae have
/// their opacity there.
fn magnitude(field: &dyn Fn(usize) -> Option<&'static str>, kind: Kind) -> Option<f64> {
    let known = |column| field(column)?.parse().ok().filter(|m| *m != 0.0 && *m < 99.0);
    known(5).or_else(|| known(4)).filter(|_| kind != Kind::DarkNebula)
}

/// Angles that are wrong in the source, by the number of Messier. These are from the Third
/// Reference Catalogue of Bright Galaxies.
const ANGLES: [(&str, f64); 3] = [("31", 35.0), ("33", 23.0), ("51", 163.0)];

/// The shorter side and the angle of the longer one, if both are known. Those of clusters are
/// of no use, and an angle of 0 mostly means that it is not known.
fn shape(field: &dyn Fn(usize) -> Option<&'static str>, kind: Kind) -> Option<(f64, f64)> {
    if matches!(kind, Kind::OpenCluster | Kind::GlobularCluster | Kind::GalaxyCluster) {
        return None;
    }
    let number = |column: usize| field(column)?.parse::<f64>().ok().filter(|v| *v > 0.0);
    let (long, short, angle) = (number(8)?, number(9)?, number(10)?);
    let right = ANGLES.iter().find(|a| field(19) == Some(a.0)).map(|a| a.1);
    (short < long).then_some((short, right.unwrap_or(angle) % 180.0))
}

struct Object {
    /// Place of the catalogue in the list above, and the number in it.
    order: (usize, u64),
    designations: Vec<String>,
    names: Vec<String>,
    ra_hours: f64,
    dec: f64,
    emits: Option<bool>,
    kind: Kind,
    magnitude: Option<f64>,
    size: Option<f64>,
    /// The shorter side in arc minutes, and the angle of the longer one from north to east.
    shape: Option<(f64, f64)>,
}

/// Only the stars that show the figures.
const FAINTEST_STAR: f64 = 5.0;

/// The constellations, their lines, and the bright stars. Returns how many there are.
fn add_figures(
    db: &Connection,
    read: &dyn Fn(&str) -> std::io::Result<String>,
) -> Result<[usize; 3], Box<dyn Error>> {
    db.execute_batch(
        "CREATE TABLE stars (ra_hours REAL NOT NULL, dec_degrees REAL NOT NULL, magnitude REAL NOT NULL);
         -- With the place for the name.
         CREATE TABLE constellations (name TEXT NOT NULL, ra_hours REAL NOT NULL, dec_degrees REAL NOT NULL);
         -- The points of a line belong together.
         CREATE TABLE constellation_lines (
             line INTEGER NOT NULL, point INTEGER NOT NULL,
             ra_hours REAL NOT NULL, dec_degrees REAL NOT NULL,
             constellation INTEGER NOT NULL, -- its rowid
             PRIMARY KEY (line, point)
         ) WITHOUT ROWID;",
    )?;
    let features = |name: &str| -> Result<Vec<Value>, Box<dyn Error>> {
        let mut file: Value = serde_json::from_str(&read(name)?)?;
        match file["features"].take() {
            Value::Array(all) => Ok(all),
            _ => Err(format!("{name} has no features").into()),
        }
    };
    let place = |v: &Value| -> Result<(f64, f64), Box<dyn Error>> {
        let (Some(ra), Some(dec)) = (v[0].as_f64(), v[1].as_f64()) else {
            return Err(format!("not a place in the sky: {v}").into());
        };
        Ok(((ra / 15.0).rem_euclid(24.0), dec))
    };
    let mut counts = [0; 3];
    for star in features("stars.6.json")? {
        let magnitude = star["properties"]["mag"].as_f64().ok_or("a star without magnitude")?;
        if magnitude <= FAINTEST_STAR {
            let (ra, dec) = place(&star["geometry"]["coordinates"])?;
            db.execute("INSERT INTO stars VALUES (?1, ?2, ?3)", params![ra, dec, magnitude])?;
            counts[0] += 1;
        }
    }
    let id = |c: &Value| c["id"].as_str().map(str::to_owned).ok_or("a constellation without id");
    let mut ids = Vec::new();
    for c in features("constellations.json")? {
        let name = c["properties"]["name"].as_str().ok_or("a constellation without name")?;
        let (ra, dec) = place(&c["geometry"]["coordinates"])?;
        db.execute("INSERT INTO constellations VALUES (?1, ?2, ?3)", params![name, ra, dec])?;
        ids.push((id(&c)?, db.last_insert_rowid()));
        counts[1] += 1;
    }
    for c in features("constellations.lines.json")? {
        // Serpens is there twice, in the same order.
        let id = id(&c)?;
        let place_of = ids.iter().position(|i| i.0 == id).ok_or("lines of no constellation")?;
        let constellation = ids.remove(place_of).1;
        for line in c["geometry"]["coordinates"].as_array().ok_or("a figure without lines")? {
            for (i, point) in line.as_array().ok_or("a line without points")?.iter().enumerate() {
                let (ra, dec) = place(point)?;
                db.execute(
                    "INSERT INTO constellation_lines VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![counts[2] as i64, i as i64, ra, dec, constellation],
                )?;
            }
            counts[2] += 1;
        }
    }
    Ok(counts)
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [folder, output] = &args[..] else {
        return Err("needs the folder with the downloaded files, and the file to make".into());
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
        let kind = kind(&field, emits(&field));
        let mut o = Object {
            order: (CATALOGUES.len(), fields[0].parse()?),
            designations: Vec::new(),
            names: Vec::new(),
            // One is a little above 360 degrees.
            ra_hours: (fields[1].parse::<f64>()? / 15.0).rem_euclid(24.0),
            dec: fields[2].parse()?,
            emits: emits(&field),
            kind,
            magnitude: magnitude(&field, kind),
            size: field(8).and_then(|s| s.parse().ok()).filter(|s| *s > 0.0),
            shape: shape(&field, kind),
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
             best_filter TEXT NOT NULL CHECK (best_filter IN ('IR-cut', 'LP')),
             kind TEXT NOT NULL,
             magnitude REAL,
             size_arcmin REAL,
             -- Only with the angle of the longer side, from north to east.
             short_size_arcmin REAL,
             angle_degrees REAL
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
        let mut object = all
            .prepare("INSERT INTO objects VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)")?;
        let mut designation =
            all.prepare("INSERT OR IGNORE INTO designations VALUES (?1, ?2, ?3)")?;
        let mut name = all.prepare("INSERT OR IGNORE INTO names VALUES (?1, ?2, ?3)")?;
        for (id, o) in (1_i64..).zip(&objects) {
            let first = &o.designations[0];
            let filter = if o.emits == Some(true) { "LP" } else { "IR-cut" };
            let (common, kind) = (o.names.first(), o.kind.name());
            object.execute(params![
                id,
                first,
                common,
                o.ra_hours,
                o.dec,
                filter,
                kind,
                o.magnitude,
                o.size,
                o.shape.map(|s| s.0),
                o.shape.map(|s| s.1)
            ])?;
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
    let [stars, constellations, lines] = add_figures(&all, &read)?;
    all.commit()?;
    db.execute_batch("VACUUM")?;
    let lp = objects.iter().filter(|o| o.emits == Some(true)).count();
    let total: usize = names.values().map(Vec::len).sum();
    println!("{} objects, {lp} of them best with LP; {used} of {total} names used", objects.len());
    println!("{stars} stars, {constellations} constellations with {lines} lines");
    Ok(())
}
