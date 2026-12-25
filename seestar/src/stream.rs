//! Live images from ports 4800 (main camera) and 4804 (wide camera).

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::json;

use crate::{Error, Result, Seestar};

const FIXED_HEADER: usize = 34;
const DEFAULT_HEADER: usize = 80;
const MAGIC: [u8; 2] = [0x03, 0xC3];
const MAX_PAYLOAD: usize = 512 * 1024 * 1024;
const HEARTBEAT: Duration = Duration::from_secs(4);
const JPEG_START: &[u8] = b"\xff\xd8\xff";
const ZIP_START: &[u8] = b"PK\x03\x04";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Camera {
    /// The main telescope camera.
    Tele,
    /// The wide-angle camera of the two-camera models.
    Wide,
}

impl Camera {
    fn port(self) -> u16 {
        match self {
            Camera::Tele => 4800,
            Camera::Wide => 4804,
        }
    }

    /// URL of the live H.264 video, for a player such as VLC or ffmpeg.
    pub fn rtsp_url(self, ip: IpAddr) -> String {
        let port = match self {
            Camera::Tele => 4554,
            Camera::Wide => 4555,
        };
        format!("rtsp://{ip}:{port}/stream")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKind {
    /// Keep-alive with no image.
    Ack,
    /// One unstacked exposure, raw Bayer pixels.
    Preview,
    /// Stacked image as a finished JPEG (firmware 8.46+).
    Jpeg,
    /// Stacked image as 16-bit RGB.
    Stacked,
    Other(u8),
}

/// One message from the image port.
#[derive(Debug, Clone)]
pub struct Frame {
    pub kind: FrameKind,
    /// Zero for JPEG frames; the real size is inside the JPEG.
    pub width: usize,
    pub height: usize,
    pub image_id: u16,
    /// Id of the request that this answers. The images that come by themselves
    /// have the one of `begin_streaming`.
    pub request: u8,
    pub payload: Vec<u8>,
}

/// Decoded pixels, row by row.
#[derive(Debug, Clone, PartialEq)]
pub enum Pixels {
    /// Interleaved, already stretched by the firmware.
    Rgb8(Vec<u8>),
    /// Interleaved and linear.
    Rgb16(Vec<u16>),
    /// Single-channel raw sensor data.
    Bayer16(Vec<u16>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub width: usize,
    pub height: usize,
    pub pixels: Pixels,
}

impl Frame {
    pub fn is_image(&self) -> bool {
        match self.kind {
            FrameKind::Ack => false,
            FrameKind::Jpeg => !self.payload.is_empty(),
            _ => !self.payload.is_empty() && self.width > 0 && self.height > 0,
        }
    }

    pub fn is_stacked(&self) -> bool {
        match self.kind {
            FrameKind::Stacked => true,
            // Single exposures are JPEGs too while the telescope is stacking.
            FrameKind::Jpeg => self.request == request_id(STACKED),
            _ => false,
        }
    }

    pub fn decode(&self) -> Result<Image> {
        let bad = |m: String| Error::Protocol(m);
        if self.payload.starts_with(JPEG_START) {
            let img = image::load_from_memory_with_format(&self.payload, image::ImageFormat::Jpeg)
                .map_err(|e| bad(format!("bad JPEG frame: {e}")))?
                .into_rgb8();
            let (width, height) = (img.width() as usize, img.height() as usize);
            return Ok(Image { width, height, pixels: Pixels::Rgb8(img.into_raw()) });
        }
        let (width, height) = (self.width, self.height);
        if width == 0 || height == 0 {
            return Err(bad("frame has no image".into()));
        }
        let (rgb, bayer) = (width * height * 6, width * height * 2);
        // Compare sizes before looking for a ZIP signature, which raw pixels
        // can contain by chance.
        let pixels = if self.payload.len() == rgb {
            Pixels::Rgb16(to_u16(&self.payload))
        } else if self.payload.len() == bayer {
            Pixels::Bayer16(to_u16(&self.payload))
        } else if let Some(raw) = unzip(&self.payload, rgb) {
            Pixels::Rgb16(to_u16(&raw))
        } else {
            return Err(bad(format!(
                "unknown image format: {} bytes for {width}x{height}",
                self.payload.len()
            )));
        };
        Ok(Image { width, height, pixels })
    }
}

fn to_u16(bytes: &[u8]) -> Vec<u16> {
    bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect()
}

/// Inflate the first ZIP entry, if there is one of exactly `expected` bytes.
fn unzip(data: &[u8], expected: usize) -> Option<Vec<u8>> {
    let pk = data.windows(4).position(|w| w == ZIP_START)?;
    let len = |at: usize| Some(u16::from_le_bytes([*data.get(at)?, *data.get(at + 1)?]) as usize);
    let start = pk + 30 + len(pk + 26)? + len(pk + 28)?;
    let mut out = Vec::with_capacity(expected);
    flate2::read::DeflateDecoder::new(data.get(start..)?)
        .take(expected as u64 + 1)
        .read_to_end(&mut out)
        .ok()?;
    (out.len() == expected).then_some(out)
}

impl Image {
    /// 8-bit RGB for display. Linear data gets an automatic stretch with a
    /// dark sky background; JPEG frames are returned as they are.
    pub fn to_rgb8(&self) -> Vec<u8> {
        match &self.pixels {
            Pixels::Rgb8(p) => p.clone(),
            Pixels::Rgb16(p) => {
                let lum: Vec<f32> = p
                    .chunks_exact(3)
                    .map(|c| (c[0] as f32 + c[1] as f32 + c[2] as f32) / 3.0)
                    .collect();
                let curve = stretch_curve(lum);
                p.iter().map(|&v| curve[v as usize]).collect()
            }
            Pixels::Bayer16(p) => {
                let curve = stretch_curve(p.iter().map(|&v| v as f32).collect());
                p.iter().flat_map(|&v| [curve[v as usize]; 3]).collect()
            }
        }
    }

    /// Turn a raw Bayer frame into colour at half the resolution. `pattern` is
    /// the first row of the colour mosaic as the telescope reports it in
    /// `camera.debayer_pattern` (`"RG"`, `"GR"`, `"GB"` or `"BG"`). Returns
    /// `None` for other patterns and for images that are already in colour.
    pub fn debayer(&self, pattern: &str) -> Option<Image> {
        let Pixels::Bayer16(p) = &self.pixels else { return None };
        // Offsets of red, both greens and blue within each 2x2 cell.
        let w = self.width;
        let [r, g1, g2, b] = match pattern.get(..2)? {
            "RG" => [0, 1, w, w + 1],
            "GR" => [1, 0, w + 1, w],
            "GB" => [w, 0, w + 1, 1],
            "BG" => [w + 1, 1, w, 0],
            _ => return None,
        };
        let (width, height) = (w / 2, self.height / 2);
        let mut out = Vec::with_capacity(width * height * 3);
        for y in 0..height {
            for x in 0..width {
                let i = y * 2 * w + x * 2;
                let green = (p[i + g1] as u32 + p[i + g2] as u32) / 2;
                out.extend([p[i + r], green as u16, p[i + b]]);
            }
        }
        Some(Image { width, height, pixels: Pixels::Rgb16(out) })
    }

    /// Save a stretched PNG.
    pub fn save_png(&self, path: impl AsRef<Path>) -> Result<()> {
        image::save_buffer_with_format(
            path,
            &self.to_rgb8(),
            self.width as u32,
            self.height as u32,
            image::ColorType::Rgb8,
            image::ImageFormat::Png,
        )
        .map_err(|e| Error::Io(io::Error::other(e)))
    }

    /// Save the unstretched pixels as FITS: 3 planes for RGB, 1 for Bayer.
    pub fn save_fits(&self, path: impl AsRef<Path>) -> Result<()> {
        Ok(std::fs::write(path, self.to_fits())?)
    }

    /// The contents of the file that [`Image::save_fits`] writes.
    pub fn to_fits(&self) -> Vec<u8> {
        let (channels, bitpix) = match self.pixels {
            Pixels::Rgb8(_) => (3, 8),
            Pixels::Rgb16(_) => (3, 16),
            Pixels::Bayer16(_) => (1, 16),
        };
        let mut cards = vec![
            ("SIMPLE", "T".to_owned()),
            ("BITPIX", bitpix.to_string()),
            ("NAXIS", if channels == 3 { 3 } else { 2 }.to_string()),
            ("NAXIS1", self.width.to_string()),
            ("NAXIS2", self.height.to_string()),
        ];
        if channels == 3 {
            cards.push(("NAXIS3", "3".to_owned()));
        }
        if bitpix == 16 {
            cards.push(("BZERO", "32768".to_owned()));
            cards.push(("BSCALE", "1".to_owned()));
        }
        let mut out = Vec::new();
        for (key, value) in cards {
            out.extend_from_slice(format!("{:<80}", format!("{key:<8}= {value:>20}")).as_bytes());
        }
        out.extend_from_slice(format!("{:<80}", "END").as_bytes());
        out.resize(out.len().next_multiple_of(2880), b' ');
        for c in 0..channels {
            match &self.pixels {
                Pixels::Rgb8(p) => out.extend(p.iter().skip(c).step_by(channels)),
                Pixels::Rgb16(p) | Pixels::Bayer16(p) => {
                    // FITS stores unsigned 16-bit as signed with an offset.
                    out.extend(
                        p.iter().skip(c).step_by(channels).flat_map(|v| (v ^ 0x8000).to_be_bytes()),
                    )
                }
            }
        }
        out.resize(out.len().next_multiple_of(2880), 0);
        out
    }

    /// Read a single exposure as the telescope saves it: 16 bits, one plane.
    pub fn from_fits(file: &[u8]) -> Result<Image> {
        let bad = |m: &str| Error::Protocol(format!("unusable FITS file: {m}"));
        let mut cards = file.chunks_exact(80);
        let end = cards.position(|c| c.starts_with(b"END ")).ok_or_else(|| bad("no header"))?;
        let number = |key: &str| {
            let key = format!("{key:<8}=");
            let card = file.chunks_exact(80).take(end).find(|c| c.starts_with(key.as_bytes()))?;
            let value = std::str::from_utf8(&card[9..]).ok()?.split('/').next()?.trim();
            value.parse::<f64>().ok()
        };
        if (number("BITPIX"), number("NAXIS")) != (Some(16.0), Some(2.0)) {
            return Err(bad("not a single 16-bit plane"));
        }
        let size = |key| number(key).filter(|n| (1.0..=65535.0).contains(n)).map(|n| n as usize);
        let (Some(width), Some(height)) = (size("NAXIS1"), size("NAXIS2")) else {
            return Err(bad("no size"));
        };
        let start = ((end + 1) * 80).next_multiple_of(2880);
        let data = file.get(start..start + width * height * 2).ok_or_else(|| bad("cut off"))?;
        let zero = number("BZERO").unwrap_or(0.0) as i32;
        let pixel = |b: &[u8]| (i16::from_be_bytes([b[0], b[1]]) as i32 + zero).clamp(0, 65535);
        let pixels = data.chunks_exact(2).map(|b| pixel(b) as u16).collect();
        Ok(Image { width, height, pixels: Pixels::Bayer16(pixels) })
    }
}

/// Lookup table for seestarpy's stretch: black at 2.8 deviations below the
/// median, white at the 99.95th percentile, median mapped to 15% grey.
fn stretch_curve(mut lum: Vec<f32>) -> Vec<u8> {
    const BACKGROUND: f64 = 0.15;
    if lum.is_empty() {
        return vec![0; 65536];
    }
    let median = quantile(&mut lum, 0.5);
    let white = quantile(&mut lum, 0.9995);
    for v in &mut lum {
        *v = (*v - median as f32).abs();
    }
    let black = median - 2.8 * 1.4826 * quantile(&mut lum, 0.5);
    let white = if white <= black { black + 1.0 } else { white };
    let span = white - black;
    let x0 = ((median - black) / span).clamp(1e-6, 0.999);
    let m =
        (x0 * (BACKGROUND - 1.0) / (2.0 * BACKGROUND * x0 - BACKGROUND - x0)).clamp(0.0001, 0.9999);
    (0..=u16::MAX)
        .map(|v| {
            let x = ((v as f64 - black) / span).clamp(0.0, 1.0);
            let y = (m - 1.0) * x / ((2.0 * m - 1.0) * x - m);
            (y.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
        })
        .collect()
}

/// Linear-interpolated quantile, as numpy computes it.
fn quantile(data: &mut [f32], q: f64) -> f64 {
    let pos = q * (data.len() - 1) as f64;
    let (_, &mut lo, above) = data.select_nth_unstable_by(pos as usize, f32::total_cmp);
    let hi = above.iter().copied().min_by(f32::total_cmp).unwrap_or(lo);
    lo as f64 + (hi as f64 - lo as f64) * pos.fract()
}

const STACKED: &str = "get_stacked_img";

/// A different one for every kind of request, to tell the answers apart.
fn request_id(method: &str) -> u8 {
    match method {
        "begin_streaming" => 21,
        "get_current_img" => 22,
        STACKED => 23,
        _ => 2,
    }
}

fn send(stream: &mut impl Write, method: &str) -> io::Result<()> {
    let request = json!({"id": request_id(method), "method": method});
    stream.write_all(format!("{request}\r\n").as_bytes())
}

fn connect(addr: SocketAddr) -> Result<TcpStream> {
    let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(10))?;
    stream.set_nodelay(true)?;
    Ok(stream)
}

/// Read the next frame, skipping the JSON replies that share the socket.
fn read_frame(r: &mut impl BufRead) -> Result<Frame> {
    read_frame_noting(r, &AtomicBool::new(false))
}

/// The same, setting `receiving` as soon as an image begins to arrive.
fn read_frame_noting(r: &mut impl BufRead, receiving: &AtomicBool) -> Result<Frame> {
    let mut byte = [0u8; 1];
    let mut previous = 0u8;
    loop {
        r.read_exact(&mut byte)?;
        if [previous, byte[0]] == MAGIC {
            break;
        }
        if byte[0] == b'{' {
            // Bounded, in case this was a stray brace and not a JSON line.
            r.by_ref().take(4096).read_until(b'\n', &mut Vec::new())?;
            previous = 0;
        } else {
            previous = byte[0];
        }
    }
    let mut h = [0u8; FIXED_HEADER];
    h[..2].copy_from_slice(&MAGIC);
    r.read_exact(&mut h[2..])?;
    let u16_at = |i: usize| u16::from_be_bytes([h[i], h[i + 1]]) as usize;
    let header_size = match u16_at(4) {
        n @ FIXED_HEADER..=4096 => n,
        _ => DEFAULT_HEADER,
    };
    let length = u32::from_be_bytes([h[6], h[7], h[8], h[9]]) as usize;
    if length > MAX_PAYLOAD {
        return Err(Error::Protocol(format!("implausible image size: {length} bytes")));
    }
    io::copy(&mut r.by_ref().take((header_size - FIXED_HEADER) as u64), &mut io::sink())?;
    let mut payload = Vec::new();
    receiving.store(length > 0, Ordering::Release);
    r.by_ref().take(length as u64).read_to_end(&mut payload)?;
    if payload.len() != length {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
    }
    Ok(Frame {
        kind: match h[13] {
            0 => FrameKind::Ack,
            1 => FrameKind::Preview,
            4 => FrameKind::Jpeg,
            5 => FrameKind::Stacked,
            n => FrameKind::Other(n),
        },
        width: u16_at(16),
        height: u16_at(18),
        image_id: u16_at(28) as u16,
        request: h[15],
        payload,
    })
}

/// Fetch the current stacked image, or a single live frame if there is none.
/// Needs a view to be running.
pub fn grab_image(ip: IpAddr, camera: Camera) -> Result<Frame> {
    grab(SocketAddr::new(ip, camera.port()))
}

fn grab(addr: SocketAddr) -> Result<Frame> {
    let mut stream = connect(addr)?;
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    let mut reader = BufReader::with_capacity(64 * 1024, stream.try_clone()?);
    for method in [STACKED, "get_current_img"] {
        send(&mut stream, method)?;
        for _ in 0..10 {
            match read_frame(&mut reader) {
                Ok(frame) if frame.is_image() => return Ok(frame),
                Ok(_) => {}
                Err(Error::Io(e)) => {
                    return Err(Error::NoImage(format!(
                        "{e}; the telescope is probably parked or idle, so start a view first"
                    )))
                }
                Err(e) => return Err(e),
            }
        }
    }
    Err(Error::NoImage("the telescope only sent empty frames".into()))
}

/// Continuous image delivery on a background thread. Stops when dropped.
pub struct ImageStream {
    socket: TcpStream,
    running: Arc<AtomicBool>,
    receiving: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    stop: Option<Sender<()>>,
    reader: Option<JoinHandle<()>>,
}

impl ImageStream {
    /// Call `on_frame` for every image the telescope sends. Ask for more with
    /// [`ImageStream::request_stacked`] and [`ImageStream::request_current`].
    ///
    /// `on_frame` runs on the receiving thread, so hand slow work elsewhere.
    pub fn start(
        ip: IpAddr,
        camera: Camera,
        on_frame: impl FnMut(Frame) + Send + 'static,
    ) -> Result<Self> {
        Self::open(SocketAddr::new(ip, camera.port()), on_frame)
    }

    fn open(addr: SocketAddr, mut on_frame: impl FnMut(Frame) + Send + 'static) -> Result<Self> {
        let mut socket = connect(addr)?;
        send(&mut socket, "begin_streaming")?;
        let running = Arc::new(AtomicBool::new(true));
        let error = Arc::new(Mutex::new(None));

        let mut frames = BufReader::with_capacity(64 * 1024, socket.try_clone()?);
        let receiving = Arc::new(AtomicBool::new(false));
        let (r, e, busy) = (running.clone(), error.clone(), receiving.clone());
        let reader = thread::Builder::new().name("seestar-images".into()).spawn(move || {
            loop {
                match read_frame_noting(&mut frames, &busy) {
                    Ok(frame) if frame.is_image() => on_frame(frame),
                    Ok(_) => {}
                    Err(err) => {
                        *e.lock().unwrap_or_else(|p| p.into_inner()) = Some(err.to_string());
                        break;
                    }
                }
                busy.store(false, Ordering::Release);
            }
            r.store(false, Ordering::Release);
        })?;

        let (stop, stopped) = mpsc::channel::<()>();
        let (mut writer, r) = (socket.try_clone()?, running.clone());
        thread::Builder::new().name("seestar-image-ping".into()).spawn(move || {
            while let Err(RecvTimeoutError::Timeout) = stopped.recv_timeout(HEARTBEAT) {
                if !r.load(Ordering::Acquire) || send(&mut writer, "test_connection").is_err() {
                    break;
                }
            }
        })?;
        let (stop, reader) = (Some(stop), Some(reader));
        Ok(ImageStream { socket, running, receiving, error, stop, reader })
    }

    /// Ask for the latest stacked image. Nothing arrives if there is none.
    pub fn request_stacked(&self) -> Result<()> {
        Ok(send(&mut &self.socket, STACKED)?)
    }

    /// Ask for the latest single exposure.
    pub fn request_current(&self) -> Result<()> {
        Ok(send(&mut &self.socket, "get_current_img")?)
    }

    /// False once the telescope closes the stream; start a new one to resume.
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    /// An image is arriving or being handled. A raw stack takes about half a
    /// minute, so asking for more meanwhile would only build a queue.
    pub fn is_receiving(&self) -> bool {
        self.receiving.load(Ordering::Acquire)
    }

    /// Why the stream ended, if it did.
    pub fn error(&self) -> Option<String> {
        self.error.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

impl Drop for ImageStream {
    fn drop(&mut self) {
        drop(self.stop.take());
        let _ = send(&mut self.socket, "stop_streaming");
        let _ = self.socket.shutdown(Shutdown::Both);
        if let Some(reader) = self.reader.take() {
            // Dropped from inside the callback: a thread cannot join itself.
            if reader.thread().id() != thread::current().id() {
                let _ = reader.join();
            }
        }
    }
}

impl Seestar {
    /// See [`grab_image`].
    pub fn grab_image(&self, camera: Camera) -> Result<Frame> {
        grab_image(self.ip(), camera)
    }

    /// See [`ImageStream::start`].
    pub fn stream_images(
        &self,
        camera: Camera,
        on_frame: impl FnMut(Frame) + Send + 'static,
    ) -> Result<ImageStream> {
        ImageStream::start(self.ip(), camera, on_frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(kind: u8, w: u16, h: u16, payload: &[u8]) -> Vec<u8> {
        let mut p = vec![0u8; 80];
        p[..2].copy_from_slice(&MAGIC);
        p[4..6].copy_from_slice(&80u16.to_be_bytes());
        p[6..10].copy_from_slice(&(payload.len() as u32).to_be_bytes());
        p[13] = kind;
        p[16..18].copy_from_slice(&w.to_be_bytes());
        p[18..20].copy_from_slice(&h.to_be_bytes());
        p[28..30].copy_from_slice(&7u16.to_be_bytes());
        p.extend_from_slice(payload);
        p
    }

    #[test]
    fn resyncs_past_json_and_junk() {
        let mut data = b"{\"id\":2,\"code\":0}\r\n\x03\x03".to_vec();
        data.pop(); // leaves a lone 0x03 directly before the real magic
        data.extend(packet(1, 2, 1, &[1, 0, 2, 1]));
        let frame = read_frame(&mut data.as_slice()).unwrap();
        assert_eq!((frame.kind, frame.image_id), (FrameKind::Preview, 7));
        assert_eq!(frame.decode().unwrap().pixels, Pixels::Bayer16(vec![1, 258]));
    }

    #[test]
    fn debayer_patterns() {
        // One cell: 10 20 / 30 41, plus an odd column that is dropped.
        let raw =
            Image { width: 3, height: 2, pixels: Pixels::Bayer16(vec![10, 20, 0, 30, 41, 0]) };
        let rgb = |p: &str| raw.debayer(p).map(|i| (i.width, i.height, i.pixels));
        assert_eq!(rgb("RG"), Some((1, 1, Pixels::Rgb16(vec![10, 25, 41]))));
        assert_eq!(rgb("GR"), Some((1, 1, Pixels::Rgb16(vec![20, 25, 30]))));
        assert_eq!(rgb("GB"), Some((1, 1, Pixels::Rgb16(vec![30, 25, 20]))));
        assert_eq!(rgb("BG"), Some((1, 1, Pixels::Rgb16(vec![41, 25, 10]))));
        assert_eq!(rgb("??"), None);
    }

    #[test]
    fn truncated_and_oversized_frames_fail() {
        let mut p = packet(5, 1, 1, &[0; 6]);
        p.pop();
        assert!(read_frame(&mut p.as_slice()).is_err());
        let mut p = packet(5, 1, 1, &[]);
        p[6..10].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(matches!(read_frame(&mut p.as_slice()), Err(Error::Protocol(_))));
    }

    #[test]
    fn tells_a_jpeg_stack_from_a_jpeg_exposure() {
        for (kind, method, stacked) in [
            (4, "begin_streaming", false),
            (4, "get_current_img", false),
            (4, STACKED, true),
            (5, STACKED, true),
            (1, STACKED, false),
        ] {
            let mut p = packet(kind, 2, 1, b"abcd");
            p[15] = request_id(method);
            let frame = read_frame(&mut &p[..]).unwrap();
            assert_eq!(frame.is_stacked(), stacked, "{kind} {method}");
        }
    }

    #[test]
    fn reads_the_fits_files_of_exposures() {
        let pixels = vec![0, 1, 32767, 32768, 40000, 65535];
        let image = Image { width: 3, height: 2, pixels: Pixels::Bayer16(pixels) };
        let file = image.to_fits();
        assert_eq!(Image::from_fits(&file).unwrap(), image);
        assert!(Image::from_fits(&file[..2885]).is_err() && Image::from_fits(b"").is_err());
        let colour = Image { width: 1, height: 1, pixels: Pixels::Rgb16(vec![1, 2, 3]) };
        assert!(Image::from_fits(&colour.to_fits()).is_err());
    }

    #[test]
    fn decodes_zipped_stack() {
        let raw: Vec<u8> = (0..24).collect();
        let mut enc =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(&raw).unwrap();
        let mut zip = b"junkPK\x03\x04".to_vec();
        zip.extend([0u8; 22]);
        zip.extend([3, 0, 2, 0]);
        zip.extend(b"abcXY");
        zip.extend(enc.finish().unwrap());
        zip.extend(b"PK\x01\x02trailer");
        let frame = read_frame(&mut packet(5, 2, 2, &zip).as_slice()).unwrap();
        assert_eq!(frame.decode().unwrap().pixels, Pixels::Rgb16(to_u16(&raw)));
    }

    #[test]
    fn grab_falls_back_and_stream_delivers() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let (go_on, halfway) = mpsc::channel();
        let server = thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            assert!(line.contains("get_stacked_img"));
            for _ in 0..10 {
                (&s).write_all(&packet(0, 0, 0, &[])).unwrap();
            }
            line.clear();
            r.read_line(&mut line).unwrap();
            assert!(line.contains("get_current_img"));
            (&s).write_all(&packet(1, 1, 1, &[5, 0])).unwrap();

            let (s, _) = l.accept().unwrap();
            (&s).write_all(&packet(0, 0, 0, &[])).unwrap();
            let image = packet(5, 1, 1, &[0; 6]);
            (&s).write_all(&image[..83]).unwrap();
            halfway.recv().unwrap();
            (&s).write_all(&image[83..]).unwrap();
            let mut rest = String::new();
            BufReader::new(s).read_to_string(&mut rest).unwrap();
            rest
        });
        assert_eq!(grab(addr).unwrap().kind, FrameKind::Preview);
        let (tx, rx) = mpsc::channel();
        let stream = ImageStream::open(addr, move |f| tx.send(f.kind).unwrap()).unwrap();
        let wait_for = |receiving: bool| {
            let started = std::time::Instant::now();
            while stream.is_receiving() != receiving {
                assert!(started.elapsed() < Duration::from_secs(5));
                thread::sleep(Duration::from_millis(5));
            }
        };
        wait_for(true);
        go_on.send(()).unwrap();
        wait_for(false);
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), FrameKind::Stacked);
        assert!(stream.is_running());
        drop(stream);
        let sent = server.join().unwrap();
        assert!(sent.contains("begin_streaming") && sent.contains("stop_streaming"));
    }
}
