use crate::cdp::CdpClient;
use anyhow::{Context, Result};
use chrono::Local;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, RwLock};

const ALERTS_FILE: &str = "logs/ig_alerts.json";
const MANUAL_RESOLVE_GRACE_SECS: i64 = 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IgHealthStatus {
    Healthy,
    Checkpoint(String),
    Suspended(String),
    LoginRequired,
    Loading,
    NoIgTab,
    Offline,
}

impl IgHealthStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Checkpoint(_) => "checkpoint",
            Self::Suspended(_) => "suspended",
            Self::LoginRequired => "login_required",
            Self::Loading => "loading",
            Self::NoIgTab => "no_ig_tab",
            Self::Offline => "offline",
        }
    }
}

#[derive(Debug, Clone)]
pub struct IgTabCheckResult {
    pub status: IgHealthStatus,
    pub ig_url: String,
    pub ig_title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerAlert {
    pub worker_id: usize,
    pub port: u16,
    pub issue_type: String,
    pub detail: String,
    pub ig_url: String,
    pub detected_at: String,
    pub last_seen_at: String,
    pub active: bool,
    pub resolved_at: Option<String>,
    pub resolved_by: Option<String>,
    #[serde(default)]
    pub manual_resolve_grace_until_epoch: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerSnapshot {
    pub worker_id: usize,
    pub port: u16,
    pub online: bool,
    pub ig_status: String,
    pub ig_detail: String,
    pub ig_url: String,
    pub ig_title: String,
    pub flagged: bool,
    pub alert_type: Option<String>,
    pub alert_detail: Option<String>,
    pub detected_at: Option<String>,
    pub last_checked_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MonitorSnapshot {
    pub lan_urls: Vec<String>,
    pub last_scan_at: Option<String>,
    pub scan_interval_secs: u64,
    pub scanning: bool,
    pub workers: Vec<WorkerSnapshot>,
    pub alerts: Vec<WorkerAlert>,
}

struct SharedState {
    alerts: Mutex<BTreeMap<usize, WorkerAlert>>,
    alerts_mtime: Mutex<Option<SystemTime>>,
    snapshot: RwLock<MonitorSnapshot>,
    scan_lock: Mutex<()>,
    http_client: reqwest::Client,
    start_port: u16,
    end_port: u16,
    scan_interval_secs: u64,
    lan_urls: Vec<String>,
}

/// Fast URL-only check for unambiguous challenge/checkpoint URLs.
/// `/accounts/suspended` and `/accounts/disabled` intentionally return `None` so
/// `check_instagram_tab_health` connects over CDP and inspects the rendered HTML/DOM
/// (Instagram uses `/accounts/suspended/?...__coig_ufac=1#` for human verification too).
pub fn classify_url_fast(url: &str) -> Option<IgHealthStatus> {
    let lower = url.to_ascii_lowercase();
    if lower.contains("/challenge")
        || lower.contains("/checkpoint")
        || lower.contains("/accounts/login/two_factor")
        || lower.contains("/two_factor")
        || lower.contains("/accounts/confirm_email")
        || lower.contains("accountscenter.instagram.com")
    {
        return Some(IgHealthStatus::Checkpoint(format!("URL Instagram mengarah ke {url}")));
    }
    None
}

fn is_instagram_tab_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("://www.instagram.com")
        || lower.contains("://instagram.com")
        || lower.contains(".instagram.com/")
}

async fn is_port_listening(port: u16) -> bool {
    let addr = format!("127.0.0.1:{port}");
    tokio::time::timeout(Duration::from_millis(180), TcpStream::connect(&addr))
        .await
        .map(|res| res.is_ok())
        .unwrap_or(false)
}

async fn fetch_instagram_target(client: &reqwest::Client, port: u16) -> Result<Option<Value>> {
    let url = format!("http://127.0.0.1:{port}/json/list");
    let resp = client
        .get(&url)
        .send()
        .await
        .with_context(|| format!("Gagal menghubungi endpoint {url}"))?;
    let targets: Vec<Value> = resp.json().await?;

    // Strictly match ONLY page tabs belonging to instagram.com (ignore PR.Social & extensions).
    let ig_target = targets.into_iter().find(|t| {
        t.get("type").and_then(Value::as_str) == Some("page")
            && t.get("url")
                .and_then(Value::as_str)
                .map_or(false, is_instagram_tab_url)
    });

    Ok(ig_target)
}

/// Lightweight read-only check strictly on the `instagram.com` tab of a worker port.
pub async fn check_instagram_tab_health(client: &reqwest::Client, port: u16) -> IgTabCheckResult {
    if !is_port_listening(port).await {
        return IgTabCheckResult {
            status: IgHealthStatus::Offline,
            ig_url: String::new(),
            ig_title: String::new(),
        };
    }

    let target = match fetch_instagram_target(client, port).await {
        Ok(Some(t)) => t,
        Ok(None) => {
            return IgTabCheckResult {
                status: IgHealthStatus::NoIgTab,
                ig_url: String::new(),
                ig_title: String::new(),
            };
        }
        Err(_) => {
            return IgTabCheckResult {
                status: IgHealthStatus::Offline,
                ig_url: String::new(),
                ig_title: String::new(),
            };
        }
    };

    let ig_url = target
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let ig_title = target
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    if let Some(fast_status) = classify_url_fast(&ig_url) {
        return IgTabCheckResult {
            status: fast_status,
            ig_url,
            ig_title,
        };
    }

    let Some(ws_url) = target.get("webSocketDebuggerUrl").and_then(Value::as_str) else {
        return IgTabCheckResult {
            status: IgHealthStatus::Loading,
            ig_url,
            ig_title,
        };
    };

    // Connect read-only without stealth re-injection or Page.enable to keep CPU overhead minimal.
    let cdp = match tokio::time::timeout(Duration::from_secs(3), CdpClient::connect(ws_url)).await {
        Ok(Ok(c)) => c,
        _ => {
            return IgTabCheckResult {
                status: IgHealthStatus::Loading,
                ig_url,
                ig_title,
            };
        }
    };

    let eval_res = tokio::time::timeout(
        Duration::from_secs(4),
        cdp.evaluate(crate::social_task::IG_HEALTH_CHECK_JS),
    )
    .await;
    let status = match eval_res {
        Ok(Ok(val)) => {
            let state = val.get("state").and_then(Value::as_str).unwrap_or("loading");
            let detail = val
                .get("detail")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            match state {
                "suspended" => IgHealthStatus::Suspended(detail),
                "checkpoint" => IgHealthStatus::Checkpoint(detail),
                "login_required" => IgHealthStatus::LoginRequired,
                "healthy" | "action_restricted" => IgHealthStatus::Healthy,
                _ => IgHealthStatus::Loading,
            }
        }
        _ => IgHealthStatus::Loading,
    };

    IgTabCheckResult {
        status,
        ig_url,
        ig_title,
    }
}

fn load_alerts_from_disk(path: &Path) -> BTreeMap<usize, WorkerAlert> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    let Ok(list) = serde_json::from_str::<Vec<WorkerAlert>>(&raw) else {
        return BTreeMap::new();
    };
    list.into_iter().map(|a| (a.worker_id, a)).collect()
}

fn save_alerts_to_disk(path: &Path, alerts: &BTreeMap<usize, WorkerAlert>) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let list: Vec<&WorkerAlert> = alerts.values().collect();
    let json = serde_json::to_string_pretty(&list)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json)?;
    let _ = std::fs::rename(&tmp, path);
    Ok(())
}

