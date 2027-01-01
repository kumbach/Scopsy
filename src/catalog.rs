//! Finds deep-sky objects by designation or name in `catalog.sqlite`, which is
//! kept next to the exe. It works without the internet. `examples/catalog.rs`
//! makes the file, from the catalogue of Stellarium.

use std::path::Path;

use rusqlite::{params, params_from_iter, Connection, OpenFlags, Row};

pub const FILE: &str = "catalog.sqlite";
/// More are no help in choosing.
const MOST: usize = 30;

/// What an object is, as people sort them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Galaxy,
    GalaxyCluster,
    OpenCluster,
    GlobularCluster,
    EmissionNebula,
    ReflectionNebula,
    PlanetaryNebula,
    DarkNebula,
    SupernovaRemnant,
    Other,
}

impl Kind {
    pub const ALL: [Kind; 10] = [
        Kind::Galaxy,
        Kind::GalaxyCluster,
        Kind::OpenCluster,
        Kind::GlobularCluster,
        Kind::EmissionNebula,
        Kind::ReflectionNebula,
        Kind::PlanetaryNebula,
        Kind::DarkNebula,
        Kind::SupernovaRemnant,
        Kind::Other,
    ];

    /// Also how it is written in the file.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Galaxy => "Galaxy",
            Kind::GalaxyCluster => "Galaxy cluster",
            Kind::OpenCluster => "Open cluster",
            Kind::GlobularCluster => "Globular cluster",
            Kind::EmissionNebula => "Emission nebula",
            Kind::ReflectionNebula => "Reflection nebula",
            Kind::PlanetaryNebula => "Planetary nebula",
            Kind::DarkNebula => "Dark nebula",
            Kind::SupernovaRemnant => "Supernova remnant",
            Kind::Other => "Other",
        }
    }

    pub fn plural(self) -> String {
        match self {
            Kind::Galaxy => "Galaxies".into(),
            Kind::Other => "Other".into(),
            _ => format!("{}s", self.name()).replace("nebulas", "nebulae"),
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.name() == name)
    }
}

/// An object for the view of the sky.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub designation: String,
    pub name: Option<String>,
    /// J2000, in hours and degrees.
    pub ra: f64,
    pub dec: f64,
    pub kind: Kind,
    /// Most nebulae have none.
    pub magnitude: Option<f64>,
    /// The longer side, in arc minutes.
    pub size: Option<f64>,
    /// The shorter side, and the angle of the longer one from north to east in degrees. Not
    /// known for most nebulae.
    pub shape: Option<(f64, f64)>,
    /// Best with the LP filter, or else with IR-cut.
    pub lp_filter: bool,
}

/// The constellations and the stars that show them. All places are J2000, in hours and
/// degrees.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Figures {
    /// With the magnitude.
    pub stars: Vec<((f64, f64), f64)>,
    pub names: Vec<((f64, f64), String)>,
    pub lines: Vec<Vec<(f64, f64)>>,
    /// For each line, the place of its constellation in `names`.
    pub line_of: Vec<usize>,
}

fn shown(r: &Row) -> rusqlite::Result<Shown> {
    Ok(Shown {
        designation: r.get(0)?,
        name: r.get(1)?,
        ra: r.get(2)?,
        dec: r.get(3)?,
        kind: Kind::from_name(&r.get::<_, String>(4)?).unwrap_or(Kind::Other),
        magnitude: r.get(5)?,
        size: r.get(6)?,
        lp_filter: r.get(7)?,
        shape: r.get::<_, Option<f64>>(8)?.zip(r.get(9)?),
    })
}

impl Shown {
    /// Designation and name, such as `M 31 - Andromeda Galaxy`.
    pub fn title(&self) -> String {
        title(&self.designation, self.name.as_deref())
    }
}

