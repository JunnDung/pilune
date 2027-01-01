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
        Ok(Self { kind, frame: f.id, props, light, raised: false, scale })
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
        self.props.StartAnimation(h!("Lean"), &Spring::Slide.vector2(comp, lean, None)?)?;
        if self.raised != (rise > 0.) || rise > 1. {
            self.props.StartAnimation(h!("Rise"), &Spring::Slide.scalar(comp, rise, None)?)?;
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
        self.inner.sync_tilt(&mut st);
    }

    /// Held by the mouse: higher than under a resting pointer, and flat.
    pub fn held(&self, on: bool) {
        let mut st = self.inner.state.borrow_mut();
        if let Some(t) = &mut st.tilt { let _ = t.aim(self.inner.ui.compositor(), if on { 1.8 } else { 0. }, None); }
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
