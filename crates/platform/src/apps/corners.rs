//! Native clips expose the desktop or other windows. Only the monitor corners get a black mask.
//! Never replace an application's own region, or restore over a newer custom shape.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use pilune_core::color::{BLACK, Color};
use pilune_core::data::CornerEdge as Edge;
use pilune_core::data::{CornerCoverage, Rect, WindowCorner, WindowId};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_COLOR_DEFAULT, DWMWA_COLOR_NONE, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CombineRgn, CreateCompatibleBitmap, CreateCompatibleDC, CreateRectRgn, DeleteDC,
    DeleteObject, EqualRgn, GetDC, GetPixel, GetRgnBox, GetWindowRgn, SRCCOPY, SelectObject,
    HRGN, RGN_ERROR, RGN_OR, ReleaseDC, SetRectRgn, SetWindowRgn,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GUI_INMOVESIZE, GUITHREADINFO, GWL_STYLE, GetGUIThreadInfo, GetPropW, GetWindowLongW,
    GetWindowRect, GetWindowThreadProcessId, IsHungAppWindow, IsIconic, IsWindowArranged, IsWindowVisible, IsZoomed,
    GA_ROOT, GetAncestor, RemovePropW, SetPropW, WS_THICKFRAME, WindowFromPoint,
};
use windows::core::{BOOL, PCWSTR, w};

const OWNER: PCWSTR = w!("Pilune.BottomCorners");
const SHAPE: PCWSTR = w!("Pilune.CornerShape");
const SNAP_BORDER: PCWSTR = w!("Pilune.SnapBorder");

#[derive(Clone, Copy, PartialEq)]
pub struct Target {
    pub id: WindowId,
    pub screen: Rect,
    pub edge: Edge,
    pub reserved: i32,
    pub radius: i32,
    pub all_corners: bool,
}

#[derive(Clone, Default, PartialEq)]
pub struct Layout {
    pub windows: Vec<Target>,
    screen_edges: Vec<WindowCorner>,
}

impl Layout {
    // Keep these pinned to the physical monitor even when windows move or minimize.
    pub fn add_screen(&mut self, screen: Rect, bar: Edge, radius: i32) {
        let edge = match bar { Edge::Top => Edge::Bottom, Edge::Bottom => Edge::Top };
        self.screen_edges.extend([false, true].map(|right| WindowCorner {
            window: 0, frame: screen, edge, right, radius, background: BLACK, coverage: CornerCoverage::Screen,
        }));
    }
}

#[derive(Default)]
pub struct Masks {
    targets: Layout,
    worker: Option<(Sender<Layout>, JoinHandle<()>)>,
}

impl Masks {
    pub fn update(&mut self, targets: Layout, emit: impl Fn(Vec<WindowCorner>) + Send + 'static) {
        if self.targets == targets { return; }
        if self.worker.is_none() {
            let (tx, rx) = mpsc::channel();
            let Ok(handle) = thread::Builder::new().name("window-corners".into()).spawn(move || watch(rx, emit)) else { return };
            self.worker = Some((tx, handle));
        }
        if let Some((tx, _)) = &self.worker {
            self.targets = targets;
            let _ = tx.send(self.targets.clone());
        }
    }
}

impl Drop for Masks {
    fn drop(&mut self) {
        if let Some((tx, worker)) = self.worker.take() {
            drop(tx);
            let _ = worker.join();
        }
    }
}