/// Called by automation workers (`social_task.rs`) when checkpoint/suspension occurs during task execution.
pub fn record_external_alert(
    worker_id: usize,
    port: u16,
    issue_type: &str,
    detail: &str,
    ig_url: &str,
) {
    let path = Path::new(ALERTS_FILE);
    let mut alerts = load_alerts_from_disk(path);
    let now = Local::now().to_rfc3339();

    alerts
        .entry(worker_id)
        .and_modify(|existing| {
            existing.port = port;
            existing.issue_type = issue_type.to_string();
            existing.detail = detail.to_string();
            if !ig_url.is_empty() {
                existing.ig_url = ig_url.to_string();
            }
            existing.last_seen_at = now.clone();
            existing.active = true;
            existing.resolved_at = None;
            existing.resolved_by = None;
            existing.manual_resolve_grace_until_epoch = None;
        })
        .or_insert_with(|| WorkerAlert {
            worker_id,
            port,
            issue_type: issue_type.to_string(),
            detail: detail.to_string(),
            ig_url: ig_url.to_string(),
            detected_at: now.clone(),
            last_seen_at: now,
            active: true,
            resolved_at: None,
            resolved_by: None,
            manual_resolve_grace_until_epoch: None,
        });

    let _ = save_alerts_to_disk(path, &alerts);
}

fn discover_profile_worker_ids() -> BTreeSet<usize> {
    let mut ids = BTreeSet::new();
    for wid in 1..=8 {
        ids.insert(wid);
    }
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_else(|_| ".".into());
    if Path::new(&home).join(".browser-automation-profile").exists() {
        ids.insert(1);
    }
    if let Ok(entries) = std::fs::read_dir(&home) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            if let Some(rest) = s.strip_prefix(".browser-automation-profile-") {
                if let Ok(wid) = rest.parse::<usize>() {
                    if wid >= 1 && wid <= 32 {
                        ids.insert(wid);
                    }
                }
            }
        }
    }
    ids
}

