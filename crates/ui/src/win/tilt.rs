//! Desktop widgets answer the mouse: they rise, lean toward the pointer and catch a soft light.
//! Everything runs in the compositor. At rest nothing is animated.
use super::*;
use pilune_core::desktop::Hover;
use windows::{Foundation::Numerics::Matrix4x4, UI::Composition::CompositionPropertySet};

pub(super) struct Tilt {
    kind: Hover,
    frame: Key,
    props: CompositionPropertySet,
    light: SpriteVisual,
    raised: bool,
    lean: TrackedSpring2,
    rise: TrackedSpring,
    scale: f32,
}

const LEAN: f32 = 0.11;

impl Tilt {
    fn attach<A: Clone + PartialEq + 'static>(ui: &Ui, f: &FrameVisual<A>, kind: Hover, scale: f32) -> windows::core::Result<Self> {
        let comp = ui.compositor();
        let props = comp.CreatePropertySet()?;
        props.InsertVector2(h!("Lean"), Vector2::zero())?;
        props.InsertVector2(h!("At"), Vector2::zero())?;
        props.InsertScalar(h!("Rise"), 0.)?;

        let lean = if kind == Hover::Tilt { LEAN } else { 0. };
        let middle = "o.Offset.X + o.Size.X * 0.5, o.Offset.Y + o.Size.Y * 0.5";
        let matrix = comp.CreateExpressionAnimationWithExpression(&HSTRING::from(format!(
            "Matrix4x4.CreateTranslation(-Vector3({middle}, 0)) \
             * Matrix4x4.CreateScale(Vector3(1 + p.Rise * 0.025, 1 + p.Rise * 0.025, 1)) \
             * Matrix4x4.CreateFromAxisAngle(Vector3(0, 1, 0), p.Lean.X * {lean}) \
             * Matrix4x4.CreateFromAxisAngle(Vector3(1, 0, 0), -p.Lean.Y * {lean}) \
             * Matrix4x4(1,0,0,0, 0,1,0,0, 0,0,1,{}, 0,0,0,1) \
             * Matrix4x4.CreateTranslation(Vector3({middle}, 0))",
            -1. / (900. * scale)
        )))?;
        matrix.SetReferenceParameter(h!("o"), &f.shell_outer)?;
        matrix.SetReferenceParameter(h!("p"), &props)?;
        f.root.StartAnimation(h!("TransformMatrix"), &matrix)?;

        let brush = comp.CreateRadialGradientBrush()?;
        brush.SetMappingMode(CompositionMappingMode::Absolute)?;
        brush.SetEllipseRadius(Vector2 { x: 190. * scale, y: 190. * scale })?;
        for (at, a) in [(0., 0.20), (0.45, 0.07), (1., 0.)] {
            brush.ColorStops()?.Append(&comp.CreateColorGradientStopWithOffsetAndColor(at, to_ui_color(WHITE.alpha(a)))?)?;
        }
        let center = comp.CreateExpressionAnimationWithExpression(h!("p.At"))?;
        center.SetReferenceParameter(h!("p"), &props)?;
        brush.StartAnimation(h!("EllipseCenter"), &center)?;
        let light = comp.CreateSpriteVisual()?;
        light.SetBrush(&brush)?;
        let size = comp.CreateExpressionAnimationWithExpression(h!("o.Size"))?;
        size.SetReferenceParameter(h!("o"), &f.shell_outer)?;
        light.StartAnimation(h!("Size"), &size)?;
        let glow = comp.CreateExpressionAnimationWithExpression(h!("Clamp(p.Rise, 0, 1)"))?;
        glow.SetReferenceParameter(h!("p"), &props)?;
        light.StartAnimation(h!("Opacity"), &glow)?;
        f.shell.Children()?.InsertAbove(&light, &f.bg_visual)?;
        Ok(Self { kind, frame: f.id, props, light, raised: false, lean: TrackedSpring2::settled(Vector2::zero()), rise: TrackedSpring::settled(0.), scale })
    }

    fn aim(&mut self, comp: &Compositor, rise: f32, at: Option<(Vector2, Vector2)>) -> windows::core::Result<()> {
        let lean = at.map_or_else(Vector2::zero, |(_, lean)| lean);
        if let Some((px, _)) = at {
            if self.raised {
                self.props.StartAnimation(h!("At"), &Spring::Press.vector2(comp, px, None)?)?;
            } else {
                // The light appears under the pointer instead of sliding in from the last place.
                self.props.StopAnimation(h!("At"))?;
                self.props.InsertVector2(h!("At"), px)?;
            }
        }
        let now = Instant::now();
        let velocity = self.lean.retarget(Spring::Slide, lean, now);
        self.props.StartAnimation(h!("Lean"), &Spring::Slide.vector2(comp, lean, Some(velocity))?)?;
        if self.rise.target != rise {
            let velocity = self.rise.retarget(Spring::Slide, rise, now);
            self.props.StartAnimation(h!("Rise"), &Spring::Slide.scalar(comp, rise, Some(velocity))?)?;
        }
        self.raised = rise > 0.;
        Ok(())
    }

    fn detach<A: Clone + PartialEq + 'static>(self, f: Option<&FrameVisual<A>>) {
        if let Some(f) = f {
            let _ = f.root.StopAnimation(h!("TransformMatrix"));
            let _ = f.root.SetTransformMatrix(Matrix4x4::translation(0., 0., 0.));
            if let Ok(kids) = f.shell.Children() { let _ = kids.Remove(&self.light); }
        }
        let _ = self.light.Close();
    }
}

