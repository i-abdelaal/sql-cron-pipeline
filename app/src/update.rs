//! Updates. The program looks for a newer version in the background, downloads it quietly,
//! checks that it really comes from the publisher, and only then offers "Restart to update".
//!
//! Nothing here ever interrupts the user or delays the start: with no internet, a slow server
//! or a file that fails its checks, the program simply stays on the version it has.
//!
//! Where to look and which key to trust are in `app/update.conf`. With that file left empty
//! the program never looks for updates.

use crate::util::*;
use ed25519_dalek::{Signature, VerifyingKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const SETTINGS: &str = include_str!("../update.conf");
/// The version of this program.
pub const VERSION: &str = match option_env!("SQL_PIPELINE_BUILD_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};
const MAX_PROGRAM_BYTES: u64 = 100 * 1024 * 1024;
const HOURS_BETWEEN_CHECKS: u64 = 6;
/// Handed to the restarted program so the open screen keeps working: "port:key".
pub const RESUME_VAR: &str = "SQL_PIPELINE_UI_RESUME";

struct State {
    /// "off": never looks.  "none": nothing new.  "ready": downloaded and checked.
    /// "manual": a new version exists but this program may not replace its own file.
    status: &'static str,
    version: String,
    staged: Option<PathBuf>,
    sha256: String,
}

static STATE: Mutex<State> = Mutex::new(State { status: "off", version: String::new(), staged: None, sha256: String::new() });
/// The program's own file and how it was started, noted at the start because the file is replaced later.
static SELF: OnceLock<(PathBuf, Vec<String>)> = OnceLock::new();

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// One setting from update.conf. A value given when the program was built wins.
fn setting(name: &str) -> String {
    let built = match name {
        "address" => option_env!("SQL_PIPELINE_UPDATE_ADDRESS"),
        "public_key" => option_env!("SQL_PIPELINE_UPDATE_KEY"),
        "download_page" => option_env!("SQL_PIPELINE_UPDATE_PAGE"),
        _ => None,
    };
    if let Some(v) = built.filter(|v| !v.trim().is_empty()) {
        return v.trim().to_string();
    }
    for line in SETTINGS.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == name {
                return v.trim().to_string();
            }
        }
    }
    String::new()
}

/// Which download this computer needs. None when no ready-made file exists for it.
fn platform() -> Option<&'static str> {
    if cfg!(all(windows, target_arch = "x86_64")) {
        Some("windows-x64")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("linux-x64")
    } else {
        None
    }
}

/// Only safe web addresses: https, or this same computer (used when testing).
fn address_ok(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://127.0.0.1:"))
        && url.len() < 500
        && url.chars().all(|c| c.is_ascii_graphic() && !"\"'`\\<>{}|^".contains(c))
}

fn version_numbers(v: &str) -> Option<Vec<u64>> {
    if v.is_empty() || v.len() > 20 {
        return None;
    }
    let parts: Option<Vec<u64>> = v.split('.').map(|p| if p.len() <= 6 { p.parse().ok() } else { None }).collect();
    parts.filter(|p| p.len() <= 4)
}

/// True only when `offered` is really newer, so the program can never be moved back to an older version.
fn is_newer(offered: &str, current: &str) -> bool {
    match (version_numbers(offered), version_numbers(current)) {
        (Some(mut a), Some(mut b)) => {
            let n = a.len().max(b.len());
            a.resize(n, 0);
            b.resize(n, 0);
            a > b
        }
        _ => false,
    }
}

fn file_sha256(path: &Path) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut h = Sha256::new();
    std::io::copy(&mut f, &mut h).ok()?;
    Some(h.finalize().iter().map(|b| format!("{:02x}", b)).collect())
}

/// The exact words the publisher signs for one file. Version and platform are part of it,
/// so an old file cannot be passed off as a new one.
pub fn signed_text(version: &str, platform: &str, file: &str, size: u64, sha256: &str) -> String {
    format!("sql-cron-pipeline-update\n{}\n{}\n{}\n{}\n{}", version, platform, file, size, sha256)
}