fn apply_scan_result(
    alerts: &mut BTreeMap<usize, WorkerAlert>,
    worker_id: usize,
    port: u16,
    check: &IgTabCheckResult,
    now_iso: &str,
    now_epoch: i64,
) -> bool {
    let mut changed = false;

    match &check.status {
        IgHealthStatus::Checkpoint(detail) | IgHealthStatus::Suspended(detail) => {
            let issue_type = check.status.as_str();
            match alerts.get_mut(&worker_id) {
                Some(existing) => {
                    let in_grace = !existing.active
                        && existing
                            .manual_resolve_grace_until_epoch
                            .map_or(false, |until| now_epoch < until);

                    if !in_grace {
                        if !existing.active
                            || existing.issue_type != issue_type
                            || existing.detail != *detail
                            || existing.ig_url != check.ig_url
                        {
                            changed = true;
                        }
                        if !existing.active {
                            existing.detected_at = now_iso.to_string();
                        }
                        existing.port = port;
                        existing.issue_type = issue_type.to_string();
                        existing.detail = detail.clone();
                        if !check.ig_url.is_empty() {
                            existing.ig_url = check.ig_url.clone();
                        }
                        existing.last_seen_at = now_iso.to_string();
                        existing.active = true;
                        existing.resolved_at = None;
                        existing.resolved_by = None;
                        existing.manual_resolve_grace_until_epoch = None;
                    }
                }
                None => {
                    alerts.insert(
                        worker_id,
                        WorkerAlert {
                            worker_id,
                            port,
                            issue_type: issue_type.to_string(),
                            detail: detail.clone(),
                            ig_url: check.ig_url.clone(),
                            detected_at: now_iso.to_string(),
                            last_seen_at: now_iso.to_string(),
                            active: true,
                            resolved_at: None,
                            resolved_by: None,
                            manual_resolve_grace_until_epoch: None,
                        },
                    );
                    changed = true;
                }
            }
        }
        IgHealthStatus::Healthy => {
            if let Some(existing) = alerts.get_mut(&worker_id) {
                if existing.active {
                    existing.active = false;
                    existing.resolved_at = Some(now_iso.to_string());
                    existing.resolved_by = Some("auto".to_string());
                    existing.manual_resolve_grace_until_epoch = None;
                    changed = true;
                }
            }
        }
        // Keep existing flag intact if tab is offline, loading, missing IG tab, or on login screen.
        IgHealthStatus::LoginRequired
        | IgHealthStatus::Loading
        | IgHealthStatus::NoIgTab
        | IgHealthStatus::Offline => {}
    }

    changed
}

async fn sync_external_alerts_if_updated(state: &SharedState) {
    let path = Path::new(ALERTS_FILE);
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    let Ok(mtime) = meta.modified() else {
        return;
    };

    let mut mtime_guard = state.alerts_mtime.lock().await;
    if mtime_guard.as_ref() == Some(&mtime) {
        return;
    }

    let disk_alerts = load_alerts_from_disk(path);
    let mut alerts = state.alerts.lock().await;
    for (wid, disk_alert) in disk_alerts {
        match alerts.get_mut(&wid) {
            Some(cur) => {
                // Only merge newer external active flags without clobbering newer manual resolves.
                if disk_alert.active && !cur.active && disk_alert.last_seen_at > cur.last_seen_at {
                    *cur = disk_alert;
                }
            }
            None => {
                alerts.insert(wid, disk_alert);
            }
        }
    }
    *mtime_guard = Some(mtime);
}

async fn run_scan(state: &SharedState, only_worker: Option<usize>) -> MonitorSnapshot {
    let _guard = state.scan_lock.lock().await;

    {
        let mut snap = state.snapshot.write().await;
        snap.scanning = true;
    }

    sync_external_alerts_if_updated(state).await;

    let mut target_ports: BTreeSet<u16> = BTreeSet::new();
    if let Some(wid) = only_worker {
        if wid >= 1 {
            target_ports.insert(9221 + wid as u16);
        }
    } else {
        for p in state.start_port..=state.end_port {
            target_ports.insert(p);
        }
        for wid in discover_profile_worker_ids() {
            let p = 9221 + wid as u16;
            target_ports.insert(p);
        }
        let alerts = state.alerts.lock().await;
        for alert in alerts.values() {
            target_ports.insert(alert.port);
        }
    }

    let port_vec: Vec<u16> = target_ports.into_iter().collect();
    let checks = futures_util::future::join_all(port_vec.iter().map(|&port| {
        let client = &state.http_client;
        async move { (port, check_instagram_tab_health(client, port).await) }
    }))
    .await;

    let now_dt = Local::now();
    let now_iso = now_dt.to_rfc3339();
    let now_epoch = now_dt.timestamp();

    let mut alerts = state.alerts.lock().await;
    let mut dirty = false;

    for (port, check) in &checks {
        let worker_id = if *port >= 9222 { (*port - 9221) as usize } else { 0 };
        if worker_id > 0 && apply_scan_result(&mut alerts, worker_id, *port, check, &now_iso, now_epoch) {
            dirty = true;
        }
    }

    if dirty {
        let path = Path::new(ALERTS_FILE);
        if save_alerts_to_disk(path, &alerts).is_ok() {
            if let Ok(meta) = std::fs::metadata(path) {
                if let Ok(mtime) = meta.modified() {
                    *state.alerts_mtime.lock().await = Some(mtime);
                }
            }
        }
    }

    let previous_workers: BTreeMap<usize, WorkerSnapshot> = if only_worker.is_some() {
        let snap = state.snapshot.read().await;
        snap.workers.iter().map(|w| (w.worker_id, w.clone())).collect()
    } else {
        BTreeMap::new()
    };

    let mut merged_workers: BTreeMap<usize, WorkerSnapshot> = previous_workers;
    for (port, check) in checks {
        let worker_id = if port >= 9222 { (port - 9221) as usize } else { 0 };
        if worker_id == 0 {
            continue;
        }
        let alert = alerts.get(&worker_id);
        let flagged = alert.map_or(false, |a| a.active);
        let online = !matches!(check.status, IgHealthStatus::Offline);
        let ig_detail = match &check.status {
            IgHealthStatus::Checkpoint(d) | IgHealthStatus::Suspended(d) => d.clone(),
            IgHealthStatus::Healthy => "Normal".to_string(),
            IgHealthStatus::LoginRequired => "Perlu login Instagram".to_string(),
            IgHealthStatus::Loading => "Memuat halaman".to_string(),
            IgHealthStatus::NoIgTab => "Tab Instagram belum terbuka".to_string(),
            IgHealthStatus::Offline => "Chrome offline".to_string(),
        };

        merged_workers.insert(
            worker_id,
            WorkerSnapshot {
                worker_id,
                port,
                online,
                ig_status: check.status.as_str().to_string(),
                ig_detail,
                ig_url: check.ig_url,
                ig_title: check.ig_title,
                flagged,
                alert_type: alert.filter(|a| a.active).map(|a| a.issue_type.clone()),
                alert_detail: alert.filter(|a| a.active).map(|a| a.detail.clone()),
                detected_at: alert.filter(|a| a.active).map(|a| a.detected_at.clone()),
                last_checked_at: now_iso.clone(),
            },
        );
    }

    let mut alert_list: Vec<WorkerAlert> = alerts.values().cloned().collect();
    alert_list.sort_by(|a, b| b.active.cmp(&a.active).then_with(|| a.worker_id.cmp(&b.worker_id)));

    let new_snapshot = MonitorSnapshot {
        lan_urls: state.lan_urls.clone(),
        last_scan_at: Some(now_iso),
        scan_interval_secs: state.scan_interval_secs,
        scanning: false,
        workers: merged_workers.into_values().collect(),
        alerts: alert_list,
    };

    *state.snapshot.write().await = new_snapshot.clone();
    new_snapshot
}