impl<A: Clone + PartialEq + 'static> Win<A> {
    /// What the only frame of this window does under the pointer.
    pub fn hover_effect(&self, kind: Hover) {
        self.inner.hover.set(kind);
        let mut st = self.inner.state.borrow_mut();
        let previous = st.tilt.as_ref().map(|t| t.kind);
        self.inner.sync_tilt(&mut st);
        if self.inner.desktop && previous != st.tilt.as_ref().map(|t| t.kind) {
            self.inner.widget_region(&st);
        }
    }

    /// Held by the mouse: higher than under a resting pointer, and flat.
    pub fn held(&self, on: bool) {
        let mut st = self.inner.state.borrow_mut();
        if let Some(t) = &mut st.tilt { let _ = t.aim(self.inner.ui.compositor(), if on { 1.8 } else { 0. }, None); }
        if self.inner.desktop { self.inner.widget_region(&st); }
    }
}

impl<A: Clone + PartialEq + 'static> WinInner<A> {
    pub(super) fn sync_tilt(&self, st: &mut WinState<A>) {
        let kind = if self.ui.is_reduced_motion() { Hover::Off } else { self.hover.get() };
        if st.tilt.as_ref().is_some_and(|t| t.kind != kind || t.scale != st.scale || !st.frames.iter().any(|f| f.id == t.frame)) {
            let t = st.tilt.take().unwrap();
            let f = st.frames.iter().find(|f| f.id == t.frame);
            t.detach(f);
        }
        if kind != Hover::Off && st.tilt.is_none() && let Some(f) = st.frames.first() {
            st.tilt = Tilt::attach(&self.ui, f, kind, st.scale).ok();
        }
    }

    pub(super) fn tilt_to(&self, st: &mut WinState<A>, at: Option<(f32, f32)>) {
        let Some(t) = &mut st.tilt else { return };
        let Some(r) = st.frames.iter().find(|f| f.id == t.frame).map(|f| f.frame.rect) else { return };
        let at = at.filter(|&(x, y)| hit::rect_contains(r, x, y)).map(|(x, y)| {
            let (x, y) = (x - r.x, y - r.y);
            (Vector2 { x: x * st.scale, y: y * st.scale }, Vector2 { x: x / r.w * 2. - 1., y: y / r.h * 2. - 1. })
        });
        let _ = t.aim(self.ui.compositor(), if at.is_some() { 1. } else { 0. }, at);
        if self.desktop && !self.widget_timer.get() { self.widget_region(st); }
    }
}

pub(super) const TIMER_WIDGET: usize = 11;