fn signature_ok(text: &str, signature_b64: &str) -> bool {
    use base64::Engine as _;
    let b64 = base64::engine::general_purpose::STANDARD;
    let key: Option<[u8; 32]> = b64.decode(setting("public_key")).ok().and_then(|k| k.try_into().ok());
    let sig: Option<[u8; 64]> = b64.decode(signature_b64.trim()).ok().and_then(|k| k.try_into().ok());
    match (key.and_then(|k| VerifyingKey::from_bytes(&k).ok()), sig) {
        (Some(key), Some(sig)) => key.verify_strict(text.as_bytes(), &Signature::from_bytes(&sig)).is_ok(),
        _ => false,
    }
}

/// Downloads one file with the computer's own download tool. False on any problem.
fn fetch(url: &str, dest: &Path, max_bytes: u64, seconds: u64) -> bool {
    if !address_ok(url) {
        return false;
    }
    let _ = std::fs::remove_file(dest);
    let dest_text = path_text(dest);
    let only = if url.starts_with("https://") { "=https" } else { "=http" };
    let (max, secs) = (max_bytes.to_string(), seconds.to_string());
    let cmd: Vec<String> = if let Some(curl) = which("curl") {
        strs(&[
            &curl, "-f", "-s", "-L", "--proto", only, "--proto-redir", only, "--connect-timeout", "15", "--max-time", &secs,
            "--max-filesize", &max, "--max-redirs", "5", "-o", &dest_text, "--", url,
        ])
    } else if let Some(wget) = which("wget").filter(|_| cfg!(unix)) {
        strs(&[&wget, "-q", "-T", "20", "-O", &dest_text, url])
    } else {
        return false;
    };
    let (code, _) = run(&cmd, None, &[], seconds + 10);
    let size = std::fs::metadata(dest).map(|m| m.len()).unwrap_or(u64::MAX);
    if code != 0 || size > max_bytes {
        let _ = std::fs::remove_file(dest);
        return false;
    }
    true
}

fn own_file() -> Option<&'static PathBuf> {
    SELF.get().map(|s| &s.0)
}

fn beside(exe: &Path, ending: &str) -> PathBuf {
    let name = exe.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    exe.with_file_name(format!("{}.{}", name, ending))
}

/// Looks for a newer version once. Leaves everything as it was unless a new file passed every check.
fn check_once() {
    let (Some(platform), Some(exe)) = (platform(), own_file()) else { return };
    let address = setting("address");
    let list_file = conf().data_dir.join("update_check.json");
    if !fetch(&address, &list_file, 64 * 1024, 30) {
        return;
    }
    let listing: Value = match std::fs::read_to_string(&list_file).ok().and_then(|t| serde_json::from_str(&t).ok()) {
        Some(v) => v,
        None => return,
    };
    let _ = std::fs::remove_file(&list_file);
    let version = s(&listing, "version");
    if !is_newer(&version, VERSION) {
        return;
    }
    let entry = get(get(&listing, "files"), platform);
    let (file, sha256, signature) = (s(entry, "file"), s(entry, "sha256").to_lowercase(), s(entry, "signature"));
    let size = get(entry, "size").as_u64().unwrap_or(0);
    let name_ok = !file.is_empty()
        && file.len() < 100
        && !file.starts_with('.')
        && file.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    if !name_ok || size == 0 || size > MAX_PROGRAM_BYTES || sha256.len() != 64 {
        return;
    }
    // The signature is checked before anything is downloaded.
    if !signature_ok(&signed_text(&version, platform, &file, size, &sha256), &signature) {
        return;
    }
    {
        let st = state();
        if st.status == "ready" && st.version == version {
            return;
        }
    }
    let staged = beside(exe, "new");
    // A program in a folder it may not write to cannot replace itself: point to the download page instead.
    if std::fs::File::create(&staged).is_err() {
        let mut st = state();
        st.status = "manual";
        st.version = version;
        return;
    }
    let base = &address[..address.rfind('/').map(|i| i + 1).unwrap_or(address.len())];
    let good = fetch(&format!("{}{}", base, file), &staged, size, 900)
        && std::fs::metadata(&staged).map(|m| m.len()).ok() == Some(size)
        && file_sha256(&staged).as_deref() == Some(sha256.as_str());
    if !good {
        let _ = std::fs::remove_file(&staged);
        return;
    }
    let mut st = state();
    st.status = "ready";
    st.version = version;
    st.staged = Some(staged);
    st.sha256 = sha256;
}