async fn resolve_worker_alert(state: &SharedState, worker_id: usize) -> Result<bool> {
    let mut alerts = state.alerts.lock().await;
    let now_dt = Local::now();
    let now_iso = now_dt.to_rfc3339();
    let grace_until = now_dt.timestamp() + MANUAL_RESOLVE_GRACE_SECS;

    let resolved = if let Some(alert) = alerts.get_mut(&worker_id) {
        let was_active = alert.active;
        alert.active = false;
        alert.resolved_at = Some(now_iso);
        alert.resolved_by = Some("manual".to_string());
        alert.manual_resolve_grace_until_epoch = Some(grace_until);
        was_active
    } else {
        false
    };

    let path = Path::new(ALERTS_FILE);
    save_alerts_to_disk(path, &alerts)?;
    if let Ok(meta) = std::fs::metadata(path) {
        if let Ok(mtime) = meta.modified() {
            *state.alerts_mtime.lock().await = Some(mtime);
        }
    }

    let mut alert_list: Vec<WorkerAlert> = alerts.values().cloned().collect();
    alert_list.sort_by(|a, b| b.active.cmp(&a.active).then_with(|| a.worker_id.cmp(&b.worker_id)));
    drop(alerts);

    let mut snap = state.snapshot.write().await;
    for w in &mut snap.workers {
        if w.worker_id == worker_id {
            w.flagged = false;
            w.alert_type = None;
            w.alert_detail = None;
            w.detected_at = None;
        }
    }
    snap.alerts = alert_list;

    Ok(resolved)
}

fn detect_lan_urls(port: u16) -> Vec<String> {
    let mut urls = Vec::new();
    // Connecting a UDP socket does not send packets; it queries the OS routing table for local LAN IP.
    if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(addr) = sock.local_addr() {
                let ip = addr.ip();
                if !ip.is_loopback() && !ip.is_unspecified() {
                    urls.push(format!("http://{ip}:{port}"));
                }
            }
        }
    }
    urls.push(format!("http://127.0.0.1:{port}"));
    urls
}

