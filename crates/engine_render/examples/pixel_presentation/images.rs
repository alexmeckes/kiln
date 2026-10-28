//! Captured frames and the assertion helpers every pixel case reuses. The browser
//! check has the same helpers in `scripts/pixel-presentation/helpers.mjs`; keep the
//! two in step.
use std::collections::BTreeSet;

pub struct Image {
    pub width: u32,
    pub height: u32,
    /// Tightly packed top-left RGBA8.
    pub rgba: Vec<u8>,
}
impl Image {
    pub fn rgb(&self, x: u32, y: u32) -> [u8; 3] {
        let at = (y as usize * self.width as usize + x as usize) * 4;
        [self.rgba[at], self.rgba[at + 1], self.rgba[at + 2]]
    }
}

/// Every k×k block aligned at `origin` (the surface pixel of the visible image's top
/// left corner) is one colour. Blocks cut by the surface edge (a negative origin) and
/// the bars are checked too. Returns how many blocks were checked.
pub fn blocks_uniform(image: &Image, origin: [i32; 2], k: u32) -> Result<usize, String> {
    let k = i64::from(k);
    // The first pixel of a pixel's block, clamped into the image.
    let corner = |pixel: u32, origin: i32| {
        let block = (i64::from(pixel) - i64::from(origin)).div_euclid(k);
        ((i64::from(origin) + block * k).max(0)) as u32
    };
    for y in 0..image.height {
        let reference_y = corner(y, origin[1]);
        for x in 0..image.width {
            let reference_x = corner(x, origin[0]);
            let (colour, reference) = (image.rgb(x, y), image.rgb(reference_x, reference_y));
            if colour != reference {
                return Err(format!(
                    "pixel ({x}, {y}) is {colour:?} but its block starts at ({reference_x}, {reference_y}) with {reference:?}"
                ));
            }
        }
    }
    let blocks = |extent: u32, origin: i32| {
        let first = (0 - i64::from(origin)).div_euclid(k);
        let last = (i64::from(extent) - 1 - i64::from(origin)).div_euclid(k);
        (last - first + 1) as usize
    };
    Ok(blocks(image.width, origin[0]) * blocks(image.height, origin[1]))
}

/// Every pixel of `rect` (`[x, y, width, height]`) is exactly `rgb`.
pub fn bars_equal(image: &Image, rect: [u32; 4], rgb: [u8; 3]) -> Result<(), String> {
    if rect[0] + rect[2] > image.width || rect[1] + rect[3] > image.height {
        return Err(format!(
            "rect {rect:?} leaves the {}x{} image",
            image.width, image.height
        ));
    }
    for y in rect[1]..rect[1] + rect[3] {
        for x in rect[0]..rect[0] + rect[2] {
            if image.rgb(x, y) != rgb {
                return Err(format!(
                    "pixel ({x}, {y}) is {:?}, expected {rgb:?}",
                    image.rgb(x, y)
                ));
            }
        }
    }
    Ok(())
}

pub fn colour_set(image: &Image) -> BTreeSet<[u8; 3]> {
    let mut colours = BTreeSet::new();
    let mut previous = None;
    for y in 0..image.height {
        for x in 0..image.width {
            let colour = image.rgb(x, y);
            if previous != Some(colour) {
                colours.insert(colour);
                previous = Some(colour);
            }
        }
    }
    colours
}

