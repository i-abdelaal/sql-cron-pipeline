//! The schedule: cron on Linux and Mac, Task Scheduler on Windows.

use crate::check::{DAY_NAMES, WIN_DAYS};
use crate::util::*;
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;
use std::time::Instant;

pub const MARKER: &str = "sql-cron-pipeline-ui:";
pub const TASK_FOLDER: &str = "SQL Cron Pipeline UI";

fn days_of(job: &Value) -> Vec<usize> {
    get(job, "days")
        .as_array()
        .map(|a| a.iter().filter_map(|d| d.as_i64()).filter(|d| (0..7).contains(d)).map(|d| d as usize).collect())
        .unwrap_or_default()
}

fn cron_days(days: &[usize]) -> String {
    if days.len() == 7 {
        "*".to_string()
    } else {
        days.iter().map(|d| ((d + 1) % 7).to_string()).collect::<Vec<_>>().join(",")
    }
}

fn hour_minute(job: &Value) -> (u32, u32) {
    let t = s(job, "time");
    let mut parts = t.split(':');
    let hh = parts.next().and_then(|x| x.parse().ok()).unwrap_or(0);
    let mm = parts.next().and_then(|x| x.parse().ok()).unwrap_or(0);
    (hh, mm)
}

pub fn cron_line(cfg: &Value, script: &str, job_id: Option<&str>) -> String {
    let (hh, mm) = hour_minute(cfg);
    let line = format!("{} {} * * {} /bin/bash {}", mm, hh, cron_days(&days_of(cfg)), shquote(script));
    match job_id {
        Some(id) => format!("{}  # {}{}", line, MARKER, id),
        None => line,
    }
}

pub fn schtasks_args(cfg: &Value, script: &str, task_name: &str) -> Vec<String> {
    let mut args = vec![
        "/Create".to_string(),
        "/TN".to_string(),
        task_name.to_string(),
        "/TR".to_string(),
        format!("\"{}\"", script),
        "/ST".to_string(),
        s(cfg, "time"),
        "/F".to_string(),
    ];
    let days = days_of(cfg);
    if days.len() == 7 {
        args.extend(strs(&["/SC", "DAILY"]));
    } else {
        args.extend(strs(&["/SC", "WEEKLY", "/D"]));
        args.push(days.iter().map(|d| WIN_DAYS[*d]).collect::<Vec<_>>().join(","));
    }
    args
}

/// A Windows Task Scheduler description of the job's schedule.
fn task_xml(job: &Value, script: &str) -> String {
    let x = |t: &str| t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let mut days = days_of(job);
    days.sort();
    let when = if days.len() == 7 {
        "<ScheduleByDay><DaysInterval>1</DaysInterval></ScheduleByDay>".to_string()
    } else {
        format!(
            "<ScheduleByWeek><DaysOfWeek>{}</DaysOfWeek><WeeksInterval>1</WeeksInterval></ScheduleByWeek>",
            days.iter().map(|d| format!("<{} />", DAY_NAMES[*d])).collect::<String>()
        )
    };
    let name = if truthy(get(job, "name")) { s(job, "name") } else { s(job, "id") };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\n\
<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\n\
  <RegistrationInfo><Description>{}</Description></RegistrationInfo>\n\
  <Triggers><CalendarTrigger><StartBoundary>2024-01-01T{}:00</StartBoundary><Enabled>true</Enabled>{}\
</CalendarTrigger></Triggers>\n\
  <Principals><Principal id=\"Author\"><LogonType>InteractiveToken</LogonType>\
<RunLevel>LeastPrivilege</RunLevel></Principal></Principals>\n\
  <Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\
<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\
<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\
<ExecutionTimeLimit>PT0S</ExecutionTimeLimit><Enabled>true</Enabled></Settings>\n\
  <Actions Context=\"Author\"><Exec><Command>\"{}\"</Command></Exec></Actions>\n\
</Task>\n",
        x(&format!("SQL Cron Pipeline job: {}", name)),
        s(job, "time"),
        when,
        x(script)
    )
}

#[derive(Clone, Copy, PartialEq)]
pub enum Scheduler {
    /// Used only for testing. Remembers the schedule in a file and touches nothing else.
    Fake,
    Cron,
    Windows,
}