fn watch(rx: Receiver<Layout>, emit: impl Fn(Vec<WindowCorner>)) {
    let mut targets = Layout::default();
    let mut active = HashMap::new();
    let mut last = Vec::new();
    let mut sampled = Instant::now();
    let mut delay = Duration::from_secs(60);
    loop {
        match rx.recv_timeout(delay) {
            Ok(next) => targets = rx.try_iter().last().unwrap_or(next),
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        let mut gui = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        // SAFETY: Read the foreground thread's move and resize state.
        let moving = unsafe { GetGUIThreadInfo(0, &mut gui).is_ok() && gui.flags.contains(GUI_INMOVESIZE) };
        let mut next = HashMap::new();
        let mut edges = targets.screen_edges.clone();
        let mut settling = false;
        let refresh = sampled.elapsed() >= Duration::from_millis(250);
        if refresh { sampled = Instant::now(); }
        for &target in &targets.windows {
            let hwnd = HWND(target.id as _);
            let Some((shape, frame)) = target.shape() else { continue };
            // SAFETY: This only queries the tracked window's current snap state.
            let snapped = unsafe { IsWindowArranged(hwnd).as_bool() };
            let dragging = moving && gui.hwndMoveSize == hwnd;
            // Some Qt windows rebuild their non-client surface on activation.
            let state = (shape, frame, snapped, dragging, gui.hwndActive == hwnd);
            let previous = active.get(&target.id).filter(|(old, _)| *old == state);
            let stable = previous.is_some();
            let mut retried = previous.is_some_and(|&(_, retried)| retried);
            let Some(clip) = apply(hwnd, shape, stable.then_some(shape)) else { continue };
            // Some clients rebuild their frame after snap has settled. Retry
            // once per placement, without fighting a persistent custom region.
            if clip == Clip::Reset && !dragging && !retried {
                retried = true;
                if apply(hwnd, shape, None).is_none() { continue; }
                settling = true;
                next.insert(target.id, (state, retried));
                continue;
            }
            sync_snap_border(hwnd, target.inset(frame).abs() <= 2 || snapped);
            next.insert(target.id, (state, retried));
            // Screen-space patches cannot follow the native window synchronously.
            // Keep the real cutout during a drag and sample only after it settles.
            if dragging { continue; }
            if !stable {
                settling = true;
                continue;
            }
            for side in [Some(target.edge), target.opposite()].into_iter().flatten() {
                for right in [false, true] {
                    if let Some(edge) = corner(frame, right, target, side, &last, refresh, clip) {
                        edges.push(edge);
                    }
                }
            }
        }
        if edges != last {
            emit(edges.clone());
            last = edges;
        }
        for &id in active.keys().filter(|id| !next.contains_key(*id)) { clear(HWND(id as _), std::process::id()); }
        active = next;
        delay = Duration::from_millis(if targets.windows.is_empty() { 60_000 } else if moving || settling { 16 } else { 100 });
    }
    for id in active.into_keys() { clear(HWND(id as _), std::process::id()); }
}

// Zero is the outermost visible pixel. Negative offsets point towards the bar.
fn row(edge: Edge, frame: Rect, offset: i32) -> i32 {
    match edge {
        Edge::Top => frame.y + offset,
        Edge::Bottom => frame.y + frame.h - 1 - offset,
    }
}

fn coverage(rim: Color, inside: Color, border: Color, client: Color) -> CornerCoverage {
    let distance = |a: Color, b: Color| a.r.abs_diff(b.r).max(a.g.abs_diff(b.g)).max(a.b.abs_diff(b.b));
    if distance(inside, client) <= 6 && distance(rim, inside) > 10 {
        CornerCoverage::ClientOverdraw
    } else if distance(border, rim) > 12 {
        CornerCoverage::EdgeAndRow
    } else {
        CornerCoverage::Edge
    }
}

// A client that continually resets the region has no exposed pixels inside
// the arc. Copy just one adjacent column (internal seam) or row (screen edge).
fn adjacent_strip(x: i32, y: i32, radius: i32, vertical: bool) -> Option<CornerCoverage> {
    let (w, h) = if vertical { (1, radius) } else { (radius, 1) };
    // SAFETY: One small blit per visible corner. Restore the selected bitmap
    // before releasing either DC. No screen data is stored outside the layer.
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() { return None; }
        let dc = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, w, h);
        let result = if dc.is_invalid() || bitmap.is_invalid() {
            None
        } else {
            let old = SelectObject(dc, bitmap.into());
            let result = (|| {
                BitBlt(dc, 0, 0, w, h, Some(screen), x, y, SRCCOPY).ok()?;
                let mut colors = Vec::with_capacity(radius as usize);
                for i in 0..radius {
                    let v = GetPixel(dc, i % w, i / w).0;
                    if v == u32::MAX { return None; }
                    colors.push(Color { r: v as u8, g: (v >> 8) as u8, b: (v >> 16) as u8, a: 1.0 });
                }
                Some(CornerCoverage::Strip { vertical, colors })
            })();
            SelectObject(dc, old);
            result
        };
        if !bitmap.is_invalid() { let _ = DeleteObject(bitmap.into()); }
        if !dc.is_invalid() { let _ = DeleteDC(dc); }
        ReleaseDC(None, screen);
        result
    }
}