/// The equal mix of two sRGB colours, blended in linear light (`linear`) or directly
/// on the encoded bytes. A translucent view over the surface must match the first.
pub fn mix_rgb(a: [u8; 3], b: [u8; 3], linear: bool) -> [u8; 3] {
    let decode = |byte: u8| {
        let c = f64::from(byte) / 255.;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let encode = |c: f64| {
        let c = c.clamp(0., 1.);
        let encoded = if c <= 0.0031308 {
            c * 12.92
        } else {
            1.055 * c.powf(1. / 2.4) - 0.055
        };
        (encoded * 255.).round() as u8
    };
    std::array::from_fn(|i| {
        if linear {
            encode((decode(a[i]) + decode(b[i])) / 2.)
        } else {
            (u16::from(a[i]) + u16::from(b[i])).div_ceil(2) as u8
        }
    })
}

/// The largest channel difference between two colours.
pub fn max_delta(a: [u8; 3], b: [u8; 3]) -> u8 {
    (0..3).map(|i| a[i].abs_diff(b[i])).max().unwrap_or(0)
}

#[allow(dead_code)]
const MAX_SHIFT: i32 = 8;
/// The integer translation `[dx, dy]` (within ±8 pixels) that turns `a` into `b`
/// (`b(x + dx, y + dy) == a(x, y)` over the overlap), or None. Smallest shift wins.
#[allow(dead_code)] // Shared with the pan-sweep cases of later packages; unit-tested below.
pub fn shift_between(a: &Image, b: &Image) -> Option<[i32; 2]> {
    if (a.width, a.height) != (b.width, b.height) {
        return None;
    }
    let mut shifts: Vec<[i32; 2]> = (-MAX_SHIFT..=MAX_SHIFT)
        .flat_map(|dy| (-MAX_SHIFT..=MAX_SHIFT).map(move |dx| [dx, dy]))
        .collect();
    shifts.sort_by_key(|[dx, dy]| (dx.abs() + dy.abs(), *dy, *dx));
    shifts.into_iter().find(|[dx, dy]| {
        let (w, h) = (a.width as i32, a.height as i32);
        let (x0, x1) = (0.max(-dx), w.min(w - dx));
        let (y0, y1) = (0.max(-dy), h.min(h - dy));
        // An overlap of less than half the image proves nothing.
        (x1 - x0) * 2 > w
            && (y1 - y0) * 2 > h
            && (y0..y1).all(|y| {
                (x0..x1)
                    .all(|x| a.rgb(x as u32, y as u32) == b.rgb((x + dx) as u32, (y + dy) as u32))
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: u32, height: u32, colour: impl Fn(u32, u32) -> [u8; 3]) -> Image {
        let mut rgba = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let [r, g, b] = colour(x, y);
                rgba.extend([r, g, b, 255]);
            }
        }
        Image {
            width,
            height,
            rgba,
        }
    }

    #[test]
    fn blocks_follow_the_origin_including_negative_origins() {
        // 2x2 blocks starting at x = -1: columns {-1,0}, {1,2}, {3,4}.
        let aligned = image(5, 2, |x, _| [(x as i32 + 1).div_euclid(2) as u8, 0, 0]);
        assert_eq!(blocks_uniform(&aligned, [-1, 0], 2), Ok(3));
        assert!(blocks_uniform(&aligned, [0, 0], 2).is_err());
        let rows = image(2, 4, |_, y| [(y / 2) as u8, 0, 0]);
        assert_eq!(blocks_uniform(&rows, [0, 0], 2), Ok(2));
        assert!(blocks_uniform(&rows, [0, 1], 2).is_err());
    }

    #[test]
    fn bars_and_colour_sets() {
        let split = image(4, 2, |x, _| if x < 2 { [1, 2, 3] } else { [9, 9, 9] });
        assert!(bars_equal(&split, [0, 0, 2, 2], [1, 2, 3]).is_ok());
        assert!(bars_equal(&split, [1, 0, 2, 2], [1, 2, 3]).is_err());
        assert!(bars_equal(&split, [3, 0, 2, 1], [9, 9, 9]).is_err());
        assert_eq!(colour_set(&split).len(), 2);
    }

    #[test]
    fn mixes_blend_in_linear_light_or_encoded_space() {
        // Half of white and black is 188 in linear light, 128 on the encoded bytes.
        assert_eq!(mix_rgb([255; 3], [0; 3], true), [188; 3]);
        assert_eq!(mix_rgb([255; 3], [0; 3], false), [128; 3]);
        assert_eq!(mix_rgb([10, 20, 30], [10, 20, 30], true), [10, 20, 30]);
        assert_eq!(max_delta([1, 9, 3], [4, 7, 3]), 3);
    }

    #[test]
    fn shifts_are_found_within_the_search_window() {
        let pattern = |x: u32, y: u32| [(x * 7 + y * 13 % 251) as u8, (x ^ y) as u8, 0];
        let a = image(32, 24, pattern);
        let b = image(32, 24, |x, y| {
            pattern(
                (x as i32 - 3).rem_euclid(32) as u32,
                (y as i32 + 2).rem_euclid(24) as u32,
            )
        });
        assert_eq!(shift_between(&a, &a), Some([0, 0]));
        assert_eq!(shift_between(&a, &b), Some([3, -2]));
        let unrelated = image(32, 24, |x, y| [(x * y) as u8, 1, 1]);
        assert_eq!(shift_between(&a, &unrelated), None);
    }
}
