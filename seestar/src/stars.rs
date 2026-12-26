//! How large the stars in an exposure are and how many there are, to notice poor
//! tracking or focus, and clouds.
//! Not part of seestarpy.

use crate::stream::{Image, Pixels};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StarSize {
    /// Half-flux diameter in sensor pixels, the median of the stars measured:
    /// twice the mean distance of a star's light from its centre.
    pub pixels: f64,
    /// Number of stars measured, at most the brightest 200.
    pub stars: usize,
}

/// What one exposure tells about the conditions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measurement {
    /// `None` with too few stars, as under clouds.
    pub stars: Option<StarSize>,
    /// All stars that stand out from the noise, also if too few for their size.
    /// `None` if they were not counted.
    pub count: Option<usize>,
    /// The mean value of all pixels, mostly the brightness of the sky.
    pub luminance: f64,
}

/// Measure a raw exposure. `None` for other images.
pub fn measure_exposure(image: &Image) -> Option<Measurement> {
    let Pixels::Bayer16(raw) = &image.pixels else { return None };
    let sum: u64 = raw.iter().map(|&v| v as u64).sum();
    let luminance = sum as f64 / raw.len().max(1) as f64;
    let sizes = star_sizes(image);
    let count = sizes.as_ref().map(Vec::len);
    Some(Measurement { stars: sizes.and_then(typical), count, luminance })
}

/// Light is added up within this distance, and the sky taken from around it.
const APERTURE: usize = 12;
const SKY: usize = 18;
const TILE: usize = 64;
/// Fewer stars than this are not a reliable measure.
const FEWEST: usize = 8;
const MOST: usize = 200;

/// Measure a raw exposure. `None` for other images and with too few stars, as
/// under clouds. A stretched image would not do: it swells the stars.
pub fn star_size(image: &Image) -> Option<StarSize> {
    star_sizes(image).and_then(typical)
}

/// The size of the brightest stars: faint ones are measured less well.
fn typical(mut sizes: Vec<f32>) -> Option<StarSize> {
    sizes.truncate(MOST);
    let stars = sizes.len();
    let pixels = median(&mut sizes).filter(|_| stars >= FEWEST)? as f64;
    Some(StarSize { pixels, stars })
}

/// The size of every star, the brightest first.
fn star_sizes(image: &Image) -> Option<Vec<f32>> {
    let Pixels::Bayer16(raw) = &image.pixels else { return None };
    let (w, h) = (image.width, image.height);
    if w < 4 * SKY || h < 4 * SKY || raw.len() < w * h {
        return None;
    }
    // Every sum of 2x2 pixels has the same mix of colours.
    let mut sums = vec![0f32; w * h];
    for y in 0..h - 1 {
        for x in 0..w - 1 {
            let i = y * w + x;
            let four = [raw[i], raw[i + 1], raw[i + w], raw[i + w + 1]];
            sums[i] = four.iter().map(|&v| v as f32).sum();
        }
    }

    let (columns, rows) = (w.div_ceil(TILE), h.div_ceil(TILE));
    let mut sky = Vec::with_capacity(columns * rows);
    let mut noise = Vec::new();
    for ty in 0..rows {
        for tx in 0..columns {
            let ys = (ty * TILE..((ty + 1) * TILE).min(h - 1)).step_by(3);
            let mut sample: Vec<f32> = ys
                .flat_map(|y| {
                    let xs = (tx * TILE..((tx + 1) * TILE).min(w - 1)).step_by(3);
                    xs.map(move |x| y * w + x)
                })
                .map(|i| sums[i])
                .collect();
            let level = median(&mut sample).unwrap_or(f32::MAX);
            noise.extend(sample.iter().map(|v| (v - level).abs()));
            sky.push(level);
        }
    }
    let noise = median(&mut noise)? * 1.4826;
    let clipped = *raw.iter().max()? as f32 * 0.9;

    let mut peaks = Vec::new();
    for y in SKY..h - SKY - 1 {
        for x in SKY..w - SKY - 1 {
            let i = y * w + x;
            let v = sums[i];
            if v - sky[y / TILE * columns + x / TILE] <= 10.0 * noise.max(1.0) {
                continue;
            }
            let before = [i - w - 1, i - w, i - w + 1, i - 1];
            let after = [i + 1, i + w - 1, i + w, i + w + 1];
            if before.iter().all(|&n| sums[n] < v) && after.iter().all(|&n| sums[n] <= v) {
                peaks.push((v, x, y));
            }
        }
    }
    peaks.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    let measured = peaks.iter().filter_map(|&(_, x, y)| measure(raw, &sums, w, x, y, clipped));
    Some(measured.collect())
}

