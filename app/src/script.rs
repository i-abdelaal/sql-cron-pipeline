//! Building the script for a job, and the package for a different computer.

use crate::check::*;
use crate::clients::{engine_or_pg, spec};
use crate::sched::{cron_line, schtasks_args};
use crate::util::*;
use regex::{NoExpand, Regex};
use serde_json::Value;
use std::io::Write;
use std::sync::LazyLock;

/// The two script templates are the same files that ship next to the program.
const BAT_TEMPLATE: &str = include_str!("../../run_pipeline.bat");
const SH_TEMPLATE: &str = include_str!("../../run_pipeline.sh");

static DELIMITER_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?im)^\s*delimiter\b").unwrap());
static BAT_BLOCK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)rem >>> run block\n.*?rem <<< run block\n").unwrap());
static SH_BLOCK_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)# >>> run block\n.*?# <<< run block\n").unwrap());
static TOP_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^A-Za-z0-9_-]+").unwrap());
static DRIVE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z]:\\").unwrap());

/// Where a job's pieces live, written the way the script needs them.
pub struct ScriptPaths {
    pub sql: String,
    pub log: String,
    pub passfile: String,
    pub driver: String,
    pub dbsecret: String,
    /// PostgreSQL only: the job's own password file. Empty when the job has none of its own.
    pub pgpass: String,
}

/// Removes the long how-to text at the top of the template.
fn strip_guide(text: &str, comment: &str) -> String {
    let mut lines: Vec<String> = text.split('\n').map(|l| l.to_string()).collect();
    let start = format!("{} ====", comment);
    let marks: Vec<usize> = lines.iter().enumerate().filter(|(_, l)| l.starts_with(&start)).map(|(i, _)| i).collect();
    if marks.len() >= 3 {
        let mut out: Vec<String> = lines[..marks[0]].to_vec();
        out.push(format!("{} Made by SQL Cron Pipeline. Please change this job in the program,", comment));
        out.push(format!("{} not by editing this file: the program rewrites it.", comment));
        out.extend_from_slice(&lines[marks[2] + 1..]);
        lines = out;
    }
    lines.join("\n")
}

/// Reads a SQL file whatever way it was saved (some tools save as UTF-16).
pub fn read_sql_text(data: &[u8]) -> String {
    if data.starts_with(&[0xFF, 0xFE]) {
        return encoding_rs::UTF_16LE.decode_without_bom_handling(&data[2..]).0.into_owned();
    }
    if data.starts_with(&[0xFE, 0xFF]) {
        return encoding_rs::UTF_16BE.decode_without_bom_handling(&data[2..]).0.into_owned();
    }
    if data.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&data[3..]).into_owned();
    }
    match std::str::from_utf8(data) {
        Ok(t) => t.to_string(),
        Err(_) => encoding_rs::WINDOWS_1252.decode_without_bom_handling(data).0.into_owned(),
    }
}

fn ends_statement(text: &str) -> bool {
    let mut lines: Vec<&str> = text.split('\n').map(|l| l.trim()).collect();
    while let Some(last) = lines.last() {
        if last.is_empty() || last.starts_with("--") || last.starts_with('#') || last.ends_with("*/") {
            lines.pop();
        } else {
            break;
        }
    }
    lines.last().map(|l| l.ends_with(';')).unwrap_or(true)
}

/// For SQL Server and MySQL: one combined file that runs every SQL file in order, inside one
/// transaction, with a marker line before each so the log shows where each file starts.
pub fn build_driver(engine: &str, files: &[(String, Vec<u8>)], target: &str) -> Vec<u8> {
    let clean = |data: &[u8]| read_sql_text(data).replace("\r\n", "\n").trim_end_matches('\n').to_string();
    if engine == "mssql" {
        let mut parts: Vec<String> = strs(&["SET XACT_ABORT ON;", "BEGIN TRANSACTION;", "GO"]);
        for (name, data) in files {
            parts.push(format!("PRINT '##### Now running {} #####';", name));
            parts.push("GO".into());
            parts.push(clean(data));
            parts.push("GO".into());
        }
        parts.extend(strs(&["COMMIT TRANSACTION;", "GO", ""]));
        let text = parts.join("\n");
        if text.is_ascii() {
            return text.into_bytes(); // plain English letters: every sqlcmd reads this the same way
        }
        if target == "windows" {
            return utf16_with_mark(&text.replace('\n', "\r\n")); // sqlcmd on Windows recognises Unicode files
        }
        return text.into_bytes(); // Linux and Mac work in UTF-8
    }
    let mut parts: Vec<String> = strs(&["SET autocommit = 0;", "START TRANSACTION;"]);
    for (name, data) in files {
        let text = clean(data);
        parts.push(format!("SELECT '##### Now running {} #####' AS '';", name));
        let has_delimiter = DELIMITER_RE.is_match(&text);
        let complete = ends_statement(&text);
        parts.push(text);
        if has_delimiter {
            parts.push("DELIMITER ;".into());
        } else if !complete {
            parts.push(";".into());
        }
    }
    parts.extend(strs(&["COMMIT;", ""]));
    parts.join("\n").into_bytes()
}

