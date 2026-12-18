//! A 5x7 bitmap font, rasterized into small RGBA glyph textures with a dark outline so the text
//! reads over any scene. Each glyph becomes its own runtime texture (see `bodycam.rs`).

use alloc::vec::Vec;

/// Glyph rows, top to bottom; the low five bits are the pixels, bit 4 leftmost.
const fn g(rows: [u8; 7]) -> [u8; 7] {
    rows
}

/// Every character the font can draw (lower case is drawn as upper case).
#[cfg(test)]
pub const CHARSET: &str = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ.:%/-+()|<>=_,!?#";

pub fn glyph(c: char) -> Option<[u8; 7]> {
    Some(match c.to_ascii_uppercase() {
        '0' => g([0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110]),
        '1' => g([0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110]),
        '2' => g([0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111]),
        '3' => g([0b11111, 0b00010, 0b00100, 0b00010, 0b00001, 0b10001, 0b01110]),
        '4' => g([0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010]),
        '5' => g([0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110]),
        '6' => g([0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110]),
        '7' => g([0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000]),
        '8' => g([0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110]),
        '9' => g([0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100]),
        'A' => g([0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001]),
        'B' => g([0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110]),
        'C' => g([0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110]),
        'D' => g([0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100]),
        'E' => g([0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111]),
        'F' => g([0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000]),
        'G' => g([0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111]),
        'H' => g([0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001]),
        'I' => g([0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110]),
        'J' => g([0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100]),
        'K' => g([0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001]),
        'L' => g([0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111]),
        'M' => g([0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001]),
        'N' => g([0b10001, 0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001]),
        'O' => g([0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110]),
        'P' => g([0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000]),
        'Q' => g([0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101]),
        'R' => g([0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001]),
        'S' => g([0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110]),
        'T' => g([0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100]),
        'U' => g([0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110]),
        'V' => g([0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100]),
        'W' => g([0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b10101, 0b01010]),
        'X' => g([0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001]),
        'Y' => g([0b10001, 0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100]),
        'Z' => g([0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111]),
        '.' => g([0, 0, 0, 0, 0, 0b01100, 0b01100]),
        ':' => g([0, 0b01100, 0b01100, 0, 0b01100, 0b01100, 0]),
        '%' => g([0b11000, 0b11001, 0b00010, 0b00100, 0b01000, 0b10011, 0b00011]),
        '/' => g([0, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0]),
        '-' => g([0, 0, 0, 0b11111, 0, 0, 0]),
        '+' => g([0, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0]),
        '(' => g([0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010]),
        ')' => g([0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000]),
        '|' => g([0b00100; 7]),
        '<' => g([0b00010, 0b00100, 0b01000, 0b10000, 0b01000, 0b00100, 0b00010]),
        '>' => g([0b01000, 0b00100, 0b00010, 0b00001, 0b00010, 0b00100, 0b01000]),
        '=' => g([0, 0, 0b11111, 0, 0b11111, 0, 0]),
        '_' => g([0, 0, 0, 0, 0, 0, 0b11111]),
        ',' => g([0, 0, 0, 0, 0b01100, 0b00100, 0b01000]),
        '!' => g([0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0, 0b00100]),
        '?' => g([0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0, 0b00100]),
        '#' => g([0b01010, 0b01010, 0b11111, 0b01010, 0b11111, 0b01010, 0b01010]),
        _ => return None,
    })
}

/// Glyph cell with a one-pixel outline border all round.
pub const CELL_W: usize = 7;
pub const CELL_H: usize = 9;
/// Each cell pixel becomes UPSCALE x UPSCALE texels, so the UI's filtering keeps edges crisp.
pub const UPSCALE: usize = 4;
pub const TEX_W: u32 = (CELL_W * UPSCALE) as u32;
pub const TEX_H: u32 = (CELL_H * UPSCALE) as u32;

fn lit(rows: &[u8; 7], x: isize, y: isize) -> bool {
    if !(0..5).contains(&x) || !(0..7).contains(&y) {
        return false;
    }
    rows[y as usize] & (1 << (4 - x)) != 0
}

/// RGBA texels (`TEX_W * TEX_H * 4`) of `c` drawn in `rgb` with a dark outline, or `None` for a
/// character the font lacks.
pub fn rasterize(c: char, rgb: [u8; 3]) -> Option<Vec<u8>> {
    let rows = glyph(c)?;
    let mut cell = [[0u8; CELL_W]; CELL_H]; // 0 clear, 1 outline, 2 ink
    for (cy, row) in cell.iter_mut().enumerate() {
        for (cx, px) in row.iter_mut().enumerate() {
            let (x, y) = (cx as isize - 1, cy as isize - 1);
            if lit(&rows, x, y) {
                *px = 2;
            } else if (-1..=1).any(|dy| (-1..=1).any(|dx| lit(&rows, x + dx, y + dy))) {
                *px = 1;
            }
        }
    }
    let mut out = Vec::with_capacity((TEX_W * TEX_H * 4) as usize);
    for ty in 0..TEX_H as usize {
        for tx in 0..TEX_W as usize {
            let px = match cell[ty / UPSCALE][tx / UPSCALE] {
                2 => [rgb[0], rgb[1], rgb[2], 255],
                1 => [0, 0, 0, 200],
                _ => [0, 0, 0, 0],
            };
            out.extend_from_slice(&px);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_char_in_the_set_has_a_glyph() {
        for c in CHARSET.chars() {
            assert!(glyph(c).is_some(), "{c}");
            assert!(glyph(c).unwrap().iter().all(|r| *r < 32), "{c} wider than 5");
        }
        assert!(glyph('a').is_some());
        assert!(glyph('~').is_none());
    }

    #[test]
    fn raster_size_and_outline() {
        let t = rasterize('1', [255, 255, 255]).unwrap();
        assert_eq!(t.len(), (TEX_W * TEX_H * 4) as usize);
        // Top-left texel is outside every glyph's outline for '1'.
        assert_eq!(&t[0..4], &[0, 0, 0, 0]);
        // Some ink and some outline exist.
        assert!(t.chunks(4).any(|p| p == [255, 255, 255, 255]));
        assert!(t.chunks(4).any(|p| p == [0, 0, 0, 200]));
    }
}
