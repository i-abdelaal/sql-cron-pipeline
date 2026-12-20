//! SQL Cron Pipeline - runs SQL files in order, on a schedule, with a simple screen to set it up.
//!
//! On Windows it opens its own window. On Linux and Mac it prints a link to open in a browser,
//! because servers usually have no screen of their own.
//!
//! Options:  --browser      use the web browser instead of the program's own window
//!           --no-browser   open nothing, only print the link
//!           --port=8765    the local port to use
//!           --no-update    never look for a newer version
#![cfg_attr(windows, windows_subsystem = "windows")]

mod check;
mod clients;
mod http;
mod jobs;
mod sched;
mod script;
mod update;
mod util;
#[cfg(windows)]
mod window;

use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use util::*;

/// True while the screens are shown in the program's own window, not a browser tab.
pub static OWN_WINDOW: AtomicBool = AtomicBool::new(false);
/// What to do when the screen asks to close the program.
pub static QUIT_HOOK: Mutex<Option<Box<dyn Fn() + Send>>> = Mutex::new(None);

fn say(line: &str) {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{}", line);
    let _ = out.flush();
}

/// Reports a problem that stops the program from starting.
fn fatal(msg: &str, quiet: bool) -> i32 {
    say(msg);
    #[cfg(windows)]
    if !quiet {
        window::message_box(msg);
    }
    let _ = quiet;
    1
}

/// Tidies a folder path on Windows so every part of the program writes it the same way.
fn tidy_dir(raw: PathBuf) -> PathBuf {
    if !cfg!(windows) {
        return raw;
    }
    let text = path_text(&raw).replace('/', "\\");
    let (lead, rest) = if text.starts_with("\\\\") { ("\\\\", &text[2..]) } else { ("", &text[..]) };
    let mut rest = rest.to_string();
    while rest.contains("\\\\") {
        rest = rest.replace("\\\\", "\\");
    }
    if rest.len() > 3 && rest.ends_with('\\') {
        rest.pop();
    }
    PathBuf::from(format!("{}{}", lead, rest))
}

