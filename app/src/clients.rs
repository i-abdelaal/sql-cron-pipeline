//! The database command-line programs, passwords, and the connection and email tests.

use crate::check::{normalize_connection, normalize_mail_only, server_address};
use crate::jobs::job_paths;
use crate::util::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Each kind of database has its own small command-line program ("client") that runs SQL files.
/// Everything that differs between them is described here.
pub struct Spec {
    pub id: &'static str,
    pub label: &'static str,
    pub tool: &'static str,
    pub port: &'static str,
    pub names: &'static [&'static str],
    pub win: &'static [&'static str],
    pub unix: &'static [&'static str],
    pub version_args: &'static [&'static str],
    pub version_has: &'static [&'static str],
    pub version_rc: bool,
    pub default_win: &'static str,
    pub default_unix: &'static str,
}

pub static ENGINES: [Spec; 3] = [
    Spec {
        id: "pg",
        label: "PostgreSQL",
        tool: "psql",
        port: "5432",
        names: &["psql"],
        win: &[
            r"C:\Program Files\PostgreSQL\*\bin\psql.exe",
            r"C:\Program Files (x86)\PostgreSQL\*\bin\psql.exe",
            r"C:\Program Files\pgAdmin 4\*\runtime\psql.exe",
            r"C:\Program Files\pgAdmin 4\runtime\psql.exe",
        ],
        unix: &[
            "/usr/bin/psql",
            "/usr/local/bin/psql",
            "/opt/homebrew/bin/psql",
            "/usr/pgsql-*/bin/psql",
            "/usr/lib/postgresql/*/bin/psql",
            "/Library/PostgreSQL/*/bin/psql",
            "/Applications/Postgres.app/Contents/Versions/*/bin/psql",
        ],
        version_args: &["--version"],
        version_has: &["psql"],
        version_rc: true,
        default_win: r"C:\Program Files\PostgreSQL\17\bin\psql.exe",
        default_unix: "/usr/bin/psql",
    },
    Spec {
        id: "mssql",
        label: "SQL Server",
        tool: "sqlcmd",
        port: "",
        names: &["sqlcmd"],
        win: &[
            r"C:\Program Files\Microsoft SQL Server\Client SDK\ODBC\*\Tools\Binn\SQLCMD.EXE",
            r"C:\Program Files\Microsoft SQL Server\*\Tools\Binn\SQLCMD.EXE",
            r"C:\Program Files\sqlcmd\sqlcmd.exe",
        ],
        unix: &[
            "/opt/mssql-tools18/bin/sqlcmd",
            "/opt/mssql-tools/bin/sqlcmd",
            "/usr/local/bin/sqlcmd",
            "/opt/homebrew/bin/sqlcmd",
            "/usr/bin/sqlcmd",
        ],
        version_args: &["-?"],
        version_has: &["sqlcmd", "sql server"],
        version_rc: false,
        default_win: r"C:\Program Files\Microsoft SQL Server\Client SDK\ODBC\170\Tools\Binn\SQLCMD.EXE",
        default_unix: "/opt/mssql-tools18/bin/sqlcmd",
    },
    Spec {
        id: "mysql",
        label: "MySQL or MariaDB",
        tool: "mysql",
        port: "3306",
        names: &["mysql", "mariadb"],
        win: &[
            r"C:\Program Files\MySQL\MySQL Server *\bin\mysql.exe",
            r"C:\Program Files\MariaDB *\bin\mariadb.exe",
            r"C:\Program Files\MariaDB *\bin\mysql.exe",
            r"C:\xampp\mysql\bin\mysql.exe",
        ],
        unix: &[
            "/usr/bin/mysql",
            "/usr/bin/mariadb",
            "/usr/local/bin/mysql",
            "/usr/local/mysql/bin/mysql",
            "/opt/homebrew/bin/mysql",
        ],
        version_args: &["--version"],
        version_has: &["mysql", "mariadb"],
        version_rc: true,
        default_win: r"C:\Program Files\MySQL\MySQL Server 8.4\bin\mysql.exe",
        default_unix: "/usr/bin/mysql",
    },
];

pub fn spec(engine: &str) -> &'static Spec {
    ENGINES.iter().find(|e| e.id == engine).unwrap_or(&ENGINES[0])
}

