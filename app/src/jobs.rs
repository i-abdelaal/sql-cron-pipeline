//! Jobs: the saved list, their logs, running one now, and creating, changing and deleting them.

use crate::check::{collect_files, normalize};
use crate::clients::*;
use crate::sched::{next_run, scheduled_ids, scheduler};
use crate::script::{build_driver, build_script, read_sql_text, ScriptPaths};
use crate::util::*;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::{LazyLock, Mutex};

static JOB_ID_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]{0,60}$").unwrap());
static EXIT_CODE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"exit code (\d+)").unwrap());
static MSG_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^Msg \d+, Level \d+").unwrap());
/// Lines that report a problem, in the words each database client uses.
static ERROR_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^psql:.*(ERROR|FATAL):|^(ERROR|FATAL):|psql: error:|^ERROR \d+|^Sqlcmd: Error|^\S+ was not found at |^No \.sql files found|^The database password file is missing",
    )
    .unwrap()
});
static SLUG_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9]+").unwrap());
static MYSQL_MARK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^SELECT '##### Now running (.+) #####' AS '';$").unwrap());
static GO_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?im)^\s*go\s*(\d+\s*)?$").unwrap());

static RUNNING: LazyLock<Mutex<HashMap<String, Child>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

const GONE: &str = "That job no longer exists. It may have been deleted.";

pub struct JobPaths {
    pub dir: PathBuf,
    pub script: PathBuf,
    pub sql: PathBuf,
    pub log: PathBuf,
    pub passfile: PathBuf,
}

pub fn job_paths(job_id: &str) -> R<JobPaths> {
    if !JOB_ID_RE.is_match(job_id) {
        return uerr(GONE);
    }
    let d = jobs_dir().join(job_id);
    Ok(JobPaths {
        script: d.join(if this_os() == "windows" { "run_pipeline.bat" } else { "run_pipeline.sh" }),
        sql: d.join("sql"),
        log: d.join("pipeline.log"),
        passfile: d.join("mailpass.txt"),
        dir: d,
    })
}

fn registry() -> PathBuf {
    conf().data_dir.join("jobs.json")
}

pub fn load_jobs() -> R<Vec<Value>> {
    let path = registry();
    if !path.exists() {
        return Ok(Vec::new());
    }
    let damaged = || format!("The list of jobs ({}) could not be read. It may be damaged.", path_text(&path));
    let text = match std::fs::read(&path).ok().and_then(|b| String::from_utf8(b).ok()) {
        Some(t) => t,
        None => return uerr(damaged()),
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(v) if v.is_object() => Ok(get(&v, "jobs").as_array().cloned().unwrap_or_default()),
        _ => uerr(damaged()),
    }
}

fn save_jobs(jobs: &[Value]) -> R<()> {
    let text = serde_json::to_string_pretty(&json!({ "jobs": jobs })).unwrap_or_default();
    write_atomic(&registry(), &text)?;
    Ok(())
}

fn find_job(jobs: &[Value], job_id: &str) -> R<usize> {
    match jobs.iter().position(|j| get(j, "id").as_str() == Some(job_id)) {
        Some(i) => Ok(i),
        None => uerr(GONE),
    }
}

fn ids_of(jobs: &[Value]) -> Vec<String> {
    jobs.iter().map(|j| s(j, "id")).collect()
}

fn local_script_paths(job_id: &str, engine: &str) -> R<ScriptPaths> {
    let p = job_paths(job_id)?;
    let text = |x: &Path| if this_os() == "windows" { path_text(x) } else { posix_text(x) };
    let secret = db_secret_file(engine, &p.dir);
    Ok(ScriptPaths {
        sql: text(&p.sql),
        log: text(&p.log),
        passfile: text(&p.passfile),
        driver: text(&p.dir.join("driver.sql")),
        dbsecret: text(&secret),
        pgpass: if engine == "pg" && secret.exists() { text(&secret) } else { String::new() },
    })
}