fn measure(raw: &[u16], sums: &[f32], w: usize, x: usize, y: usize, clipped: f32) -> Option<f32> {
    let around =
        move |r: usize| (y - r..=y + r).flat_map(move |py| (x - r..=x + r).map(move |px| (px, py)));
    let distance = |px: usize, py: usize, cx: f32, cy: f32| (px as f32 - cx).hypot(py as f32 - cy);
    let (cx, cy) = (x as f32, y as f32);
    let peak = sums[y * w + x];
    let mut ring = Vec::new();
    let mut brightest = 0f32;
    for (px, py) in around(SKY) {
        let i = py * w + px;
        let d = distance(px, py, cx, cy);
        if sums[i] > peak {
            return None; // in the light of a brighter star
        }
        if d > (APERTURE + 2) as f32 && d <= SKY as f32 {
            ring.push(sums[i]);
        } else if d <= APERTURE as f32 {
            brightest = brightest.max(raw[i] as f32);
        }
    }
    if brightest >= clipped {
        return None; // its middle is cut off
    }
    let sky = median(&mut ring)?;
    let inside = |cx: f32, cy: f32| {
        around(APERTURE + 1).filter_map(move |(px, py)| {
            let d = distance(px, py, cx, cy);
            (d <= APERTURE as f32).then(|| (px as f32, py as f32, d, sums[py * w + px] - sky))
        })
    };
    // The centre from the core only, where noise and neighbours matter less.
    let (mut sx, mut sy, mut core) = (0.0, 0.0, 0.0);
    for (px, py, _, v) in inside(cx, cy).filter(|p| p.2 <= 5.0) {
        (sx, sy, core) = (sx + px * v, sy + py * v, core + v);
    }
    if core <= 0.0 {
        return None;
    }
    let (mut light, mut spread) = (0.0, 0.0);
    for (_, _, d, v) in
        inside(cx + (sx / core - cx).clamp(-1.0, 1.0), cy + (sy / core - cy).clamp(-1.0, 1.0))
    {
        (light, spread) = (light + v, spread + v * d);
    }
    // A hot pixel has all its light in one place. A pixel counts in 4 sums.
    if light <= 0.0 || spread <= 0.0 || (brightest * 4.0 - sky) / light > 0.5 {
        return None;
    }
    let diameter = 2.0 * spread / light;
    // Without the blur of the 2x2 sums: 1/4 of a square pixel each way.
    Some((diameter * diameter - 0.25 * 2.507 * 2.507).max(0.0).sqrt())
}

fn median(v: &mut [f32]) -> Option<f32> {
    let mid = v.len() / 2;
    (!v.is_empty()).then(|| *v.select_nth_unstable_by(mid, f32::total_cmp).1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stars of a Gaussian shape, stretched along x by `trail`, on noisy sky.
    fn exposure(stars: usize, sigma: f64, trail: f64) -> Image {
        let (w, h) = (640, 480);
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut random = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        // Red and blue catch less light than green, of the sky as of stars.
        let gain = |i: usize| [[1.0, 0.6], [0.7, 1.0]][i / w % 2][i % w % 2];
        let mut light = vec![1000.0; w * h];
        for n in 0..stars {
            let at = |random: &mut dyn FnMut() -> f64, i: usize| i as f64 * 50.0 + 40.0 + random();
            let (cx, cy) = (at(&mut random, n % 11), at(&mut random, n / 11));
            let peak = 3000.0 + 20_000.0 * random();
            for (i, v) in light.iter_mut().enumerate() {
                let (dx, dy) =
                    (((i % w) as f64 - cx) / (sigma * trail), ((i / w) as f64 - cy) / sigma);
                *v += peak * (-(dx * dx + dy * dy) / 2.0).exp();
            }
        }
        let mut pixels: Vec<u16> = light
            .iter()
            .enumerate()
            .map(|(i, v)| (v * gain(i) + 60.0 * (random() + random() - 1.0)) as u16)
            .collect();
        for _ in 0..60 {
            pixels[(random() * (w * h) as f64) as usize] = 40_000; // hot
        }
        Image { width: w, height: h, pixels: Pixels::Bayer16(pixels) }
    }

    #[test]
    fn measures_stars_and_not_hot_pixels() {
        for sigma in [0.9, 1.5, 2.5, 3.5] {
            let size = star_size(&exposure(77, sigma, 1.0)).unwrap();
            let expected = 2.507 * sigma;
            assert!((size.pixels - expected).abs() < 0.08 * expected, "{sigma}: {size:?}");
            assert!(size.stars > 40, "{size:?}");
        }
        let trailed = star_size(&exposure(77, 1.5, 2.0)).unwrap();
        assert!(trailed.pixels > 5.0, "{trailed:?}");
    }

    #[test]
    fn counts_all_stars() {
        // Four exposures next to one another have more stars than the size needs.
        let one = exposure(77, 1.5, 1.0);
        let Pixels::Bayer16(raw) = &one.pixels else { unreachable!() };
        let wide = raw.chunks(one.width).flat_map(|row| row.repeat(4)).collect();
        let four =
            Image { width: 4 * one.width, height: one.height, pixels: Pixels::Bayer16(wide) };
        let [one, four] = [one, four].map(|i| measure_exposure(&i).unwrap());
        let count = one.count.unwrap();
        assert!((60..=77).contains(&count), "{one:?}");
        assert!(four.count.unwrap().abs_diff(4 * count) < 12, "{four:?}");
        assert_eq!(four.stars.unwrap().stars, MOST);
        let few = measure_exposure(&exposure(5, 1.5, 1.0)).unwrap();
        assert!(few.stars.is_none() && (3..=5).contains(&few.count.unwrap()), "{few:?}");
    }

    #[test]
    fn says_nothing_without_enough_stars() {
        assert_eq!(star_size(&exposure(0, 1.5, 1.0)), None);
        assert_eq!(star_size(&exposure(5, 1.5, 1.0)), None);
        let blank = |pixels| Image { width: 100, height: 100, pixels };
        assert_eq!(star_size(&blank(Pixels::Bayer16(vec![0; 10_000]))), None);
        assert_eq!(star_size(&blank(Pixels::Rgb8(vec![9; 30_000]))), None);
        let cloudy = measure_exposure(&blank(Pixels::Bayer16([100, 300].repeat(5000))));
        assert_eq!(cloudy, Some(Measurement { stars: None, count: Some(0), luminance: 200.0 }));
        assert_eq!(measure_exposure(&blank(Pixels::Rgb8(vec![9; 30_000]))), None);
    }
}
