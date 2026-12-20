//! Small helpers shared by the whole program.

use serde_json::Value;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicU16;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// A problem. `User` is one the person using the program can understand and fix.
#[derive(Debug)]
pub enum AppError {
    User { msg: String, field: Option<String> },
    Other(String),
}
pub type R<T> = Result<T, AppError>;

pub fn uerr<T>(msg: impl Into<String>) -> R<T> {
    Err(AppError::User { msg: msg.into(), field: None })
}
pub fn ferr<T>(msg: impl Into<String>, field: &str) -> R<T> {
    Err(AppError::User { msg: msg.into(), field: Some(field.to_string()) })
}
impl From<std::io::Error> for AppError {
    fn from(e: std::io::Error) -> Self {
        AppError::Other(e.to_string())
    }
}

/// Settings fixed when the program starts.
pub struct Config {
    /// "windows" or "unix". Can be forced for testing.
    pub this_os: &'static str,
    pub data_dir: PathBuf,
    pub fake_scheduler: bool,
    pub token: String,
}
pub static CONFIG: OnceLock<Config> = OnceLock::new();
pub static PORT: AtomicU16 = AtomicU16::new(0);

pub fn conf() -> &'static Config {
    CONFIG.get().expect("settings are loaded at start")
}
pub fn this_os() -> &'static str {
    conf().this_os
}
pub fn jobs_dir() -> PathBuf {
    conf().data_dir.join("jobs")
}

// ---------------------------------------------------------------------------
// Reading values the screen sent
// ---------------------------------------------------------------------------

static NULL: Value = Value::Null;

pub fn get<'a>(v: &'a Value, key: &str) -> &'a Value {
    v.get(key).unwrap_or(&NULL)
}

/// Empty text, zero, false, nothing and empty lists all count as "not given".
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

pub fn pystr(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        other => other.to_string(),
    }
}

/// The value as text, or "" when it was not given.
pub fn s(v: &Value, key: &str) -> String {
    let x = get(v, key);
    if truthy(x) {
        pystr(x)
    } else {
        String::new()
    }
}

// ---------------------------------------------------------------------------
// Text
// ---------------------------------------------------------------------------

pub fn first_chars(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}
pub fn last_chars(text: &str, n: usize) -> String {
    let count = text.chars().count();
    text.chars().skip(count.saturating_sub(n)).collect()
}

/// Quotes a value so a Unix shell reads it as one word.
pub fn shquote(text: &str) -> String {
    if text.is_empty() {
        return "''".to_string();
    }
    let safe = text.chars().all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c));
    if safe {
        return text.to_string();
    }
    format!("'{}'", text.replace('\'', "'\"'\"'"))
}

pub fn path_text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}
/// The path written with forward slashes, as a Unix shell wants it.
pub fn posix_text(p: &Path) -> String {
    let t = path_text(p);
    if cfg!(windows) {
        t.replace('\\', "/")
    } else {
        t
    }
}

pub fn utf16_with_mark(text: &str) -> Vec<u8> {
    let mut out = vec![0xFF, 0xFE];
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

pub fn random_bytes(n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    getrandom::getrandom(&mut b).expect("the system can supply random numbers");
    b
}
pub fn random_hex(n: usize) -> String {
    random_bytes(n).iter().map(|b| format!("{:02x}", b)).collect()
}

pub fn now_stamp() -> String {
    chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()
}

pub fn home_dir() -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    PathBuf::from(std::env::var_os(var).unwrap_or_else(|| ".".into()))
}

// ---------------------------------------------------------------------------
// Files
// ---------------------------------------------------------------------------

/// Writes a file in one step, so a crash cannot leave half a file behind.
pub fn write_atomic_bytes(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    let tmp = path.with_file_name(name);
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)
}
pub fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    write_atomic_bytes(path, text.as_bytes())
}

/// Writes a file that only this user may read (on Linux and Mac).
pub fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    write_atomic(path, text)?;
    set_mode(path, 0o600);
    Ok(())
}

#[cfg(unix)]
pub fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
}
#[cfg(not(unix))]
pub fn set_mode(_path: &Path, _mode: u32) {}

pub fn read_lossy(path: &Path) -> std::io::Result<String> {
    Ok(String::from_utf8_lossy(&std::fs::read(path)?).into_owned())
}

// ---------------------------------------------------------------------------
// Other programs
// ---------------------------------------------------------------------------

/// Finds a program by name the way a terminal would.
pub fn which(name: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    let mut endings: Vec<String> = Vec::new();
    if cfg!(windows) {
        if name.contains('.') {
            endings.push(String::new());
        }
        let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
        endings.extend(pathext.split(';').filter(|e| !e.is_empty()).map(|e| e.to_string()));
    } else {
        endings.push(String::new());
    }
    for dir in std::env::split_paths(&path) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        for ending in &endings {
            let candidate = dir.join(format!("{}{}", name, ending));
            if candidate.is_file() && is_executable(&candidate) {
                return Some(path_text(&candidate));
            }
        }
    }
    None
}

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).map(|m| m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}
#[cfg(not(unix))]
fn is_executable(_p: &Path) -> bool {
    true
}

/// A command that never flashes a black console window on Windows.
pub fn new_command(program: &str) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    c
}

fn read_all<T: Read + Send + 'static>(stream: Option<T>) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut st) = stream {
            let _ = st.read_to_end(&mut buf);
        }
        buf
    })
}

/// Runs a command and returns (exit code, everything it printed).
pub fn run(cmd: &[String], input: Option<&str>, env: &[(String, String)], timeout_secs: u64) -> (i32, String) {
    let mut c = new_command(&cmd[0]);
    c.args(&cmd[1..]).stdout(Stdio::piped()).stderr(Stdio::piped());
    c.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() });
    for (k, v) in env {
        c.env(k, v);
    }
    let mut child = match c.spawn() {
        Ok(ch) => ch,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return (127, format!("The program was not found: {}", cmd[0]));
        }
        Err(e) => return (126, e.to_string()),
    };
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        let text = text.to_string();
        std::thread::spawn(move || {
            let _ = stdin.write_all(text.as_bytes());
        });
    }
    let out = read_all(child.stdout.take());
    let err = read_all(child.stderr.take());
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return (124, "It took too long and was stopped.".to_string());
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(e) => return (126, e.to_string()),
        }
    };
    let mut bytes = out.join().unwrap_or_default();
    bytes.extend(err.join().unwrap_or_default());
    let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n").replace('\r', "\n");
    (status.code().unwrap_or(1), text)
}

pub fn strs(items: &[&str]) -> Vec<String> {
    items.iter().map(|x| x.to_string()).collect()
}