/// The part of the script that actually runs the SQL, for SQL Server and MySQL.
fn run_block(cfg: &Value, target: &str, paths: &ScriptPaths, file_names: &[String]) -> String {
    let engine = engine_or_pg(cfg);
    let mut l: Vec<String> = Vec::new();
    if target == "windows" {
        let log = " >> \"%LOG%\" 2>&1";
        l.push("rem >>> run block".into());
        for n in file_names {
            l.push(format!("echo Will run: {} >> \"%LOG%\"", n));
        }
        if engine == "mssql" {
            let mut who = "-E".to_string();
            if s(cfg, "auth") != "windows" {
                who = "-U \"%DB_USER%\"".to_string();
                l.push(format!(
                    "if not exist \"{0}\" echo The database password file is missing: {0} >> \"%LOG%\"",
                    paths.dbsecret
                ));
                l.push(format!("if not exist \"{}\" goto fail", paths.dbsecret));
                l.push(format!("set /p SQLCMDPASSWORD=<\"{}\"", paths.dbsecret));
            }
            l.push(format!(
                "\"%PSQL%\" -S \"%DB_HOST%\" -d \"%DB_NAME%\" {} -b -e -I -C -l 15 -i \"{}\"{}",
                who, paths.driver, log
            ));
        } else {
            l.push(format!(
                "\"%PSQL%\" \"--defaults-extra-file={}\" -h \"%DB_HOST%\" -P \"%DB_PORT%\" -u \"%DB_USER%\" \
                 --default-character-set=utf8mb4 -v \"%DB_NAME%\" < \"{}\"{}",
                paths.dbsecret, paths.driver, log
            ));
        }
        l.push("set \"RC=%errorlevel%\"".into());
        l.push("rem <<< run block".into());
        return l.join("\n") + "\n";
    }
    l.push("# >>> run block".into());
    for n in file_names {
        l.push(format!("echo {}", shquote(&format!("Will run: {}", n))));
    }
    if engine == "mssql" {
        l.push(format!("if [ ! -f {} ]; then", shquote(&paths.dbsecret)));
        l.push(format!("  echo {}", shquote(&format!("The database password file is missing: {}", paths.dbsecret))));
        l.push("  exit 1".into());
        l.push("fi".into());
        l.push(format!("SQLCMDPASSWORD=\"$(head -n 1 {})\"", shquote(&paths.dbsecret)));
        l.push("export SQLCMDPASSWORD".into());
        l.push(format!(
            "\"$PSQL\" -S \"$DB_HOST\" -d \"$DB_NAME\" -U \"$DB_USER\" -b -e -I -C -l 15 -i {}",
            shquote(&paths.driver)
        ));
    } else {
        l.push(format!(
            "\"$PSQL\" {} -h \"$DB_HOST\" -P \"$DB_PORT\" -u \"$DB_USER\" --default-character-set=utf8mb4 -v \"$DB_NAME\" < {}",
            shquote(&format!("--defaults-extra-file={}", paths.dbsecret)),
            shquote(&paths.driver)
        ));
    }
    l.push("# <<< run block".into());
    l.join("\n") + "\n"
}