/// Which database a request or a saved job is for. Older jobs have none written down: PostgreSQL.
pub fn engine_of(obj: &Value) -> R<&'static str> {
    let e = get(obj, "engine");
    if !truthy(e) {
        return Ok("pg");
    }
    match e.as_str().and_then(|name| ENGINES.iter().find(|x| x.id == name)) {
        Some(found) => Ok(found.id),
        None => ferr("Please choose which kind of database you use.", "engine"),
    }
}
pub fn engine_or_pg(obj: &Value) -> &'static str {
    engine_of(obj).unwrap_or("pg")
}

pub fn find_clients(engine: &str) -> Vec<String> {
    let sp = spec(engine);
    let mut found: Vec<String> = Vec::new();
    for name in sp.names {
        if let Some(w) = which(name) {
            found.push(w);
        }
    }
    let options = glob::MatchOptions {
        case_sensitive: !cfg!(windows),
        require_literal_separator: true,
        require_literal_leading_dot: false,
    };
    for pat in if this_os() == "windows" { sp.win } else { sp.unix } {
        let mut hits: Vec<String> = match glob::glob_with(pat, options) {
            Ok(paths) => paths.filter_map(|p| p.ok()).map(|p| path_text(&p)).collect(),
            Err(_) => Vec::new(),
        };
        hits.sort();
        hits.reverse();
        found.extend(hits);
    }
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for p in found {
        let full = std::path::absolute(&p).map(|a| path_text(&a)).unwrap_or_else(|_| p.clone());
        let key = if cfg!(windows) { full.replace('/', "\\").to_lowercase() } else { full };
        if seen.insert(key) {
            out.push(p);
        }
    }
    out
}

pub fn check_client(engine: &str, path: &Value) -> R<Value> {
    let sp = spec(engine);
    let text = if truthy(path) { pystr(path) } else { String::new() };
    let path = text.trim().trim_matches('"').to_string();
    if path.is_empty() {
        return ferr(format!("Please type where {} is, or pick one from the list.", sp.tool), "client");
    }
    if !Path::new(&path).is_file() {
        return ferr("There is no file at that location. Check the spelling, including the folder names.", "client");
    }
    let mut cmd = vec![path.clone()];
    cmd.extend(sp.version_args.iter().map(|a| a.to_string()));
    let (rc, out) = run(&cmd, None, &[], 15);
    let lines: Vec<&str> = out.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    let low = out.to_lowercase();
    if (sp.version_rc && rc != 0) || !sp.version_has.iter().any(|w| low.contains(w)) {
        return ferr(
            format!(
                "That file is there, but it does not answer like {0}. Look for a file named {0} ({0}.exe on Windows).",
                sp.tool
            ),
            "client",
        );
    }
    let mut version = lines.first().map(|l| l.to_string()).unwrap_or_else(|| sp.tool.to_string());
    if engine == "mssql" && lines.len() > 1 && lines[1].to_lowercase().contains("version") {
        version = format!("{} {}", lines[0], lines[1]);
    }
    Ok(json!({"path": path, "version": first_chars(&version, 160)}))
}

// ---------------------------------------------------------------------------
// The database password
// ---------------------------------------------------------------------------

pub fn pgpass_file() -> PathBuf {
    if let Some(p) = std::env::var_os("PGPASSFILE").filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    if this_os() == "windows" {
        let base = std::env::var_os("APPDATA")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join("AppData").join("Roaming"));
        return base.join("postgresql").join("pgpass.conf");
    }
    home_dir().join(".pgpass")
}

fn pg_escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace(':', "\\:")
}

fn pg_key(host: &str, port: &str, db: &str, user: &str) -> String {
    format!("{}:{}:{}:{}:", pg_escape(host), pg_escape(port), pg_escape(db), pg_escape(user))
}