fn open_browser(url: &str) {
    let cmd: Vec<String> = if cfg!(windows) {
        strs(&["rundll32", "url.dll,FileProtocolHandler", url])
    } else if cfg!(target_os = "macos") {
        strs(&["open", url])
    } else {
        strs(&["xdg-open", url])
    };
    let mut c = new_command(&cmd[0]);
    c.args(&cmd[1..]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    let _ = c.spawn();
}

fn wait_until_closed() {
    while !http::STOPPING.load(Ordering::SeqCst) {
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    std::thread::sleep(std::time::Duration::from_millis(200));
}

fn real_main() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let headless = args.iter().any(|a| a == "--no-browser");
    let want_browser = args.iter().any(|a| a == "--browser");

    let forced = std::env::var("SQL_PIPELINE_UI_FORCE_OS").unwrap_or_default();
    let this_os: &'static str = match forced.as_str() {
        "windows" => "windows",
        "unix" => "unix",
        _ => {
            if cfg!(windows) {
                "windows"
            } else {
                "unix"
            }
        }
    };
    let data_dir = match std::env::var_os("SQL_PIPELINE_UI_HOME").filter(|v| !v.is_empty()) {
        Some(v) => PathBuf::from(v),
        None => home_dir().join(".sql_pipeline"),
    };
    let data_dir = tidy_dir(std::path::absolute(&data_dir).unwrap_or(data_dir));
    // After "Restart to update" the new program takes over the same link, so the open screen keeps working.
    let resume: Option<(u16, String)> = std::env::var(update::RESUME_VAR).ok().and_then(|v| {
        let (port, key) = v.split_once(':')?;
        let key_ok = key.len() >= 20 && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        Some((port.parse().ok()?, key.to_string())).filter(|_| key_ok)
    });
    std::env::remove_var(update::RESUME_VAR);
    let token = match &resume {
        Some((_, key)) => key.clone(),
        None => {
            use base64::Engine as _;
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(random_bytes(24))
        }
    };
    let _ = CONFIG.set(Config {
        this_os,
        data_dir: data_dir.clone(),
        fake_scheduler: std::env::var("SQL_PIPELINE_UI_FAKE_SCHEDULER").map(|v| v == "1").unwrap_or(false),
        token: token.clone(),
    });

    if this_os == "windows" && check::has_win_bad(&path_text(&data_dir)) {
        return fatal(
            &format!(
                "The folder {} contains a character this program cannot work with on Windows.",
                path_text(&data_dir)
            ),
            headless,
        );
    }
    if let Err(e) = std::fs::create_dir_all(jobs_dir()) {
        return fatal(
            &format!("SQL Cron Pipeline could not create its folder {}: {}", path_text(&data_dir), e),
            headless,
        );
    }

    let mut want: u16 = 8765;
    for a in &args {
        if let Some(p) = a.strip_prefix("--port=") {
            match p.parse() {
                Ok(n) => want = n,
                Err(_) => return fatal("The port must be a number, for example --port=8765", headless),
            }
        }
    }
    if let Some((port, _)) = &resume {
        // The program this one replaces needs a moment to let go of the port.
        want = *port;
        for _ in 0..60 {
            match std::net::TcpListener::bind(("127.0.0.1", want)) {
                Ok(_) => break,
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(250)),
            }
        }
    }
    let server = match tiny_http::Server::http(("127.0.0.1", want)).or_else(|_| tiny_http::Server::http(("127.0.0.1", 0))) {
        Ok(sv) => Arc::new(sv),
        Err(_) => return fatal("SQL Cron Pipeline could not start. Another program may be in the way.", headless),
    };
    let port = server.server_addr().to_ip().map(|a| a.port()).unwrap_or(want);
    PORT.store(port, Ordering::SeqCst);
    let url = format!("http://127.0.0.1:{}/?key={}", port, token);

    let use_window = cfg!(windows) && !headless && !want_browser;
    OWN_WINDOW.store(use_window, Ordering::SeqCst);

    // With no window of its own, the program needs a text window to show the link in.
    #[cfg(windows)]
    if !use_window {
        window::show_console(!headless);
    }

    say("");
    say(&if resume.is_some() {
        format!("  SQL Cron Pipeline was updated to version {} and is running.", update::VERSION)
    } else {
        format!("  SQL Cron Pipeline {} is running.", update::VERSION)
    });
    say("");
    say(if use_window { "  The screens are also at this link:" } else { "  If your browser did not open, copy this link into it:" });
    say(&format!("  {}", url));
    say("");
    let no_screen = cfg!(unix)
        && !cfg!(target_os = "macos")
        && std::env::var_os("DISPLAY").is_none()
        && std::env::var_os("WAYLAND_DISPLAY").is_none();
    if no_screen {
        say("  This computer seems to have no screen (a server you reach over SSH).");
        say("  On your own computer, open a new terminal and type, with your own login:");
        say(&format!("      ssh -L {0}:127.0.0.1:{0} YOUR_USER@THIS_SERVER", port));
        say("  Then open the link above in the browser on your own computer.");
        say("");
    }
    if !use_window {
        say("  Keep this window open while you use the program.");
        say("  You can close it when you are done. Your scheduled jobs keep running without it.");
        say("");
    }

    let on_quit: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {
        if let Some(hook) = QUIT_HOOK.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            hook();
        }
    });
    let _workers = http::start(server, on_quit);
    let no_update = args.iter().any(|a| a == "--no-update")
        || std::env::var("SQL_PIPELINE_UI_NO_UPDATE").map(|v| v == "1").unwrap_or(false);
    update::start(&args, no_update);

    #[cfg(windows)]
    if use_window {
        // Returns only when the window could not be opened; otherwise the program ends inside it.
        let problem = window::run(&url);
        OWN_WINDOW.store(false, Ordering::SeqCst);
        *QUIT_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = None;
        window::show_console(true);
        say("");
        say("  SQL Cron Pipeline is running in your web browser.");
        say(&format!("  (Its own window could not open: {})", problem));
        say("");
        say("  If your browser did not open, copy this link into it:");
        say(&format!("  {}", url));
        say("");
        say("  Keep this window open while you use the program.");
        say("  You can close it when you are done. Your scheduled jobs keep running without it.");
        say("");
        if resume.is_none() {
            open_browser(&url);
        }
        wait_until_closed();
        say("  SQL Cron Pipeline has stopped. Your scheduled jobs keep running.");
        return 0;
    }

    // After an update the screen is already open in the browser.
    if !headless && !no_screen && resume.is_none() {
        open_browser(&url);
    }
    wait_until_closed();
    say("  SQL Cron Pipeline has stopped. Your scheduled jobs keep running.");
    0
}

fn main() {
    std::process::exit(real_main());
}
