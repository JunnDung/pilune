//! Asks the screen whether Windows really shows what is behind a window. On some PCs every blurred
//! backdrop comes out black, in every app, and no API reports it.
use super::*;
use windows::Win32::Foundation::COLORREF;
use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};

/// A white dot of four pixels, and a clear pane over it. Call [`GlassProbe::step`] about ten times a second.
pub struct GlassProbe {
    dot: Win<()>,
    pane: Option<Win<()>>,
    at: (i32, i32),
    steps: u8,
}

const SIDE: f32 = 4.;

impl GlassProbe {
    pub fn new(ui: &Rc<Ui>, x: i32, y: i32) -> windows::core::Result<Self> {
        Ok(Self { dot: dot(ui, x, y, WHITE)?, pane: None, at: (x + 1, y + 1), steps: 0 })
    }

    /// Whether the backdrop is black, once the screen has shown it. `Some(false)` also when the dot never appears.
    pub fn step(&mut self, ui: &Rc<Ui>) -> Option<bool> {
        self.steps += 1;
        let seen = pixel(self.at);
        if self.pane.is_none() {
            if seen == [255; 3] {
                self.pane = pane(ui, self.at.0 - 1, self.at.1 - 1).ok();
                self.steps = 0;
                return self.pane.is_none().then_some(false);
            }
            return (self.steps > 10).then_some(false);
        }
        // The first picture of a new window may come late, and may be black until then.
        let black = seen.into_iter().all(|v| v < 8);
        (self.steps >= if black { 8 } else { 3 }).then_some(black)
    }
}

impl Drop for GlassProbe {
    fn drop(&mut self) {
        self.dot.visible(false);
    }
}

fn dot(ui: &Rc<Ui>, x: i32, y: i32, color: Color) -> windows::core::Result<Win<()>> {
    let win = Win::new(ui, false, |_| {})?;
    win.origin(x, y, 1.);
    win.set(vec![Frame {
        id: Key::of("probe"), rect: RectF { x: 0., y: 0., w: SIDE, h: SIDE }, radius: [0.; 4], fill: Fill::Color(color),
        shadow: Shadow::None, background_opacity: 1., opacity: 1., from: None, into: None,
        content: crate::node::space().size(SIDE, SIDE), enter: None, leave: None,
    }]);
    win.visible(true);
    Ok(win)
}

fn pane(ui: &Rc<Ui>, x: i32, y: i32) -> windows::core::Result<Win<()>> {
    let win = dot(ui, x, y, WHITE.alpha(0.))?;
    win.inner.sync_host_backdrop(true);
    let comp = ui.compositor();
    let glass = comp.CreateSpriteVisual()?;
    glass.SetSize(Vector2 { x: SIDE, y: SIDE })?;
    glass.SetBrush(&comp.CreateHostBackdropBrush()?)?;
    win.inner.host_root.Children()?.InsertAtTop(&glass)?;
    Ok(win)
}

fn pixel((x, y): (i32, i32)) -> [u8; 3] {
    // SAFETY: The screen DC is released right after one pixel of the probe itself is read.
    let COLORREF(c) = unsafe {
        let screen = GetDC(None);
        let c = GetPixel(screen, x, y);
        ReleaseDC(None, screen);
        c
    };
    let [r, g, b, off] = c.to_le_bytes();
    // Outside the screen Windows answers with every bit set: neither white nor black.
    if off != 0 { [128; 3] } else { [r, g, b] }
}

#[test]
#[ignore = "needs a real screen"]
fn the_screen_answers_whether_glass_works() {
    use windows::Win32::UI::WindowsAndMessaging::{PM_REMOVE, PeekMessageW};
    let ui = Ui::new().unwrap();
    let mut probe = GlassProbe::new(&ui, 0, 300).unwrap();
    for i in 0..30 {
        let end = Instant::now() + Duration::from_millis(100);
        let mut msg = MSG::default();
        while Instant::now() < end {
            // SAFETY: Pumps the messages of this test's own windows.
            unsafe { while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() { DispatchMessageW(&msg); } }
            std::thread::sleep(Duration::from_millis(5));
        }
        let (pane, seen) = (probe.pane.is_some(), pixel(probe.at));
        if let Some(broken) = probe.step(&ui) {
            println!("after {i}: broken {broken}, pane {pane}, pixel {seen:?}");
            return;
        }
    }
    panic!("no answer");
}