/// Returns the finished script text for a job.
pub fn build_script(cfg: &Value, target: &str, paths: &ScriptPaths, file_names: &[String]) -> R<String> {
    let mail = get(cfg, "mail");
    let engine = engine_or_pg(cfg);
    let when = s(mail, "when");
    let mut values: Vec<(&str, String)> = vec![
        ("PSQL", s(cfg, "client")),
        ("DB_HOST", server_address(cfg)),
        ("DB_PORT", s(cfg, "port")),
        ("DB_USER", s(cfg, "user")),
        ("DB_NAME", s(cfg, "db")),
        ("SQLDIR", paths.sql.clone()),
        ("LOG", paths.log.clone()),
        ("MAIL_TO", if when != "off" { s(mail, "to") } else { String::new() }),
        ("MAIL_WHEN", if when == "always" { "always".into() } else { "fail".into() }),
    ];
    // PostgreSQL reads these two settings by itself. They are only written when the job uses them,
    // so a job without them gets the same script as before.
    let mut pg_env: Vec<(&str, String)> = Vec::new();
    if engine == "pg" {
        if !paths.pgpass.is_empty() {
            pg_env.push(("PGPASSFILE", paths.pgpass.clone()));
        }
        if !s(cfg, "ssl").is_empty() {
            pg_env.push(("PGSSLMODE", s(cfg, "ssl")));
        }
    }
    if target == "windows" {
        let ssl = get(mail, "ssl").as_bool().unwrap_or(true);
        values.extend(vec![
            ("MAIL_FROM", s(mail, "from")),
            ("SMTP_SERVER", s(mail, "server")),
            ("SMTP_PORT", s(mail, "port")),
            ("SMTP_SSL", if ssl { "yes".to_string() } else { "no".to_string() }),
            ("SMTP_USER", s(mail, "user")),
            ("SMTP_PASSFILE", paths.passfile.clone()),
        ]);
        let mut text = BAT_TEMPLATE.replace("\r\n", "\n");
        let mut all: Vec<(&str, String)> = values.clone();
        all.push(("driver", paths.driver.clone()));
        all.push(("dbsecret", paths.dbsecret.clone()));
        all.extend(pg_env.iter().cloned());
        for (k, v) in &all {
            if has_win_bad(v) || has_control(v) {
                return uerr(format!("The value for {} contains a character that cannot be used on Windows: {}", k, v));
            }
        }
        for (k, v) in &values {
            let pattern = Regex::new(&format!("(?m)^set \"{}=.*\"$", k)).unwrap();
            if !pattern.is_match(&text) {
                return uerr(format!(
                    "The file run_pipeline.bat inside this program is missing the {} setting. \
                     Please download the program again.",
                    k
                ));
            }
            let mut line = format!("set \"{}={}\"", k, v);
            if *k == "DB_NAME" {
                for (name, value) in &pg_env {
                    line.push_str(&format!("\nset \"{}={}\"", name, value));
                }
            }
            text = pattern.replacen(&text, 1, NoExpand(&line)).into_owned();
        }
        if engine != "pg" {
            let block = run_block(cfg, target, paths, file_names);
            if !BAT_BLOCK_RE.is_match(&text) {
                return uerr("The file run_pipeline.bat inside this program is out of date. Please download the program again.");
            }
            text = BAT_BLOCK_RE.replacen(&text, 1, NoExpand(&block)).into_owned();
            text = text.replace("psql.exe was not found at", &format!("{} was not found at", spec(engine).tool));
        }
        text = strip_guide(&text, "rem");
        if !text.is_ascii() {
            // Folder or file names with letters outside plain English: tell Windows the file is UTF-8.
            text = text.replacen("@echo off\n", "@echo off\nchcp 65001 >nul\n", 1);
        }
        return Ok(text.replace('\n', "\r\n"));
    }
    let mut text = SH_TEMPLATE.replace("\r\n", "\n");
    for (k, v) in &values {
        if v.contains('\n') {
            return uerr(format!("The value for {} contains a line break.", k));
        }
        let pattern = Regex::new(&format!("(?m)^{}=.*$", k)).unwrap();
        if !pattern.is_match(&text) {
            return uerr(format!(
                "The file run_pipeline.sh inside this program is missing the {} setting. Please download the program again.",
                k
            ));
        }
        let mut line = format!("{}={}", k, shquote(v));
        if *k == "DB_NAME" {
            for (name, value) in &pg_env {
                if value.contains('\n') {
                    return uerr(format!("The value for {} contains a line break.", name));
                }
                line.push_str(&format!("\nexport {}={}", name, shquote(value)));
            }
        }
        text = pattern.replacen(&text, 1, NoExpand(&line)).into_owned();
    }
    if engine != "pg" {
        let block = run_block(cfg, target, paths, file_names);
        if !SH_BLOCK_RE.is_match(&text) {
            return uerr("The file run_pipeline.sh inside this program is out of date. Please download the program again.");
        }
        text = SH_BLOCK_RE.replacen(&text, 1, NoExpand(&block)).into_owned();
    }
    Ok(strip_guide(&text, "#"))
}

