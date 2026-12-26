//! The log on disk: `logs/scopsy.log` in the app's folder. When it is full it
//! becomes `scopsy.1.log`, the one before that `scopsy.2.log`, and so on.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const FULL: u64 = 5 << 20;
/// Full ones to keep, besides the one being written.
const KEPT: usize = 5;

pub struct LogFile {
    folder: PathBuf,
    full: u64,
    /// The open file and its size. Opened by the first line.
    file: Option<(File, u64)>,
}

impl LogFile {
    /// `home` is the app's folder.
    pub fn new(home: &Path) -> Self {
        LogFile { folder: home.join("logs"), full: FULL, file: None }
    }

    /// 0 is the one being written.
    fn path(&self, n: usize) -> PathBuf {
        self.folder.join(match n {
            0 => "scopsy.log".into(),
            n => format!("scopsy.{n}.log"),
        })
    }

    /// Add a line with the time. Line breaks in `text` do not start a new one.
    pub fn write(&mut self, error: bool, text: &str) -> io::Result<()> {
        let time = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f %:z");
        let kind = if error { "ERROR" } else { "INFO " };
        let line = format!("{time} {kind} {}\n", text.replace(['\r', '\n'], " "));
        let size = line.len() as u64;
        if self.file.is_none() {
            self.open()?;
        }
        if self.file.as_ref().is_some_and(|(_, used)| *used > 0 && used + size > self.full) {
            self.rotate()?;
        }
        if let Some((file, used)) = &mut self.file {
            file.write_all(line.as_bytes())?;
            *used += size;
        }
        Ok(())
    }

    fn open(&mut self) -> io::Result<()> {
        fs::create_dir_all(&self.folder)?;
        let file = File::options().create(true).append(true).open(self.path(0))?;
        let used = file.metadata()?.len();
        self.file = Some((file, used));
        Ok(())
    }

    fn rotate(&mut self) -> io::Result<()> {
        self.file = None; // closes it
        for n in (0..KEPT).rev() {
            // Replaces the next one, so the oldest is gone.
            match fs::rename(self.path(n), self.path(n + 1)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        self.open()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::Temp;

    #[test]
    fn keeps_the_last_five_full_logs() {
        assert_eq!((FULL, KEPT), (5 * 1024 * 1024, 5));
        let temp = Temp::new("logs");
        let mut log = LogFile::new(&temp.0);
        assert!(!temp.0.join("logs").exists(), "not before there is something to write");
        log.full = 200;
        for i in 0..40 {
            // As after a restart now and then.
            if i % 7 == 0 {
                log.file = None;
            }
            log.write(i % 2 == 1, &format!("message\n{i:03} {}", "x".repeat(20))).unwrap();
        }
        let mut names: Vec<_> = fs::read_dir(temp.0.join("logs"))
            .unwrap()
            .map(|f| f.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        let expected = ["1.log", "2.log", "3.log", "4.log", "5.log", "log"];
        assert_eq!(names, expected.map(|n| format!("scopsy.{n}")));
        // Together they hold the newest lines, whole and in order.
        let mut all = String::new();
        for n in (0..=KEPT).rev() {
            let text = fs::read_to_string(log.path(n)).unwrap();
            assert!(!text.is_empty() && text.len() <= 200 && text.ends_with('\n'), "{n}");
            all += &text;
        }
        let count = all.lines().count();
        assert!((6..40).contains(&count));
        for (line, i) in all.lines().zip(40 - count..) {
            assert!(line.contains(&format!("message {i:03} ")), "{line}");
            assert_eq!(line.contains(" ERROR "), i % 2 == 1);
        }
    }
}
