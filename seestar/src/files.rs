use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::NaiveDateTime;
use serde_json::Value;

use crate::error::invalid;
use crate::stream::Image;
use crate::{Error, Result, Seestar};

const ROOT: &str = "MyWorks";
/// No single exposure is nearly this large.
const LARGEST: u64 = 100 << 20;
/// Images in one request to delete them.
const DELETED_AT_ONCE: usize = 20;

/// A file on the telescope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFile {
    pub name: String,
    /// Approximate; the firmware reports whole kilobytes.
    pub size: u64,
}

/// A folder with images on the telescope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    /// The kind of target, such as `"DeepSky"`. Empty if not known.
    pub group: String,
    pub name: String,
    /// How many images it holds.
    pub count: u64,
    /// Of its newest image, for [`Seestar::picture`].
    pub thumbnail: Option<String>,
}

/// Where the thumbnail of an image is, for [`Seestar::picture`].
pub fn thumbnail_path(folder: &str, name: &str) -> String {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    format!("{folder}/{stem}_thn.jpg")
}

/// Where the JPEG of an image in its full size is, for [`Seestar::picture`]. The
/// telescope saves one next to every FITS file.
pub fn picture_path(folder: &str, name: &str) -> String {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    format!("{folder}/{stem}.jpg")
}

pub(crate) fn url_quote(s: &str, keep_slash: bool) -> String {
    s.bytes().fold(String::new(), |mut out, b| {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b'/' if keep_slash => out.push('/'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
        out
    })
}

/// File names come from the device, so never let one escape `dest`.
fn check_name(name: &str) -> Result<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', ':', '\0']) {
        return Err(invalid(format!("unsafe file name {name:?}")));
    }
    Ok(())
}

impl Seestar {
    /// Image folders and how many files each holds. Raw sub-exposures are in
    /// the folders ending in `_sub`.
    pub fn list_folders(&self) -> Result<Vec<(String, u64)>> {
        Ok(self.folders()?.into_iter().map(|f| (f.name, f.count)).collect())
    }

    /// The same with more about each.
    pub fn folders(&self) -> Result<Vec<Folder>> {
        Ok(folders(&self.get_albums()?))
    }

    /// A JPEG, from its path as in [`Folder::thumbnail`], [`thumbnail_path`] or
    /// [`picture_path`].
    pub fn picture(&self, path: &str) -> Result<Vec<u8>> {
        let url = format!("http://{}/{}", self.ip(), url_quote(&format!("{ROOT}/{path}"), true));
        let mut file = Vec::new();
        let mut response = get(&url, path)?;
        response.body_mut().as_reader().take(LARGEST).read_to_end(&mut file)?;
        Ok(file)
    }

    /// Files in one folder. Filter by extension with [`Iterator::filter`].
    pub fn list_files(&self, folder: &str) -> Result<Vec<RemoteFile>> {
        let pages = self.get_img_file_page_number(&format!("{ROOT}/{folder}"), false)?;
        let mut files = Vec::new();
        for page in 0..pages.as_u64().unwrap_or(0) {
            let entries = self.get_img_file_page_name(page as u32)?;
            for e in entries.as_array().into_iter().flatten() {
                match e["name"].as_str() {
                    Some(name) if !name.is_empty() && e["is_dir"] != Value::Bool(true) => files
                        .push(RemoteFile {
                            name: name.to_owned(),
                            size: e["size_k"].as_f64().unwrap_or(0.0) as u64 * 1024,
                        }),
                    _ => {}
                }
            }
        }
        Ok(files)
    }