// ---------------------------------------------------------------------------
// A package for a different computer
// ---------------------------------------------------------------------------

fn undo_text(engine: &str) -> &'static str {
    if engine == "mysql" {
        "If any file has an error, the job stops right there. MySQL can only undo row changes made since \
the last create, alter or drop command. Everything before such a command stays saved."
    } else {
        "If any file has an error, everything is undone and nothing is saved."
    }
}

/// How to save the database password by hand on the other computer.
fn password_steps(cfg: &Value, target: &str, folder: &str) -> Vec<String> {
    let engine = engine_or_pg(cfg);
    let sep = if target == "windows" { "\\" } else { "/" };
    if engine == "pg" {
        let line = format!("{}:{}:{}:{}:YOUR_PASSWORD", s(cfg, "host"), s(cfg, "port"), s(cfg, "db"), s(cfg, "user"));
        if target == "unix" {
            return vec![
                "Save the database password. Type these two lines once,".into(),
                "   with the real password in place of YOUR_PASSWORD:".into(),
                format!("       echo {} >> ~/.pgpass", shquote(&line)),
                "       chmod 600 ~/.pgpass".into(),
            ];
        }
        return vec![
            "Save the database password.".into(),
            "   Press Win+R, type  %APPDATA%  and press Enter.".into(),
            "   Make a folder there called  postgresql".into(),
            "   Inside it, make a text file called  pgpass.conf".into(),
            "   Put this one line in it, with the real password in place of YOUR_PASSWORD:".into(),
            format!("       {}", line),
        ];
    }
    if engine == "mssql" && s(cfg, "auth") == "windows" {
        return vec![
            "No password is needed: the job connects with the Windows sign-in of".into(),
            "   whoever is signed in when it runs. That person needs access to the database.".into(),
        ];
    }
    let f;
    let mut out: Vec<String>;
    if engine == "mssql" {
        f = format!("{}{}dbpass.txt", folder, sep);
        out = vec![
            "Save the database password. Make a text file called".into(),
            format!("       {}", f),
            "   and put the password on its first line, with nothing else.".into(),
        ];
    } else {
        f = format!("{}{}db.cnf", folder, sep);
        out = vec![
            "Save the database password. Make a text file called".into(),
            format!("       {}", f),
            "   with these two lines, the real password in place of YOUR_PASSWORD:".into(),
            "       [client]".into(),
            "       password=\"YOUR_PASSWORD\"".into(),
        ];
    }
    if target == "unix" {
        out.push("   Then keep it private:".into());
        out.push(format!("       chmod 600 {}", shquote(&f)));
    }
    out
}

fn days_of(cfg: &Value) -> Vec<usize> {
    get(cfg, "days")
        .as_array()
        .map(|a| a.iter().filter_map(|d| d.as_i64()).filter(|d| (0..7).contains(d)).map(|d| d as usize).collect())
        .unwrap_or_default()
}