pub fn scheduler() -> Scheduler {
    if conf().fake_scheduler {
        Scheduler::Fake
    } else if this_os() == "windows" {
        Scheduler::Windows
    } else {
        Scheduler::Cron
    }
}

fn fake_file() -> std::path::PathBuf {
    conf().data_dir.join("fake_schedule.json")
}
fn fake_load() -> Map<String, Value> {
    std::fs::read_to_string(fake_file())
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}
fn fake_save(d: Map<String, Value>) -> R<()> {
    let text = serde_json::to_string_pretty(&Value::Object(d)).unwrap_or_default();
    write_atomic(&fake_file(), &text)?;
    Ok(())
}

fn cron_env() -> Vec<(String, String)> {
    vec![("LC_ALL".to_string(), "C".to_string())]
}
fn cron_read() -> R<Vec<String>> {
    let (rc, out) = run(&strs(&["crontab", "-l"]), None, &cron_env(), 30);
    if rc != 0 {
        // Nothing scheduled yet. Different kinds of cron say this in different words.
        let low = out.to_lowercase();
        if low.contains("no crontab") || low.contains("can't open") || low.contains("no such file") {
            return Ok(Vec::new());
        }
        return uerr(format!(
            "Could not read this computer's schedule (crontab). It said: {}",
            first_chars(out.trim(), 300)
        ));
    }
    Ok(out.lines().map(|l| l.to_string()).collect())
}
fn cron_write(lines: &[String]) -> R<()> {
    let (rc, out) = run(&strs(&["crontab", "-"]), Some(&(lines.join("\n") + "\n")), &cron_env(), 30);
    if rc != 0 {
        return uerr(format!(
            "Could not save this computer's schedule (crontab). It said: {}",
            first_chars(out.trim(), 300)
        ));
    }
    Ok(())
}

fn task_name(job_id: &str) -> String {
    format!("{}\\{}", TASK_FOLDER, job_id)
}