fn pg_unescape(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The password an older version of this program saved in the computer-wide PostgreSQL password file.
fn shared_pg_password(host: &str, port: &str, db: &str, user: &str) -> Option<String> {
    let key = pg_key(host, port, db, user);
    let text = read_lossy(&pgpass_file()).ok()?;
    let line = text.lines().find(|l| l.starts_with(&key))?;
    Some(pg_unescape(&line[key.len()..]))
}

/// A PostgreSQL password file that belongs to one job. It holds that job's password and nothing else.
fn pg_job_text(password: &str) -> String {
    format!("*:*:*:*:{}\n", pg_escape(password))
}

/// A job made by an older version kept its PostgreSQL password in the computer-wide file.
/// Gives the job its own copy, so it no longer depends on that file. Does nothing when there is none.
pub fn adopt_pg_password(cfg: &Value, job_dir: &Path) -> R<()> {
    let own = db_secret_file("pg", job_dir);
    if own.exists() {
        return Ok(());
    }
    if let Some(pw) = shared_pg_password(&s(cfg, "host"), &s(cfg, "port"), &s(cfg, "db"), &s(cfg, "user")) {
        write_private(&own, &pg_job_text(&pw))?;
    }
    Ok(())
}

pub fn has_pg_password(host: &str, port: &str, db: &str, user: &str) -> bool {
    let key = pg_key(host, port, db, user);
    match read_lossy(&pgpass_file()) {
        Ok(text) => text.lines().any(|l| l.starts_with(&key)),
        Err(_) => false,
    }
}

/// Where a job keeps its own database password. Every job has its own file, in its own folder.
pub const DB_SECRET_NAMES: [&str; 3] = ["pgpass.conf", "db.cnf", "dbpass.txt"];
pub fn db_secret_name(engine: &str) -> &'static str {
    match engine {
        "pg" => "pgpass.conf",
        "mysql" => "db.cnf",
        _ => "dbpass.txt",
    }
}
pub fn db_secret_file(engine: &str, job_dir: &Path) -> PathBuf {
    job_dir.join(db_secret_name(engine))
}

/// A MySQL option file holding the password, so it never appears on a command line.
pub fn mysql_option_text(password: &str) -> R<String> {
    if password.is_empty() {
        return Ok("[client]\n".to_string());
    }
    let escaped = password.replace('\\', "\\\\");
    let quoted = if !password.contains('"') {
        format!("\"{}\"", escaped)
    } else if !password.contains('\'') {
        format!("'{}'", escaped)
    } else {
        return ferr(
            "This password contains both ' and \" characters, which MySQL cannot read from a \
             password file. Please change the database password so it has only one of them.",
            "password",
        );
    };
    Ok(format!("[client]\npassword={}\n", quoted))
}

pub fn save_db_password(cfg: &Value, password: &str, job_dir: &Path) -> R<()> {
    if password.contains('\n') || password.contains('\r') {
        return ferr("The password cannot contain a line break.", "password");
    }
    let engine = engine_or_pg(cfg);
    if engine == "pg" {
        write_private(&db_secret_file(engine, job_dir), &pg_job_text(password))?;
    } else if engine == "mysql" {
        write_private(&db_secret_file(engine, job_dir), &mysql_option_text(password)?)?;
    } else {
        write_private(&db_secret_file(engine, job_dir), &format!("{}\n", password))?;
    }
    Ok(())
}

pub fn has_db_password(cfg: &Value, job_dir: &Path) -> bool {
    let engine = engine_or_pg(cfg);
    if engine == "pg" {
        return db_secret_file(engine, job_dir).exists()
            || has_pg_password(&s(cfg, "host"), &s(cfg, "port"), &s(cfg, "db"), &s(cfg, "user"));
    }
    match read_lossy(&db_secret_file(engine, job_dir)) {
        Ok(text) => {
            if engine == "mysql" {
                text.contains("password=")
            } else {
                !text.trim().is_empty()
            }
        }
        Err(_) => false,
    }
}

pub fn explain_db_error(out: &str) -> &'static str {
    let low = out.to_lowercase();
    let has = |needle: &str| low.contains(needle);
    if has("no password supplied") || has("fe_sendauth") || has("using password: no") {
        return "The database needs a password. Type it in the password box and try again.";
    }
    if has("password authentication failed") || has("login failed for user") || has("access denied for user") {
        return "The database refused the user name or password. Check both and try again.";
    }
    if has("could not translate host name") || has("unknown host") || has("unknown mysql server host") || has("unknown server host") {
        return "The database computer's name was not found. Check the spelling.";
    }
    if has("connection refused")
        || has("timeout expired")
        || has("could not connect")
        || has("is the server running")
        || has("can't connect to")
        || has("server was not found")
        || has("could not open a connection")
        || has("network-related")
        || has("unable to complete login")
    {
        return "Could not reach the database. Check the database computer and the port, \
                and that the database is switched on.";
    }
    if (has("does not exist") && has("database")) || has("unknown database") || has("cannot open database") {
        return "There is no database with that name on that computer, or this user may not open it. \
                Check the spelling.";
    }
    if has("does not exist") && has("role") {
        return "There is no database user with that name. Check the spelling.";
    }
    if has("certificate") {
        return "The database's security certificate could not be checked.";
    }
    if has("does not support ssl") || has("ssl is not enabled") || has("no encryption") || has("requires encryption") || has("ssl off") {
        return "The database and this job do not agree about encryption. Change the Encryption choice and try again.";
    }
    "The database did not accept the connection."
}

