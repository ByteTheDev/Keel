//! iOS: the application's loop inside UIKit's.
//!
//! An application owns its loop (`while true { window.step() }`), but `UIApplicationMain` never
//! returns and winit cannot be pumped on iOS. So the application runs as a coroutine on the main
//! thread: the event loop resumes it after handling events, and where other platforms would pump
//! the loop, it yields. Everything stays on one thread.

use crate::window::{UserEvent, Windows};
use corosensei::{Coroutine, CoroutineResult, Yielder};
use std::cell::Cell;
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::window::WindowId;

/// Layout and painting recurse with the depth of the document.
const STACK: usize = 8 << 20;

/// What the application hands the event loop when it has nothing to do: the windows to drive.
type Waiting = *mut Windows;

thread_local! {
    static YIELDER: Cell<*const Yielder<(), Waiting>> = const { Cell::new(std::ptr::null()) };
    static PROXY: std::cell::RefCell<Option<EventLoopProxy<UserEvent>>> = const { std::cell::RefCell::new(None) };
}

pub(crate) fn proxy() -> Result<EventLoopProxy<UserEvent>, String> {
    PROXY.with(|p| p.borrow().clone()).ok_or_else(|| "on iOS the application is started through `keel_ios_main`".into())
}

/// Hand control to the event loop until it has handled something.
pub(crate) fn wait(windows: &mut Windows) {
    let yielder = YIELDER.with(Cell::get);
    assert!(!yielder.is_null(), "pumped outside the application's coroutine");
    // The pointer is set on entry to the coroutine, which is what is running now.
    unsafe { (*yielder).suspend(windows as *mut Windows) };
}

struct App {
    application: Coroutine<(), Waiting, i32>,
    windows: Option<Waiting>,
}

impl App {
    fn resume(&mut self) {
        match self.application.resume(()) {
            CoroutineResult::Yield(windows) => self.windows = Some(windows),
            // The application's `main` returned: there is nothing left to show.
            CoroutineResult::Return(code) => std::process::exit(code),
        }
    }

    /// The windows, which the suspended application is not touching.
    fn windows(&mut self) -> Option<&mut Windows> {
        self.windows.map(|w| unsafe { &mut *w })
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.windows.is_none() {
            self.resume();
        }
        if let Some(w) = self.windows() {
            w.resumed(event_loop);
        }
    }

    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(w) = self.windows() {
            w.suspended(event_loop);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if let Some(w) = self.windows() {
            w.window_event(event_loop, id, event);
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        if let Some(w) = self.windows() {
            w.user_event(event_loop, event);
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(w) = self.windows() {
            w.about_to_wait(event_loop);
            self.resume();
        }
    }
}

/// Run `application` (a Keel program's `main`) under `UIApplicationMain`. Does not return.
pub fn run(application: impl FnOnce() -> i32 + 'static) -> Result<(), String> {
    // The container root is read-only: keep the application's data where it may write.
    if let Some(home) = std::env::var_os("HOME") {
        std::env::set_var("XDG_DATA_HOME", std::path::Path::new(&home).join("Library/Application Support"));
    }
    let event_loop = EventLoop::<UserEvent>::with_user_event().build().map_err(|e| format!("event loop: {e}"))?;
    PROXY.with(|p| *p.borrow_mut() = Some(event_loop.create_proxy()));
    let stack = corosensei::stack::DefaultStack::new(STACK).map_err(|e| format!("application stack: {e}"))?;
    let application = Coroutine::with_stack(stack, move |yielder, ()| {
        YIELDER.with(|y| y.set(yielder));
        application()
    });
    event_loop.run_app(&mut App { application, windows: None }).map_err(|e| format!("event loop: {e}"))
}