impl Scheduler {
    pub fn note(&self) -> &'static str {
        match self {
            Scheduler::Fake => "Test mode: no real schedule is created on this computer.",
            Scheduler::Cron => "Uses this computer's cron schedule.",
            Scheduler::Windows => "Uses Windows Task Scheduler.",
        }
    }

    /// A reason jobs cannot be scheduled on this computer at all, if there is one.
    pub fn problem(&self) -> Option<String> {
        match self {
            Scheduler::Fake => None,
            Scheduler::Cron => {
                if which("crontab").is_none() {
                    Some(
                        "This computer has no \"crontab\" command, so jobs cannot be scheduled. \
Ask whoever looks after it to install cron."
                            .to_string(),
                    )
                } else {
                    None
                }
            }
            Scheduler::Windows => {
                if which("schtasks").is_none() {
                    Some("Windows Task Scheduler (schtasks) was not found on this computer.".to_string())
                } else {
                    None
                }
            }
        }
    }

    pub fn set(&self, job: &Value, script: &str) -> R<()> {
        let id = s(job, "id");
        match self {
            Scheduler::Fake => {
                let mut d = fake_load();
                let line = if this_os() == "unix" {
                    cron_line(job, script, Some(&id))
                } else {
                    schtasks_args(job, script, &task_name(&id)).join(" ")
                };
                d.insert(id, Value::String(line));
                fake_save(d)
            }
            Scheduler::Cron => {
                let tag = format!("{}{}", MARKER, id);
                let mut lines: Vec<String> = cron_read()?.into_iter().filter(|l| !l.trim_end().ends_with(&tag)).collect();
                lines.push(cron_line(job, script, Some(&id)));
                cron_write(&lines)
            }
            Scheduler::Windows => {
                // First choice: a full task description, so the job also runs on battery power.
                let xml_file = Path::new(script).with_file_name("task.xml");
                let xml = task_xml(job, script).replace('\n', "\r\n");
                let (mut rc, mut out) = match std::fs::write(&xml_file, utf16_with_mark(&xml)) {
                    Ok(()) => run(
                        &strs(&["schtasks", "/Create", "/TN", &task_name(&id), "/XML", &path_text(&xml_file), "/F"]),
                        None,
                        &[],
                        30,
                    ),
                    Err(e) => (1, e.to_string()),
                };
                let _ = std::fs::remove_file(&xml_file);
                if rc != 0 {
                    // Fall back to the plain form. It works, but Windows then skips runs on battery power.
                    let mut cmd = vec!["schtasks".to_string()];
                    cmd.extend(schtasks_args(job, script, &task_name(&id)));
                    (rc, out) = run(&cmd, None, &[], 30);
                }
                if rc != 0 {
                    return uerr(format!(
                        "Windows could not create the schedule. It said: {}",
                        first_chars(out.trim(), 300)
                    ));
                }
                Ok(())
            }
        }
    }

    pub fn remove(&self, job_id: &str) -> R<()> {
        match self {
            Scheduler::Fake => {
                let mut d = fake_load();
                d.shift_remove(job_id);
                fake_save(d)
            }
            Scheduler::Cron => {
                let tag = format!("{}{}", MARKER, job_id);
                let old = cron_read()?;
                let lines: Vec<String> = old.iter().filter(|l| !l.trim_end().ends_with(&tag)).cloned().collect();
                if lines.len() != old.len() {
                    cron_write(&lines)?;
                }
                Ok(())
            }
            Scheduler::Windows => {
                if !self.active_ids(&[job_id.to_string()])?.is_empty() {
                    let (rc, out) = run(&strs(&["schtasks", "/Delete", "/TN", &task_name(job_id), "/F"]), None, &[], 30);
                    if rc != 0 {
                        return uerr(format!(
                            "Windows could not remove the schedule. It said: {}",
                            first_chars(out.trim(), 300)
                        ));
                    }
                }
                Ok(())
            }
        }
    }

    /// Which of these jobs are in the computer's schedule.
    pub fn active_ids(&self, ids: &[String]) -> R<HashSet<String>> {
        let wanted: HashSet<String> = ids.iter().cloned().collect();
        match self {
            Scheduler::Fake => Ok(fake_load().keys().filter(|k| wanted.contains(*k)).cloned().collect()),
            Scheduler::Cron => {
                let mut found = HashSet::new();
                for l in cron_read()? {
                    let t = l.trim();
                    if t.starts_with('#') || !t.contains(MARKER) {
                        continue;
                    }
                    if let Some(pos) = t.rfind(MARKER) {
                        found.insert(t[pos + MARKER.len()..].trim().to_string());
                    }
                }
                Ok(found.intersection(&wanted).cloned().collect())
            }
            Scheduler::Windows => Ok(ids
                .iter()
                .filter(|i| run(&strs(&["schtasks", "/Query", "/TN", &task_name(i)]), None, &[], 30).0 == 0)
                .cloned()
                .collect()),
        }
    }
}

struct Cache {
    at: Option<Instant>,
    ids: HashSet<String>,
    error: Option<String>,
}
static CACHE: std::sync::LazyLock<Mutex<Cache>> =
    std::sync::LazyLock::new(|| Mutex::new(Cache { at: None, ids: HashSet::new(), error: None }));

/// Which of these jobs are really in the computer's schedule right now.
pub fn scheduled_ids(ids: &[String], fresh: bool) -> (HashSet<String>, Option<String>) {
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let stale = c.at.map(|t| t.elapsed().as_secs_f64() > 8.0).unwrap_or(true);
    if fresh || stale {
        match scheduler().active_ids(ids) {
            Ok(found) => {
                c.ids = found;
                c.error = None;
            }
            Err(AppError::User { msg, .. }) => {
                c.ids = HashSet::new();
                c.error = Some(msg);
            }
            Err(AppError::Other(msg)) => {
                c.ids = HashSet::new();
                c.error = Some(msg);
            }
        }
        c.at = Some(Instant::now());
    }
    (c.ids.clone(), c.error.clone())
}

pub fn next_run(job: &Value) -> Option<String> {
    use chrono::Datelike;
    let now = chrono::Local::now().naive_local();
    let (hh, mm) = {
        let t = s(job, "time");
        let mut parts = t.split(':');
        (parts.next()?.parse::<u32>().ok()?, parts.next()?.parse::<u32>().ok()?)
    };
    let days = days_of(job);
    for add in 0..8 {
        let d = now.date() + chrono::Duration::days(add);
        if days.contains(&(d.weekday().num_days_from_monday() as usize)) {
            let dt = d.and_hms_opt(hh, mm, 0)?;
            if dt > now {
                return Some(dt.format("%Y-%m-%dT%H:%M").to_string());
            }
        }
    }
    None
}