fn first_line(path: &Path) -> String {
    read_lossy(path).ok().and_then(|t| t.lines().next().map(|l| l.to_string())).unwrap_or_default()
}

pub fn test_connection(body: &Value) -> R<Value> {
    let cfg = Value::Object(normalize_connection(body, this_os())?);
    let engine = engine_or_pg(&cfg);
    let checked = check_client(engine, get(&cfg, "client"))?;
    let client = s(&checked, "path");
    let mut password = s(body, "password");
    let job_dir = if truthy(get(body, "job_id")) { Some(job_paths(&pystr(get(body, "job_id")))?.dir) } else { None };
    let saved = job_dir.as_ref().map(|d| db_secret_file(engine, d));
    let mut env: Vec<(String, String)> = Vec::new();
    let mut tmp: Option<PathBuf> = None;
    let cmd: Vec<String>;
    let (host, port, user, db) = (s(&cfg, "host"), s(&cfg, "port"), s(&cfg, "user"), s(&cfg, "db"));
    if engine == "pg" {
        env.push(("PGCONNECT_TIMEOUT".into(), "8".into()));
        if !password.is_empty() {
            env.push(("PGPASSWORD".into(), password.clone()));
        } else if let Some(f) = saved.as_ref().filter(|f| f.exists()) {
            // The job's own saved password. Without one, psql looks in the computer-wide file as before.
            env.push(("PGPASSFILE".into(), path_text(f)));
        }
        if !s(&cfg, "ssl").is_empty() {
            env.push(("PGSSLMODE".into(), s(&cfg, "ssl")));
        }
        cmd = vec![client, "-h".into(), host, "-p".into(), port, "-U".into(), user, "-d".into(), db,
                   "-w".into(), "-A".into(), "-t".into(), "-c".into(), "select 1".into()];
    } else if engine == "mssql" {
        let mut c = vec![client, "-S".into(), server_address(&cfg), "-d".into(), db, "-b".into(), "-C".into(),
                         "-l".into(), "8".into(), "-Q".into(), "select 1".into()];
        if s(&cfg, "auth") == "windows" {
            c.push("-E".into());
        } else {
            if password.is_empty() {
                if let Some(f) = saved.as_ref().filter(|f| f.exists()) {
                    password = first_line(f);
                }
            }
            if password.is_empty() {
                return Ok(json!({"ok": false,
                    "message": "The database needs a password. Type it in the password box and try again."}));
            }
            c.push("-U".into());
            c.push(user);
            env.push(("SQLCMDPASSWORD".into(), password.clone()));
        }
        cmd = c;
    } else {
        let saved_ok = saved.as_ref().map(|f| f.exists()).unwrap_or(false);
        let option_file = if !password.is_empty() || !saved_ok {
            let t = conf().data_dir.join(format!("check-{}.cnf", random_hex(6)));
            write_private(&t, &mysql_option_text(&password)?)?;
            tmp = Some(t.clone());
            t
        } else {
            saved.clone().unwrap()
        };
        cmd = vec![client, format!("--defaults-extra-file={}", path_text(&option_file)), "-h".into(), host,
                   "-P".into(), port, "-u".into(), user, "--connect-timeout=8".into(), "-e".into(),
                   "select 1".into(), db];
    }
    let (rc, out) = run(&cmd, None, &env, 25);
    if let Some(t) = tmp {
        let _ = std::fs::remove_file(t);
    }
    if rc == 0 {
        return Ok(json!({"ok": true, "message": "Connected. The database accepted these details."}));
    }
    Ok(json!({"ok": false, "message": explain_db_error(&out), "detail": last_chars(out.trim(), 600)}))
}