fn export_readme(cfg: &Value, target: &str, folder: &str, script_path: &str, file_names: &[String]) -> String {
    let engine = engine_or_pg(cfg);
    let day_list = days_of(cfg);
    let days = if day_list.len() == 7 {
        "every day".to_string()
    } else {
        format!("on {}", day_list.iter().map(|d| DAY_NAMES[*d]).collect::<Vec<_>>().join(", "))
    };
    let mail = get(cfg, "mail");
    let mail_when = s(mail, "when");
    let mut l: Vec<String> = vec![
        format!("SQL CRON PIPELINE JOB: {}", s(cfg, "name")),
        String::new(),
        format!("This folder holds one job for a {} database. It runs these SQL files in order,", spec(engine).label),
        format!("at {} {}:", s(cfg, "time"), days),
        String::new(),
    ];
    for n in file_names {
        l.push(format!("    {}", n));
    }
    if engine != "pg" {
        l.extend(strs(&[
            "",
            "To change, add or remove SQL files later, make a new package with the program.",
            "Editing the sql folder by hand changes nothing: the job runs the prepared",
            "file driver.sql, which the program builds from your SQL files.",
        ]));
    }
    l.extend(strs(&[
        "",
        undo_text(engine),
        "",
        "The easy way: copy the SQL Cron Pipeline program to the other computer and",
        "set the job up there with the same answers. It does every step below for you.",
        "",
        "The manual way is below.",
        "",
        "HOW TO INSTALL IT",
        "",
    ]));
    let tool = spec(engine).tool;
    let pw = password_steps(cfg, target, folder);
    let mail_sentence = format!(
        "This job emails {} {}.",
        s(mail, "to"),
        if mail_when == "always" { "after every run" } else { "when a run fails" }
    );
    if target == "unix" {
        l.push("1. Copy this folder to the other computer so that it becomes:".into());
        l.push(format!("       {}", folder));
        l.push(format!("   The file {} must end up there.", script_path));
        l.push(String::new());
        l.push("2. Allow the script to run. Type this once:".into());
        l.push(format!("       chmod +x {}", shquote(script_path)));
        l.push(String::new());
        l.push(format!("3. {}", pw[0]));
        l.extend(pw[1..].iter().cloned());
        l.push(String::new());
        l.push("4. Test it by hand:".into());
        l.push(format!("       {}", shquote(script_path)));
        l.push("   Nothing shows on screen. Then look at the end of the log:".into());
        l.push(format!("       tail -n 20 {}", shquote(&format!("{}/pipeline.log", folder))));
        l.push("   \"Done\" means it worked. \"FAILED\" means it did not; the reason is above it.".into());
        l.push(String::new());
        l.push("5. Schedule it. Type:  crontab -e".into());
        l.push("   Add this line, then save and close:".into());
        l.push(format!("       {}", cron_line(cfg, script_path, None)));
        l.push(String::new());
        l.push("   To pause it later, put a # at the start of that line.".into());
        l.push("   To remove it, delete the line.".into());
        l.push(String::new());
        if mail_when != "off" {
            l.push("EMAIL".into());
            l.push(String::new());
            l.push(mail_sentence);
            l.push("It uses the \"mail\" command, so that computer must be able to send mail.".into());
            l.push("Test that once:".into());
            l.push(format!("       echo test | mail -s test {}", shquote(&s(mail, "to"))));
            l.push(String::new());
        }
        l.push(format!("It expects {} at:  {}", tool, s(cfg, "client")));
        l.push(format!("If {} is somewhere else, change the PSQL line near the top of run_pipeline.sh.", tool));
        l.push(String::new());
    } else {
        let task_part = TOP_RE.replace_all(&s(cfg, "name"), "-").trim_matches('-').to_string();
        let task = format!("SQL Cron Pipeline UI\\{}", if task_part.is_empty() { "job" } else { &task_part });
        let args: Vec<String> = schtasks_args(cfg, script_path, &task)
            .into_iter()
            .map(|a| if (a.contains(' ') || a.contains('\\')) && !a.starts_with('"') { format!("\"{}\"", a) } else { a })
            .collect();
        let cmd = format!("schtasks {}", args.join(" "));
        l.push("1. Copy this folder to the other computer so that it becomes:".into());
        l.push(format!("       {}", folder));
        l.push(format!("   The file {} must end up there.", script_path));
        l.push(String::new());
        l.push(format!("2. {}", pw[0]));
        l.extend(pw[1..].iter().cloned());
        l.push(String::new());
        l.extend(strs(&[
            "3. Test it by hand: double-click run_pipeline.bat",
            "   A black window opens and closes. Then open pipeline.log in the same folder.",
            "   \"Done\" means it worked. \"FAILED\" means it did not; the reason is above it.",
            "",
            "4. Schedule it. Open the Start menu, type  cmd  and press Enter.",
            "   Paste this line and press Enter:",
        ]));
        l.push(format!("       {}", cmd));
        l.push(String::new());
        l.push("   To remove it later:".into());
        l.push(format!("       schtasks /Delete /TN \"{}\"", task));
        l.push(String::new());
        l.extend(strs(&[
            "   Good to know: a schedule made this way runs only while you are signed in",
            "   to Windows, and Windows skips it when a laptop is on battery power.",
            "   Setting the job up with the SQL Cron Pipeline program on that computer avoids",
            "   the battery limit.",
            "",
        ]));
        if mail_when != "off" {
            l.push("EMAIL".into());
            l.push(String::new());
            l.push(mail_sentence);
            if !s(mail, "user").is_empty() {
                l.push(format!("It logs in to {} as {}.", s(mail, "server"), s(mail, "user")));
                l.push("Put that account's password on the first line of a text file called".into());
                l.push(format!("       {}\\mailpass.txt", folder));
                l.push("Gmail, Outlook and many others need an \"app password\" here.".into());
            }
            l.push(String::new());
        }
        l.push(format!("It expects {} at:  {}", tool, s(cfg, "client")));
        l.push(format!("If {} is somewhere else, change the PSQL line near the top of run_pipeline.bat.", tool));
        l.push(String::new());
    }
    l.join("\n")
}