fn corner(frame: Rect, right: bool, target: Target, edge: Edge, cached: &[WindowCorner], refresh: bool, clip: Clip) -> Option<WindowCorner> {
    let hwnd = HWND(target.id as _);
    let radius = target.radius;
    let x = |inset| if right { frame.x + frame.w - 1 - inset } else { frame.x + inset };
    // Test both ends of the arc so a covered window cannot decorate the one in front.
    // SAFETY: Hit testing only reads the topmost window at a screen coordinate.
    let at = |x, y| unsafe { GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT) };
    if at(x(radius + 1), row(edge, frame, 2)) != hwnd || at(x(2), row(edge, frame, radius + 1)) != hwnd { return None; }
    // The monitor layer already smooths this exact arc. Never double-blend it
    // or sample from another display just beyond the physical corner.
    let screen = target.screen;
    let outside_x = if right { screen.x + screen.w - 1 } else { screen.x };
    if edge != target.edge && x(0) == outside_x && row(edge, frame, 0) == row(edge, screen, 0) { return None; }
    // Sample only the exposed column of the real cutout. On some DWM clients
    // hit-testing respects the region, yet the client surface draws over it.
    let y = |offset| row(edge, frame, offset);
    let prior = cached.iter().find(|e| e.window == target.id && e.frame == frame && e.right == right
        && e.edge == edge && e.radius == radius
        && matches!(e.coverage, CornerCoverage::Strip { .. }) == (clip == Clip::Reset));
    if !refresh && let Some(old) = prior { return Some(old.clone()); }
    if clip == Clip::Reset {
        let vertical = (screen.x..screen.x + screen.w).contains(&x(-1));
        let (sx, sy) = if vertical {
            (x(-1), y(0).min(y(radius - 1)))
        } else {
            (x(0).min(x(radius - 1)), y(-1))
        };
        if sx < screen.x || sy < screen.y || sx + (if vertical { 1 } else { radius }) > screen.x + screen.w
            || sy + (if vertical { radius } else { 1 }) > screen.y + screen.h { return None; }
        let coverage = adjacent_strip(sx, sy, radius, vertical)?;
        return Some(WindowCorner { window: target.id, frame, edge, right, radius, background: BLACK, coverage });
    }
    if radius < 4 || at(x(0), y(1)) == hwnd { return None; }
    // SAFETY: Read a few pixels and release the DC on this same thread.
    let (background, mode) = unsafe {
        let dc = GetDC(None);
        if dc.is_invalid() { return None; }
        let pixel = |dx, dy| {
            let v = GetPixel(dc, x(dx), y(dy)).0;
            (v != u32::MAX).then_some(Color { r: v as u8, g: (v >> 8) as u8, b: (v >> 16) as u8, a: 1.0 })
        };
        let sample = (|| {
            let rim = pixel(0, 1)?;
            // Don't classify the pixels painted by our own previous repair.
            let mode = match prior.map(|p| p.coverage.clone()) {
                Some(CornerCoverage::ClientOverdraw) => CornerCoverage::ClientOverdraw,
                old if radius >= 7 => {
                    // Stacked title bars at the physical screen edge can leak
                    // the *lower* client's color, not the top window's color.
                    let outer = x(0) == target.screen.x || x(0) == target.screen.x + target.screen.w - 1;
                    let reference = if outer && radius >= 9 { 2 } else { radius + 1 };
                    let detected = coverage(rim, pixel(1, 1)?, pixel(0, 0)?, pixel(reference, 1)?);
                    if detected == CornerCoverage::Edge && old == Some(CornerCoverage::EdgeAndRow) {
                        CornerCoverage::EdgeAndRow
                    } else { detected }
                }
                _ => CornerCoverage::Edge,
            };
            Some((rim, mode))
        })();
        ReleaseDC(None, dc);
        sample
    }?;
    Some(WindowCorner { window: target.id, frame, edge, right, radius, background, coverage: mode })
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Shape {
    edge: Edge,
    all_corners: bool,
    width: i32,
    top: i32,
    bottom: i32,
    left: i32,
    right: i32,
    radius: i32,
}

impl Target {
    fn opposite(self) -> Option<Edge> {
        self.all_corners.then_some(match self.edge {
            Edge::Top => Edge::Bottom,
            Edge::Bottom => Edge::Top,
        })
    }

    // A window docked by dragging can extend a resize border past the monitor.
    // Limit only small overhangs so intentionally spanning windows stay intact.
    fn trim_overhang(self, mut frame: Rect) -> Rect {
        let left = self.screen.x - frame.x;
        let right = frame.x + frame.w - self.screen.x - self.screen.w;
        if (1..=16).contains(&left) {
            frame.x += left;
            frame.w -= left;
        }
        if (1..=16).contains(&right) { frame.w -= right; }
        frame
    }

