//! Stage observes the workspace engine. It never changes window visibility.
use super::*;
use windows::Win32::Foundation::LRESULT;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Accessibility::{CUIAutomation8, IUIAutomation2, UIA_ListControlTypeId};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GA_ROOT, HC_ACTION, LLMHF_INJECTED, MSLLHOOKSTRUCT, WH_MOUSE_LL, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE,
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Column {
    pub cards: Vec<(WindowId, bool)>,
    pub covered: bool,
}

pub enum Update {
    Columns(Vec<Column>),
    Peek(Option<usize>),
}

pub type Output = Box<dyn Fn(Update) + Send>;

pub(super) struct Stage {
    pub apps: HashMap<(WindowId, u32), String>,
    pub emit: Output,
    pub last: Vec<Column>,
    hook: Option<MouseThread>,
    pub _events: Hooks,
}

impl Stage {
    pub fn new(emit: Output) -> Self {
        use windows::Win32::UI::WindowsAndMessaging::EVENT_OBJECT_CLOAKED;
        Self {
            emit, last: vec![], apps: HashMap::new(), hook: None,
            _events: Hooks::on(&[(EVENT_OBJECT_CLOAKED, EVENT_OBJECT_CLOAKED)]),
        }
    }

    pub fn watch(&mut self, edges: Vec<(usize, Rect, bool)>, desktop: bool) {
        if !desktop && edges.is_empty() {
            self.hook = None;
            return;
        }
        if self.hook.is_none() {
            self.hook = MouseThread::start();
        }
        if let Some(hook) = &self.hook {
            let _ = hook.send.send(Some((edges, desktop)));
            hook.wake();
        }
    }

    pub fn publish(&mut self, columns: Vec<Column>) {
        if self.last != columns {
            self.last = columns;
            (self.emit)(Update::Columns(self.last.clone()));
        }
    }
}

pub(super) fn identity(face: HWND, pid: u32) -> String {
    let frame = apps::is_class(face, "ApplicationFrameWindow");
    let child = frame.then(|| apps::find_uwp_child(face, pid)).flatten();
    let effective = child.map_or(pid, |(_, p)| p);
    let (app, path) = apps::query_process_identity(effective);
    apps::window_aumid(face).or_else(|| child.and_then(|(h, _)| apps::window_aumid(h)))
        .or(app).or_else(|| path.filter(|_| !frame || child.is_some()))
        .map(|s| s.to_lowercase()).unwrap_or_else(|| format!("window:{:?}", face.0))
}

pub(super) const CLICK: u32 = WM_APP + 2;
pub(super) const PEEK: u32 = WM_APP + 3;

type Watch = (Vec<(usize, Rect, bool)>, bool);

struct MouseThread {
    id: u32,
    send: Sender<Option<Watch>>,
    worker: Option<JoinHandle<()>>,
}

impl MouseThread {
    fn start() -> Option<Self> {
        // SAFETY: Only numeric messages go back to the engine's existing queue.
        let engine = unsafe { GetCurrentThreadId() };
        let (send, changes) = mpsc::channel::<Option<Watch>>();
        let (ready, started) = mpsc::sync_channel(1);
        let worker = thread::Builder::new().name("stage-mouse".into()).spawn(move || {
            let mut msg = MSG::default();
            POINTER.with_borrow_mut(|p| p.engine = engine);
            // SAFETY: Create this thread's queue before publishing its ID.
            let id = unsafe {
                let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                GetCurrentThreadId()
            };
            let Ok(_hook) = crate::keys::Hook::install(WH_MOUSE_LL, mouse) else { return };
            if ready.send(id).is_err() { return; }
            // SAFETY: GetMessage dispatches the low-level hook on this thread.
            while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
                if msg.message != WM_APP { continue; }
                for change in changes.try_iter() {
                    let Some((edges, desktop)) = change else { return };
                    POINTER.with_borrow_mut(|p| {
                        p.edges = edges;
                        p.desktop = desktop;
                        if !desktop { p.down = None; }
                        p.peek = p.peek.filter(|i| p.edges.iter().any(|e| e.0 == *i));
                    });
                }
            }
        }).ok()?;
        Some(Self { id: started.recv().ok()?, send, worker: Some(worker) })
    }

    fn wake(&self) {
        // SAFETY: Wake the hook's queue without passing any pointers.
        crate::worker::post_shutdown(|| unsafe { PostThreadMessageW(self.id, WM_APP, WPARAM(0), LPARAM(0)) });
    }
}