/// Builds the zip a person carries to another computer. Returns (file bytes, file name).
pub fn export_package(body: &Value) -> R<(Vec<u8>, String)> {
    let target = match get(body, "target").as_str() {
        Some("windows") => "windows",
        Some("unix") => "unix",
        _ => return uerr("Please choose which kind of computer the job is for."),
    };
    let cfg = normalize(body, target)?;
    let mut folder = text_field(body, "folder", "The folder on the other computer", target, true, 300)?;
    let (sep, script_name);
    if target == "windows" {
        if !DRIVE_RE.is_match(&folder) {
            return ferr("The folder should start with a drive, for example C:\\sql_pipeline\\reports", "folder");
        }
        folder = folder.trim_end_matches('\\').to_string();
        sep = "\\";
        script_name = "run_pipeline.bat";
    } else {
        if !folder.starts_with('/') {
            return ferr("The folder should start with /, for example /opt/sql_pipeline/reports", "folder");
        }
        folder = folder.trim_end_matches('/').to_string();
        sep = "/";
        script_name = "run_pipeline.sh";
    }
    let files = collect_files(get(body, "files"), None)?;
    let engine = engine_or_pg(&cfg);
    let paths = ScriptPaths {
        sql: format!("{}{}sql", folder, sep),
        log: format!("{}{}pipeline.log", folder, sep),
        passfile: format!("{}{}mailpass.txt", folder, sep),
        driver: format!("{}{}driver.sql", folder, sep),
        dbsecret: format!("{}{}{}", folder, sep, crate::clients::db_secret_name(engine)),
        // On the other computer the password is saved by hand, in PostgreSQL's usual place.
        pgpass: String::new(),
    };
    let names: Vec<String> = files.iter().map(|(n, _)| n.clone()).collect();
    let script = build_script(&cfg, target, &paths, &names)?;
    let script_path = format!("{}{}{}", folder, sep, script_name);
    let top_part = TOP_RE.replace_all(&s(&cfg, "name"), "_").trim_matches('_').to_string();
    let top = if top_part.is_empty() { "sql_pipeline_job".to_string() } else { top_part };
    let readme = export_readme(&cfg, target, &folder, &script_path, &names);
    let readme = if target == "windows" { readme.replace('\n', "\r\n") } else { readme };

    use chrono::{Datelike, Timelike};
    let now = chrono::Local::now();
    let stamp = zip::DateTime::from_date_and_time(
        now.year().clamp(1980, 2107) as u16,
        now.month() as u8,
        now.day() as u8,
        now.hour() as u8,
        now.minute() as u8,
        now.second().min(59) as u8,
    )
    .unwrap_or_default();
    let plain = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .last_modified_time(stamp)
        .unix_permissions(0o644);
    let runnable = plain.unix_permissions(0o755);
    let zerr = |e: zip::result::ZipError| AppError::Other(e.to_string());

    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    z.start_file(format!("{}/{}", top, script_name), runnable).map_err(zerr)?;
    z.write_all(script.as_bytes())?;
    z.start_file(format!("{}/READ_ME_FIRST.txt", top), plain).map_err(zerr)?;
    z.write_all(readme.as_bytes())?;
    for (name, data) in &files {
        z.start_file(format!("{}/sql/{}", top, name), plain).map_err(zerr)?;
        z.write_all(data)?;
    }
    if engine != "pg" {
        z.start_file(format!("{}/driver.sql", top), plain).map_err(zerr)?;
        z.write_all(&build_driver(engine, &files, target))?;
    }
    let bytes = z.finish().map_err(zerr)?.into_inner();
    Ok((bytes, format!("{}.zip", top)))
}