    fn inset(self, frame: Rect) -> i32 {
        match self.edge {
            Edge::Top => frame.y - self.screen.y - self.reserved,
            Edge::Bottom => self.screen.y + self.screen.h - self.reserved - frame.y - frame.h,
        }
    }

    // Align only a covered clip. Leave the actual window size and position alone.
    fn align_covered(self, mut frame: Rect, cover: Rect) -> Rect {
        let excess = self.inset(cover) - self.inset(frame);
        if cover.x <= frame.x && cover.x + cover.w >= frame.x + frame.w
            && self.inset(cover).abs() <= 2 && (1..=4).contains(&excess)
        {
            if self.edge == Edge::Top { frame.y += excess; }
            frame.h -= excess;
        }
        frame
    }

    fn shape(self) -> Option<(Shape, Rect)> {
        let hwnd = HWND(self.id as _);
        let mut raw = RECT::default();
        let mut pid = 0;
        // SAFETY: Only inspect tracked application windows. Skip minimized, hung or closed windows.
        unsafe {
            if GetWindowThreadProcessId(hwnd, Some(&mut pid)) == 0 || pid == std::process::id()
                || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() || IsHungAppWindow(hwnd).as_bool()
                || (!IsZoomed(hwnd).as_bool() && GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_THICKFRAME.0 == 0)
                || GetWindowRect(hwnd, &mut raw).is_err()
            { return None; }
        }
        let mut frame = self.trim_overhang(super::visible_bounds(hwnd)?);
        if self.inset(frame).abs() <= 2 && frame.h > self.radius + 4 {
            // Check inside the window, away from the arcs and any exposed gap.
            let y = row(self.edge, frame, self.radius + 3);
            // SAFETY: Hit testing only reads the current stacking order.
            let at = |x| unsafe { GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT) };
            let front = at(frame.x + 2);
            if front != hwnd && !front.is_invalid() && front == at(frame.x + frame.w - 3)
                // SAFETY: Only a maximized or snapped foreground frame can set the common edge.
                && unsafe { IsZoomed(front).as_bool() || IsWindowArranged(front).as_bool() }
                && let Some(cover) = super::visible_bounds(front)
            {
                frame = self.align_covered(frame, cover);
            }
        }
        Some((self.geometry(raw, frame)?, frame))
    }

    fn geometry(self, raw: RECT, r: Rect) -> Option<Shape> {
        let end = r.y + r.h;
        let s = self.screen;
        if self.inset(r) < -2 || end <= s.y || r.y >= s.y + s.h || r.x >= s.x + s.w || r.x + r.w <= s.x
            || r.w < 2 * self.radius + 8 || r.h < 2 * self.radius + 8
        { return None; }
        // DWM omits invisible resize borders, whereas SetWindowRgn uses the outer HWND origin.
        let top = if self.all_corners || self.edge == Edge::Top { r.y - raw.top } else { 0 };
        let lower_margin = if self.all_corners || self.edge == Edge::Bottom { raw.bottom - end } else { 0 };
        let shape = Shape {
            edge: self.edge, all_corners: self.all_corners, width: raw.right - raw.left,
            top, bottom: raw.bottom - raw.top - lower_margin,
            left: r.x - raw.left, right: raw.right - r.x - r.w, radius: self.radius,
        };
        ((0..=255).contains(&shape.left) && (0..=255).contains(&shape.right)
            && (0..=255).contains(&top) && (0..=255).contains(&lower_margin)
            && (1..=255).contains(&shape.radius)).then_some(shape)
    }
}

struct Region(HRGN);

impl Drop for Region {
    fn drop(&mut self) {
        // SAFETY: Every owned region is released unless transferred to Windows.
        unsafe { let _ = DeleteObject(self.0.into()); }
    }
}

impl Shape {
    const TOP_FLAG: i32 = 1 << 24;
    const ALL_FLAG: i32 = 1 << 25;

    fn code(self) -> usize {
        let side = if self.edge == Edge::Top { Self::TOP_FLAG } else { 0 };
        let all = if self.all_corners { Self::ALL_FLAG } else { 0 };
        (self.radius | (self.left << 8) | (self.right << 16) | side | all) as usize
    }

