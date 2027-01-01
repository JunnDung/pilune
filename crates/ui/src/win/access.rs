//! UIA fragments are resolved against live layout on the window's STA.
#![allow(non_upper_case_globals)]
use super::*;
use crate::node::Control;
use windows::Win32::System::{
    Com::SAFEARRAY,
    Ole::{SafeArrayCreateVector, SafeArrayDestroy, SafeArrayPutElement},
    Variant::{VARIANT, VT_I4},
};
use windows::Win32::UI::Accessibility::*;
use windows::core::{
    BOOL, BSTR, Error, HRESULT, IUnknown, IUnknownImpl, PCWSTR, Result, implement,
};

fn gone() -> Error {
    Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32))
}

#[derive(Clone, PartialEq, Eq)]
struct Id {
    frame: Key,
    index: usize,
    name: String,
    role: UIA_CONTROLTYPE_ID,
}
struct Item {
    id: Id,
    rect: UiaRect,
    target: Option<TargetRef>,
    focused: bool,
    secret: bool,
    control: Control,
    value: Option<String>,
    click: bool,
}
enum Request {
    Read,
    Focus,
    Click,
    Edit(String),
    Slide(f64),
}
type Query = dyn Fn(Option<&Id>, Request) -> Result<Vec<Item>>;
struct Session {
    token: usize,
    hwnd: HWND,
    root: IRawElementProviderSimple,
    query: Box<Query>,
    focus: RefCell<Option<Id>>,
}
thread_local! {
    static SESSIONS: RefCell<Vec<Rc<Session>>> = const { RefCell::new(Vec::new()) };
}
#[cfg(test)]
pub(super) fn connected(hwnd: HWND) -> bool {
    session(hwnd).is_some()
}

fn session(hwnd: HWND) -> Option<Rc<Session>> {
    SESSIONS.with_borrow(|v| v.iter().find(|s| s.hwnd == hwnd).cloned())
}
pub(super) fn connect<A: Clone + PartialEq + 'static>(
    win: &Rc<WinInner<A>>,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let hwnd = win.hwnd;
    let s = session(hwnd).unwrap_or_else(|| {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
        let token = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let weak = Rc::downgrade(win);
        let s = Rc::new(Session {
            token,
            hwnd,
            root: Provider { token, id: None }.into(),
            query: Box::new(move |id, r| query(weak.upgrade().ok_or_else(gone)?.as_ref(), id, r)),
            focus: RefCell::new(None),
        });
        SESSIONS.with_borrow_mut(|v| v.push(s.clone()));
        s
    });
    // SAFETY: Original WM_GETOBJECT parameters, live STA provider.
    unsafe { UiaReturnRawElementProvider(hwnd, wp, lp, &s.root) }
}
pub(super) fn disconnect(hwnd: HWND) {
    let old = SESSIONS.with_borrow_mut(|v| {
        let i = v.iter().position(|s| s.hwnd == hwnd)?;
        Some(v.swap_remove(i))
    });
    if let Some(s) = old {
        // SAFETY: Remove the token first so reentrant calls fail.
        unsafe {
            let _ = UiaDisconnectProvider(&s.root);
        }
    }
}
pub(super) fn focus_changed(hwnd: HWND) {
    let Some(s) = session(hwnd) else { return };
    // SAFETY: Listener test has no preconditions.
    if !unsafe { UiaClientsAreListening() }.as_bool() {
        return;
    }
    let Ok(items) = (s.query)(None, Request::Read) else {
        return;
    };
    let id = items.into_iter().find(|i| i.focused).map(|i| i.id);
    if s.focus.replace(id.clone()) != id && id.is_some() {
        let p: IRawElementProviderSimple = Provider { token: s.token, id }.into();
        // SAFETY: No registry or window state borrow survives into UIA.
        unsafe {
            let _ = UiaRaiseAutomationEvent(&p, UIA_AutomationFocusChangedEventId);
        }
    }
}
#[cfg(test)]
pub(super) fn names<A: Clone + PartialEq + 'static>(win: &WinInner<A>) -> Vec<String> {
    query(win, None, Request::Read).unwrap().into_iter().map(|i| i.id.name).collect()
}
#[cfg(test)]
pub(super) fn focus_named<A: Clone + PartialEq + 'static>(win: &WinInner<A>, name: &str) {
    let items = query(win, None, Request::Read).unwrap();
    let item = items.iter().find(|i| i.id.name == name).unwrap();
    query(win, Some(&item.id), Request::Focus).unwrap();
}