fn script_for_schedule(p: &JobPaths) -> String {
    if this_os() == "windows" {
        path_text(&p.script)
    } else {
        posix_text(&p.script)
    }
}

// ---------------------------------------------------------------------------
// Logs and running
// ---------------------------------------------------------------------------

fn read_log_tail(path: &Path) -> (String, u64) {
    const MAX_BYTES: u64 = 300_000;
    let size = match std::fs::metadata(path) {
        Ok(m) => m.len(),
        Err(_) => return (String::new(), 0),
    };
    let mut data = Vec::new();
    if let Ok(f) = std::fs::File::open(path) {
        let mut reader = std::io::BufReader::new(f);
        if size > MAX_BYTES {
            let _ = reader.seek(SeekFrom::Start(size - MAX_BYTES));
            let mut skipped = Vec::new();
            let _ = reader.read_until(b'\n', &mut skipped);
        }
        let _ = reader.read_to_end(&mut data);
    }
    (String::from_utf8_lossy(&data).replace("\r\n", "\n"), size)
}

struct RunInfo {
    start: String,
    end: Option<String>,
    result: &'static str,
    code: Option<u64>,
    error: Option<String>,
    file: Option<String>,
    last: Option<String>,
    msg: Option<String>,
}

fn after_label(text: &str) -> String {
    text.trim_end_matches(|c| c == '=' || c == ' ').trim().to_string()
}

pub fn parse_runs(text: &str) -> Vec<Value> {
    let mut runs: Vec<RunInfo> = Vec::new();
    for line in text.split('\n') {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("=== Start:") {
            runs.push(RunInfo {
                start: after_label(rest),
                end: None,
                result: "unfinished",
                code: None,
                error: None,
                file: None,
                last: None,
                msg: None,
            });
            continue;
        }
        let cur = match runs.last_mut() {
            Some(c) => c,
            None => continue,
        };
        if let Some(rest) = t.strip_prefix("=== Done:") {
            cur.end = Some(after_label(rest));
            cur.result = "ok";
        } else if t.starts_with("=== FAILED") {
            cur.code = EXIT_CODE_RE.captures(t).and_then(|c| c[1].parse().ok());
            cur.end = t.split_once(':').map(|(_, rest)| after_label(rest));
            cur.result = "failed";
        } else if t.starts_with("##### Now running ") && t.ends_with(" #####") && t.len() >= 24 {
            cur.last = Some(t[18..t.len() - 6].to_string());
        } else if let Some(msg) = cur.msg.take() {
            cur.error = Some(first_chars(&format!("{} {}", msg, t), 300));
            cur.file = cur.last.clone();
        } else if cur.error.is_none() && MSG_RE.is_match(t) {
            cur.msg = Some(t.to_string());
        } else if cur.error.is_none() && ERROR_LINE.is_match(t) {
            cur.error = Some(first_chars(t, 300));
            cur.file = cur.last.clone();
        }
    }
    runs.into_iter()
        .map(|r| json!({"start": r.start, "end": r.end, "result": r.result, "code": r.code, "error": r.error, "file": r.file}))
        .collect()
}

fn is_running(job_id: &str) -> bool {
    let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    let alive = match running.get_mut(job_id) {
        None => return false,
        Some(child) => matches!(child.try_wait(), Ok(None)),
    };
    if !alive {
        running.remove(job_id);
    }
    alive
}

