//! Turns the telescope's image stream into pictures egui can show.

use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{self, ColorImage};
use seestar::stars::{measure_exposure, Measurement};
use seestar::stream::{Frame, FrameKind, Image, ImageStream, Pixels};
use seestar::Camera;

/// How soon to try again when no stars could be measured, or when an exposure
/// that was asked for has not come.
const RETRY: Duration = Duration::from_secs(60);

/// Holds only the newest picture, so a slow screen never builds a queue.
#[derive(Default)]
pub struct Shared {
    pub picture: Mutex<Option<Picture>>,
    /// Stays, for the web page, when the window takes the picture.
    pub latest: Mutex<Option<Latest>>,
    /// Once a stack exists, single exposures are ignored until this is reset.
    stacked: AtomicBool,
    /// Measure the stars in single exposures this often, also while a stack is
    /// shown. Each one is about 16 MB, so do not ask for too many.
    pub measure_every: Mutex<Option<Duration>>,
    /// The newest measurement, until the window takes it.
    pub measurement: Mutex<Option<(Instant, Measurement)>>,
    /// When stars were last measured, and whether that worked.
    measured: Mutex<Option<(Instant, bool)>>,
}

impl Shared {
    fn measure_now(&self) -> bool {
        let Some(every) = *lock(&self.measure_every) else { return false };
        lock(&self.measured).is_none_or(|(at, worked)| {
            at.elapsed() >= if worked { every } else { every.min(RETRY) }
        })
    }

    /// For a new stack: do not wait with the first measurement.
    pub fn measure_soon(&self) {
        *lock(&self.measured) = None;
        *lock(&self.measurement) = None;
    }
}

pub struct Latest {
    /// Different for every picture since the app started.
    pub id: u64,
    pub view: Arc<ColorImage>,
    pub stacked: bool,
    pub at: Instant,
}

pub struct Picture {
    pub view: Arc<ColorImage>,
    pub stacked: bool,
    /// Full data for saving.
    pub image: Image,
}

/// A running live view. Stops when dropped.
pub struct Live {
    pub shared: Arc<Shared>,
    pub camera: Camera,
    stop: Arc<AtomicBool>,
}

impl Drop for Live {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

impl Live {
    pub fn start(ip: IpAddr, camera: Camera, pattern: String, ctx: egui::Context) -> Self {
        let shared = Arc::new(Shared::default());
        let stop = Arc::new(AtomicBool::new(false));
        let (shared_state, stopped) = (shared.clone(), stop.clone());
        thread::spawn(move || {
            // The telescope hangs up whenever no view is running, so keep trying.
            while !stopped.load(Ordering::Acquire) {
                let (out, ctx, pattern) = (shared_state.clone(), ctx.clone(), pattern.clone());
                let stream = ImageStream::start(ip, camera, move |frame| {
                    if frame.kind == FrameKind::Preview && out.measure_now() {
                        let new = frame.decode().ok().and_then(|i| measure_exposure(&i));
                        let stars = new.is_some_and(|m| m.stars.is_some());
                        *lock(&out.measured) = Some((Instant::now(), stars));
                        if let Some(new) = new {
                            *lock(&out.measurement) = Some((Instant::now(), new));
                            ctx.request_repaint();
                        }
                    }
                    if let Some(picture) = decode(&frame, &out, &pattern) {
                        static PICTURES: AtomicU64 = AtomicU64::new(1);
                        *lock(&out.latest) = Some(Latest {
                            id: PICTURES.fetch_add(1, Ordering::Relaxed),
                            view: picture.view.clone(),
                            stacked: picture.stacked,
                            at: Instant::now(),
                        });
                        *lock(&out.picture) = Some(picture);
                        ctx.request_repaint();
                    }
                });
                if let Ok(stream) = stream {
                    let mut tick = 0;
                    let mut asked: Option<Instant> = None;
                    while stream.is_running() && !stopped.load(Ordering::Acquire) {
                        // Every 5 seconds, ask for the stack or, until there is
                        // one, for the latest exposure. A raw stack can take
                        // longer than that to arrive: let it finish.
                        if tick >= 25 && !stream.is_receiving() {
                            tick = 0;
                        }
                        if tick == 0 {
                            let _ = stream.request_stacked();
                            // Do not ask twice for the same measurement.
                            let measure = shared_state.measure_now()
                                && asked
                                    .is_none_or(|t| t.elapsed() >= RETRY.min(every(&shared_state)));
                            if !shared_state.stacked.load(Ordering::Acquire) || measure {
                                let _ = stream.request_current();
                                asked = Some(Instant::now());
                            }
                        }
                        tick += 1;
                        thread::sleep(Duration::from_millis(200));
                    }
                }
                for _ in 0..15 {
                    if stopped.load(Ordering::Acquire) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(200));
                }
            }
        });
        Live { shared, camera, stop }
    }

    /// Show single exposures again, for a new target.
    pub fn reset(&self) {
        self.shared.stacked.store(false, Ordering::Release);
    }
}

fn every(shared: &Shared) -> Duration {
    lock(&shared.measure_every).unwrap_or(RETRY)
}

pub fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn decode(frame: &Frame, shared: &Shared, pattern: &str) -> Option<Picture> {
    let stacked = frame.is_stacked();
    if !stacked && shared.stacked.load(Ordering::Acquire) {
        return None;
    }
    let image = frame.decode().ok()?;
    let colour = image.debayer(pattern).map(neutral_background);
    let shown = colour.as_ref().unwrap_or(&image);
    let view = Arc::new(ColorImage::from_rgb([shown.width, shown.height], &shown.to_rgb8()));
    if stacked {
        shared.stacked.store(true, Ordering::Release);
    }
    Some(Picture { view, stacked, image })
}

/// Raw sensor data has a green cast. Shift red and blue so that the sky
/// background, taken as each channel's median, comes out grey.
fn neutral_background(mut image: Image) -> Image {
    if let Pixels::Rgb16(p) = &mut image.pixels {
        let median = |c: usize| {
            let mut v: Vec<u16> = p.chunks_exact(3).step_by(16).map(|px| px[c]).collect();
            let mid = v.len() / 2;
            v.get(mid)?;
            Some(*v.select_nth_unstable(mid).1 as i32)
        };
        if let (Some(r), Some(g), Some(b)) = (median(0), median(1), median(2)) {
            for px in p.chunks_exact_mut(3) {
                px[0] = (px[0] as i32 + g - r).clamp(0, 65535) as u16;
                px[2] = (px[2] as i32 + g - b).clamp(0, 65535) as u16;
            }
        }
    }
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stars_are_measured_as_often_as_wanted() {
        let shared = Shared::default();
        assert!(!shared.measure_now(), "not unless asked to");
        *lock(&shared.measure_every) = Some(Duration::from_secs(600));
        assert!(shared.measure_now(), "the first one at once");
        let ago = |s| Instant::now().checked_sub(Duration::from_secs(s)).unwrap();
        for (seconds, worked, due) in
            [(590, true, false), (610, true, true), (50, false, false), (70, false, true)]
        {
            *lock(&shared.measured) = Some((ago(seconds), worked));
            assert_eq!(shared.measure_now(), due, "{seconds} {worked}");
        }
        *lock(&shared.measured) = Some((ago(1), true));
        shared.measure_soon();
        assert!(shared.measure_now());
    }

    #[test]
    fn background_becomes_grey() {
        let pixels = [100, 300, 200].repeat(64);
        let image = Image { width: 8, height: 8, pixels: Pixels::Rgb16(pixels) };
        assert_eq!(neutral_background(image).pixels, Pixels::Rgb16([300, 300, 300].repeat(64)));
    }
}