/// Starts looking for updates in the background. `args` are the options the program was started with.
pub fn start(args: &[String], switched_off: bool) {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => return,
    };
    let _ = SELF.set((exe.clone(), args.to_vec()));
    let ready = platform().is_some() && address_ok(&setting("address")) && !setting("public_key").is_empty();
    std::thread::spawn(move || {
        // Left-overs of an earlier update. The old program may still be closing, so try a few times.
        for _ in 0..10 {
            let _ = std::fs::remove_file(beside(&exe, "old"));
            if !beside(&exe, "old").exists() {
                break;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        let _ = std::fs::remove_file(beside(&exe, "new"));
        if !ready || switched_off {
            return;
        }
        state().status = "none";
        std::thread::sleep(Duration::from_secs(2));
        loop {
            // Keeps looking after a download too, in case an even newer version comes out before the restart.
            check_once();
            std::thread::sleep(Duration::from_secs(HOURS_BETWEEN_CHECKS * 3600));
        }
    });
}

/// What the screen needs to know about updates.
pub fn view() -> Value {
    let st = state();
    json!({"current": VERSION, "status": st.status, "version": st.version, "page": setting("download_page")})
}

/// Puts the downloaded version in place of this program. The old file is kept until the new one has started.
pub fn apply() -> R<()> {
    let mut st = state();
    let (Some(staged), Some((exe, args))) = (st.staged.clone().filter(|_| st.status == "ready"), SELF.get()) else {
        return uerr("There is no update ready yet.");
    };
    // Checked once more, in case the file was changed while it waited.
    if file_sha256(&staged).as_deref() != Some(st.sha256.as_str()) {
        let _ = std::fs::remove_file(&staged);
        st.status = "none";
        st.staged = None;
        return uerr("The update could not be used, so nothing was changed. The program will fetch it again later.");
    }
    let old = beside(exe, "old");
    let could_not = |e: std::io::Error| AppError::User {
        msg: format!("The update could not be put in place, so nothing was changed. ({})", e),
        field: None,
    };
    if cfg!(windows) {
        // Windows does not allow a running program to be overwritten, but it may be renamed.
        let _ = std::fs::remove_file(&old);
        std::fs::rename(exe, &old).map_err(could_not)?;
        if let Err(e) = std::fs::rename(&staged, exe) {
            let _ = std::fs::rename(&old, exe);
            return Err(could_not(e));
        }
        let resume = format!("{}:{}", PORT.load(std::sync::atomic::Ordering::SeqCst), conf().token);
        if let Err(e) = start_new_program(exe, args, &resume) {
            let _ = std::fs::rename(exe, &staged);
            let _ = std::fs::rename(&old, exe);
            return Err(could_not(e));
        }
    } else {
        set_mode(&staged, 0o755);
        std::fs::rename(&staged, exe).map_err(could_not)?;
    }
    st.status = "none";
    st.staged = None;
    Ok(())
}

/// Starts the new program on Windows without handing it this program's open connections.
/// Otherwise the browser's connection to the old program would stay open with nobody
/// answering, and the open page would wait forever instead of coming back.
#[cfg(windows)]
fn start_new_program(exe: &Path, args: &[String], resume: &str) -> std::io::Result<()> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    #[repr(C)]
    struct StartupInfo {
        cb: u32,
        reserved: *mut u16,
        desktop: *mut u16,
        title: *mut u16,
        position_and_size: [u32; 7],
        flags: u32,
        show_window: u16,
        reserved2_size: u16,
        reserved2: *mut u8,
        std_handles: [isize; 3],
    }
    #[repr(C)]
    struct ProcessInfo {
        process: isize,
        thread: isize,
        process_id: u32,
        thread_id: u32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn CreateProcessW(
            app: *const u16,
            command_line: *mut u16,
            process_attrs: *const c_void,
            thread_attrs: *const c_void,
            inherit_handles: i32,
            flags: u32,
            environment: *const c_void,
            folder: *const u16,
            startup: *const StartupInfo,
            info: *mut ProcessInfo,
        ) -> i32;
        fn CloseHandle(handle: isize) -> i32;
    }
    let wide = |s: &std::ffi::OsStr| -> Vec<u16> { s.encode_wide().chain(std::iter::once(0)).collect() };
    let mut line = quoted(&exe.to_string_lossy());
    for a in args {
        line.push(' ');
        line.push_str(&quoted(a));
    }
    let app = wide(exe.as_os_str());
    let mut command_line = wide(std::ffi::OsStr::new(&line));
    // The new program reads this once and removes it. It gets a copy of this program's settings.
    std::env::set_var(RESUME_VAR, resume);
    let startup = StartupInfo {
        cb: std::mem::size_of::<StartupInfo>() as u32,
        reserved: std::ptr::null_mut(),
        desktop: std::ptr::null_mut(),
        title: std::ptr::null_mut(),
        position_and_size: [0; 7],
        flags: 0,
        show_window: 0,
        reserved2_size: 0,
        reserved2: std::ptr::null_mut(),
        std_handles: [0; 3],
    };
    let mut info = ProcessInfo { process: 0, thread: 0, process_id: 0, thread_id: 0 };
    let started = unsafe {
        CreateProcessW(
            app.as_ptr(),
            command_line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0, // nothing that is open here is passed on
            0,
            std::ptr::null(),
            std::ptr::null(),
            &startup,
            &mut info,
        )
    };
    if started == 0 {
        let e = std::io::Error::last_os_error();
        std::env::remove_var(RESUME_VAR);
        return Err(e);
    }
    unsafe {
        CloseHandle(info.thread);
        CloseHandle(info.process);
    }
    Ok(())
}