/// The same scale, Y rotation, X rotation and perspective as the expression above.
/// Coordinates are physical pixels relative to the widget origin.
pub(super) struct Card {
    center: Vector2,
    half: Vector2,
    radius: f32,
    zoom: f32,
    yaw: (f32, f32),
    pitch: (f32, f32),
    depth: f32,
    moving: bool,
}

impl Card {
    pub(super) fn current<A: Clone + PartialEq + 'static>(st: &WinState<A>, now: Instant) -> Option<Self> {
        let f = st.frames.first().filter(|f| f.frame.opacity > 0.)?;
        let pos = f.pos_track.current(now).0;
        let size = f.size_track.current(now).0;
        let half = Vector2 { x: size.x * 0.5, y: size.y * 0.5 };
        let mut moving = [&f.pos_track, &f.size_track, &f.rad_track].iter().any(|t| !t.is_settled(now));
        let mut lean = Vector2::zero();
        let mut zoom = 1.;
        if let Some(t) = &st.tilt {
            zoom += t.rise.current(now).0 * 0.025;
            moving |= !t.rise.is_settled(now, 0.001, 0.01);
            if t.kind == Hover::Tilt {
                let (p, v) = t.lean.current(now);
                lean = p;
                moving |= (p.x - t.lean.target.x).abs() + (p.y - t.lean.target.y).abs() > 0.001
                    || v.x.abs() + v.y.abs() > 0.01;
            }
        }
        Some(Self {
            center: Vector2 { x: pos.x + half.x, y: pos.y + half.y }, half,
            radius: f.rad_track.current(now).0.x.clamp(0., half.x.min(half.y).max(0.)),
            zoom, yaw: (lean.x * LEAN).sin_cos(), pitch: (lean.y * LEAN).sin_cos(),
            depth: 900. * st.scale, moving,
        })
    }

    fn project(&self, x: f32, y: f32) -> (f32, f32) {
        let ((s, c), (t, d)) = (self.yaw, self.pitch);
        let k = self.zoom / (1. + self.zoom * (s * d * x + t * y) / self.depth);
        (self.center.x + c * x * k, self.center.y + (d * y + s * t * x) * k)
    }

    fn inverse(&self, x: f32, y: f32) -> (f32, f32) {
        let ((s, c), (t, d)) = (self.yaw, self.pitch);
        let u = (x - self.center.x) / c;
        let v = (y - self.center.y - s * t * u) / d;
        let k = self.zoom * (1. - (s * d * u + t * v) / self.depth);
        (u / k, v / k)
    }

    pub(super) fn local(&self, x: f32, y: f32, scale: f32) -> (f32, f32) {
        let (u, v) = self.inverse(x, y);
        ((u + self.half.x) / scale, (v + self.half.y) / scale)
    }

    pub(super) fn contains(&self, x: f32, y: f32) -> bool {
        let (u, v) = self.inverse(x, y);
        let dx = (u.abs() - self.half.x + self.radius).max(0.);
        let dy = (v.abs() - self.half.y + self.radius).max(0.);
        dx * dx + dy * dy <= self.radius * self.radius
    }

    fn outline(&self, left: i32, top: i32) -> Vec<POINT> {
        let mut points = Vec::with_capacity(68);
        for (corner, (sx, sy)) in [(1., 1.), (-1., 1.), (-1., -1.), (1., -1.)].into_iter().enumerate() {
            for step in 0..=16 {
                let angle = (corner as f32 + step as f32 / 16.) * std::f32::consts::FRAC_PI_2;
                let (sin, cos) = angle.sin_cos();
                let (x, y) = self.project(sx * (self.half.x - self.radius) + self.radius * cos,
                    sy * (self.half.y - self.radius) + self.radius * sin);
                points.push(POINT { x: left + x.round() as i32, y: top + y.round() as i32 });
            }
        }
        points
    }
}