// ---------------------------------------------------------------------------
// Email test
// ---------------------------------------------------------------------------

const PS_TEST_MAIL: &str = "try { [Net.ServicePointManager]::SecurityProtocol = 'Tls12'; \
$p = @{ To = ($env:MAIL_TO -split ','); From = $env:MAIL_FROM; SmtpServer = $env:SMTP_SERVER; \
Port = [int]$env:SMTP_PORT; Subject = 'SQL Cron Pipeline test email'; \
Body = 'This is a test from SQL Cron Pipeline. If you can read it, email reports will work.'; \
ErrorAction = 'Stop' }; \
if ($env:SMTP_SSL -eq 'yes') { $p.UseSsl = $true }; \
if ($env:SMTP_USER) { $p.Credential = New-Object Management.Automation.PSCredential($env:SMTP_USER, \
(ConvertTo-SecureString $env:SMTP_PASSWORD -AsPlainText -Force)) }; \
Send-MailMessage @p; 'SENT' } catch { 'FAILED: ' + $_.Exception.Message }";

pub fn test_email(body: &Value) -> R<Value> {
    let mut m = match get(body, "mail") {
        Value::Object(o) => Value::Object(o.clone()),
        _ => json!({}),
    };
    let when = get(&m, "when").as_str().unwrap_or("").to_string();
    if when != "fail" && when != "always" {
        m["when"] = json!("fail");
    }
    let cfg = normalize_mail_only(&m)?;
    if this_os() == "unix" {
        if which("mail").is_none() {
            return Ok(json!({"ok": false, "message": "This computer has no \"mail\" command, so it cannot send email yet. \
Ask whoever looks after it to set up outgoing mail."}));
        }
        let (rc, out) = run(
            &strs(&["mail", "-s", "SQL Cron Pipeline test email", &s(&cfg, "to")]),
            Some("This is a test from SQL Cron Pipeline. If you can read it, email reports will work.\n"),
            &[],
            40,
        );
        if rc == 0 {
            return Ok(json!({"ok": true, "message": "Handed to this computer's mail system. Check the inbox, and the \
spam folder, in a minute or two."}));
        }
        return Ok(json!({"ok": false, "message": "This computer could not send the email.",
                         "detail": last_chars(out.trim(), 600)}));
    }
    let user = s(&cfg, "user");
    let mut password = s(&m, "password");
    if !user.is_empty() && password.is_empty() && truthy(get(body, "job_id")) {
        let pf = job_paths(&pystr(get(body, "job_id")))?.passfile;
        if pf.exists() {
            password = first_line(&pf).trim().to_string();
        }
    }
    if !user.is_empty() && password.is_empty() {
        return Ok(json!({"ok": false, "message": "Type the email password first, then test again."}));
    }
    let ssl = get(&cfg, "ssl").as_bool().unwrap_or(true);
    let env: Vec<(String, String)> = vec![
        ("MAIL_TO".into(), s(&cfg, "to")),
        ("MAIL_FROM".into(), s(&cfg, "from")),
        ("SMTP_SERVER".into(), s(&cfg, "server")),
        ("SMTP_PORT".into(), s(&cfg, "port")),
        ("SMTP_SSL".into(), if ssl { "yes".into() } else { "no".into() }),
        ("SMTP_USER".into(), user),
        ("SMTP_PASSWORD".into(), password),
    ];
    let (_rc, out) = run(&strs(&["powershell", "-NoProfile", "-Command", PS_TEST_MAIL]), None, &env, 60);
    let out = out.trim().to_string();
    if out.ends_with("SENT") {
        return Ok(json!({"ok": true, "message": "Sent. Check the inbox, and the spam folder, in a minute or two."}));
    }
    let detail = last_chars(&out.replace("FAILED: ", ""), 600);
    let low = detail.to_lowercase();
    let mut hint = "The email could not be sent.";
    if low.contains("authentication") || low.contains("5.7") || low.contains("credentials") {
        hint = "The email server refused the login. Gmail, Outlook and many others need an \
\"app password\" here, not your normal password.";
    } else if low.contains("unable to connect") || low.contains("remote name could not be resolved") {
        hint = "Could not reach the email server. Check the server name and the port.";
    }
    Ok(json!({"ok": false, "message": hint, "detail": detail}))
}