    /// Delete images from one folder. **Permanent.** Fails if some of them are
    /// still there afterwards.
    pub fn delete_files(&self, folder: &str, names: &[String]) -> Result<()> {
        let paths = paths_to_delete(folder, names)?;
        for some in paths.chunks(DELETED_AT_ONCE) {
            self.delete_image(&some.iter().map(String::as_str).collect::<Vec<_>>())?;
        }
        let mut left = 0;
        for attempt in 0..5 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_secs(1));
            }
            // There may be no folder any more after the last image.
            let Ok(files) = self.list_files(folder) else { return Ok(()) };
            left = files.iter().filter(|f| names.contains(&f.name)).count();
            if left == 0 {
                return Ok(());
            }
        }
        Err(Error::Protocol(format!("the telescope still has {left} of {}", names.len())))
    }

    /// Download one file into the directory `dest` and return its path.
    ///
    /// A partial download never appears under the final name.
    pub fn download_file(&self, folder: &str, name: &str, dest: &Path) -> Result<PathBuf> {
        let url =
            format!("http://{}/{}", self.ip(), url_quote(&format!("{ROOT}/{folder}/{name}"), true));
        download(&url, name, dest)
    }

    /// The newest single exposure among the saved ones, if it is not older
    /// than `within`. While stacking, the telescope sends no raw exposures any
    /// other way. It has to be set to save them.
    pub fn newest_exposure(&self, within: Duration) -> Result<Option<Image>> {
        let Some((path, saved)) = newest(&self.get_albums()?) else { return Ok(None) };
        // Both in the telescope's time, which may differ from this computer's.
        let now = clock(&self.pi_get_time()?)
            .ok_or_else(|| Error::Protocol("the telescope did not tell its time".into()))?;
        if (now - saved).num_seconds() > within.as_secs() as i64 {
            return Ok(None);
        }
        let url = format!("http://{}/{}", self.ip(), url_quote(&format!("{ROOT}/{path}"), true));
        let mut file = Vec::new();
        get(&url, &path)?.body_mut().as_reader().take(LARGEST).read_to_end(&mut file)?;
        Image::from_fits(&file).map(Some)
    }
}

/// Nothing but images inside one folder: a wrong path could delete much more.
fn paths_to_delete(folder: &str, names: &[String]) -> Result<Vec<String>> {
    let plain = |n: &str| !n.trim().is_empty() && !n.contains(['/', '\\']) && n != "." && n != "..";
    let image = |n: &String| plain(n) && n.contains('.');
    if !plain(folder) || names.is_empty() || !names.iter().all(image) {
        return Err(crate::error::invalid("not the names of images in a folder"));
    }
    Ok(names.iter().map(|n| format!("{ROOT}/{folder}/{n}")).collect())
}

/// From the answer to `get_albums`.
fn folders(albums: &Value) -> Vec<Folder> {
    let mut folders = Vec::new();
    for group in albums["list"].as_array().into_iter().flatten() {
        for f in group["files"].as_array().into_iter().flatten() {
            let Some(name) = f["name"].as_str() else { continue };
            folders.push(Folder {
                group: group["group_name"].as_str().unwrap_or_default().to_owned(),
                name: name.to_owned(),
                count: f["count"].as_u64().unwrap_or(0),
                thumbnail: f["thn"].as_str().filter(|t| !t.is_empty()).map(str::to_owned),
            });
        }
    }
    folders
}

/// Path of the newest single exposure and when it was saved. The list of
/// albums names the preview of the newest file of each folder.
fn newest(albums: &Value) -> Option<(String, NaiveDateTime)> {
    let groups = albums["list"].as_array()?.iter();
    let folders = groups.flat_map(|group| group["files"].as_array().into_iter().flatten());
    let exposures = folders.filter(|f| f["name"].as_str().is_some_and(|n| n.ends_with("_sub")));
    let named = exposures.filter_map(|f| {
        let path = f["thn"].as_str()?.strip_suffix("_thn.jpg")?;
        let saved = path.rsplit('_').next()?;
        let saved = NaiveDateTime::parse_from_str(saved, "%Y%m%d-%H%M%S").ok()?;
        Some((format!("{path}.fit"), saved))
    });
    named.max_by_key(|(_, saved)| *saved)
}

/// The answer to `pi_get_time`.
fn clock(t: &Value) -> Option<NaiveDateTime> {
    let n = |key: &str| t[key].as_u64().map(|v| v as u32);
    chrono::NaiveDate::from_ymd_opt(n("year")? as i32, n("mon")?, n("day")?)?.and_hms_opt(
        n("hour")?,
        n("min")?,
        n("sec")?,
    )
}

fn get(url: &str, name: &str) -> Result<ureq::http::Response<ureq::Body>> {
    // The telescope is on the LAN, so ignore any system-wide web proxy.
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .proxy(None)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .build()
        .into();
    agent.get(url).call().map_err(|e| match e {
        ureq::Error::StatusCode(404) => Error::NotFound(name.to_owned()),
        e => Error::Http(e.to_string()),
    })
}

