//! Đọc mã QR trên ảnh BGRA nhân sẵn alpha, không mở liên kết tại đây.
use pilune_core::data::{Bitmap, Rect};
use pilune_core::snap::rect_intersect;

#[derive(Debug, Clone)]
pub struct QrHit {
    pub text: String,
    pub quad: [(f32, f32); 4],
    pub rect: Rect,
}

fn add_hit(hits: &mut Vec<QrHit>, text: String, quad: [(f32, f32); 4]) {
    let mut bounds = quad.iter().copied();
    let (x, y) = bounds.next().unwrap();
    let (mut left, mut top, mut right, mut bottom) = (x, y, x, y);
    for (x, y) in bounds {
        left = left.min(x);
        top = top.min(y);
        right = right.max(x);
        bottom = bottom.max(y);
    }
    let (x, y) = (left.floor() as i32, top.floor() as i32);
    let rect = Rect { x, y, w: right.ceil() as i32 - x, h: bottom.ceil() as i32 - y };
    if rect.w > 0 && rect.h > 0
        && !hits.iter().any(|hit| hit.text == text && rect_intersect(hit.rect, rect).is_some())
    {
        hits.push(QrHit { text, quad, rect });
    }
}

pub fn scan_qr(bmp: &Bitmap) -> Vec<QrHit> {
    const LIMIT: u32 = 2600;
    if bmp.w.min(bmp.h) == 0 || bmp.w.max(bmp.h) > i32::MAX as u32
        || u64::from(bmp.w) * u64::from(bmp.h) > (bmp.px.len() / 4) as u64
    {
        return Vec::new();
    }
    let small = (bmp.w.max(bmp.h) > LIMIT).then(|| bmp.shrunk(LIMIT));
    let src = small.as_ref().map_or(bmp, |pic| pic.0.as_ref());
    let (w, h) = (src.w as usize, src.h as usize);
    // Chừa nền trắng cho mã bị cắt sát cạnh. Trộn cả pixel trong suốt lên nền trắng.
    let pad = (w.min(h) / 12).clamp(12, 128);
    let mut image = rqrr::PreparedImage::prepare_from_greyscale(w + 2 * pad, h + 2 * pad, |x, y| {
        if x < pad || y < pad || x >= w + pad || y >= h + pad {
            return 255;
        }
        let i = ((y - pad) * w + (x - pad)) * 4;
        let p = &src.px[i..i + 4];
        let luma = (29 * u16::from(p[0]) + 150 * u16::from(p[1]) + 77 * u16::from(p[2])) >> 8;
        (luma as u8).saturating_add(255 - p[3])
    });
    let mut hits = Vec::new();
    for grid in image.detect_grids() {
        let Ok((_, text)) = grid.decode() else { continue };
        let quad = grid.bounds.map(|p| (
            (p.x - pad as i32).clamp(0, w as i32) as f32 * bmp.w as f32 / w as f32,
            (p.y - pad as i32).clamp(0, h as i32) as f32 * bmp.h as f32 / h as f32,
        ));
        add_hit(&mut hits, text, quad);
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    // QR phiên bản 1-L, chế độ byte, nội dung https://pilune.io
    const MATRIX: [&str; 21] = [
        "111111101101001111111",
        "100000101101001000001",
        "101110100011001011101",
        "101110100011101011101",
        "101110101001001011101",
        "100000101110001000001",
        "111111101010101111111",
        "000000001001000000000",
        "111001101110111110011",
        "101101001100111011011",
        "010111111110100111101",
        "011001011010110111000",
        "001111100110000000010",
        "000000001010100011001",
        "111111100110111111101",
        "100000101011010011010",
        "101110100010110100011",
        "101110100011101110010",
        "101110101110101111111",
        "100000101000010111000",
        "111111101010010110001",
    ];

    fn scene(w: usize, h: usize, offsets: &[usize]) -> Bitmap {
        let mut px = vec![255; w * h * 4];
        for &left in offsets {
            for y in 0..168 {
                for x in 0..168 {
                    if MATRIX[y / 8].as_bytes()[x / 8] == b'1' {
                        let i = ((y + (h - 168) / 2) * w + left + x) * 4;
                        px[i..i + 3].fill(0);
                    }
                }
            }
        }
        Bitmap { w: w as u32, h: h as u32, px }
    }

    #[test]
    fn decodes_tightly_cropped_and_separate_identical_codes() {
        let hits = scan_qr(&scene(168, 168, &[0]));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].text, "https://pilune.io");
        assert!(hits[0].rect.x <= 3 && hits[0].rect.w >= 160);
        let mut hits = scan_qr(&scene(520, 260, &[32, 300]));
        assert_eq!(hits.len(), 2);
        let mut duplicate = hits[0].clone();
        duplicate.quad[0].0 += 1.0;
        add_hit(&mut hits, duplicate.text, duplicate.quad);
        assert_eq!(hits.len(), 2);
    }

    #[test]
    fn restores_original_pixels_after_shrinking() {
        let hits = scan_qr(&scene(5200, 480, &[4300]));
        assert_eq!(hits.len(), 1);
        let r = hits[0].rect;
        assert!((r.x - 4300).abs() < 8 && (r.y - 156).abs() < 8, "{r:?}");
        assert!((r.w - 168).abs() < 18 && (r.h - 168).abs() < 18, "{r:?}");
    }

    #[test]
    fn ignores_blank_and_invalid_images() {
        assert!(scan_qr(&scene(200, 200, &[])).is_empty());
        assert!(scan_qr(&scene(0, 0, &[])).is_empty());
        assert!(scan_qr(&Bitmap { w: u32::MAX, h: u32::MAX, px: vec![] }).is_empty());
    }
}
