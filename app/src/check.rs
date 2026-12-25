//! Checking what the person typed on the setup screens.

use crate::clients::{engine_of, spec};
use crate::util::*;
use base64::Engine as _;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::LazyLock;

pub const DAY_NAMES: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
pub const WIN_DAYS: [&str; 7] = ["MON", "TUE", "WED", "THU", "FRI", "SAT", "SUN"];
pub const MAX_FILE_BYTES: usize = 20 * 1024 * 1024;
/// Characters that break Windows batch files.
pub const WIN_BAD: &str = "\"%!^&<>|";

static EMAIL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[^@\s,;]+@[^@\s,;]+\.[^@\s,;]+$").unwrap());
pub static HOST_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._:-]+$").unwrap());
static MSSQL_HOST_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._:\\$()-]+$").unwrap());
static MSSQL_COMMA_PORT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.+?)\s*,\s*(\d{1,5})$").unwrap());
/// How PostgreSQL may be told to encrypt the connection. Empty means the client's own default.
pub const PG_SSL_MODES: [&str; 4] = ["disable", "require", "verify-ca", "verify-full"];
static TIME_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([01]\d|2[0-3]):[0-5]\d$").unwrap());
static LEADING_NUMBER_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+[_\-\s.]+").unwrap());
static UNSAFE_NAME_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^A-Za-z0-9._-]+").unwrap());

pub fn has_win_bad(text: &str) -> bool {
    text.chars().any(|c| WIN_BAD.contains(c))
}
pub fn has_control(text: &str) -> bool {
    text.chars().any(|c| (c as u32) < 32)
}

pub fn text_field(body: &Value, key: &str, label: &str, target: &str, required: bool, maxlen: usize) -> R<String> {
    let raw = get(body, key);
    let v = if raw.is_null() { String::new() } else { pystr(raw).trim().to_string() };
    if v.is_empty() {
        if required {
            return ferr(format!("{} is empty. Please fill it in.", label), key);
        }
        return Ok(String::new());
    }
    if v.chars().count() > maxlen {
        return ferr(format!("{} is too long.", label), key);
    }
    if has_control(&v) {
        return ferr(format!("{} contains a character that cannot be used.", label), key);
    }
    if target == "windows" {
        if let Some(c) = v.chars().find(|c| WIN_BAD.contains(*c)) {
            return ferr(
                format!("{} contains the character {} which cannot be used on Windows. Please remove it.", label, c),
                key,
            );
        }
    }
    Ok(v)
}

pub fn port_field(body: &Value, key: &str, label: &str, default: &str) -> R<String> {
    let raw = get(body, key);
    let v = if truthy(raw) { pystr(raw) } else { default.to_string() };
    let v = v.trim().to_string();
    let ok = !v.is_empty()
        && v.chars().all(|c| c.is_ascii_digit())
        && v.parse::<u32>().map(|n| (1..=65535).contains(&n)).unwrap_or(false);
    if !ok {
        return ferr(format!("{} must be a number between 1 and 65535.", label), key);
    }
    Ok(v)
}

pub fn email_list(value: &Value, label: &str, key: &str) -> R<String> {
    let text = if truthy(value) { pystr(value) } else { String::new() };
    let parts: Vec<String> = text
        .replace(';', ",")
        .split(',')
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return ferr(format!("{} is empty. Please type an email address.", label), key);
    }
    for p in &parts {
        if !EMAIL_RE.is_match(p) || has_win_bad(p) {
            return ferr(format!("\"{}\" does not look like an email address.", p), key);
        }
    }
    Ok(parts.join(","))
}

