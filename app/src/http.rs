//! The small web server the screens talk to. It answers only this computer, and every
//! request needs the secret key that is created fresh each time the program starts.

use crate::util::*;
use crate::{clients, jobs, script, update};
use serde_json::{json, Value};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tiny_http::{Header, Method, Request, Response, Server};

const UI_HTML: &str = include_str!("../../ui.html");
const MAX_BODY_BYTES: usize = 300 * 1024 * 1024;

/// One job-changing request at a time.
static LOCK: Mutex<()> = Mutex::new(());

pub static STOPPING: AtomicBool = AtomicBool::new(false);

enum Reply {
    Json(Value),
    Zip(Vec<u8>, String),
    Quit,
    Restart,
}

fn api(method: &Method, path: &str, body: &Value) -> R<Reply> {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).skip(1).collect(); // drop "api"
    let locked = || LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ok = |v: Value| Ok(Reply::Json(v));
    if *method == Method::Get {
        if parts == ["state"] {
            let _g = locked();
            return ok(jobs::get_state(false)?);
        }
        if parts == ["update"] {
            return ok(update::view());
        }
        if parts.len() == 3 && parts[0] == "jobs" && parts[2] == "log" {
            let _g = locked();
            return ok(jobs::get_log(parts[1])?);
        }
    }
    if *method == Method::Post {
        if parts == ["refresh"] {
            let _g = locked();
            return ok(jobs::get_state(true)?);
        }
        if parts == ["check-client"] {
            return ok(clients::check_client(clients::engine_of(body)?, get(body, "path"))?);
        }
        if parts == ["test-connection"] {
            return ok(clients::test_connection(body)?);
        }
        if parts == ["test-email"] {
            return ok(clients::test_email(body)?);
        }
        if parts == ["export"] {
            let (bytes, name) = script::export_package(body)?;
            return Ok(Reply::Zip(bytes, name));
        }
        if parts == ["jobs"] {
            let _g = locked();
            return ok(jobs::save_job(body, None)?);
        }
        if parts == ["lang"] {
            let _g = locked();
            return ok(jobs::set_lang(body)?);
        }
        if parts == ["quit"] {
            return Ok(Reply::Quit);
        }
        if parts == ["update", "restart"] {
            let _g = locked();
            update::apply()?;
            return Ok(Reply::Restart);
        }
        if parts.len() == 2 && parts[0] == "jobs" {
            let _g = locked();
            return ok(jobs::save_job(body, Some(parts[1]))?);
        }
        if parts.len() == 3 && parts[0] == "jobs" {
            let _g = locked();
            let id = parts[1];
            match parts[2] {
                "run" => return ok(jobs::start_run(id)?),
                "pause" => return ok(jobs::set_enabled(id, false)?),
                "resume" => return ok(jobs::set_enabled(id, true)?),
                "delete" => return ok(jobs::delete_job(id)?),
                "clear-log" => return ok(jobs::clear_log(id)?),
                _ => {}
            }
        }
    }
    uerr("The program did not understand that request.")
}

fn header(rq: &Request, name: &str) -> Option<String> {
    rq.headers().iter().find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name)).map(|h| h.value.as_str().to_string())
}

fn same(a: &str, b: &str) -> bool {
    // Compares the whole key every time, so the time taken gives nothing away.
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut diff = a.len() ^ b.len();
    for i in 0..b.len() {
        diff |= (a.get(i).copied().unwrap_or(0) ^ b[i]) as usize;
    }
    diff == 0
}

fn has_key(given: Option<&str>) -> bool {
    match given {
        Some(g) if !g.is_empty() => same(g, &conf().token),
        _ => false,
    }
}

fn send(rq: Request, code: u16, data: Vec<u8>, ctype: &str, extra: &[(&str, String)]) {
    let mut resp = Response::from_data(data).with_status_code(code);
    let mut add = |k: &str, v: &str| {
        if let Ok(h) = Header::from_bytes(k.as_bytes(), v.as_bytes()) {
            resp.add_header(h);
        }
    };
    add("Content-Type", ctype);
    add("Cache-Control", "no-store");
    add("X-Content-Type-Options", "nosniff");
    add("Referrer-Policy", "no-referrer");
    for (k, v) in extra {
        add(k, v);
    }
    let _ = rq.respond(resp);
}

fn send_json(rq: Request, code: u16, v: Value) {
    send(rq, code, v.to_string().into_bytes(), "application/json; charset=utf-8", &[]);
}