fn title(designation: &str, name: Option<&str>) -> String {
    match name {
        Some(name) if name != designation => format!("{designation} - {name}"),
        _ => designation.to_owned(),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Object {
    id: i64,
    /// The one that was searched for, or else the best known.
    pub designation: String,
    pub name: Option<String>,
    /// J2000, in hours and degrees.
    pub ra: f64,
    pub dec: f64,
    /// Best with the LP filter, or else with IR-cut.
    pub lp_filter: bool,
    /// What was searched for is all of the designation or name.
    exact: bool,
}

impl Object {
    /// Designation and name, such as `M 31 - Andromeda Galaxy`.
    pub fn title(&self) -> String {
        title(&self.designation, self.name.as_deref())
    }
}

/// The file, or why it cannot be used.
pub struct Catalog(Result<Connection, String>);

impl Catalog {
    pub fn open(path: &Path) -> Self {
        if !path.is_file() {
            return Catalog(Err(format!("{FILE} is missing. It belongs next to scopsy.exe")));
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        Catalog(Connection::open_with_flags(path, flags).map_err(|e| e.to_string()))
    }

    /// The best matches first. Quick enough for the UI thread: designations
    /// have an index, and there are not many names.
    pub fn search(&self, text: &str) -> Result<Vec<Object>, String> {
        let db = self.0.as_ref().map_err(Clone::clone)?;
        // The title of an object is found by its designation.
        let text = text.split_once(" - ").map_or(text, |(designation, _)| designation);
        let mut found = Vec::new();
        find(db, text, &mut found).map_err(|e| format!("Could not search {FILE}: {e}"))?;
        // Stable, so that the order stays the same otherwise.
        found.sort_by_key(|o| !o.exact);
        let mut seen = std::collections::HashSet::new();
        found.retain(|o| seen.insert(o.id));
        found.truncate(MOST);
        Ok(found)
    }
}

impl Catalog {
    /// Everything as bright as `faintest`. Of what has no magnitude, only what is
    /// at least `size` arc minutes large or has a name.
    pub fn bright(&self, faintest: f64, size: f64) -> Result<Vec<Shown>, String> {
        let db = self.0.as_ref().map_err(Clone::clone)?;
        let read = || -> rusqlite::Result<Vec<Shown>> {
            let mut query = db.prepare(
                "SELECT designation, name, ra_hours, dec_degrees, kind, magnitude, size_arcmin,
                 best_filter = 'LP', short_size_arcmin, angle_degrees
                 FROM objects WHERE magnitude <= ?1
                 OR magnitude IS NULL AND (size_arcmin >= ?2 OR name IS NOT NULL)",
            )?;
            let rows = query.query_map(params![faintest, size], shown)?;
            rows.collect()
        };
        read().map_err(|e| format!("Could not read {FILE}: {e}"))
    }

    /// An object that was found, with what the sky shows of it.
    pub fn shown(&self, o: &Object) -> Result<Shown, String> {
        let db = self.0.as_ref().map_err(Clone::clone)?;
        let query = "SELECT designation, name, ra_hours, dec_degrees, kind, magnitude, size_arcmin,
                     best_filter = 'LP', short_size_arcmin, angle_degrees
                     FROM objects WHERE id = ?1";
        let found = db.query_row(query, [o.id], shown);
        found.map_err(|e| format!("Could not read {FILE}: {e}"))
    }

    pub fn figures(&self) -> Result<Figures, String> {
        let db = self.0.as_ref().map_err(Clone::clone)?;
        let read = || -> rusqlite::Result<Figures> {
            let place = |r: &Row| -> rusqlite::Result<(f64, f64)> { Ok((r.get(0)?, r.get(1)?)) };
            let mut f = Figures::default();
            let mut query = db.prepare("SELECT ra_hours, dec_degrees, magnitude FROM stars")?;
            for star in query.query_map([], |r| Ok((place(r)?, r.get(2)?)))? {
                f.stars.push(star?);
            }
            let mut query = db
                .prepare("SELECT ra_hours, dec_degrees, name FROM constellations ORDER BY rowid")?;
            for name in query.query_map([], |r| Ok((place(r)?, r.get(2)?)))? {
                f.names.push(name?);
            }
            let mut query = db.prepare(
                "SELECT ra_hours, dec_degrees, point, constellation FROM constellation_lines \
                 ORDER BY line, point",
            )?;
            for point in query.query_map([], |r| Ok((place(r)?, r.get::<_, i64>(2)?, r.get(3)?)))? {
                let (at, number, constellation): (_, _, i64) = point?;
                match f.lines.last_mut().filter(|_| number > 0) {
                    Some(line) => line.push(at),
                    None => {
                        f.lines.push(vec![at]);
                        f.line_of.push(constellation as usize - 1);
                    }
                }
            }
            Ok(f)
        };
        read().map_err(|e| format!("Could not read {FILE}: {e}"))
    }
}

/// The one that must be meant, if there is no doubt.
pub fn only(found: &[Object]) -> Option<&Object> {
    match (found, found.iter().filter(|o| o.exact).count()) {
        ([first, ..], 1) | ([first], _) => Some(first),
        _ => None,
    }
}

fn find(db: &Connection, text: &str, found: &mut Vec<Object>) -> rusqlite::Result<()> {
    let words: Vec<_> = text.split_whitespace().map(key).filter(|w| !w.is_empty()).collect();
    let text = &words.concat();
    let object = |r: &Row, exact: bool| {
        let filter: String = r.get(5)?;
        Ok(Object {
            id: r.get(0)?,
            designation: r.get(1)?,
            name: r.get(2)?,
            ra: r.get(3)?,
            dec: r.get(4)?,
            lp_filter: filter == "LP",
            exact,
        })
    };
    if text.contains(|c: char| c.is_ascii_digit()) {
        let mut query = db.prepare_cached(
            "SELECT o.id, d.designation, o.name, o.ra_hours, o.dec_degrees, o.best_filter, d.key
             FROM designations d JOIN objects o ON o.id = d.object
             WHERE d.key >= ?1 AND d.key < ?2 ORDER BY d.key, o.id LIMIT ?3",
        )?;
        for start in spellings(text) {
            let end = format!("{start}\u{10ffff}");
            let rows = query.query_map(params![start, end, MOST as i64], |r| {
                // There are also planetary nebulae called Abell, which the
                // catalogue does not have by that name. Let the user see it.
                object(r, r.get::<_, String>(6)? == start && !text.starts_with("abell"))
            })?;
            for o in rows {
                found.push(o?);
            }
        }
    }
    if text.chars().count() >= 3 {
        // All words, in any place: there is "The Great Nebula in Carina".
        let has_all = "instr(n.key, ?) > 0 AND ".repeat(words.len());
        let mut query = db.prepare(&format!(
            "SELECT o.id, o.designation, o.name, o.ra_hours, o.dec_degrees, o.best_filter, n.key, n.name
             FROM names n JOIN objects o ON o.id = n.object
             WHERE {has_all} true
             ORDER BY n.key <> ?, instr(n.key, ?) <> 1, o.id LIMIT {MOST}"
        ))?;
        let values = words.iter().chain([text, &words[0]]);
        let rows = query.query_map(params_from_iter(values), |r| {
            let mut o = object(r, r.get::<_, String>(6)? == *text)?;
            // The usual name, unless that does not tell why it was found.
            if !o.name.as_ref().is_some_and(|n| words.iter().all(|w| key(n).contains(w))) {
                o.name = r.get(7)?;
            }
            Ok(o)
        })?;
        for o in rows {
            found.push(o?);
        }
    }
    Ok(())
}

/// How designations and names are compared: only letters and digits, all lower
/// case, without accents and with Greek letters written out.
pub fn key(text: &str) -> String {
    let greek = |c: char| match c {
        'α' => "alpha",
        'β' => "beta",
        'γ' => "gamma",
        'δ' => "delta",
        'ε' => "epsilon",
        'ζ' => "zeta",
        'η' => "eta",
        'θ' => "theta",
        'κ' => "kappa",
        'λ' => "lambda",
        'μ' => "mu",
        'ο' => "omicron",
        'π' => "pi",
        'ρ' => "rho",
        'σ' => "sigma",
        'τ' => "tau",
        'φ' => "phi",
        'χ' => "chi",
        'ω' => "omega",
        _ => "",
    };
    let plain = |c: char| match c {
        'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ø' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'ñ' => 'n',
        'ç' => 'c',
        c => c,
    };
    let mut key = String::new();
    for c in text.chars().flat_map(char::to_lowercase).map(plain).filter(|c| c.is_alphanumeric()) {
        match greek(c) {
            "" => key.push(c),
            name => key.push_str(name),
        }
    }
    key
}

/// Catalogues that people also write in another way.
const SPELLINGS: [(&str, &str); 14] = [
    ("messier", "m"),
    ("caldwell", "c"),
    ("barnard", "b"),
    ("sharpless2", "sh2"),
    ("sharpless", "sh2"),
    ("collinder", "cr"),
    ("melotte", "mel"),
    ("trumpler", "tr"),
    ("stock", "st"),
    ("ruprecht", "ru"),
    ("abell", "aco"),
    ("hickson", "hcg"),
    ("cederblad", "ced"),
    ("vandenbergh", "vdb"),
];

/// A key, and the same with the usual abbreviation of the catalogue.
fn spellings(key: &str) -> Vec<String> {
    let short = SPELLINGS.iter().filter_map(|(long, short)| {
        let number = key.strip_prefix(long)?;
        number.starts_with(|c: char| c.is_ascii_digit()).then(|| format!("{short}{number}"))
    });
    std::iter::once(key.to_owned()).chain(short).collect()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn catalog() -> Catalog {
        Catalog::open(&Path::new(env!("CARGO_MANIFEST_DIR")).join(FILE))
    }

    #[test]
    fn finds_designations_and_names() {
        let c = catalog();
        for (text, designation, ra, dec, lp) in [
            ("M 31", "M 31", 0.712, 41.27, false),
            ("messier 31", "M 31", 0.712, 41.27, false),
            ("ngc224", "NGC 224", 0.712, 41.27, false),
            ("Orion Nebula", "M 42", 5.588, -5.39, true),
            ("pleiades", "M 45", 3.783, 24.117, false),
            ("carina nebula", "NGC 3372", 10.75, -59.87, true),
            ("Crab nebula", "M 1", 5.575, 22.01, true),
            ("ring nebula", "M 57", 18.893, 33.03, true),
            ("sh2-155", "Sh2-155", 22.95, 62.6, true),
            ("Barnard 33", "B 33", 5.683, -2.45, false),
            ("aco 2151", "ACO 2151", 16.085, 17.75, false),
            ("NGC 2244", "NGC 2244", 6.53, 4.94, true),
        ] {
            let found = c.search(text).unwrap();
            let o = only(&found).unwrap_or_else(|| panic!("{text}: {found:?}"));
            assert_eq!((o.designation.as_str(), o.lp_filter), (designation, lp), "{text}");
            assert!((o.ra - ra).abs() < 0.03 && (o.dec - dec).abs() < 0.3, "{text}: {o:?}");
        }
    }

    #[test]
    fn knows_the_shape_of_what_is_long() {
        let shown = catalog().bright(14.0, 30.0).unwrap();
        for (designation, size, shape) in [
            ("M 31", 189.1, Some((61.7, 35.0))),
            ("M 82", 11.2, Some((4.3, 67.0))),
            ("M 42", 90.0, Some((60.0, 90.0))),
            ("M 13", 20.0, None),
            ("NGC 7000", 120.0, None),
        ] {
            let o = shown.iter().find(|o| o.designation == designation).unwrap();
            assert_eq!((o.size, o.shape), (Some(size), shape), "{designation}");
        }
    }

    #[test]
    fn knows_what_the_objects_are() {
        let shown = catalog().bright(14.0, 30.0).unwrap();
        for (designation, kind, magnitude) in [
            ("M 31", Kind::Galaxy, Some(3.4)),
            ("M 13", Kind::GlobularCluster, Some(5.8)),
            ("M 45", Kind::OpenCluster, Some(1.2)),
            ("M 11", Kind::OpenCluster, Some(5.8)),
            ("M 42", Kind::EmissionNebula, Some(4.0)),
            ("M 16", Kind::EmissionNebula, Some(6.0)),
            ("M 57", Kind::PlanetaryNebula, Some(8.8)),
            ("M 20", Kind::EmissionNebula, Some(8.5)),
            ("NGC 7023", Kind::ReflectionNebula, Some(6.8)),
            ("M 78", Kind::ReflectionNebula, Some(8.0)),
            ("M 1", Kind::SupernovaRemnant, Some(8.4)),
            ("M 40", Kind::Other, Some(9.65)),
            // The source has its opacity in the place of a magnitude.
            ("B 33", Kind::DarkNebula, None),
        ] {
            let o = shown.iter().find(|o| o.designation == designation);
            let o = o.unwrap_or_else(|| panic!("{designation}"));
            assert_eq!((o.kind, o.magnitude), (kind, magnitude), "{designation}");
        }
        for k in Kind::ALL {
            assert!(Kind::from_name(k.name()) == Some(k) && shown.iter().any(|o| o.kind == k));
        }
        assert!(shown.iter().all(|o| o.magnitude.is_none_or(|m| m <= 14.0)));
        assert!(Catalog::open(Path::new("no/such/file")).bright(9.0, 30.0).is_err());
    }

    #[test]
    fn has_the_constellations() {
        let f = catalog().figures().unwrap();
        // Serpens has two parts.
        assert!((88..=89).contains(&f.names.len()), "{}", f.names.len());
        assert!(f.lines.len() >= 88 && f.lines.iter().all(|l| l.len() > 1));
        // Sirius, and Betelgeuse as a part of Orion.
        let near =
            |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.05;
        assert!(f.stars.iter().any(|s| near(s.0, (6.752, -16.716)) && s.1 < -1.4));
        assert!(f.lines.iter().flatten().any(|p| near(*p, (5.919, 7.407))));
        assert!(f.names.iter().any(|n| n.1 == "Orion"));
        // Each has its own lines around its name.
        assert!(f.line_of.len() == f.lines.len());
        for (i, ((ra, dec), name)) in f.names.iter().enumerate() {
            let lines = f.lines.iter().zip(&f.line_of).filter(|l| *l.1 == i);
            let nearest = lines
                .flat_map(|l| l.0)
                .map(|p| crate::sky::separation(*p, (*ra, *dec)))
                .fold(f64::MAX, f64::min);
            assert!(nearest < 20.0, "{name} {nearest}");
        }
    }

    fn found_title(c: &Catalog, text: &str) -> String {
        only(&c.search(text).unwrap()).unwrap().title()
    }

    #[test]
    fn leaves_the_choice_if_there_is_one() {
        let c = catalog();
        let found = c.search("veil nebula").unwrap();
        assert!(found.len() > 2 && only(&found).is_none());
        assert!(only(&c.search("NGC 70").unwrap()).is_some(), "not NGC 700");
        let found = c.search("abell 31").unwrap();
        assert!(found[0].designation == "ACO 31" && only(&found).is_none(), "or the nebula?");
        let found = c.search("androm").unwrap();
        assert_eq!(found[0].designation, "M 31", "the best known first");
        assert_eq!(found[0].name.as_deref(), Some("Andromeda Galaxy"));
        for nothing in ["", "  ", "%", "no such object", "M 0", "'; --"] {
            assert!(c.search(nothing).unwrap().is_empty(), "{nothing:?}");
        }
        let title = found_title(&c, "M 31");
        assert_eq!(title, "M 31 - Andromeda Galaxy");
        assert_eq!(found_title(&c, &title), title);
        let missing = Catalog::open(Path::new("no/such/file"));
        assert!(missing.search("M 31").unwrap_err().contains("missing"));
    }
}
