//! Turns the telescope's image stream into pictures egui can show.

use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{self, ColorImage};
use seestar::stream::{Frame, Image, ImageStream, Pixels};
use seestar::Camera;

/// Holds only the newest picture, so a slow screen never builds a queue.
#[derive(Default)]
pub struct Shared {
    pub picture: Mutex<Option<Picture>>,
    /// Stays, for the web page, when the window takes the picture.
    pub latest: Mutex<Option<Latest>>,
    /// Once a stack exists, single exposures are ignored until this is reset.
    stacked: AtomicBool,
    /// How many frames this capture has, as the status says. Zero without a capture.
    frames: AtomicI64,
    /// They become a stack. In a continuous capture they are only saved.
    stacking: AtomicBool,
    /// Counts the pictures that show those frames.
    arrived: AtomicU64,
}

/// When to ask for an image. While frames come in, only when there is another one:
/// until then the telescope would send the same image again.
#[derive(Default)]
struct Asking {
    /// What the last request was for, and the pictures that had arrived by then.
    frames: Option<i64>,
    arrived: u64,
    /// Since then, a fifth of a second each.
    ticks: u32,
}

impl Asking {
    /// Called with every tick.
    fn due(&mut self, frames: i64, arrived: u64, receiving: bool) -> bool {
        self.ticks += 1;
        let due = match self.frames {
            None => true,
            // A raw stack can take half a minute to arrive: let it finish.
            _ if receiving => false,
            Some(last) if last != frames => true,
            // Without frames there is no telling, and an answer may get lost.
            _ => self.ticks >= 25 && (frames == 0 || self.arrived == arrived),
        };
        if due {
            *self = Asking { frames: Some(frames), arrived, ticks: 0 };
        }
        due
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
                    if let Some(picture) = decode(&frame, &out, &pattern) {
                        if picture.stacked || !out.stacking.load(Ordering::Acquire) {
                            out.arrived.fetch_add(1, Ordering::AcqRel);
                        }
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
                    let mut asking = Asking::default();
                    while stream.is_running() && !stopped.load(Ordering::Acquire) {
                        let frames = shared_state.frames.load(Ordering::Acquire);
                        let arrived = shared_state.arrived.load(Ordering::Acquire);
                        // For the stack or, until there is one, the latest exposure.
                        if asking.due(frames, arrived, stream.is_receiving()) {
                            let _ = stream.request_stacked();
                            if !shared_state.stacked.load(Ordering::Acquire) {
                                let _ = stream.request_current();
                            }
                        }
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
        Live { shared, stop }
    }

    /// How many frames the capture that is running has, and whether they are stacked.
    pub fn set_frames(&self, frames: i64, stacking: bool) {
        self.shared.stacking.store(stacking, Ordering::Release);
        self.shared.frames.store(frames, Ordering::Release);
    }

    /// Show single exposures again, for a new target.
    pub fn reset(&self) {
        self.shared.stacked.store(false, Ordering::Release);
    }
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
    fn an_exposure_does_not_replace_the_stack() {
        use seestar::stream::FrameKind;
        let mut payload = Vec::new();
        let encoder = image::codecs::jpeg::JpegEncoder::new(&mut payload);
        image::ImageEncoder::write_image(encoder, &[9; 192], 8, 8, image::ExtendedColorType::Rgb8)
            .unwrap();
        let frame = |request| {
            let payload = payload.clone();
            Frame { kind: FrameKind::Jpeg, width: 0, height: 0, image_id: 1, request, payload }
        };
        let (exposure, stack) = (frame(21), frame(23));
        let shared = Shared::default();
        assert!(decode(&exposure, &shared, "GR").is_some_and(|p| !p.stacked));
        assert!(decode(&stack, &shared, "GR").is_some_and(|p| p.stacked));
        assert!(decode(&exposure, &shared, "GR").is_none());
        assert!(decode(&stack, &shared, "GR").is_some());
        shared.stacked.store(false, Ordering::Release);
        assert!(decode(&exposure, &shared, "GR").is_some(), "of the next target");
    }

    #[test]
    fn asks_again_only_for_another_frame() {
        // How often it asks in this many seconds.
        let run = |a: &mut Asking, seconds: u32, frames, arrived, receiving| {
            (0..seconds * 5).filter(|_| a.due(frames, arrived, receiving)).count()
        };
        let mut a = Asking::default();
        assert_eq!(run(&mut a, 20, 0, 0, false), 4, "every 5 seconds until the first frame");
        assert_eq!(run(&mut a, 1, 1, 4, false), 1, "at once");
        assert_eq!(run(&mut a, 60, 1, 5, false), 0, "it is there");
        assert_eq!(run(&mut a, 1, 2, 5, false), 1);
        assert_eq!(run(&mut a, 30, 2, 5, true), 0, "still arriving");
        assert_eq!(run(&mut a, 10, 3, 6, true), 0, "even with another frame");
        assert_eq!(run(&mut a, 1, 3, 6, false), 1);
        assert_eq!(run(&mut a, 10, 3, 6, false), 2, "nothing came");
        assert_eq!(run(&mut a, 1, 0, 7, false), 1, "the capture is over, or a new one began");
        assert_eq!(run(&mut Asking::default(), 1, 12, 0, false), 1, "of a capture under way");
    }

    #[test]
    fn background_becomes_grey() {
        let pixels = [100, 300, 200].repeat(64);
        let image = Image { width: 8, height: 8, pixels: Pixels::Rgb16(pixels) };
        assert_eq!(neutral_background(image).pixels, Pixels::Rgb16([300, 300, 300].repeat(64)));
    }
}