/// Checks the database details, which differ a little between kinds of database.
pub fn normalize_connection(body: &Value, target: &str) -> R<Map<String, Value>> {
    let engine = engine_of(body)?;
    let sp = spec(engine);
    let mut c = Map::new();
    c.insert("engine".into(), json!(engine));
    let client = text_field(body, "client", &format!("The location of {}", sp.tool), target, true, 400)?;
    c.insert("client".into(), json!(client));
    let mut host = text_field(body, "host", "The database computer", target, true, 200)?;
    let mut port_in = s(body, "port").trim().to_string();
    if engine == "mssql" {
        // SQL Server tools write the port after a comma: "DBSERVER,1433".
        if let Some(c) = MSSQL_COMMA_PORT_RE.captures(&host) {
            let (h, p) = (c[1].to_string(), c[2].to_string());
            if port_in.is_empty() {
                port_in = p;
            }
            host = h;
        }
    }
    let host_ok = if engine == "mssql" { MSSQL_HOST_RE.is_match(&host) } else { HOST_RE.is_match(&host) };
    if !host_ok {
        if engine == "mssql" {
            return ferr(
                "The server should be a name like localhost or DBSERVER, or DBSERVER\\SQLEXPRESS \
                 for a named instance. It cannot contain spaces.",
                "host",
            );
        }
        return ferr(
            "The database computer should be a name like localhost or db.example.com, \
             or a number like 192.168.1.20. It cannot contain spaces.",
            "host",
        );
    }
    c.insert("host".into(), json!(host));
    let port = if engine == "mssql" && port_in.is_empty() {
        String::new()
    } else {
        port_field(&json!({ "port": port_in }), "port", "The port", sp.port)?
    };
    c.insert("port".into(), json!(port));
    c.insert("db".into(), json!(text_field(body, "db", "The database name", target, true, 200)?));
    let windows_auth = engine == "mssql" && target == "windows" && get(body, "auth").as_str() == Some("windows");
    c.insert("auth".into(), json!(if windows_auth { "windows" } else { "password" }));
    let user = if windows_auth { String::new() } else { text_field(body, "user", "The user name", target, true, 200)? };
    c.insert("user".into(), json!(user));
    let ssl = s(body, "ssl").trim().to_lowercase();
    let ssl = if engine == "pg" && PG_SSL_MODES.contains(&ssl.as_str()) { ssl } else { String::new() };
    c.insert("ssl".into(), json!(ssl));
    Ok(c)
}

/// What the client is told to connect to. SQL Server writes the port after a comma.
pub fn server_address(cfg: &Value) -> String {
    let (host, port) = (s(cfg, "host"), s(cfg, "port"));
    if s(cfg, "engine") == "mssql" && !port.is_empty() {
        format!("{},{}", host, port)
    } else {
        host
    }
}

fn to_day(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(t) => t.trim().parse::<i64>().ok(),
        Value::Bool(b) => Some(*b as i64),
        _ => None,
    }
}

