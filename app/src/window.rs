//! The program's own window on Windows. It shows the same screens a browser would,
//! using the web view that is part of Windows 10 and 11.

use crate::util::*;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::WindowBuilder;
use wry::{WebContext, WebViewBuilder};

enum Signal {
    Quit,
}

/// Opens the window and stays in it until it is closed, then ends the program.
/// Comes back, with the reason, only when the window could not be opened.
pub fn run(url: &str) -> String {
    let event_loop = EventLoopBuilder::<Signal>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    *crate::QUIT_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(move || {
        let _ = proxy.send_event(Signal::Quit);
    }));

    let window = match WindowBuilder::new()
        .with_title("SQL Cron Pipeline")
        .with_inner_size(LogicalSize::new(1120.0, 760.0))
        .with_min_inner_size(LogicalSize::new(720.0, 520.0))
        .with_visible(false)
        .build(&event_loop)
    {
        Ok(w) => w,
        Err(e) => return e.to_string(),
    };
    // The web view keeps its own files in the program's data folder, not next to the .exe.
    let mut context = WebContext::new(Some(conf().data_dir.join("window")));
    let webview = match WebViewBuilder::new_with_web_context(&mut context).with_url(url).build(&window) {
        Ok(w) => w,
        Err(e) => return e.to_string(),
    };
    // Shown only now, so a PC without the web view never sees an empty window.
    window.set_visible(true);

    event_loop.run(move |event, _, control_flow| {
        let _keep = (&webview, &window);
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(Signal::Quit) | Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                *control_flow = ControlFlow::Exit;
            }
            _ => {}
        }
    })
}

/// Gives the program a text window when it has no window of its own, so there is something
/// to read and something to close. Used when the screens are shown in the web browser.
pub fn show_console(make_one: bool) {
    #[link(name = "kernel32")]
    extern "system" {
        fn AttachConsole(process: u32) -> i32;
        fn AllocConsole() -> i32;
        fn SetConsoleTitleW(title: *const u16) -> i32;
    }
    unsafe {
        // First try the terminal the program was started from, if there is one.
        if AttachConsole(u32::MAX) == 0 && make_one && AllocConsole() != 0 {
            let title: Vec<u16> = "SQL Cron Pipeline".encode_utf16().chain(std::iter::once(0)).collect();
            SetConsoleTitleW(title.as_ptr());
        }
    }
}

/// Shows a message in a small box, for problems that happen before any window exists.
pub fn message_box(text: &str) {
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(hwnd: *mut std::ffi::c_void, text: *const u16, caption: *const u16, kind: u32) -> i32;
    }
    let wide = |t: &str| t.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (body, title) = (wide(text), wide("SQL Cron Pipeline"));
    unsafe {
        MessageBoxW(std::ptr::null_mut(), body.as_ptr(), title.as_ptr(), 0x30);
    }
}