pub fn start_run(job_id: &str) -> R<Value> {
    find_job(&load_jobs()?, job_id)?;
    if is_running(job_id) {
        return uerr("This job is already running. Wait for it to finish.");
    }
    let script = job_paths(job_id)?.script;
    if !script.exists() {
        return uerr("This job's script file is missing. Open the job with Change and save it again.");
    }
    let mut cmd;
    if this_os() == "windows" {
        cmd = new_command("cmd");
        cmd.arg("/c").arg(path_text(&script));
    } else {
        cmd = new_command(&which("bash").unwrap_or_else(|| "/bin/bash".to_string()));
        cmd.arg(posix_text(&script));
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    {
        // Its own group, so closing this program does not stop a run that is under way.
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    match cmd.spawn() {
        Ok(child) => {
            RUNNING.lock().unwrap_or_else(|e| e.into_inner()).insert(job_id.to_string(), child);
            Ok(json!({"started": true}))
        }
        Err(e) => uerr(format!("Could not start the job: {}", e)),
    }
}

fn sql_file_names(sql_dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = match std::fs::read_dir(sql_dir) {
        Ok(entries) => entries
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_file())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.to_lowercase().ends_with(".sql"))
            .collect(),
        Err(_) => Vec::new(),
    };
    names.sort();
    names
}

fn job_view(job: &Value, sched: &HashSet<String>) -> R<Value> {
    let id = s(job, "id");
    let p = job_paths(&id)?;
    let (text, size) = read_log_tail(&p.log);
    let runs = parse_runs(&text);
    let mut v: Map<String, Value> = job.as_object().cloned().unwrap_or_default();
    let scheduled = sched.contains(&id);
    let engine = engine_or_pg(job);
    v.insert("running".into(), json!(is_running(&id)));
    v.insert("scheduled".into(), json!(scheduled));
    v.insert("last_run".into(), runs.last().cloned().unwrap_or(Value::Null));
    v.insert("run_count".into(), json!(runs.len()));
    v.insert("log_bytes".into(), json!(size));
    let next = if truthy(get(job, "enabled")) && scheduled { next_run(job) } else { None };
    v.insert("next_run".into(), json!(next));
    v.insert("engine".into(), json!(engine));
    v.insert("engine_label".into(), json!(spec(engine).label));
    v.insert("has_db_password".into(), json!(has_db_password(job, &p.dir)));
    v.insert("has_mail_password".into(), json!(p.passfile.exists()));
    v.insert("files".into(), json!(sql_file_names(&p.sql)));
    Ok(Value::Object(v))
}

fn computer_name() -> String {
    if let Ok(name) = std::env::var("COMPUTERNAME") {
        if !name.is_empty() {
            return name;
        }
    }
    if cfg!(unix) {
        if let Ok(name) = std::fs::read_to_string("/etc/hostname") {
            if !name.trim().is_empty() {
                return name.trim().to_string();
            }
        }
        let (rc, out) = run(&strs(&["hostname"]), None, &[], 5);
        if rc == 0 {
            return out.trim().to_string();
        }
    }
    String::new()
}

fn system_info() -> Value {
    let sched = scheduler();
    let os = this_os();
    let engines: Vec<Value> = ENGINES
        .iter()
        .map(|e| {
            json!({"id": e.id, "label": e.label, "tool": e.tool, "port": e.port, "found": find_clients(e.id),
                   "default_win": e.default_win, "default_unix": e.default_unix})
        })
        .collect();
    json!({
        "os": os,
        "os_label": if os == "windows" { "Windows" } else if cfg!(target_os = "macos") { "Mac" } else { "Linux" },
        "now": now_stamp(),
        "engines": engines,
        "scheduler_note": sched.note(),
        "scheduler_problem": sched.problem(),
        "mail_command": if os == "unix" { json!(which("mail").is_some()) } else { Value::Null },
        "data_dir": path_text(&conf().data_dir),
        "test_mode": conf().fake_scheduler,
        "computer": computer_name(),
        "version": crate::update::VERSION,
        "lang": saved_lang(),
        "update": crate::update::view(),
        "own_window": crate::OWN_WINDOW.load(std::sync::atomic::Ordering::Relaxed),
    })
}