/// One word of a Windows command line, quoted the way programs expect to read it back.
#[cfg(windows)]
fn quoted(word: &str) -> String {
    if !word.is_empty() && !word.contains([' ', '\t', '"']) {
        return word.to_string();
    }
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in word.chars() {
        if c == '\\' {
            slashes += 1;
            continue;
        }
        if c == '"' {
            out.push_str(&"\\".repeat(slashes * 2 + 1));
        } else {
            out.push_str(&"\\".repeat(slashes));
        }
        slashes = 0;
        out.push(c);
    }
    out.push_str(&"\\".repeat(slashes * 2));
    out.push('"');
    out
}

#[cfg(not(windows))]
fn start_new_program(_exe: &Path, _args: &[String], _resume: &str) -> std::io::Result<()> {
    Ok(())
}

/// On Linux and Mac the program turns into the new version in place, so it stays in the same terminal.
/// Comes back only if that did not work. On Windows the new program was already started by `apply`.
pub fn become_new_version() {
    #[cfg(unix)]
    if let Some((exe, args)) = SELF.get() {
        use std::os::unix::process::CommandExt;
        let _ = std::process::Command::new(exe)
            .args(args)
            .env(RESUME_VAR, format!("{}:{}", PORT.load(std::sync::atomic::Ordering::SeqCst), conf().token))
            .exec();
    }
}