fn download(url: &str, name: &str, dest: &Path) -> Result<PathBuf> {
    check_name(name)?;
    let mut response = get(url, name)?;
    fs::create_dir_all(dest)?;
    let (path, part) = (dest.join(name), dest.join(format!("{name}.part")));
    let copied = File::create(&part)
        .and_then(|mut f| io::copy(&mut response.body_mut().as_reader(), &mut f));
    if let Err(e) = copied.and_then(|_| fs::rename(&part, &path)) {
        let _ = fs::remove_file(&part);
        return Err(e.into());
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn serve_once(response: &'static [u8]) -> String {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let _ = s.read(&mut [0u8; 4096]);
            s.write_all(response).unwrap();
        });
        format!("http://{addr}/{}", url_quote("MyWorks/M 31_sub/a.fit", true))
    }

    #[test]
    fn download_paths() {
        let dir = std::env::temp_dir().join(format!("seestar-dl-{}", std::process::id()));
        let ok = serve_once(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello");
        let path = download(&ok, "a.fit", &dir).unwrap();
        assert_eq!(fs::read(path).unwrap(), b"hello");

        let missing = serve_once(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
        assert!(matches!(download(&missing, "b.fit", &dir), Err(Error::NotFound(_))));

        // Connection drops half way: no file, no leftovers.
        let cut = serve_once(b"HTTP/1.1 200 OK\r\nContent-Length: 500\r\n\r\nhello");
        assert!(download(&cut, "c.fit", &dir).is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn deletes_only_images_inside_a_folder() {
        let paths = |folder, name: &str| paths_to_delete(folder, &["a.fit".into(), name.into()]);
        assert_eq!(paths("M 42", "b.fit").unwrap(), ["MyWorks/M 42/a.fit", "MyWorks/M 42/b.fit"]);
        for name in ["", " ", ".", "..", "x/b.fit", "..\\b.fit", "M 42"] {
            assert!(paths("M 42", name).is_err(), "{name:?}");
        }
        for folder in ["", " ", ".", "..", "M 42/x"] {
            assert!(paths(folder, "b.fit").is_err(), "{folder:?}");
        }
        assert!(paths_to_delete("M 42", &[]).is_err());
    }

    #[test]
    fn finds_the_newest_exposure() {
        // As firmware 10.03 answers.
        let folder = |name: &str, thn: &str| serde_json::json!({"name": name, "thn": thn});
        let albums = serde_json::json!({"path": "MyWorks", "list": [{"group_name": "DeepSky", "files": [
            folder("m41_sub", "m41_sub/Light_m41_2.0s_IRCUT_failed_20261224-171141_thn.jpg"),
            folder("LBN 777_sub", "LBN 777_sub/Light_LBN 777_2.0s_IRCUT_20261224-234058_thn.jpg"),
            folder("LBN 777", "LBN 777/Stacked_9_LBN 777_2.0s_IRCUT_20261225-010101_thn.jpg"),
            folder("odd_sub", ""),
        ]}]});
        let all = folders(&albums);
        assert_eq!((all[2].group.as_str(), all[2].name.as_str()), ("DeepSky", "LBN 777"));
        assert_eq!(all[3].thumbnail, None);
        let name = "Stacked_9_LBN 777_2.0s_IRCUT_20261225-010101.fit";
        assert_eq!(all[2].thumbnail, Some(thumbnail_path("LBN 777", name)));
        let (path, saved) = newest(&albums).unwrap();
        assert_eq!(path, "LBN 777_sub/Light_LBN 777_2.0s_IRCUT_20261224-234058.fit");
        let time = serde_json::json!({"year": 2026, "mon": 12, "day": 24, "hour": 23, "min": 41, "sec": 8});
        assert_eq!((clock(&time).unwrap() - saved).num_seconds(), 10);
        assert!(newest(&serde_json::json!({})).is_none() && clock(&Value::Null).is_none());
    }

    #[test]
    fn rejects_escaping_names() {
        for name in ["../x", "..", "a\\b", "C:x", ""] {
            assert!(check_name(name).is_err(), "{name}");
        }
        assert_eq!(url_quote("M 31/é", true), "M%2031/%C3%A9");
    }
}