    fn region(self) -> Option<Region> {
        // Keep every pixel intersecting the circle, even partially. The overlay
        // then blends only the boundary. A binary round rect discards half of it.
        let r = self.radius;
        let round_top = self.all_corners || self.edge == Edge::Top;
        let round_bottom = self.all_corners || self.edge == Edge::Bottom;
        let top = if round_top { self.top + r } else { self.top };
        let bottom = if round_bottom { self.bottom - r } else { self.bottom };
        // SAFETY: Both regions are owned locally. Each scan line is inside the window.
        unsafe {
            let body = Region(CreateRectRgn(0, top, self.width, bottom));
            let row = Region(CreateRectRgn(0, 0, 0, 0));
            if body.0.is_invalid() || row.0.is_invalid() { return None; }
            for y in 0..r {
                let cut = r - f64::from(r * r - y * y).sqrt().ceil() as i32;
                for line in [round_top.then_some(top - 1 - y), round_bottom.then_some(bottom + y)].into_iter().flatten() {
                    if !SetRectRgn(row.0, self.left + cut, line, self.width - self.right - cut, line + 1).as_bool()
                        || CombineRgn(Some(body.0), Some(body.0), Some(row.0), RGN_OR) == RGN_ERROR
                    { return None; }
                }
            }
            Some(body)
        }
    }
}

// Reconstruct the exact previous clip from its bounds and our property. A different
// region belongs to the application, including one installed during a resize.
fn installed(hwnd: HWND, pid: u32) -> Result<Option<Shape>, ()> {
    // SAFETY: GDI copies the window region into our scratch region; properties are scalar tags.
    unsafe {
        let owner = GetPropW(hwnd, OWNER).0 as usize;
        if owner != 0 && owner != pid as usize { return Err(()); }
        let copy = Region(CreateRectRgn(0, 0, 0, 0));
        if copy.0.is_invalid() { return Err(()); }
        if GetWindowRgn(hwnd, copy.0) == RGN_ERROR { return Ok(None); }
        if owner == 0 { return Err(()); }
        let mut bounds = RECT::default();
        if GetRgnBox(copy.0, &mut bounds) == RGN_ERROR { return Err(()); }
        let code = GetPropW(hwnd, SHAPE).0 as i32;
        let shape = Shape {
            edge: if code & Shape::TOP_FLAG != 0 { Edge::Top } else { Edge::Bottom },
            all_corners: code & Shape::ALL_FLAG != 0,
            width: bounds.right, top: bounds.top, bottom: bounds.bottom, left: (code >> 8) & 255,
            right: (code >> 16) & 255, radius: code & 255,
        };
        let expected = shape.region().ok_or(())?;
        if !EqualRgn(copy.0, expected.0).as_bool() { return Err(()); }
        Ok(Some(shape))
    }
}

#[derive(Debug, PartialEq, Clone, Copy)]
enum Clip { Native, Reset }

fn apply(hwnd: HWND, shape: Shape, previous: Option<Shape>) -> Option<Clip> {
    let pid = std::process::id();
    let old = installed(hwnd, pid).ok()?;
    if old == Some(shape) { return Some(Clip::Native); }
    // Some applications deliberately reset the region on WM_WINDOWPOSCHANGED.
    // Do not repeatedly force it back. Retry after a geometry or snap transition.
    // SAFETY: The tag identifies our earlier successful SetWindowRgn.
    if old.is_none() && previous == Some(shape) && unsafe { GetPropW(hwnd, OWNER).0 as usize == pid as usize } {
        return Some(Clip::Reset);
    }
    let region = shape.region()?;
    // SAFETY: Tags permit crash cleanup. On success the system owns the HRGN.
    unsafe {
        SetPropW(hwnd, OWNER, Some(HANDLE(pid as usize as _))).ok()?;
        if SetPropW(hwnd, SHAPE, Some(HANDLE(shape.code() as _))).is_ok()
            && SetWindowRgn(hwnd, Some(region.0), true) != 0
        {
            std::mem::forget(region);
            return Some(Clip::Native);
        }
        if let Some(old) = old {
            let _ = SetPropW(hwnd, SHAPE, Some(HANDLE(old.code() as _)));
        } else {
            let _ = RemovePropW(hwnd, OWNER);
            let _ = RemovePropW(hwnd, SHAPE);
        }
    }
    None
}