impl<A: Clone + PartialEq + 'static> WinInner<A> {
    pub(super) fn widget_region(&self, st: &WinState<A>) {
        use windows::Win32::Graphics::Gdi::{CreatePolygonRgn, WINDING};
        let card = Card::current(st, Instant::now());
        let moving = st.visible && card.as_ref().is_some_and(|c| c.moving);
        // SAFETY: Only the input window has a region. Windows takes ownership on success.
        unsafe {
            if moving && !self.widget_timer.get() {
                self.widget_timer.set(SetTimer(Some(self.hwnd), TIMER_WIDGET, 10, None) != 0);
            } else if !moving && self.widget_timer.replace(false) {
                let _ = KillTimer(Some(self.hwnd), TIMER_WIDGET);
            }
            let region = if let Some(c) = card {
                CreatePolygonRgn(&c.outline(st.origin.0 - st.hwnd_rect.left, st.origin.1 - st.hwnd_rect.top), WINDING)
            } else { CreateRectRgn(0, 0, 0, 0) };
            if !region.is_invalid() && SetWindowRgn(self.hwnd, Some(region), false) == 0 {
                let _ = DeleteObject(region.into());
            }
        }
    }
}

#[test]
fn hover_effect_attaches_follows_and_leaves_no_trace() {
    let ui = Ui::new().unwrap();
    let win = Win::<()>::new(&ui, false, |_| {}).unwrap();
    win.origin(-26000, -26000, 1.);
    let frame = Frame {
        id: Key::of("tilt"), rect: RectF { x: 0., y: 0., w: 200., h: 100. }, radius: [20.; 4],
        fill: Fill::Color(pilune_core::color::BLACK), shadow: Shadow::Tile(0), background_opacity: 1., opacity: 1., from: None, into: None,
        content: crate::node::text("Sample", 14., 600), enter: None, leave: None,
    };
    win.set(vec![frame.clone()]);
    win.inner.tilt_to(&mut win.inner.state.borrow_mut(), Some((190., 90.)));
    assert!(win.inner.state.borrow().tilt.is_none(), "a window stays still until it asks for an effect");
    for kind in [Hover::Lift, Hover::Tilt, Hover::Off] {
        win.hover_effect(kind);
        let mut st = win.inner.state.borrow_mut();
        assert_eq!(st.tilt.as_ref().map(|t| t.kind), (kind != Hover::Off).then_some(kind));
        win.inner.tilt_to(&mut st, Some((190., 90.)));
        assert!(st.tilt.as_ref().is_none_or(|t| t.raised));
        win.inner.tilt_to(&mut st, Some((220., 90.)));
        assert!(st.tilt.as_ref().is_none_or(|t| !t.raised));
    }
    win.hover_effect(Hover::Tilt);
    win.set(vec![]);
    assert!(win.inner.state.borrow().tilt.is_none());
    ui.reduced_motion(true);
    win.set(vec![frame]);
    assert!(win.inner.state.borrow().tilt.is_none());
}

#[test]
fn desktop_glass_is_a_picture_with_room_to_lean() {
    let ui = Ui::new().unwrap();
    let win = Win::<()>::desktop(&ui, |_| {}).unwrap();
    win.origin(-26000, -26000, 1.5);
    let pic = Pic(Arc::new(Bitmap { w: 2, h: 1, px: vec![255; 8] }));
    let glass = |x: f32, rim| Frame {
        id: Key::of("glass"), rect: RectF { x: 0., y: 0., w: 200., h: 100. }, radius: [20.; 4],
        fill: Fill::Lens(Lens { pic: pic.clone(), bounds: [-x, 0., 1920., 1080.], rim }, Box::new(Fill::Color(WHITE.alpha(0.2)))),
        shadow: Shadow::Tile(0), background_opacity: 1., opacity: 1., from: None, into: None,
        content: crate::node::text("Sample", 14., 600), enter: None, leave: None,
    };
    let shown = || {
        let st = win.inner.state.borrow();
        (st.frames[0].glass_visual.clone().unwrap(), st.hwnd_rect, st.frames[0].bg_visual.Children().unwrap().Count().unwrap())
    };
    win.set(vec![glass(0., false)]);
    let (first, area, _) = shown();
    assert!(area.left <= -26000 - 27 && area.top <= -26000 - 21, "its left and top edges must not be cut off: {area:?}");
    assert!(!win.inner.host_backdrop.get(), "nothing behind the window is read");
    // Dragging moves the picture without building the glass again.
    win.set(vec![glass(300., false)]);
    assert!(shown().0 == first && shown().2 == 0);
    win.set(vec![glass(300., true)]);
    assert!(shown().2 == 1, "liquid glass has a rim");
}

