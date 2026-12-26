//! Finds deep-sky objects by designation or name in `catalog.sqlite`, which is
//! kept next to the exe. It works without the internet. `examples/catalog.rs`
//! makes the file, from the catalogue of Stellarium.

use std::path::Path;

use rusqlite::{params, params_from_iter, Connection, OpenFlags, Row};

pub const FILE: &str = "catalog.sqlite";
/// More are no help in choosing.
const MOST: usize = 30;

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
        match &self.name {
            Some(name) if *name != self.designation => format!("{} - {name}", self.designation),
            _ => self.designation.clone(),
        }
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