// DWM can draw a rectangular frame on snapped or manually aligned windows.
// Restore the standard frame as soon as the window is detached.
fn sync_snap_border(hwnd: HWND, snapped: bool) {
    // SAFETY: The property is a scalar marker. DWM copies the 32-bit color during the call.
    unsafe {
        let hidden = !GetPropW(hwnd, SNAP_BORDER).is_invalid();
        if snapped == hidden { return; }
        if snapped && SetPropW(hwnd, SNAP_BORDER, Some(HANDLE(1usize as _))).is_err() { return; }
        let color = if snapped { DWMWA_COLOR_NONE } else { DWMWA_COLOR_DEFAULT };
        let result = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, (&raw const color).cast(), size_of::<u32>() as u32);
        if !snapped || result.is_err() { let _ = RemovePropW(hwnd, SNAP_BORDER); }
    }
}

fn clear(hwnd: HWND, pid: u32) {
    // SAFETY: Only clear a matching clip we installed on this exact HWND.
    unsafe {
        if GetPropW(hwnd, OWNER).0 as usize != pid as usize { return; }
        sync_snap_border(hwnd, false);
        if let Ok(Some(_)) = installed(hwnd, pid)
            && SetWindowRgn(hwnd, None, true) == 0 { return; }
        let _ = RemovePropW(hwnd, SHAPE);
        let _ = RemovePropW(hwnd, OWNER);
    }
}

