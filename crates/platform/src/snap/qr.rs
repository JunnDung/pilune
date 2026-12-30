//! Đọc mã QR trên ảnh BGRA nhân sẵn alpha, không mở liên kết tại đây.
use std::io::{Read, Write};
use std::os::windows::{io::AsRawHandle, process::CommandExt};
use std::process::{Command, Stdio};
use std::sync::Arc;
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CREATE_NO_WINDOW, WaitForSingleObject};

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

pub const WORKER_ARG: &str = "--scan-qr";
const MAX_REPLY: u64 = 4 * 1024 * 1024;
type Detection = (String, [(f32, f32); 4]);

fn byte_len(w: u32, h: u32) -> Option<usize> {
    let pixels = u64::from(w) * u64::from(h);
    (1..=128 * 1024 * 1024).contains(&pixels).then(|| pixels as usize * 4)
}

pub fn run_worker() -> std::io::Result<()> {
    let mut input = std::io::stdin().lock();
    let mut header = [0; 4];
    input.read_exact(&mut header)?;
    let w = u32::from_le_bytes(header);
    input.read_exact(&mut header)?;
    let h = u32::from_le_bytes(header);
    let len = byte_len(w, h).ok_or(std::io::ErrorKind::InvalidData)?;
    let mut px = vec![0; len];
    input.read_exact(&mut px)?;
    let hits: Vec<Detection> = scan_qr(&Bitmap { w, h, px }).into_iter()
        .map(|hit| (hit.text, hit.quad)).collect();
    let mut output = std::io::stdout().lock();
    serde_json::to_writer(&mut output, &hits)?;
    output.flush()
}

/// A decoder panic aborts release builds. Keep both decoding and the image in a short-lived worker.
pub fn scan_isolated(bmp: Arc<Bitmap>) -> Option<Vec<QrHit>> {
    let mut command = Command::new(std::env::current_exe().ok()?);
    command.arg(WORKER_ARG).env_remove("PILUNE_GUARD_PID").creation_flags(CREATE_NO_WINDOW.0);
    exchange(&mut command, bmp, 5000)
}

fn exchange(command: &mut Command, bmp: Arc<Bitmap>, timeout: u32) -> Option<Vec<QrHit>> {
    let len = byte_len(bmp.w, bmp.h)?;
    if bmp.px.len() != len { return None; }
    let (w, h) = (bmp.w as f32, bmp.h as f32);
    let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
        .spawn().ok()?;
    let mut input = child.stdin.take()?;
    let output = child.stdout.take()?;
    // Drain concurrently so the deadline also covers full or stalled pipes.
    let reply = std::thread::scope(|scope| {
        let io = std::thread::Builder::new().spawn_scoped(scope, move || {
            input.write_all(&bmp.w.to_le_bytes()).ok()?;
            input.write_all(&bmp.h.to_le_bytes()).ok()?;
            input.write_all(&bmp.px).ok()?;
            drop(bmp);
            drop(input);
            let mut bytes = Vec::new();
            output.take(MAX_REPLY + 1).read_to_end(&mut bytes).ok()?;
            (bytes.len() as u64 <= MAX_REPLY).then_some(bytes)
        });
        // SAFETY: The child owns this handle until after the wait.
        if io.is_err() || unsafe { WaitForSingleObject(HANDLE(child.as_raw_handle()), timeout) } != WAIT_OBJECT_0 {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        if !child.wait().ok()?.success() { return None; }
        io.ok()?.join().ok()?
    })?;
    let mut hits = Vec::new();
    for (text, quad) in serde_json::from_slice::<Vec<Detection>>(&reply).ok()? {
        if !quad.iter().all(|&(x, y)| (0.0..=w).contains(&x) && (0.0..=h).contains(&y)) {
            return None;
        }
        if hits.len() >= 1024 { return None; }
        add_hit(&mut hits, text, quad);
    }
    Some(hits)
}

fn scan_qr(bmp: &Bitmap) -> Vec<QrHit> {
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

    #[test]
    fn thin_images_and_partial_finders_do_not_break_detection() {
        for (w, h) in [(1, 1), (1, 32000), (32000, 1), (91, 85)] {
            let mut bmp = scene(w, h, &[]);
            for (i, pixel) in bmp.px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                if MATRIX[i / w / 4 % 7].as_bytes()[i % w / 4 % 7] == b'1' {
                    pixel[..3].fill(0);
                }
            }
            assert!(scan_qr(&bmp).is_empty());
        }
    }

    #[test]
    fn stalled_reader_is_terminated_even_when_the_input_pipe_is_full() {
        if std::env::var_os("PILUNE_QR_STALL").is_some() {
            std::thread::sleep(std::time::Duration::from_secs(30));
            return;
        }
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.arg("stalled_reader_is_terminated").env("PILUNE_QR_STALL", "1");
        let start = std::time::Instant::now();
        assert!(exchange(&mut command, Arc::new(scene(800, 600, &[])), 250).is_none());
        assert!(start.elapsed().as_secs() < 5);
    }
}
