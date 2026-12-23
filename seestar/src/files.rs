use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::error::invalid;
use crate::{Error, Result, Seestar};

const ROOT: &str = "MyWorks";

/// A file on the telescope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFile {
    pub name: String,
    /// Approximate; the firmware reports whole kilobytes.
    pub size: u64,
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
        let albums = self.get_albums()?;
        Ok(albums["list"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|group| group["files"].as_array().into_iter().flatten())
            .filter_map(|f| {
                Some((f["name"].as_str()?.to_owned(), f["count"].as_u64().unwrap_or(0)))
            })
            .collect())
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

    /// Download one file into the directory `dest` and return its path.
    ///
    /// A partial download never appears under the final name.
    pub fn download_file(&self, folder: &str, name: &str, dest: &Path) -> Result<PathBuf> {
        let url =
            format!("http://{}/{}", self.ip(), url_quote(&format!("{ROOT}/{folder}/{name}"), true));
        download(&url, name, dest)
    }
}

fn download(url: &str, name: &str, dest: &Path) -> Result<PathBuf> {
    check_name(name)?;
    // The telescope is on the LAN, so ignore any system-wide web proxy.
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .proxy(None)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .build()
        .into();
    let mut response = agent.get(url).call().map_err(|e| match e {
        ureq::Error::StatusCode(404) => Error::NotFound(name.to_owned()),
        e => Error::Http(e.to_string()),
    })?;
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
    fn rejects_escaping_names() {
        for name in ["../x", "..", "a\\b", "C:x", ""] {
            assert!(check_name(name).is_err(), "{name}");
        }
        assert_eq!(url_quote("M 31/é", true), "M%2031/%C3%A9");
    }
}