pub(crate) fn recover(pid: u32) {
    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> BOOL {
        clear(hwnd, data.0 as u32);
        BOOL(1)
    }
    // SAFETY: EnumWindows passes only the exited bar process ID to the callback.
    unsafe { let _ = EnumWindows(Some(visit), LPARAM(pid as isize)); }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Gdi::PtInRegion;
    use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_EX_NOACTIVATE, WS_POPUP};

    #[test]
    fn distinguish_a_frame_line_from_a_client_drawing_across_the_hole() {
        let c = Color::rgb;
        assert_eq!(coverage(c(0x081120), c(0x010a19), c(0xffffff), c(0xfcfcfc)), CornerCoverage::EdgeAndRow);
        assert_eq!(coverage(c(0x070e1a), c(0x1f2936), c(0xffffff), c(0x1f2936)), CornerCoverage::ClientOverdraw);
        for exposed in [0x020a17, 0xd5d5d5] {
            assert_eq!(coverage(c(exposed), c(0x242f3d), c(exposed), c(0x242f3d)), CornerCoverage::ClientOverdraw);
            assert_eq!(coverage(c(exposed), c(exposed), c(exposed), c(0x242f3d)), CornerCoverage::Edge);
        }
    }

    #[test]
    fn black_masks_follow_each_monitor_even_without_windows() {
        let left = Rect { x: -1920, y: -300, w: 1920, h: 1080 };
        let right = Rect { x: 0, y: 0, w: 2560, h: 1440 };
        let mut layout = Layout::default();
        layout.add_screen(left, Edge::Top, 12);
        layout.add_screen(right, Edge::Bottom, 18);
        let mut masks = Masks::default();
        let (tx, rx) = mpsc::channel();
        masks.update(layout, move |edges| tx.send(edges).unwrap());
        let edges = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(edges.len(), 4);
        for (pair, screen, side, radius) in [(&edges[..2], left, Edge::Bottom, 12), (&edges[2..], right, Edge::Top, 18)] {
            for (e, right) in pair.iter().zip([false, true]) {
                assert_eq!((e.window, e.frame, e.edge, e.right, e.radius), (0, screen, side, right, radius));
                assert_eq!(e.coverage, CornerCoverage::Screen);
                assert_eq!(e.background, BLACK);
            }
        }
        masks.update(Layout::default(), |_| {});
        assert!(rx.recv_timeout(Duration::from_secs(3)).unwrap().is_empty());
    }

    #[test]
    fn four_native_cutouts_follow_the_visible_frame_on_both_bar_positions() {
        let screen = Rect { x: -1920, y: -120, w: 1920, h: 1080 };
        for edge in [Edge::Top, Edge::Bottom] {
            let target = Target { id: 1, screen, reserved: 60, radius: 14, edge, all_corners: true };
            let work = Rect { y: if edge == Edge::Top { -60 } else { -120 }, h: 1020, ..screen };
            for f in [work, Rect { w: 960, ..work }, Rect { x: -960, w: 960, ..work },
                Rect { x: -1300, y: 123, w: 634, h: 502 }] {
                let raw = RECT { left: f.x - 7, top: f.y - 8, right: f.x + f.w + 7, bottom: f.y + f.h + 6 };
                let mask = target.geometry(raw, f).unwrap().region().unwrap();
                for x in [7, 7 + f.w - 1] {
                    for y in [8, 8 + f.h - 1] {
                        // SAFETY: All queries use the region owned by this test.
                        unsafe {
                            assert!(!PtInRegion(mask.0, x, y).as_bool());
                            assert!(PtInRegion(mask.0, 7 + f.w / 2, y).as_bool());
                            assert!(PtInRegion(mask.0, x, 8 + f.h / 2).as_bool());
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn opposite_pair_follows_the_bar_and_trim_keeps_the_arc_on_screen() {
        let screen = Rect { x: 0, y: 0, w: 2560, h: 1440 };
        let top = Target { id: 1, screen, reserved: 60, radius: 14, edge: Edge::Top, all_corners: true };
        assert_eq!(top.opposite(), Some(Edge::Bottom));
        assert_eq!(Target { edge: Edge::Bottom, ..top }.opposite(), Some(Edge::Top));
        assert_eq!(Target { all_corners: false, ..top }.opposite(), None);
        let frame = Rect { x: 1286, y: 60, w: 1281, h: 1380 };
        let visible = top.trim_overhang(frame);
        assert_eq!(visible.x + visible.w, 2560);
        let raw = RECT { left: 1279, top: 60, right: 2574, bottom: 1447 };
        let mask = top.geometry(raw, visible).unwrap().region().unwrap();
        // SAFETY: The region belongs to the test.
        unsafe {
            for x in [visible.x, 2559] {
                assert!(!PtInRegion(mask.0, x - raw.left, 0).as_bool());
                assert!(PtInRegion(mask.0, x - raw.left, 14).as_bool());
            }
        }
        let spanning = Rect { w: 1500, ..frame };
        assert_eq!(top.trim_overhang(spanning), spanning);
        assert_eq!(top.trim_overhang(Rect { x: -7, ..frame }).x, 0);
    }

    #[test]
    fn covered_snap_leaves_no_strip_below_shorter_maximized_client() {
        let screen = Rect { x: 0, y: 0, w: 2560, h: 1440 };
        let target = Target { id: 1, screen, reserved: 60, radius: 14, edge: Edge::Bottom, all_corners: false };
        let back = Rect { x: 2216, y: 0, w: 344, h: 1380 };
        let front = Rect { h: 1378, ..screen };
        let raw = RECT { left: 2209, top: 0, right: 2567, bottom: 1387 };
        let clipped = target.align_covered(back, front);
        assert_eq!(clipped.h, 1378);
        let hidden = target.geometry(raw, clipped).unwrap().region().unwrap();
        let exposed = target.geometry(raw, back).unwrap().region().unwrap();
        // SAFETY: Both regions belong to this test.
        unsafe {
            for y in 1378..1380 {
                assert!(!(7..351).any(|x| PtInRegion(hidden.0, x, y).as_bool()));
                assert!(PtInRegion(exposed.0, 170, y).as_bool());
            }
            assert!(PtInRegion(hidden.0, 170, 1377).as_bool());
        }
        for other in [Rect { w: 2300, ..front }, Rect { h: 1300, ..front }, Rect { h: 1380, ..front }] {
            assert_eq!(target.align_covered(back, other), back);
        }
    }

    #[test]
    fn top_bar_clips_the_visible_top_only_and_hides_the_covered_strip() {
        let screen = Rect { x: 0, y: 0, w: 2560, h: 1440 };
        let target = Target { id: 1, screen, reserved: 60, radius: 14, edge: Edge::Top, all_corners: false };
        let frame = Rect { y: 60, h: 1380, ..screen };
        let raw = RECT { left: -8, top: 52, right: 2568, bottom: 1448 };
        let shape = target.geometry(raw, frame).unwrap();
        let region = shape.region().unwrap();
        assert_eq!(row(target.edge, frame, -3), 57);
        assert_eq!(row(target.edge, frame, 0), 60);
        assert!(target.geometry(raw, screen).is_none());
        // SAFETY: The test holds the region for all queries.
        unsafe {
            for x in [8, 2567] {
                assert!(!PtInRegion(region.0, x, 8).as_bool());
                assert!(PtInRegion(region.0, x, 22).as_bool());
                assert!(PtInRegion(region.0, x, 1387).as_bool());
            }
            assert!(PtInRegion(region.0, 1000, 8).as_bool());
            assert!(!PtInRegion(region.0, 1000, 7).as_bool());
        }
        let snap = Rect { x: 2216, w: 344, ..frame };
        let cover = Rect { y: 62, h: 1378, ..frame };
        assert_eq!(target.align_covered(snap, cover), Rect { y: 62, h: 1378, ..snap });
    }

    #[test]
    fn snapped_and_resized_frames_keep_their_own_bottom_corners() {
        let screen = Rect { x: -2560, y: -100, w: 2560, h: 1440 };
        let target = Target { id: 1, screen, reserved: 64, radius: 12, edge: Edge::Bottom, all_corners: false };
        for r in [Rect { h: 1376, ..screen }, Rect { x: -1280, w: 1280, h: 1376, ..screen },
            Rect { x: -1580, y: 62, w: 925, h: 752 }] {
            let raw = RECT { left: r.x - 7, top: r.y, right: r.x + r.w + 7, bottom: r.y + r.h + 7 };
            let shape = target.geometry(raw, r).unwrap();
            let region = shape.region().unwrap();
            // SAFETY: Test queries a locally owned region.
            unsafe {
                for x in [7, 7 + r.w - 1] {
                    assert!(!PtInRegion(region.0, x, r.h - 1).as_bool());
                    assert!(PtInRegion(region.0, x, 0).as_bool());
                    assert!(PtInRegion(region.0, x, r.h - 13).as_bool());
                }
                assert!(PtInRegion(region.0, r.w / 2, r.h - 1).as_bool());
            }
        }
        assert!(target.geometry(crate::screens::rect_to_win(screen), screen).is_none());
    }

    #[test]
    fn snap_border_follows_snap_state_and_mask_cleanup() {
        // SAFETY: This test creates and destroys its own hidden HWND.
        unsafe {
            let h = CreateWindowExW(WS_EX_NOACTIVATE, w!("STATIC"), None, WS_POPUP,
                0, 0, 1280, 768, None, None, None, None).unwrap();
            let shape = Shape { edge: Edge::Bottom, all_corners: true, top: 0, width: 1280, bottom: 768, left: 7, right: 7, radius: 14 };
            assert_eq!(apply(h, shape, None), Some(Clip::Native));
            for snapped in [true, true, false, true] {
                sync_snap_border(h, snapped);
                assert_eq!(!GetPropW(h, SNAP_BORDER).is_invalid(), snapped);
                assert_eq!(installed(h, std::process::id()), Ok(Some(shape)));
            }
            clear(h, std::process::id());
            assert!(GetPropW(h, SNAP_BORDER).is_invalid());
            assert_eq!(installed(h, std::process::id()), Ok(None));
            DestroyWindow(h).unwrap();
        }
    }

    #[test]
    fn real_window_resizes_cleanup_and_custom_region_ownership() {
        // SAFETY: Our own hidden test HWND. No other application's region is changed.
        unsafe {
            let h = CreateWindowExW(WS_EX_NOACTIVATE, w!("STATIC"), None, WS_POPUP,
                0, 0, 800, 600, None, None, None, None).unwrap();
            let pid = std::process::id();
            let shape = Shape { edge: Edge::Bottom, all_corners: false, top: 0, width: 800, bottom: 600, left: 0, right: 0, radius: 12 };
            assert_eq!(installed(h, pid), Ok(None));
            for s in [shape, Shape { all_corners: true, ..shape }, Shape { edge: Edge::Top, ..shape },
                Shape { edge: Edge::Top, all_corners: true, top: 8, radius: 32,
                left: 7, right: 7, bottom: 553, width: 640 }, shape] {
                assert_eq!(apply(h, s, None), Some(Clip::Native));
                assert_eq!(installed(h, pid), Ok(Some(s)));
            }
            clear(h, pid);
            assert_eq!(installed(h, pid), Ok(None));
            assert_eq!(apply(h, shape, None), Some(Clip::Native));
            assert_ne!(SetWindowRgn(h, None, false), 0);
            assert_eq!(apply(h, shape, Some(shape)), Some(Clip::Reset));
            assert_eq!(installed(h, pid), Ok(None));
            assert_eq!(apply(h, shape, None), Some(Clip::Native));
            let custom = CreateRectRgn(0, 0, 200, 300);
            assert_ne!(SetWindowRgn(h, Some(custom), false), 0);
            clear(h, pid);
            assert_eq!(apply(h, shape, Some(shape)), None);
            let copy = Region(CreateRectRgn(0, 0, 0, 0));
            assert_ne!(GetWindowRgn(h, copy.0), RGN_ERROR);
            assert!(PtInRegion(copy.0, 199, 299).as_bool());
            assert!(!PtInRegion(copy.0, 200, 300).as_bool());
            DestroyWindow(h).unwrap();
        }
    }
}