#[test]
fn desktop_card_hits_only_the_projected_face() {
    use pilune_core::desktop::Size;
    use windows::Win32::System::StationsAndDesktops::{CreateDesktopW, SetThreadDesktop};
    use windows::Win32::UI::WindowsAndMessaging::{WindowFromPoint, WS_VISIBLE};
    let name = HSTRING::from(format!("PiluneWidgetHit{}", std::process::id()));
    let attach = move || {
        // SAFETY: The two test threads use a private desktop, never the input desktop.
        unsafe {
            let desk = CreateDesktopW(&name, None, None, Default::default(), 0x1ff, None).unwrap();
            SetThreadDesktop(desk).unwrap();
        }
    };
    attach();
    let (tx, rx) = std::sync::mpsc::channel();
    let (done, wait) = std::sync::mpsc::channel();
    let background = std::thread::spawn(move || {
        attach();
        // SAFETY: The simulated desktop belongs to this thread.
        unsafe {
            let hwnd = CreateWindowExW(WS_EX_NOACTIVATE, w!("STATIC"), None, WS_POPUP | WS_VISIBLE,
                0, 0, 1000, 1000, None, None, None, None).unwrap();
            tx.send(hwnd.0 as isize).unwrap();
            let _ = wait.recv_timeout(Duration::from_secs(30));
            DestroyWindow(hwnd).unwrap();
        }
    });
    let below = HWND(rx.recv().unwrap() as _);
    let ui = Ui::new().unwrap();
    for size in [Size::Small, Size::Medium, Size::Large] {
        for scale in [1., 1.25, 1.5, 2.] {
            let win = Win::<()>::desktop(&ui, |_| {}).unwrap();
            win.origin(80, 80, scale);
            let [w, h] = size.dimensions().map(|d| d as f32);
            win.set(vec![Frame {
                id: Key::of("widget-hit"), rect: RectF { x: 0., y: 0., w, h }, radius: [24.; 4],
                fill: Fill::Color(WHITE), shadow: Shadow::Tile(82), background_opacity: 1., opacity: 1.,
                from: None, into: None, content: crate::node::text("Sample", 14., 600), enter: None, leave: None,
            }]);
            win.visible(true);
            let check = |x: f32, y: f32, inside: bool| {
                let point = POINT { x: 80 + (x * scale).round() as i32, y: 80 + (y * scale).round() as i32 };
                let at = LPARAM((point.y as isize) << 16 | point.x as isize);
                let hit = win.inner.on_msg(win.hwnd(), WM_NCHITTEST, WPARAM(0), at).unwrap();
                assert_eq!(hit.0, if inside { HTCLIENT as isize } else { HTTRANSPARENT as isize }, "{size:?} {scale} {x},{y}");
                // SAFETY: Queries only the test desktop.
                let actual = unsafe { WindowFromPoint(point) };
                assert_eq!(actual, if inside { win.hwnd() } else { below }, "{size:?} {scale} {x},{y}");
            };
            check(w / 2., h / 2., true);
            check(2., 2., false);
            check(-3., h / 2., false);
            check(w / 2., h + 4., false);
            for (kind, rise, lean) in [(Hover::Lift, 1., 0.), (Hover::Tilt, 1., 1.), (Hover::Tilt, 1.8, 0.)] {
                win.hover_effect(kind);
                let mut st = win.inner.state.borrow_mut();
                let t = st.tilt.as_mut().unwrap();
                t.rise.snap(rise);
                t.lean.snap(Vector2 { x: lean, y: -lean });
                win.inner.widget_region(&st);
                drop(st);
                check(-1., h / 2., true);
                check(-13., h / 2., false);
                check(w / 2., h / 2., true);
                check(w + 12., h / 2., false);
                if lean != 0. && w > 300. { check(-6., h / 2., true); }
            }
        }
    }
    done.send(()).unwrap();
    background.join().unwrap();
}