/// Checks everything from the setup screens and returns a clean copy.
pub fn normalize(body: &Value, target: &str) -> R<Value> {
    let mut cfg = Map::new();
    cfg.insert("target".into(), json!(target));
    let name = s(body, "name").trim().to_string();
    if name.is_empty() {
        return ferr("Please give the job a name.", "name");
    }
    if name.chars().count() > 60 || has_control(&name) {
        return ferr("The job name is too long or contains a character that cannot be used.", "name");
    }
    cfg.insert("name".into(), json!(name));

    for (k, v) in normalize_connection(body, target)? {
        cfg.insert(k, v);
    }

    let t = s(body, "time").trim().to_string();
    if !TIME_RE.is_match(&t) {
        return ferr("Please choose a time of day, for example 14:30.", "time");
    }
    cfg.insert("time".into(), json!(t));

    let mut days: Vec<i64> = Vec::new();
    if let Some(list) = get(body, "days").as_array() {
        let parsed: Option<Vec<i64>> = list.iter().map(to_day).collect();
        days = parsed.unwrap_or_default();
    }
    days.sort();
    days.dedup();
    if days.is_empty() || days.iter().any(|d| *d < 0 || *d > 6) {
        return ferr("Please choose at least one day of the week.", "days");
    }
    cfg.insert("days".into(), json!(days));
    let enabled = match body.get("enabled") {
        None => true,
        Some(v) => truthy(v),
    };
    cfg.insert("enabled".into(), json!(enabled));

    let m = get(body, "mail");
    let when = match get(m, "when").as_str() {
        Some(w) if w == "off" || w == "fail" || w == "always" => w.to_string(),
        _ => "off".to_string(),
    };
    let (mut to, mut from, mut server, mut port, mut ssl, mut user) =
        (String::new(), String::new(), String::new(), "587".to_string(), true, String::new());
    if when != "off" {
        to = email_list(get(m, "to"), "The email address to send to", "mail_to")?;
        if target == "windows" {
            from = email_list(get(m, "from"), "The address the email is sent from", "mail_from")?;
            if from.contains(',') {
                return ferr("Please give only one address to send from.", "mail_from");
            }
            server = text_field(m, "server", "The email server", target, true, 200)?;
            if !HOST_RE.is_match(&server) {
                return ferr("The email server should be a name like smtp.gmail.com.", "mail_server");
            }
            port = port_field(m, "port", "The email server port", "587")?;
            ssl = match m.get("ssl") {
                None => true,
                Some(v) => truthy(v),
            };
            user = text_field(m, "user", "The email login name", target, false, 200)?;
        }
    }
    cfg.insert(
        "mail".into(),
        json!({"when": when, "to": to, "from": from, "server": server, "port": port, "ssl": ssl, "user": user}),
    );
    Ok(Value::Object(cfg))
}

pub fn normalize_mail_only(m: &Value) -> R<Value> {
    let probe = json!({"name": "x", "engine": "pg", "client": "x", "host": "localhost", "db": "x", "user": "x",
                       "time": "00:00", "days": [0], "mail": m});
    Ok(get(&normalize(&probe, this_os())?, "mail").clone())
}

fn base_name(name: &str) -> String {
    let t = name.replace('\\', "/");
    t.rsplit('/').next().unwrap_or("").to_string()
}

pub fn clean_file_name(name: &str) -> String {
    let base = base_name(name);
    let mut base = LEADING_NUMBER_RE.replace(&base, "").into_owned();
    if base.to_lowercase().ends_with(".sql") {
        let cut = base.len() - 4;
        base.truncate(cut);
    }
    let base = UNSAFE_NAME_RE.replace_all(&base, "_").into_owned();
    let base = base.trim_matches(|c| c == '.' || c == '_');
    format!("{}.sql", if base.is_empty() { "step" } else { base })
}

/// Turns the list from the Files screen into [(final name, bytes)], in order.
pub fn collect_files(files: &Value, old_sql_dir: Option<&Path>) -> R<Vec<(String, Vec<u8>)>> {
    let list = match files.as_array() {
        Some(l) if !l.is_empty() => l,
        _ => return ferr("Please add at least one SQL file.", "files"),
    };
    let width = std::cmp::max(2, list.len().to_string().len());
    let mut out = Vec::new();
    for (i, f) in list.iter().enumerate() {
        let name;
        let data;
        if truthy(get(f, "existing")) {
            name = base_name(&pystr(get(f, "existing")));
            let src = old_sql_dir.map(|d| d.join(&name));
            match src {
                Some(p) if p.is_file() => data = std::fs::read(&p)?,
                _ => return ferr(format!("The file {} is no longer there. Please add it again.", name), "files"),
            }
        } else {
            name = s(f, "name");
            let encoded = s(f, "data");
            data = match base64::engine::general_purpose::STANDARD.decode(encoded.as_bytes()) {
                Ok(d) => d,
                Err(_) => return ferr(format!("The file {} could not be read. Please add it again.", name), "files"),
            };
        }
        if data.len() > MAX_FILE_BYTES {
            return ferr(format!("The file {} is larger than 20 MB, which is too big.", name), "files");
        }
        out.push((format!("{:0width$}_{}", i + 1, clean_file_name(&name), width = width), data));
    }
    Ok(out)
}