/// The language chosen for the screens ("en" or "ar"), kept in the program's own folder.
fn settings_file() -> std::path::PathBuf {
    conf().data_dir.join("settings.json")
}
fn saved_lang() -> Value {
    let v: Value = std::fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
    match s(&v, "lang").as_str() {
        l @ ("ar" | "en") => json!(l),
        _ => Value::Null,
    }
}
pub fn set_lang(body: &Value) -> R<Value> {
    let lang = s(body, "lang");
    if lang != "ar" && lang != "en" {
        return uerr("The program did not understand that request.");
    }
    write_atomic(&settings_file(), &json!({"lang": lang}).to_string())?;
    Ok(json!({"lang": lang}))
}

pub fn get_state(fresh: bool) -> R<Value> {
    let jobs = load_jobs()?;
    let (sched, err) = scheduled_ids(&ids_of(&jobs), fresh);
    let mut views = Vec::new();
    for j in &jobs {
        views.push(job_view(j, &sched)?);
    }
    Ok(json!({"system": system_info(), "schedule_error": err, "jobs": views}))
}

// ---------------------------------------------------------------------------
// Creating, changing and deleting jobs
// ---------------------------------------------------------------------------

fn make_id(name: &str, jobs: &[Value]) -> String {
    let low = name.to_lowercase();
    let slug = SLUG_RE.replace_all(&low, "-");
    let slug = first_chars(slug.trim_matches('-'), 30);
    let slug = if slug.is_empty() { "job".to_string() } else { slug };
    let taken: HashSet<String> = ids_of(jobs).into_iter().collect();
    loop {
        let id = format!("{}-{}", slug, random_hex(2));
        if !taken.contains(&id) {
            return id;
        }
    }
}

/// The first name of the form "Job 2" that no job has yet.
fn free_name(jobs: &[Value]) -> String {
    let used: HashSet<String> = jobs.iter().map(|j| s(j, "name").trim().to_lowercase()).collect();
    let mut n = jobs.len() + 1;
    while used.contains(&format!("job {}", n)) {
        n += 1;
    }
    format!("Job {}", n)
}

fn write_sql_files(sql_dir: &Path, files: &[(String, Vec<u8>)]) -> R<()> {
    let new = sql_dir.with_file_name("sql.new");
    if new.exists() {
        std::fs::remove_dir_all(&new)?;
    }
    std::fs::create_dir_all(&new)?;
    for (name, data) in files {
        std::fs::write(new.join(name), data)?;
    }
    if sql_dir.exists() {
        std::fs::remove_dir_all(sql_dir)?;
    }
    std::fs::rename(&new, sql_dir)?;
    Ok(())
}