async fn write_http_response(
    stream: &mut TcpStream,
    status_line: &str,
    content_type: &str,
    body: &[u8],
) {
    let header = format!(
        "HTTP/1.1 {status_line}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes()).await;
    let _ = stream.write_all(body).await;
    let _ = stream.flush().await;
}

async fn handle_http_client(mut stream: TcpStream, state: Arc<SharedState>) {
    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0_u8; 2048];
    let mut header_end = None;

    let read_res = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                header_end = Some(pos);
                break;
            }
            if buf.len() >= 16384 {
                break;
            }
        }
        Ok::<(), std::io::Error>(())
    })
    .await;

    if read_res.is_err() {
        return;
    }

    let Some(hdr_end) = header_end else {
        return;
    };

    let (method, path, content_len) = {
        let hdr_str = String::from_utf8_lossy(&buf[..hdr_end]);
        let mut lines = hdr_str.lines();
        let request_line = lines.next().unwrap_or_default();
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let raw_path = parts.next().unwrap_or("/");
        let path = raw_path.split('?').next().unwrap_or(raw_path).to_string();

        let mut content_len: usize = 0;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case("content-length") {
                    content_len = v.trim().parse::<usize>().unwrap_or(0).min(8192);
                }
            }
        }
        (method, path, content_len)
    };

    let body_start = hdr_end + 4;
    while buf.len() < body_start + content_len {
        let Ok(Ok(n)) = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut tmp)).await else {
            break;
        };
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }

    let body_slice = if buf.len() >= body_start + content_len {
        &buf[body_start..body_start + content_len]
    } else if buf.len() > body_start {
        &buf[body_start..]
    } else {
        &[]
    };

    if method == "OPTIONS" {
        write_http_response(&mut stream, "204 No Content", "text/plain", b"").await;
        return;
    }

    match (method.as_str(), path.as_str()) {
        ("GET", "/") | ("GET", "/index.html") => {
            write_http_response(
                &mut stream,
                "200 OK",
                "text/html; charset=utf-8",
                MONITOR_HTML.as_bytes(),
            )
            .await;
        }
        ("GET", "/api/status") => {
            sync_external_alerts_if_updated(&state).await;
            let snap = state.snapshot.read().await.clone();
            let payload = serde_json::to_vec(&snap).unwrap_or_else(|_| b"{}".to_vec());
            write_http_response(&mut stream, "200 OK", "application/json; charset=utf-8", &payload).await;
        }
        ("POST", "/api/scan") => {
            let req_json: Value = serde_json::from_slice(body_slice).unwrap_or(Value::Null);
            let only_worker = req_json.get("worker_id").and_then(Value::as_u64).map(|v| v as usize);
            let snap = run_scan(&state, only_worker).await;
            let payload = serde_json::to_vec(&snap).unwrap_or_else(|_| b"{}".to_vec());
            write_http_response(&mut stream, "200 OK", "application/json; charset=utf-8", &payload).await;
        }
        ("POST", "/api/resolve") => {
            let req_json: Value = serde_json::from_slice(body_slice).unwrap_or(Value::Null);
            let Some(wid) = req_json.get("worker_id").and_then(Value::as_u64).map(|v| v as usize) else {
                write_http_response(
                    &mut stream,
                    "400 Bad Request",
                    "application/json; charset=utf-8",
                    br#"{"ok":false,"error":"worker_id wajib diisi"}"#,
                )
                .await;
                return;
            };

            match resolve_worker_alert(&state, wid).await {
                Ok(was_active) => {
                    let resp = json!({
                        "ok": true,
                        "worker_id": wid,
                        "was_active": was_active,
                        "message": format!("Worker #{wid} ditandai sudah teratasi")
                    });
                    let payload = serde_json::to_vec(&resp).unwrap_or_else(|_| b"{}".to_vec());
                    write_http_response(&mut stream, "200 OK", "application/json; charset=utf-8", &payload).await;
                }
                Err(e) => {
                    let resp = json!({ "ok": false, "error": format!("{e:#}") });
                    let payload = serde_json::to_vec(&resp).unwrap_or_else(|_| b"{}".to_vec());
                    write_http_response(&mut stream, "500 Internal Server Error", "application/json; charset=utf-8", &payload).await;
                }
            }
        }
        _ => {
            write_http_response(&mut stream, "404 Not Found", "text/plain; charset=utf-8", b"Not Found").await;
        }
    }
}

async fn start_monitor_listener(
    host: &str,
    port: u16,
    scan_interval_secs: u64,
    start_port: u16,
    end_port: u16,
) -> std::result::Result<tokio::task::JoinHandle<()>, anyhow::Error> {
    let bind_target = format!("{host}:{port}");
    let listener = TcpListener::bind(&bind_target)
        .await
        .with_context(|| format!("Gagal membuka port monitor di {bind_target}"))?;

    let lan_urls = detect_lan_urls(port);
    let initial_alerts = load_alerts_from_disk(Path::new(ALERTS_FILE));
    let initial_mtime = std::fs::metadata(Path::new(ALERTS_FILE))
        .and_then(|m| m.modified())
        .ok();

    let http_client = reqwest::Client::builder()
        .timeout(Duration::from_millis(1200))
        .build()?;

    let interval = scan_interval_secs.max(3);
    let state = Arc::new(SharedState {
        alerts: Mutex::new(initial_alerts),
        alerts_mtime: Mutex::new(initial_mtime),
        snapshot: RwLock::new(MonitorSnapshot {
            lan_urls: lan_urls.clone(),
            last_scan_at: None,
            scan_interval_secs: interval,
            scanning: false,
            workers: Vec::new(),
            alerts: Vec::new(),
        }),
        scan_lock: Mutex::new(()),
        http_client,
        start_port,
        end_port,
        scan_interval_secs: interval,
        lan_urls: lan_urls.clone(),
    });

    println!("================================================================================");
    println!("   IG WORKER MONITOR WEB (NATIVE RUST BINARY - ULTRA LIGHTWEIGHT)");
    println!("================================================================================");
    println!("  Bind Address   : http://{bind_target}");
    for u in &lan_urls {
        println!("  Akses LAN/Lokal: {u}");
    }
    println!("  Scope Scan     : HANYA tab instagram.com (Port {start_port}..={end_port})");
    println!("  Interval Scan  : {} detik (auto-detect & auto-resolve)", state.scan_interval_secs);
    println!("  File Alert     : {ALERTS_FILE}");
    println!("  Tip Firewall   : Jika HP di Wi-Fi sama belum bisa akses, buka port di PowerShell Admin:");
    println!("                   New-NetFirewallRule -DisplayName \"PR-RUST IG Monitor\" -Direction Inbound -Protocol TCP -LocalPort {port} -Action Allow");
    println!("================================================================================\n");

    // Background periodic scanner
    let bg_state = Arc::clone(&state);
    tokio::spawn(async move {
        run_scan(&bg_state, None).await;
        let mut ticker = tokio::time::interval(Duration::from_secs(bg_state.scan_interval_secs));
        ticker.tick().await;
        loop {
            ticker.tick().await;
            run_scan(&bg_state, None).await;
        }
    });

    let server_handle = tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _peer)) => {
                    let conn_state = Arc::clone(&state);
                    tokio::spawn(async move {
                        handle_http_client(stream, conn_state).await;
                    });
                }
                Err(e) => {
                    eprintln!("[IG Monitor Web] Accept error: {e}");
                    break;
                }
            }
        }
    });

    Ok(server_handle)
}