fn query<A: Clone + PartialEq + 'static>(
    win: &WinInner<A>,
    id: Option<&Id>,
    request: Request,
) -> Result<Vec<Item>> {
    let st = win.state.try_borrow().map_err(|_| gone())?;
    let mut items = Vec::new();
    for f in &st.frames {
        if f.frame.opacity <= 0. {
            continue;
        }
        let mut walk = Walk {
            win,
            st: &st,
            f,
            next: 0,
            index: 0,
            items: &mut items,
        };
        walk.visit(&f.frame.content, &f.laid, f.frame.rect.y, None, false);
    }
    drop(st);
    if matches!(request, Request::Read) {
        return Ok(items);
    }
    let item = items.iter().find(|i| Some(&i.id) == id).ok_or_else(gone)?;
    let tr = item.target.ok_or_else(gone)?;
    let mut st = win.state.try_borrow_mut().map_err(|_| gone())?;
    let t = win.get_target(&st, tr).ok_or_else(gone)?;
    let event = match request {
        Request::Click => Some(Input::Do(
            t.gesture(Gesture::Click).cloned().ok_or_else(gone)?,
        )),
        Request::Slide(v) => {
            let Control::Slider { min, max, .. } = item.control else {
                return Err(gone());
            };
            let (low, high) = (f64::from(min), f64::from(max));
            if high <= low || !(low..=high).contains(&v) {
                return Err(Error::from_hresult(
                    windows::Win32::Foundation::E_INVALIDARG,
                ));
            }
            let d = t.drag.as_ref().ok_or_else(gone)?;
            let (make, slot) = (d.make, d.slot);
            let end = t.gesture(Gesture::DragEnd).cloned();
            drop(st);
            (win.on)(Input::Do(make(slot, ((v - low) / (high - low)) as f32)));
            if let Some(end) = end {
                (win.on)(Input::Do(end));
            }
            return Ok(Vec::new());
        }
        Request::Edit(value) if t.is_input => {
            win.activate_input_target(&mut st, tr, None);
            let field = st.input_state.as_mut().ok_or_else(gone)?;
            field.anchor = Some(0);
            field.caret = field.text.chars().count();
            drop(st);
            if let Some(e) = win.insert_pasted(&value) {
                (win.on)(e)
            }
            focus_changed(win.hwnd);
            return Ok(Vec::new());
        }
        Request::Focus => {
            if t.is_input {
                win.activate_input_target(&mut st, tr, None)
            } else {
                // A window that never takes the keyboard has no use for a ring that nothing would take away.
                if (win.takes_keys.get() || win.framed || st.button_filter.is_some()) && let Some(ring) = &st.focus_ring {
                    ring.show(t.rect, t.radius, st.scale);
                }
                if let Some(filter) = st.button_filter {
                    let action = t.gesture(Gesture::Click).filter(|a| filter(a)).cloned();
                    st.selected_button = action;
                }
                st.kbd_focus = Some(tr);
            }
            None
        }
        _ => return Err(gone()),
    };
    drop(st);
    if let Some(e) = event {
        (win.on)(e)
    }
    focus_changed(win.hwnd);
    Ok(Vec::new())
}
struct Walk<'a, A> {
    win: &'a WinInner<A>,
    st: &'a WinState<A>,
    f: &'a FrameVisual<A>,
    next: usize,
    index: usize,
    items: &'a mut Vec<Item>,
}
/// A number whose digits roll one by one is a row of single characters. It reads as one word.
fn rolling<A>(n: &Node<A>) -> Option<String> {
    let Kind::Row(k) = &n.kind else { return None };
    (k.len() > 1).then(|| k.iter().map(|n| match &n.kind {
        Kind::Text(t, _) if t.chars().count() == 1 => t.chars().next(),
        _ => None,
    }).collect()).flatten()
}
fn caption<A>(n: &Node<A>) -> String {
    match &n.kind {
        Kind::Text(t, _) => t.clone(),
        Kind::Input { hint, .. } => hint.clone(),
        Kind::Row(_) if let Some(s) = rolling(n) => s,
        Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) => k
            .iter()
            .map(caption)
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    }
}
impl<A: Clone + PartialEq + 'static> Walk<'_, A> {
    fn visit(&mut self, n: &Node<A>, l: &Laid, y: f32, clip: Option<RectF>, nested: bool) {
        if n.opacity <= 0. || l.rect.w <= 0. || l.rect.h <= 0. {
            return;
        }
        let f = self.f;
        let rect = RectF {
            x: l.rect.x + f.frame.rect.x,
            y: l.rect.y + y,
            ..l.rect
        };
        let index = self.index;
        self.index += 1;
        let target = if hit::is_target(n) {
            self.next += 1;
            f.hit.targets.get(self.next - 1).filter(|t| t.rect == rect)
        } else {
            None
        };
        let click = target.is_some_and(|t| t.gesture(Gesture::Click).is_some());
        let edit = matches!(n.kind, Kind::Input { .. });
        let action = click || edit || matches!(n.control, Control::Slider { .. });
        let number = !nested && rolling(n).is_some();
        if (action || number || (!nested && (matches!(n.kind, Kind::Text(..)) || n.label.is_some())))
            && let Some(bounds) = hit::rect_intersect(rect, clip.unwrap_or(f.frame.rect))
            && let Some(bounds) = hit::rect_intersect(bounds, f.frame.rect)
        {
            let role = match n.control {
                Control::Toggle(_) => UIA_CheckBoxControlTypeId,
                Control::Slider { .. } => UIA_SliderControlTypeId,
                Control::ListItem => UIA_ListItemControlTypeId,
                _ if edit => UIA_EditControlTypeId,
                _ if click => UIA_ButtonControlTypeId,
                _ => UIA_TextControlTypeId,
            };
            let name = n
                .label
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| caption(n));
            let tr = target.filter(|_| action).map(|t| TargetRef {
                frame_id: f.id,
                target_id: t.id,
            });
            let r = self
                .win
                .logical_to_screen_rect(self.st.origin, self.st.scale, bounds);
            let secret = matches!(n.kind, Kind::Input { secret: true, .. });
            let value = (edit && !secret).then(|| {
                self.st
                    .input_state
                    .as_ref()
                    .filter(|v| {
                        !v.secret
                            && Some(TargetRef {
                                frame_id: v.frame_id,
                                target_id: v.target_id,
                            }) == tr
                    })
                    .map(|v| v.text.clone())
                    .or_else(|| {
                        target
                            .filter(|t| !t.input_secret)?
                            .input_live
                            .as_ref()
                            .map(|v| v.value.clone())
                    })
                    .unwrap_or_default()
            });
            if action || !name.trim().is_empty() {
                self.items.push(Item {
                    id: Id {
                        frame: f.id,
                        index,
                        name,
                        role,
                    },
                    rect: UiaRect {
                        left: r.left.into(),
                        top: r.top.into(),
                        width: (r.right - r.left).into(),
                        height: (r.bottom - r.top).into(),
                    },
                    target: tr,
                    focused: tr.is_some() && tr == self.st.kbd_focus,
                    secret,
                    value,
                    click,
                    control: n.control,
                });
            }
        }
        let (clip, y) = if n.scroll {
            let Some(c) = hit::rect_intersect(clip.unwrap_or(rect), rect) else {
                return;
            };
            let offset = n
                .key
                .and_then(|k| self.st.scrolls.get(&k))
                .copied()
                .unwrap_or_default();
            (Some(c), y - offset.clamp(0., hit::scroll_limit(n, l)))
        } else {
            (clip, y)
        };
        if let Kind::Row(kids) | Kind::Col(kids) | Kind::Stack(kids) = &n.kind {
            for (child, laid) in kids.iter().zip(&l.kids) {
                self.visit(child, laid, y, clip, nested || action || number);
            }
        }
    }
}