/// Everything that touches the disk and the schedule for one save. Returns what was done, in plain words.
fn apply_job(body: &Value, cfg: &Value, job: &mut Value, job_id: &str, p: &JobPaths, files: &[(String, Vec<u8>)]) -> R<Vec<String>> {
    let engine = engine_or_pg(cfg);
    let os = this_os();
    let mut done: Vec<String> = Vec::new();
    std::fs::create_dir_all(&p.dir)?;
    write_sql_files(&p.sql, files)?;
    done.push(format!(
        "Copied {} SQL file{} into the job's own folder.",
        files.len(),
        if files.len() == 1 { "" } else { "s" }
    ));

    let driver = p.dir.join("driver.sql");
    if engine == "pg" {
        if driver.exists() {
            std::fs::remove_file(&driver)?;
        }
    } else {
        std::fs::write(&driver, build_driver(engine, files, os))?;
    }
    // The password comes first: the script below points at the job's own password file.
    let mut password_done: Option<&str> = None;
    let windows_auth = s(cfg, "auth") == "windows";
    let secret = db_secret_file(engine, &p.dir);
    for other in DB_SECRET_NAMES {
        // A password file left over from a different kind of database, or no longer wanted.
        let stale = p.dir.join(other);
        if stale.exists() && (stale != secret || windows_auth) {
            std::fs::remove_file(&stale)?;
        }
    }
    if windows_auth {
        password_done = Some("Set the job to connect with your Windows sign-in, so no password is stored.");
    } else if truthy(get(body, "password")) {
        save_db_password(cfg, &pystr(get(body, "password")), &p.dir)?;
        password_done = Some("Saved the database password in the job's own folder.");
    } else if engine == "pg" {
        adopt_pg_password(cfg, &p.dir)?;
    }
    if engine == "mysql" && !secret.exists() {
        write_private(&secret, &mysql_option_text("")?)?;
    }

    let names: Vec<String> = files.iter().map(|(n, _)| n.clone()).collect();
    let script_text = build_script(cfg, os, &local_script_paths(job_id, engine)?, &names)?;
    std::fs::write(&p.script, script_text.as_bytes())?;
    set_mode(&p.script, 0o700);
    done.push("Prepared the job so this computer can run it by itself.".to_string());
    if let Some(text) = password_done {
        done.push(text.to_string());
    }

    let mail = get(cfg, "mail");
    let mail_pw = s(get(body, "mail"), "password");
    if os == "windows" && s(mail, "when") != "off" && !s(mail, "user").is_empty() && !mail_pw.is_empty() {
        if mail_pw.contains('\n') || mail_pw.contains('\r') {
            return ferr("The email password cannot contain a line break.", "mail_password");
        }
        write_atomic(&p.passfile, &format!("{}\n", mail_pw))?;
        done.push("Saved the email password in the job's folder.".to_string());
    }

    if let (Some(target), Some(source)) = (job.as_object_mut(), cfg.as_object()) {
        for (k, v) in source {
            target.insert(k.clone(), v.clone());
        }
        target.insert("id".into(), json!(job_id));
    }
    if truthy(get(cfg, "enabled")) {
        scheduler().set(job, &script_for_schedule(p))?;
        done.push("Added the job to this computer's schedule.".to_string());
    } else {
        scheduler().remove(job_id)?;
        done.push("Saved the job switched off. Switch it on from the list when you are ready.".to_string());
    }
    Ok(done)
}

/// Creates a job on this computer, or changes one that exists.
pub fn save_job(body: &Value, existing_id: Option<&str>) -> R<Value> {
    let os = this_os();
    if get(body, "target").as_str() != Some(os) {
        return uerr("This job is for a different kind of computer. Use Download package instead.");
    }
    if let Some(problem) = scheduler().problem() {
        return uerr(problem);
    }
    let mut jobs = load_jobs()?;
    // No name typed: make one up. A name someone else already uses is refused, so every job can be told apart.
    let mut body_named;
    let mut body = body;
    if s(body, "name").trim().is_empty() && body.is_object() {
        body_named = body.clone();
        body_named["name"] = json!(free_name(&jobs));
        body = &body_named;
    }
    let mut cfg = normalize(body, os)?;
    let wanted = s(&cfg, "name").trim().to_lowercase();
    if jobs.iter().any(|j| Some(s(j, "id").as_str()) != existing_id && s(j, "name").trim().to_lowercase() == wanted) {
        return ferr(
            format!("You already have a job called \"{}\". Please give this one a different name.", s(&cfg, "name")),
            "name",
        );
    }
    let engine = engine_or_pg(&cfg);
    let checked = check_client(engine, get(&cfg, "client"))?;
    cfg["client"] = get(&checked, "path").clone();
    let is_new = existing_id.is_none();
    let job_id: String;
    let mut job: Value;
    let mut index = 0;
    match existing_id {
        None => {
            job_id = make_id(&s(&cfg, "name"), &jobs);
            job = json!({"id": job_id, "created": now_stamp()});
        }
        Some(id) => {
            index = find_job(&jobs, id)?;
            job_id = id.to_string();
            job = jobs[index].clone();
            if is_running(&job_id) {
                return uerr("This job is running right now. Wait for it to finish, then change it.");
            }
        }
    }
    let p = job_paths(&job_id)?;
    let files = collect_files(get(body, "files"), if is_new { None } else { Some(p.sql.as_path()) })?;
    let done = match apply_job(body, &cfg, &mut job, &job_id, &p, &files) {
        Ok(d) => d,
        Err(e) => {
            if is_new {
                let _ = scheduler().remove(&job_id);
                let _ = std::fs::remove_dir_all(&p.dir);
            }
            return Err(e);
        }
    };
    if is_new {
        jobs.push(job.clone());
    } else {
        jobs[index] = job.clone();
    }
    save_jobs(&jobs)?;
    let (sched, _) = scheduled_ids(&ids_of(&jobs), true);
    Ok(json!({"job": job_view(&job, &sched)?, "done": done, "created": is_new}))
}