impl Drop for MouseThread {
    fn drop(&mut self) {
        let _ = self.send.send(None);
        self.wake();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[derive(Default)]
struct Pointer {
    engine: u32,
    edges: Vec<(usize, Rect, bool)>,
    desktop: bool,
    down: Option<POINT>,
    peek: Option<usize>,
}

thread_local! {
    static POINTER: RefCell<Pointer> = RefCell::new(Pointer::default());
}

impl Pointer {
    fn motion(&mut self, at: POINT) -> bool {
        let next = self.edges.iter().find_map(|&(i, r, right)| {
            let x = if right { r.x + r.w - 1 - at.x } else { at.x - r.x };
            let width = if self.peek == Some(i) { r.w } else { 1 };
            ((0..width).contains(&x) && (r.y..r.y + r.h).contains(&at.y)).then_some(i)
        });
        std::mem::replace(&mut self.peek, next) != next
    }
}

unsafe extern "system" fn mouse(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: Windows supplies a live mouse record for HC_ACTION. No shell calls in the hook.
        let event = unsafe { &*(l.0 as *const MSLLHOOKSTRUCT) };
        if event.flags & LLMHF_INJECTED == 0 {
            let at = event.pt;
            POINTER.with_borrow_mut(|p| {
                let (msg, x, y) = match w.0 as u32 {
                    WM_MOUSEMOVE if p.motion(at) => (PEEK, p.peek.unwrap_or(usize::MAX), 0),
                    WM_LBUTTONDOWN if p.desktop => { p.down = Some(at); return; }
                    WM_LBUTTONUP if p.down.take().is_some_and(|a| a.x.abs_diff(at.x) < 4 && a.y.abs_diff(at.y) < 4) =>
                        (CLICK, at.x as usize, at.y as isize),
                    _ => return,
                };
                // SAFETY: Only numeric values go to the engine's queue.
                let _ = unsafe { PostThreadMessageW(p.engine, msg, WPARAM(x), LPARAM(y)) };
            });
        }
    }
    // SAFETY: Pass all input through unchanged.
    unsafe { CallNextHookEx(None, code, w, l) }
}

pub fn blank(at: POINT) -> bool {
    // SAFETY: Read-only checks on the engine's COM thread. Fail closed on unknown shell layouts.
    unsafe {
        let h = WindowFromPoint(at);
        let root = GetAncestor(h, GA_ROOT);
        if !apps::is_class(root, "Progman") && !apps::is_class(root, "WorkerW") { return false; }
        // With the desktop icons hidden, their view takes the pointer instead of the list.
        if h == root || apps::is_class(h, "SHELLDLL_DefView") { return true; }
        if !apps::is_class(h, "SysListView32") { return false; }
        let Ok(ui): windows::core::Result<IUIAutomation2> = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) else { return false };
        let _ = ui.SetConnectionTimeout(150);
        let _ = ui.SetTransactionTimeout(150);
        ui.ElementFromPoint(at).and_then(|e| e.CurrentControlType()).is_ok_and(|t| t == UIA_ListControlTypeId)
    }
}

#[test]
fn edge_entry_and_exit_only() {
    let mut p = Pointer { edges: vec![(1, Rect { x: -240, y: 10, w: 240, h: 1000 }, true)], ..Default::default() };
    assert!(!p.motion(POINT { x: -2, y: 20 }));
    assert!(p.motion(POINT { x: -1, y: 20 }));
    assert!(!p.motion(POINT { x: -220, y: 20 }));
    assert!(p.motion(POINT { x: -241, y: 20 }));
    assert_eq!(p.peek, None);
}