#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IRawElementProviderFragmentRoot,
    IInvokeProvider,
    IToggleProvider,
    IValueProvider,
    IRangeValueProvider,
    Agile = false
)]
struct Provider {
    token: usize,
    id: Option<Id>,
}
impl Provider_Impl {
    fn session(&self) -> Result<Rc<Session>> {
        SESSIONS
            .with_borrow(|v| v.iter().find(|s| s.token == self.token).cloned())
            .ok_or_else(gone)
    }
    fn items(&self) -> Result<Vec<Item>> {
        (self.session()?.query)(None, Request::Read)
    }
    fn item(&self) -> Result<Item> {
        self.items()?
            .into_iter()
            .find(|i| Some(&i.id) == self.id.as_ref())
            .ok_or_else(gone)
    }
    fn act(&self, r: Request) -> Result<()> {
        (self.session()?.query)(self.id.as_ref(), r).map(|_| ())
    }
    fn child(&self, i: Option<&Item>) -> Result<IRawElementProviderFragment> {
        let id = i.ok_or_else(Error::empty)?.id.clone();
        Ok(Provider {
            token: self.token,
            id: Some(id),
        }
        .into())
    }
}
impl IRawElementProviderSimple_Impl for Provider_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }
    fn GetPatternProvider(&self, p: UIA_PATTERN_ID) -> Result<IUnknown> {
        if self.id.is_none() {
            return Err(Error::empty());
        }
        let i = self.item()?;
        let ok = match p {
            UIA_InvokePatternId => i.click,
            UIA_ValuePatternId => i.id.role == UIA_EditControlTypeId,
            UIA_TogglePatternId => matches!(i.control, Control::Toggle(_)),
            UIA_RangeValuePatternId => matches!(i.control, Control::Slider { .. }),
            _ => false,
        };
        if ok {
            Ok(self.to_interface())
        } else {
            Err(Error::empty())
        }
    }
    fn GetPropertyValue(&self, p: UIA_PROPERTY_ID) -> Result<VARIANT> {
        if self.id.is_none() {
            return Ok(match p {
                UIA_NamePropertyId => VARIANT::from("Pilune"),
                UIA_ControlTypePropertyId => UIA_PaneControlTypeId.0.into(),
                _ => VARIANT::default(),
            });
        }
        let i = self.item()?;
        Ok(match p {
            UIA_NamePropertyId => VARIANT::from(i.id.name.as_str()),
            UIA_ControlTypePropertyId => i.id.role.0.into(),
            UIA_IsEnabledPropertyId
            | UIA_IsControlElementPropertyId
            | UIA_IsContentElementPropertyId => true.into(),
            UIA_IsKeyboardFocusablePropertyId => i.target.is_some().into(),
            UIA_HasKeyboardFocusPropertyId => i.focused.into(),
            UIA_IsPasswordPropertyId => i.secret.into(),
            _ => VARIANT::default(),
        })
    }
    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        if self.id.is_some() {
            return Err(Error::empty());
        }
        // SAFETY: Token belongs to this STA and is removed at NC destruction.
        unsafe { UiaHostProviderFromHwnd(self.session()?.hwnd) }
    }
}
impl IRawElementProviderFragment_Impl for Provider_Impl {
    fn Navigate(&self, d: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let v = self.items()?;
        if let Some(id) = &self.id {
            let j = v.iter().position(|i| &i.id == id).ok_or_else(gone)?;
            match d {
                NavigateDirection_Parent => self.session()?.root.cast(),
                NavigateDirection_NextSibling => self.child(v.get(j + 1)),
                NavigateDirection_PreviousSibling => self.child(v.get(j.wrapping_sub(1))),
                _ => Err(Error::empty()),
            }
        } else {
            match d {
                NavigateDirection_FirstChild => self.child(v.first()),
                NavigateDirection_LastChild => self.child(v.last()),
                _ => Err(Error::empty()),
            }
        }
    }
    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        let Some(id) = &self.id else {
            return Ok(std::ptr::null_mut());
        };
        let values = [
            UiaAppendRuntimeId as i32,
            id.frame.0 as i32,
            (id.frame.0 >> 32) as i32,
            id.index as i32,
        ];
        // SAFETY: One-dimensional VT_I4 array. UIA owns it on success.
        unsafe {
            let a = SafeArrayCreateVector(VT_I4, 0, values.len() as u32);
            if a.is_null() {
                return Err(gone());
            }
            for (j, v) in values.iter().enumerate() {
                if let Err(e) = SafeArrayPutElement(a, &(j as i32), std::ptr::from_ref(v).cast()) {
                    let _ = SafeArrayDestroy(a);
                    return Err(e);
                }
            }
            Ok(a)
        }
    }
    fn BoundingRectangle(&self) -> Result<UiaRect> {
        if self.id.is_some() {
            return Ok(self.item()?.rect);
        }
        let mut r = RECT::default();
        // SAFETY: Live window, writable RECT.
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetWindowRect(self.session()?.hwnd, &mut r)?
        }
        Ok(UiaRect {
            left: r.left.into(),
            top: r.top.into(),
            width: (r.right - r.left).into(),
            height: (r.bottom - r.top).into(),
        })
    }
    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }
    fn SetFocus(&self) -> Result<()> {
        self.act(Request::Focus)
    }
    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        self.session()?.root.cast()
    }
}
impl IRawElementProviderFragmentRoot_Impl for Provider_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        let v = self.items()?;
        self.child(v.iter().rev().find(|i| {
            let r = i.rect;
            x >= r.left && x < r.left + r.width && y >= r.top && y < r.top + r.height
        }))
    }
    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        self.child(self.items()?.iter().find(|i| i.focused))
    }
}
impl IInvokeProvider_Impl for Provider_Impl {
    fn Invoke(&self) -> Result<()> {
        self.act(Request::Click)
    }
}
impl IToggleProvider_Impl for Provider_Impl {
    fn Toggle(&self) -> Result<()> {
        self.act(Request::Click)
    }
    fn ToggleState(&self) -> Result<ToggleState> {
        let Control::Toggle(on) = self.item()?.control else {
            return Err(gone());
        };
        Ok(if on { ToggleState_On } else { ToggleState_Off })
    }
}
impl IValueProvider_Impl for Provider_Impl {
    fn SetValue(&self, val: &PCWSTR) -> Result<()> {
        // SAFETY: UIA passes a null-terminated UTF-16 string.
        let value = unsafe { val.to_string() }.map_err(|_| gone())?;
        self.act(Request::Edit(value))
    }
    fn Value(&self) -> Result<BSTR> {
        self.item()?
            .value
            .map(|s| BSTR::from(s.as_str()))
            .ok_or_else(|| Error::from_hresult(windows::Win32::Foundation::E_ACCESSDENIED))
    }
    fn IsReadOnly(&self) -> Result<BOOL> {
        Ok(false.into())
    }
}
impl IRangeValueProvider_Impl for Provider_Impl {
    fn SetValue(&self, v: f64) -> Result<()> {
        self.act(Request::Slide(v))
    }
    fn Value(&self) -> Result<f64> {
        let Control::Slider { value: v, .. } = self.item()?.control else {
            return Err(gone());
        };
        Ok(v.into())
    }
    fn IsReadOnly(&self) -> Result<BOOL> {
        Ok(false.into())
    }
    fn Minimum(&self) -> Result<f64> {
        let Control::Slider { min, .. } = self.item()?.control else {
            return Err(gone());
        };
        Ok(min.into())
    }
    fn Maximum(&self) -> Result<f64> {
        let Control::Slider { max, .. } = self.item()?.control else {
            return Err(gone());
        };
        Ok(max.into())
    }
    fn LargeChange(&self) -> Result<f64> {
        Ok(10.)
    }
    fn SmallChange(&self) -> Result<f64> {
        Ok(1.)
    }
}