fn handle(mut rq: Request, on_quit: &Arc<dyn Fn() + Send + Sync>) {
    let port = PORT.load(Ordering::Relaxed);
    let hosts = [format!("127.0.0.1:{}", port), format!("localhost:{}", port)];
    let host_ok = header(&rq, "Host").map(|h| hosts.contains(&h)).unwrap_or(false);
    let origin_ok = match header(&rq, "Origin") {
        None => true,
        Some(o) => hosts.iter().any(|h| o == format!("http://{}", h)),
    };
    if !host_ok || !origin_ok {
        return send_json(rq, 403, json!({"error": "This program only answers this computer."}));
    }
    let method = rq.method().clone();
    let url = rq.url().to_string();
    let (path, query) = match url.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (url.clone(), String::new()),
    };
    if method == Method::Get && path == "/" {
        let key = query.split('&').find_map(|kv| kv.strip_prefix("key="));
        if !has_key(key) {
            let page = "<h1>SQL Cron Pipeline</h1><p>Please open the program from the link shown in \
its window. That link contains a key that changes each time it starts.</p>";
            return send(rq, 403, page.as_bytes().to_vec(), "text/html; charset=utf-8", &[]);
        }
        return send(
            rq,
            200,
            UI_HTML.as_bytes().to_vec(),
            "text/html; charset=utf-8",
            &[("Content-Security-Policy", "default-src 'self' 'unsafe-inline'; img-src 'self' data:".to_string())],
        );
    }
    if !path.starts_with("/api/") || (method != Method::Get && method != Method::Post) {
        return send_json(rq, 404, json!({"error": "Not found."}));
    }
    if !has_key(header(&rq, "X-Key").as_deref()) {
        return send_json(rq, 403, json!({"error": "This screen is out of date. Close it and open the program again."}));
    }
    let mut body = json!({});
    if method == Method::Post {
        let n = rq.body_length().unwrap_or(0);
        if n > MAX_BODY_BYTES {
            return send_json(rq, 413, json!({"error": "Those files are too large to add in one go."}));
        }
        let mut raw = Vec::new();
        if n > 0 && rq.as_reader().take(n as u64).read_to_end(&mut raw).is_err() {
            return send_json(rq, 400, json!({"error": "The program did not understand that request."}));
        }
        if !raw.is_empty() {
            body = match serde_json::from_slice::<Value>(&raw) {
                Ok(v) => v,
                Err(_) => return send_json(rq, 400, json!({"error": "The program did not understand that request."})),
            };
        }
    }
    // Anything unexpected: say so plainly, and keep the program running.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| api(&method, &path, &body)));
    match result {
        Ok(Ok(Reply::Json(v))) => send_json(rq, 200, v),
        Ok(Ok(Reply::Zip(bytes, name))) => send(
            rq,
            200,
            bytes,
            "application/zip",
            &[("Content-Disposition", format!("attachment; filename=\"{}\"", name))],
        ),
        Ok(Ok(Reply::Quit)) => {
            send_json(rq, 200, json!({"bye": true}));
            let hook = on_quit.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(300));
                STOPPING.store(true, Ordering::SeqCst);
                hook();
            });
        }
        Ok(Ok(Reply::Restart)) => {
            send_json(rq, 200, json!({"restarting": true}));
            let hook = on_quit.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(300));
                // On Linux and Mac the program becomes the new version right here.
                update::become_new_version();
                if cfg!(windows) {
                    // On Windows the new version has been started already; this one steps aside.
                    STOPPING.store(true, Ordering::SeqCst);
                    hook();
                }
            });
        }
        Ok(Err(AppError::User { msg, field })) => send_json(rq, 400, json!({"error": msg, "field": field})),
        Ok(Err(AppError::Other(msg))) => {
            send_json(rq, 500, json!({"error": format!("Something unexpected went wrong: {}", msg)}))
        }
        Err(_) => send_json(rq, 500, json!({"error": "Something unexpected went wrong inside the program."})),
    }
}

/// Starts answering requests in the background. `on_quit` runs when the screen asks to close the program.
pub fn start(server: Arc<Server>, on_quit: Arc<dyn Fn() + Send + Sync>) -> Vec<std::thread::JoinHandle<()>> {
    (0..8)
        .map(|_| {
            let server = server.clone();
            let on_quit = on_quit.clone();
            std::thread::spawn(move || loop {
                if STOPPING.load(Ordering::SeqCst) {
                    break;
                }
                match server.recv_timeout(std::time::Duration::from_millis(250)) {
                    Ok(Some(rq)) => handle(rq, &on_quit),
                    Ok(None) => {}
                    Err(_) => break,
                }
            })
        })
        .collect()
}