pub async fn run_web_monitor_server(
    host: &str,
    port: u16,
    scan_interval_secs: u64,
    start_port: u16,
    end_port: u16,
) -> Result<()> {
    let handle = start_monitor_listener(host, port, scan_interval_secs, start_port, end_port).await?;
    let _ = handle.await;
    Ok(())
}

/// Start monitor web server alongside `auto-follow` / `batch-follow`, gracefully skipping if port is already bound.
pub async fn start_embedded_web_monitor(port: u16) {
    if let Err(e) = start_monitor_listener("0.0.0.0", port, 12, 9222, 9237).await {
        println!("[IG Monitor Web] Port {port} sudah terpakai ({e:#}). Jika monitor-web terpisah sudah aktif, alert tetap sinkron lewat {ALERTS_FILE}.\n");
    }
}

const MONITOR_HTML: &str = r#"<!DOCTYPE html>
<html lang="id">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>IG Worker Monitor</title>
<style>
:root{--bg:#0b0f17;--card:#131a26;--bd:#232d3f;--tx:#e5e7eb;--mu:#94a3b8;--ok:#10b981;--warn:#f59e0b;--bad:#ef4444;--acc:#38bdf8}
*{box-sizing:border-box;margin:0;padding:0}
body{font-family:system-ui,-apple-system,Segoe UI,Roboto,sans-serif;background:var(--bg);color:var(--tx);padding:14px;line-height:1.45}
.wrap{max-width:980px;margin:0 auto}
.top{display:flex;justify-content:space-between;align-items:center;gap:10px;flex-wrap:wrap;background:var(--card);border:1px solid var(--bd);border-radius:12px;padding:14px 16px;margin-bottom:14px}
h1{font-size:18px;font-weight:700}
.sub{font-size:12px;color:var(--mu);margin-top:2px}
.actions{display:flex;gap:8px;flex-wrap:wrap}
button{border:1px solid var(--bd);background:#1b2434;color:var(--tx);padding:8px 12px;border-radius:8px;font-size:13px;font-weight:600;cursor:pointer}
button:hover{border-color:var(--acc)}
button.primary{background:var(--acc);color:#041019;border:none}
button.resolve{background:var(--ok);color:#031a12;border:none}
button.sm{padding:5px 9px;font-size:12px}
.banner{padding:12px 14px;border-radius:10px;margin-bottom:14px;font-size:14px;font-weight:600;border:1px solid var(--bd)}
.banner.ok{background:rgba(16,185,129,.12);border-color:rgba(16,185,129,.35);color:#6ee7b7}
.banner.bad{background:rgba(239,68,68,.15);border-color:rgba(239,68,68,.45);color:#fca5a5}
.stats{display:grid;grid-template-columns:repeat(auto-fit,minmax(130px,1fr));gap:10px;margin-bottom:14px}
.stat{background:var(--card);border:1px solid var(--bd);border-radius:10px;padding:10px 12px}
.stat .k{font-size:11px;color:var(--mu);text-transform:uppercase}
.stat .v{font-size:20px;font-weight:700;margin-top:2px}
.sec{background:var(--card);border:1px solid var(--bd);border-radius:12px;padding:14px;margin-bottom:14px}
.sec h2{font-size:14px;margin-bottom:10px;color:#fff}
.alert-item{border:1px solid rgba(239,68,68,.4);background:rgba(239,68,68,.08);border-radius:10px;padding:12px;margin-bottom:10px;display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap}
.alert-item.suspended{border-color:rgba(239,68,68,.65);background:rgba(239,68,68,.14)}
.alert-item.checkpoint{border-color:rgba(245,158,11,.55);background:rgba(245,158,11,.10)}
.badge{display:inline-block;padding:2px 8px;border-radius:999px;font-size:11px;font-weight:700;text-transform:uppercase}
.b-ok{background:rgba(16,185,129,.18);color:#6ee7b7}
.b-cp{background:rgba(245,158,11,.22);color:#fcd34d}
.b-sp{background:rgba(239,68,68,.25);color:#fca5a5}
.b-off{background:rgba(148,163,184,.16);color:#94a3b8}
.grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(240px,1fr));gap:10px}
.wcard{background:#0e1420;border:1px solid var(--bd);border-radius:10px;padding:11px}
.wcard.flagged{border-color:var(--bad)}
.wtop{display:flex;justify-content:space-between;align-items:center;margin-bottom:6px}
.wmeta{font-size:12px;color:var(--mu);word-break:break-all;margin-bottom:8px}
.wact{display:flex;gap:6px;flex-wrap:wrap}
.hist{font-size:12px;color:var(--mu);padding:6px 0;border-bottom:1px solid var(--bd)}
.hist:last-child{border-bottom:none}
</style>
</head>
<body>
<div class="wrap">
  <div class="top">
    <div>
      <h1>IG Worker Monitor</h1>
      <div class="sub" id="meta">Memuat status...</div>
    </div>
    <div class="actions">
      <button class="primary" onclick="scanNow()">Scan Tab IG Sekarang</button>
    </div>
  </div>

  <div id="banner" class="banner ok">Memeriksa status worker...</div>

  <div class="stats">
    <div class="stat"><div class="k">Total Worker</div><div class="v" id="sTotal">0</div></div>
    <div class="stat"><div class="k">IG Aman</div><div class="v" id="sOk" style="color:var(--ok)">0</div></div>
    <div class="stat"><div class="k">Checkpoint</div><div class="v" id="sCp" style="color:var(--warn)">0</div></div>
    <div class="stat"><div class="k">Suspended</div><div class="v" id="sSp" style="color:var(--bad)">0</div></div>
    <div class="stat"><div class="k">Offline</div><div class="v" id="sOff" style="color:var(--mu)">0</div></div>
  </div>

  <div class="sec">
    <h2>Peringatan Aktif (Perlu Penanganan)</h2>
    <div id="activeAlerts"><div class="sub">Tidak ada worker yang terkena checkpoint/suspend.</div></div>
  </div>

  <div class="sec">
    <h2>Status Semua Worker (Hanya Tab Instagram)</h2>
    <div class="grid" id="workersGrid"></div>
  </div>

  <div class="sec">
    <h2>Riwayat Teratasi (Manual &amp; Auto-Verify)</h2>
    <div id="resolvedHistory"><div class="sub">Belum ada riwayat alert yang diselesaikan.</div></div>
  </div>
</div>

<script>
const esc = s => String(s||'').replace(/[&<>"']/g,m=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[m]));
const fmtTime = iso => iso ? iso.slice(11,19) : '-';

function badgeFor(w){
  if(w.flagged){
    return w.alert_type==='suspended'
      ? '<span class="badge b-sp">SUSPENDED</span>'
      : '<span class="badge b-cp">CHECKPOINT</span>';
  }
  if(!w.online) return '<span class="badge b-off">OFFLINE</span>';
  if(w.ig_status==='healthy') return '<span class="badge b-ok">AMAN</span>';
  if(w.ig_status==='checkpoint') return '<span class="badge b-cp">CHECKPOINT</span>';
  if(w.ig_status==='suspended') return '<span class="badge b-sp">SUSPENDED</span>';
  return `<span class="badge b-off">${esc(w.ig_status)}</span>`;
}

function render(d){
  const urls = (d.lan_urls||[]).join(' | ');
  document.getElementById('meta').textContent =
    `Scan terakhir: ${fmtTime(d.last_scan_at)} (tiap ${d.scan_interval_secs}s)` + (urls ? ` • ${urls}` : '');

  const workers = d.workers || [];
  const alerts = d.alerts || [];
  const active = alerts.filter(a => a.active);
  const resolved = alerts.filter(a => !a.active);

  const cpCount = active.filter(a => a.issue_type==='checkpoint').length;
  const spCount = active.filter(a => a.issue_type==='suspended').length;
  const okCount = workers.filter(w => !w.flagged && w.online && w.ig_status==='healthy').length;
  const offCount = workers.filter(w => !w.online).length;

  document.getElementById('sTotal').textContent = workers.length;
  document.getElementById('sOk').textContent = okCount;
  document.getElementById('sCp').textContent = cpCount;
  document.getElementById('sSp').textContent = spCount;
  document.getElementById('sOff').textContent = offCount;

  const banner = document.getElementById('banner');
  if(active.length > 0){
    banner.className = 'banner bad';
    banner.textContent = `PERHATIAN: ${active.length} worker bermasalah (${cpCount} Checkpoint, ${spCount} Suspended)!`;
  }else{
    banner.className = 'banner ok';
    banner.textContent = 'Semua worker aman — tidak ada checkpoint atau suspend aktif di tab Instagram.';
  }

  const aa = document.getElementById('activeAlerts');
  if(active.length === 0){
    aa.innerHTML = '<div class="sub">Tidak ada worker yang terkena checkpoint/suspend.</div>';
  }else{
    aa.innerHTML = active.map(a => `
      <div class="alert-item ${esc(a.issue_type)}">
        <div>
          <div><b>Worker #${a.worker_id}</b> (Port ${a.port}) —
            <span class="badge ${a.issue_type==='suspended'?'b-sp':'b-cp'}">${esc(a.issue_type)}</span>
          </div>
          <div class="sub" style="color:#e2e8f0;margin-top:4px">${esc(a.detail)}</div>
          <div class="sub">URL: ${esc(a.ig_url||'-')} • Terdeteksi: ${fmtTime(a.detected_at)}</div>
        </div>
        <button class="resolve" onclick="resolveWorker(${a.worker_id})">Tandai Sudah Teratasi</button>
      </div>
    `).join('');
  }

  document.getElementById('workersGrid').innerHTML = workers.map(w => `
    <div class="wcard ${w.flagged?'flagged':''}">
      <div class="wtop">
        <b>Worker #${w.worker_id} <span class="sub">(:${w.port})</span></b>
        ${badgeFor(w)}
      </div>
      <div class="wmeta">
        ${esc(w.flagged && w.alert_detail ? w.alert_detail : w.ig_detail)}<br>
        ${w.ig_url ? esc(w.ig_url) : ''}
      </div>
      <div class="wact">
        <button class="sm" onclick="scanNow(${w.worker_id})">Cek Ulang</button>
        ${w.flagged ? `<button class="sm resolve" onclick="resolveWorker(${w.worker_id})">Tandai Teratasi</button>` : ''}
      </div>
    </div>
  `).join('');

  const rh = document.getElementById('resolvedHistory');
  if(resolved.length === 0){
    rh.innerHTML = '<div class="sub">Belum ada riwayat alert yang diselesaikan.</div>';
  }else{
    rh.innerHTML = resolved.map(a => `
      <div class="hist">
        <b>Worker #${a.worker_id}</b> (${esc(a.issue_type)}) — Selesai ${fmtTime(a.resolved_at)}
        [${a.resolved_by === 'auto' ? 'Auto-Verify oleh Monitor' : 'Manual oleh User'}]
      </div>
    `).join('');
  }
}

async function fetchStatus(){
  try{
    const r = await fetch('/api/status');
    if(r.ok) render(await r.json());
  }catch(_){}
}
async function scanNow(workerId){
  const body = workerId ? JSON.stringify({worker_id:workerId}) : '{}';
  const r = await fetch('/api/scan',{method:'POST',headers:{'Content-Type':'application/json'},body});
  if(r.ok) render(await r.json());
}
async function resolveWorker(workerId){
  const r = await fetch('/api/resolve',{
    method:'POST',
    headers:{'Content-Type':'application/json'},
    body:JSON.stringify({worker_id:workerId})
  });
  if(r.ok) await fetchStatus();
}
fetchStatus();
setInterval(fetchStatus, 5000);
</script>
</body>
</html>
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_url_classification_defers_suspended_url_to_dom_inspection() {
        assert!(matches!(
            classify_url_fast("https://www.instagram.com/challenge/"),
            Some(IgHealthStatus::Checkpoint(_))
        ));
        // /accounts/suspended must NOT be flagged as suspended from URL alone; HTML/DOM check decides
        assert_eq!(
            classify_url_fast("https://www.instagram.com/accounts/suspended/?next=/?__coig_ufac=1#"),
            None
        );
        assert_eq!(classify_url_fast("https://www.instagram.com/cristiano/"), None);
    }

    #[test]
    fn alert_auto_resolves_only_when_healthy() {
        let mut alerts = BTreeMap::new();
        let cp = IgTabCheckResult {
            status: IgHealthStatus::Checkpoint("Confirm it's you".into()),
            ig_url: "https://www.instagram.com/challenge/".into(),
            ig_title: "Instagram".into(),
        };
        assert!(apply_scan_result(&mut alerts, 1, 9222, &cp, "2026-11-30T19:00:00+08:00", 1000));
        assert!(alerts.get(&1).unwrap().active);

        // Offline must NOT clear the active flag
        let off = IgTabCheckResult {
            status: IgHealthStatus::Offline,
            ig_url: String::new(),
            ig_title: String::new(),
        };
        assert!(!apply_scan_result(&mut alerts, 1, 9222, &off, "2026-11-30T19:01:00+08:00", 1060));
        assert!(alerts.get(&1).unwrap().active);

        // Healthy Instagram tab auto-resolves the alert
        let ok = IgTabCheckResult {
            status: IgHealthStatus::Healthy,
            ig_url: "https://www.instagram.com/".into(),
            ig_title: "Instagram".into(),
        };
        assert!(apply_scan_result(&mut alerts, 1, 9222, &ok, "2026-11-30T19:02:00+08:00", 1120));
        let alert = alerts.get(&1).unwrap();
        assert!(!alert.active);
        assert_eq!(alert.resolved_by.as_deref(), Some("auto"));
    }

    #[test]
    fn manual_resolve_grace_prevents_immediate_reflag() {
        let mut alerts = BTreeMap::new();
        alerts.insert(
            2,
            WorkerAlert {
                worker_id: 2,
                port: 9223,
                issue_type: "checkpoint".into(),
                detail: "Challenge".into(),
                ig_url: "https://www.instagram.com/challenge/".into(),
                detected_at: "2026-11-30T19:00:00+08:00".into(),
                last_seen_at: "2026-11-30T19:00:00+08:00".into(),
                active: false,
                resolved_at: Some("2026-11-30T19:01:00+08:00".into()),
                resolved_by: Some("manual".into()),
                manual_resolve_grace_until_epoch: Some(2000),
            },
        );

        let cp = IgTabCheckResult {
            status: IgHealthStatus::Checkpoint("Challenge".into()),
            ig_url: "https://www.instagram.com/challenge/".into(),
            ig_title: "Instagram".into(),
        };
        assert!(!apply_scan_result(&mut alerts, 2, 9223, &cp, "2026-11-30T19:01:10+08:00", 1970));
        assert!(!alerts.get(&2).unwrap().active);

        // After grace expires, if still stuck on challenge, re-flag it
        assert!(apply_scan_result(&mut alerts, 2, 9223, &cp, "2026-11-30T19:02:10+08:00", 2005));
        assert!(alerts.get(&2).unwrap().active);
    }
}