pub fn set_enabled(job_id: &str, enabled: bool) -> R<Value> {
    let mut jobs = load_jobs()?;
    let i = find_job(&jobs, job_id)?;
    let p = job_paths(job_id)?;
    if enabled {
        scheduler().set(&jobs[i], &script_for_schedule(&p))?;
    } else {
        scheduler().remove(job_id)?;
    }
    jobs[i]["enabled"] = json!(enabled);
    save_jobs(&jobs)?;
    scheduled_ids(&ids_of(&jobs), true);
    get_state(false)
}

pub fn delete_job(job_id: &str) -> R<Value> {
    let mut jobs = load_jobs()?;
    let i = find_job(&jobs, job_id)?;
    if is_running(job_id) {
        return uerr("This job is running right now. Wait for it to finish, then delete it.");
    }
    scheduler().remove(job_id)?;
    let d = job_paths(job_id)?.dir;
    if let (Ok(full), Ok(root)) = (d.canonicalize(), jobs_dir().canonicalize()) {
        // Only ever delete a folder that sits directly inside the program's own jobs folder.
        if full.parent() == Some(root.as_path()) {
            let _ = std::fs::remove_dir_all(&full);
        }
    }
    jobs.remove(i);
    save_jobs(&jobs)?;
    scheduled_ids(&ids_of(&jobs), true);
    get_state(false)
}

pub fn clear_log(job_id: &str) -> R<Value> {
    find_job(&load_jobs()?, job_id)?;
    if is_running(job_id) {
        return uerr("This job is running right now. Wait for it to finish, then clear the log.");
    }
    let log = job_paths(job_id)?.log;
    if log.exists() {
        std::fs::remove_file(&log)?;
    }
    Ok(json!({"cleared": true}))
}

/// Helps the log screen turn the line number a database reports into a line in the user's own file.
/// MySQL counts lines through the combined file, so each file's starting line is given.
/// SQL Server counts from the last GO line, so files that contain GO are listed as 'unknown'.
fn line_hints(engine: &str, p: &JobPaths) -> Value {
    let mut hints = Map::new();
    if engine == "mysql" {
        if let Ok(text) = read_lossy(&p.dir.join("driver.sql")) {
            for (i, line) in text.split('\n').enumerate() {
                if let Some(c) = MYSQL_MARK_RE.captures(line) {
                    hints.insert(c[1].to_string(), json!(i + 1));
                }
            }
        }
    } else if engine == "mssql" {
        for name in sql_file_names(&p.sql) {
            if let Ok(data) = std::fs::read(p.sql.join(&name)) {
                let has_go = GO_RE.is_match(&read_sql_text(&data));
                hints.insert(name, json!(if has_go { -1 } else { 0 }));
            }
        }
    }
    Value::Object(hints)
}

pub fn get_log(job_id: &str) -> R<Value> {
    let jobs = load_jobs()?;
    let job = &jobs[find_job(&jobs, job_id)?];
    let p = job_paths(job_id)?;
    let (text, size) = read_log_tail(&p.log);
    let engine = engine_or_pg(job);
    let runs = parse_runs(&text);
    let recent: Vec<Value> = runs.iter().skip(runs.len().saturating_sub(40)).cloned().collect();
    Ok(json!({"name": s(job, "name"), "text": text, "bytes": size, "runs": recent,
              "running": is_running(job_id), "path": path_text(&p.log),
              "engine": engine, "line_hints": line_hints(engine, &p)}))
}
