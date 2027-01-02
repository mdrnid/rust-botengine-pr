use anyhow::Result;
use chrono::Local;
use serde::{Deserialize, Serialize};
use std::net::UdpSocket;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

static BATCH_COUNT: AtomicUsize = AtomicUsize::new(4);
static BATCH_WORKERS_PER_BATCH: AtomicUsize = AtomicUsize::new(2);
static BATCH_BASE_PORT: AtomicU16 = AtomicU16::new(9222);
static ENGINE_RUNNING: AtomicBool = AtomicBool::new(false);
static ACTIVE_BATCH_IDS: OnceLock<Mutex<Vec<usize>>> = OnceLock::new();
static CLOUD_MONITOR: OnceLock<Mutex<Option<CloudMonitorConfig>>> = OnceLock::new();
static CLOUD_PUSHER_STARTED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone)]
pub struct CloudMonitorConfig {
    pub monitor_url: String,
    pub monitor_token: Option<String>,
    pub machine_id: String,
    pub machine_label: String,
}

fn non_empty(val: Option<String>) -> Option<String> {
    val.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn parse_dotenv_value(content: &str, key: &str) -> Option<String> {
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == key {
                let cleaned = v
                    .trim()
                    .trim_matches('"')
                    .trim_matches('\'')
                    .trim()
                    .to_string();
                if !cleaned.is_empty() {
                    return Some(cleaned);
                }
            }
        }
    }
    None
}

fn resolve_setting(
    cli_val: Option<String>,
    key: &str,
    dotenv_content: Option<&str>,
) -> Option<String> {
    non_empty(cli_val)
        .or_else(|| non_empty(std::env::var(key).ok()))
        .or_else(|| dotenv_content.and_then(|raw| parse_dotenv_value(raw, key)))
}

fn load_dotenv_content() -> Option<String> {
    if let Ok(raw) = std::fs::read_to_string(".env") {
        return Some(raw);
    }
    if let Ok(raw) = std::fs::read_to_string("../.env") {
        return Some(raw);
    }
    let exe_root = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent()?.parent()?.parent()?.join(".env").into());
    exe_root.and_then(|p| std::fs::read_to_string(p).ok())
}

pub fn configure_cloud_monitor(
    monitor_url: Option<String>,
    monitor_token: Option<String>,
    machine_id: Option<String>,
    machine_label: Option<String>,
) {
    let dotenv_content = load_dotenv_content();
    let dotenv = dotenv_content.as_deref();
    let url = resolve_setting(monitor_url, "MONITOR_URL", dotenv);
    let lock = CLOUD_MONITOR.get_or_init(|| Mutex::new(None));
    let Ok(mut guard) = lock.lock() else {
        return;
    };

    let Some(raw_url) = url else {
        *guard = None;
        return;
    };

    let id = resolve_setting(machine_id, "MACHINE_ID", dotenv)
        .or_else(|| non_empty(std::env::var("COMPUTERNAME").ok()))
        .or_else(|| non_empty(std::env::var("HOSTNAME").ok()))
        .unwrap_or_else(|| "laptop-default".to_string());
    let label =
        resolve_setting(machine_label, "MACHINE_LABEL", dotenv).unwrap_or_else(|| id.clone());
    let token = resolve_setting(monitor_token, "MONITOR_TOKEN", dotenv);

    *guard = Some(CloudMonitorConfig {
        monitor_url: raw_url.trim_end_matches('/').to_string(),
        monitor_token: token,
        machine_id: id,
        machine_label: label,
    });
}

pub async fn push_status_once(
    client: &reqwest::Client,
    cfg: &CloudMonitorConfig,
    port: u16,
) -> Result<()> {
    let status = scan_status(port).await;
    let payload = serde_json::json!({
        "machine_id": cfg.machine_id,
        "machine_label": cfg.machine_label,
        "pushed_at_unix": chrono::Utc::now().timestamp(),
        "status": status,
    });
    let endpoint = format!("{}/api/ingest", cfg.monitor_url);
    let mut req = client.post(&endpoint).json(&payload);
    if let Some(ref token) = cfg.monitor_token {
        req = req.bearer_auth(token);
    }
    let resp = req.send().await?;
    if !resp.status().is_success() {
        anyhow::bail!("Cloud monitor returned HTTP {}", resp.status());
    }
    Ok(())
}

pub fn spawn_cloud_pusher_if_configured(port: u16) {
    let cfg_opt = CLOUD_MONITOR
        .get()
        .and_then(|lock| lock.lock().ok().and_then(|g| g.clone()));
    let Some(cfg) = cfg_opt else {
        return;
    };
    if CLOUD_PUSHER_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }

    crate::tui::batch_log(format!(
        "Cloud Monitor pusher aktif ({}) -> {}",
        cfg.machine_id, cfg.monitor_url
    ));

    tokio::spawn(async move {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap_or_default();
        let mut logged_failure = false;
        loop {
            match push_status_once(&client, &cfg, port).await {
                Ok(()) => {
                    logged_failure = false;
                }
                Err(e) if !logged_failure => {
                    logged_failure = true;
                    crate::tui::batch_log(format!(
                        "Cloud Monitor push sementara gagal (akan retry): {e:#}"
                    ));
                }
                Err(_) => {}
            }
            tokio::time::sleep(Duration::from_secs(8)).await;
        }
    });
}

pub fn set_batch_topology(num_batches: usize, workers_per_batch: usize, base_port: u16) {
    BATCH_COUNT.store(num_batches.max(1), Ordering::SeqCst);
    BATCH_WORKERS_PER_BATCH.store(workers_per_batch.max(1), Ordering::SeqCst);
    BATCH_BASE_PORT.store(base_port, Ordering::SeqCst);
}

pub fn batch_base_port() -> u16 {
    BATCH_BASE_PORT.load(Ordering::SeqCst)
}

pub fn set_active_batches(batch_ids: &[usize]) {
    let lock = ACTIVE_BATCH_IDS.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(mut guard) = lock.lock() {
        *guard = batch_ids.to_vec();
    }
}

fn get_active_batches() -> Vec<usize> {
    if let Some(lock) = ACTIVE_BATCH_IDS.get() {
        if let Ok(guard) = lock.lock() {
            if !guard.is_empty() {
                return guard.clone();
            }
        }
    }
    let count = BATCH_COUNT.load(Ordering::SeqCst);
    (1..=count).collect()
}

pub fn set_engine_running(running: bool) {
    ENGINE_RUNNING.store(running, Ordering::SeqCst);
}

static RESET_BATCH_FLAGS: [AtomicBool; 16] = [
    AtomicBool::new(false), AtomicBool::new(false), AtomicBool::new(false), AtomicBool::new(false),
    AtomicBool::new(false), AtomicBool::new(false), AtomicBool::new(false), AtomicBool::new(false),
    AtomicBool::new(false), AtomicBool::new(false), AtomicBool::new(false), AtomicBool::new(false),
    AtomicBool::new(false), AtomicBool::new(false), AtomicBool::new(false), AtomicBool::new(false),
];

pub fn request_batch_cooldown_reset(batch_id: usize) {
    if batch_id < RESET_BATCH_FLAGS.len() {
        RESET_BATCH_FLAGS[batch_id].store(true, Ordering::SeqCst);
    }
}

pub fn check_and_clear_cooldown_reset(batch_id: usize) -> bool {
    if batch_id < RESET_BATCH_FLAGS.len() {
        RESET_BATCH_FLAGS[batch_id].swap(false, Ordering::SeqCst)
    } else {
        false
    }
}

/// Menemukan alamat IP lokal komputer pada jaringan WiFi / LAN.
/// Menggunakan trik socket UDP tanpa mengirim paket keluar sama sekali.
pub fn get_local_ip() -> Option<String> {
    if let Ok(socket) = UdpSocket::bind("0.0.0.0:0") {
        if socket.connect("8.8.8.8:80").is_ok() {
            if let Ok(addr) = socket.local_addr() {
                let ip = addr.ip().to_string();
                if ip != "0.0.0.0" && ip != "127.0.0.1" {
                    return Some(ip);
                }
            }
        }
        for router_ip in ["192.168.1.1:80", "192.168.0.1:80", "10.0.0.1:80"] {
            if socket.connect(router_ip).is_ok() {
                if let Ok(addr) = socket.local_addr() {
                    let ip = addr.ip().to_string();
                    if ip != "0.0.0.0" && ip != "127.0.0.1" {
                        return Some(ip);
                    }
                }
            }
        }
    }
    None
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationAlert {
    pub id: String,
    pub worker_id: usize,
    pub batch_id: usize,
    pub ig_username: String,
    pub alert_type: String,
    pub message: String,
    pub timestamp: String,
    pub resolved: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerCardInfo {
    pub id: usize,
    pub replaced_from: Option<usize>,
    pub disabled: bool,
    pub batch_id: usize,
    pub port: u16,
    pub online: bool,
    pub pr_ready: bool,
    pub ig_ready: bool,
    pub ig_username: String,
    pub status: String, // "online", "offline", "checkpoint", "safety_break", "cooldown"
    pub tasks_completed: usize,
    pub last_active: String,
    pub last_task_url: String,
    pub last_task_status: String,
    pub last_task_dur_ms: u64,
    #[serde(default)]
    pub data_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusResponse {
    pub engine_running: bool,
    pub local_ip: String,
    pub port: u16,
    pub wifi_url: String,
    pub local_url: String,
    pub active_alerts: Vec<VerificationAlert>,
    pub workers: Vec<WorkerCardInfo>,
    pub recent_logs: Vec<serde_json::Value>,
    pub server_time: String,
    #[serde(default)]
    pub data_usage: crate::cdp::TrafficSummary,
}

const ALERTS_FILE: &str = "logs/verification_alerts.json";
const ACCOUNTS_FILE: &str = "logs/worker_accounts.json";
const REPLACEMENTS_FILE: &str = "logs/worker_replacements.json";

pub async fn load_replacements() -> BTreeMap<usize, usize> {
    if !Path::new(REPLACEMENTS_FILE).exists() {
        return BTreeMap::new();
    }
    let Ok(raw) = tokio::fs::read_to_string(REPLACEMENTS_FILE).await else {
        return BTreeMap::new();
    };
    let Ok(str_map) = serde_json::from_str::<BTreeMap<String, usize>>(&raw) else {
        return BTreeMap::new();
    };
    str_map
        .into_iter()
        .filter_map(|(k, v)| k.parse::<usize>().ok().filter(|&slot| slot >= 1).map(|slot| (slot, v)))
        .collect()
}

async fn save_replacements(map: &BTreeMap<usize, usize>) -> Result<()> {
    if let Some(parent) = Path::new(REPLACEMENTS_FILE).parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let str_map: BTreeMap<String, usize> = map.iter().map(|(k, v)| (k.to_string(), *v)).collect();
    let data = serde_json::to_string_pretty(&str_map)?;
    tokio::fs::write(REPLACEMENTS_FILE, data).await?;
    Ok(())
}

fn default_batch_for_slot(slot_wid: usize) -> usize {
    let wpb = BATCH_WORKERS_PER_BATCH.load(Ordering::SeqCst).max(1);
    (slot_wid.saturating_sub(1)) / wpb + 1
}

pub fn batch_id_for_worker(worker_id: usize, replacements: &BTreeMap<usize, usize>) -> usize {
    let slot_wid = replacements
        .iter()
        .find_map(|(&slot, &rep)| if rep > 0 && rep == worker_id { Some(slot) } else { None })
        .unwrap_or(worker_id);
    default_batch_for_slot(slot_wid)
}

fn active_worker_slots(replacements: &BTreeMap<usize, usize>) -> Vec<(usize, usize, usize)> {
    let wpb = BATCH_WORKERS_PER_BATCH.load(Ordering::SeqCst).max(1);
    let mut batches = get_active_batches();
    batches.sort_unstable();
    batches.dedup();
    batches
        .into_iter()
        .flat_map(|batch_id| {
            (0..wpb).map(move |w| {
                let slot = (batch_id - 1) * wpb + w + 1;
                let wid = *replacements.get(&slot).unwrap_or(&slot);
                (slot, wid, batch_id)
            })
        })
        .collect()
}

pub async fn replace_worker(old_id: usize, new_id: usize) -> Result<(usize, usize)> {
    if old_id == 0 {
        anyhow::bail!("Nomor worker asal harus >= 1.");
    }

    let mut map = load_replacements().await;
    let slot_wid = map
        .iter()
        .find_map(|(&slot, &rep)| if rep > 0 && rep == old_id { Some(slot) } else { None })
        .unwrap_or(old_id);

    // new_id == 0 disables the slot; otherwise ensure new_id isn't active in another slot.
    if new_id > 0 {
        let total_slots = BATCH_COUNT.load(Ordering::SeqCst) * BATCH_WORKERS_PER_BATCH.load(Ordering::SeqCst);
        let slot_conflict = (1..=total_slots).any(|s| s != slot_wid && *map.get(&s).unwrap_or(&s) == new_id)
            || map.iter().any(|(&s, &rep)| s != slot_wid && rep == new_id);
        if slot_conflict {
            anyhow::bail!("Worker #{new_id} sudah aktif pada slot batch lain.");
        }
    }

    if new_id == slot_wid {
        map.remove(&slot_wid);
    } else {
        map.insert(slot_wid, new_id);
    }
    save_replacements(&map).await?;

    let batch_id = default_batch_for_slot(slot_wid);
    clear_alert(old_id).await;
    if slot_wid != old_id {
        clear_alert(slot_wid).await;
    }

    if new_id == 0 {
        let base_port = BATCH_BASE_PORT.load(Ordering::SeqCst);
        let port = crate::batch_orchestrator::worker_port(base_port, old_id);
        tokio::spawn(async move {
            crate::batch_orchestrator::close_chrome_at_port(port).await;
        });
        crate::tui::update_worker(old_id, None, Some("OFF"), None, Some("Dimatikan user"));
    }

    request_batch_cooldown_reset(batch_id);
    Ok((slot_wid, batch_id))
}

pub async fn reset_replacements() -> Result<()> {
    save_replacements(&BTreeMap::new()).await?;
    for b in 1..=BATCH_COUNT.load(Ordering::SeqCst).max(8) {
        request_batch_cooldown_reset(b);
    }
    Ok(())
}

pub async fn apply_cli_replacements(spec: &str) -> Result<()> {
    let trimmed = spec.trim();
    if trimmed.eq_ignore_ascii_case("reset") {
        reset_replacements().await?;
        println!("🔄 Daftar penggantian worker telah di-reset ke bawaan.");
        return Ok(());
    }

    for pair in trimmed.split(',') {
        let p = pair.trim();
        if p.is_empty() {
            continue;
        }
        let Some((old_s, new_s)) = p.split_once('=') else {
            anyhow::bail!("Format --replace-worker tidak valid: '{p}'. Contoh: '3=9', '3=off', atau '3=9,5=off'.");
        };
        let old_id: usize = old_s.trim().parse().map_err(|_| anyhow::anyhow!("ID worker lama tidak valid: '{old_s}'"))?;
        let new_val = new_s.trim().to_ascii_lowercase();
        let new_id: usize = if matches!(new_val.as_str(), "off" | "disable" | "0") {
            0
        } else {
            new_val.parse().map_err(|_| anyhow::anyhow!("ID worker baru tidak valid: '{new_s}'"))?
        };
        let (slot_wid, batch_id) = replace_worker(old_id, new_id).await?;
        if new_id == 0 {
            println!("⏸️ [Batch #{batch_id}] Worker #{old_id} (slot #{slot_wid}) DIMATIKAN.");
        } else if new_id == slot_wid {
            println!("🔄 [Batch #{batch_id}] Slot #{slot_wid} dikembalikan ke Worker #{slot_wid}.");
        } else {
            println!("🔀 [Batch #{batch_id}] Worker #{old_id} (slot #{slot_wid}) diganti dengan Worker #{new_id}.");
        }
    }
    Ok(())
}

/// Muat daftar alert verifikasi yang belum diselesaikan
pub async fn load_alerts() -> Vec<VerificationAlert> {
    if !Path::new(ALERTS_FILE).exists() {
        return Vec::new();
    }
    match tokio::fs::read_to_string(ALERTS_FILE).await {
        Ok(data) => serde_json::from_str(&data).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

/// Simpan daftar alert ke berkas JSON
pub async fn save_alerts(alerts: &[VerificationAlert]) {
    if let Some(parent) = Path::new(ALERTS_FILE).parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }
    if let Ok(data) = serde_json::to_string_pretty(alerts) {
        let _ = tokio::fs::write(ALERTS_FILE, data).await;
    }
}

/// Catat alert verifikasi baru untuk suatu worker
pub async fn record_verification_alert(
    worker_id: usize,
    ig_username: &str,
    alert_type: &str,
    message: &str,
) {
    let mut alerts = load_alerts().await;
    let replacements = load_replacements().await;
    let batch_id = batch_id_for_worker(worker_id, &replacements);
    let now = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

    let account_name = if ig_username.is_empty() {
        get_cached_account(worker_id).await.unwrap_or_else(|| format!("Worker #{worker_id}"))
    } else {
        ig_username.to_string()
    };

    // Update jika worker yang sama sudah memiliki alert aktif serupa
    if let Some(existing) = alerts.iter_mut().find(|a| a.worker_id == worker_id && !a.resolved) {
        existing.alert_type = alert_type.to_string();
        existing.message = message.to_string();
        existing.timestamp = now;
        if !ig_username.is_empty() {
            existing.ig_username = ig_username.to_string();
        }
    } else {
        alerts.push(VerificationAlert {
            id: format!("alert_{}_{}", worker_id, Local::now().timestamp_millis()),
            worker_id,
            batch_id,
            ig_username: account_name,
            alert_type: alert_type.to_string(),
            message: message.to_string(),
            timestamp: now,
            resolved: false,
        });
    }

    save_alerts(&alerts).await;
}

/// Selesaikan / hapus alert untuk worker tertentu
pub async fn clear_alert(worker_id: usize) {
    let mut alerts = load_alerts().await;
    alerts.retain(|a| a.worker_id != worker_id);
    save_alerts(&alerts).await;
}

/// Hapus semua alert
pub async fn clear_all_alerts() {
    save_alerts(&[]).await;
}

/// Simpan asosiasi username Instagram dengan Worker ID
pub async fn cache_account(worker_id: usize, username: &str) {
    if username.is_empty() {
        return;
    }
    let mut map: std::collections::HashMap<String, String> = if Path::new(ACCOUNTS_FILE).exists() {
        tokio::fs::read_to_string(ACCOUNTS_FILE)
            .await
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    } else {
        std::collections::HashMap::new()
    };

    map.insert(worker_id.to_string(), username.to_string());
    if let Ok(data) = serde_json::to_string_pretty(&map) {
        let _ = tokio::fs::write(ACCOUNTS_FILE, data).await;
    }
}

pub async fn get_cached_account(worker_id: usize) -> Option<String> {
    if !Path::new(ACCOUNTS_FILE).exists() {
        return None;
    }
    let s = tokio::fs::read_to_string(ACCOUNTS_FILE).await.ok()?;
    let map: std::collections::HashMap<String, String> = serde_json::from_str(&s).ok()?;
    map.get(&worker_id.to_string()).cloned()
}

pub fn alert_status_key(alert_type: &str) -> &'static str {
    let lower = alert_type.to_ascii_lowercase();
    if lower.contains("suspend") || lower.contains("disabled") {
        "suspended"
    } else if lower.contains("try again later") || lower.contains("restrict") {
        "restricted"
    } else if lower.contains("login") {
        "login_required"
    } else if lower.contains("not found") {
        "not_found"
    } else {
        "checkpoint"
    }
}

fn is_instagram_tab_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("://www.instagram.com")
        || lower.contains("://instagram.com")
        || lower.contains(".instagram.com/")
}

/// Probe the live Instagram tab on `port` using URL + DOM health check (`IG_HEALTH_CHECK_JS`).
pub async fn probe_ig_tab_state_from_targets(
    targets: &[serde_json::Value],
) -> Option<crate::social_task::IgPageState> {
    let ig_target = targets.iter().find(|t| {
        t.get("type").and_then(|v| v.as_str()) == Some("page")
            && t.get("url")
                .and_then(|v| v.as_str())
                .map_or(false, is_instagram_tab_url)
    })?;

    let url = ig_target
        .get("url")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let lower = url.to_ascii_lowercase();
    if lower.contains("/challenge")
        || lower.contains("/checkpoint")
        || lower.contains("/accounts/login/two_factor")
        || lower.contains("/two_factor")
        || lower.contains("/accounts/confirm_email")
        || lower.contains("accountscenter.instagram.com")
    {
        return Some(crate::social_task::IgPageState::Checkpoint(format!(
            "URL Instagram mengarah ke {url}"
        )));
    }
    if lower.contains("/accounts/login") {
        return Some(crate::social_task::IgPageState::LoginRequired(
            "Halaman login Instagram terbuka".into(),
        ));
    }

    let ws_url = ig_target
        .get("webSocketDebuggerUrl")
        .and_then(|v| v.as_str())?;
    let cdp = tokio::time::timeout(
        Duration::from_secs(2),
        crate::cdp::CdpClient::connect(ws_url),
    )
    .await
    .ok()?
    .ok()?;
    let val = tokio::time::timeout(
        Duration::from_secs(3),
        cdp.evaluate(crate::social_task::IG_HEALTH_CHECK_JS),
    )
    .await
    .ok()?
    .ok()?;
    Some(crate::social_task::parse_ig_state_value(&val))
}

fn is_ig_resolvable_alert(alert_type: &str) -> bool {
    let lower = alert_type.to_ascii_lowercase();
    !lower.contains("pr.social")
        && !lower.contains("not found")
        && !lower.contains("try again later")
        && !lower.contains("restrict")
}

async fn reconcile_worker_targets(
    wid: usize,
    batch_id: usize,
    targets: &[serde_json::Value],
    active_alert_type: Option<&str>,
) -> Option<crate::social_task::IgPageState> {
    if let Some(at) = active_alert_type {
        let lower_at = at.to_ascii_lowercase();
        if lower_at.contains("pr.social") {
            let pr_logged_in = targets.iter().any(|t| {
                t.get("type").and_then(|v| v.as_str()) == Some("page")
                    && t.get("url").and_then(|v| v.as_str()).map_or(false, |u| {
                        let lu = u.to_ascii_lowercase();
                        lu.contains("pr.social") && !lu.contains("/login")
                    })
            });
            if pr_logged_in {
                crate::tui::worker_log(wid, "Akun PR.Social kembali login di browser, menghapus alert otomatis.");
                clear_alert(wid).await;
                request_batch_cooldown_reset(batch_id);
            }
            return None;
        }
        if !is_ig_resolvable_alert(at) {
            return None;
        }
    }

    let state = probe_ig_tab_state_from_targets(targets).await?;
    match &state {
        crate::social_task::IgPageState::Healthy
        | crate::social_task::IgPageState::ActionRestricted(_) => {
            crate::tui::worker_log(
                wid,
                "Akun Instagram kembali normal di browser, menghapus alert otomatis.",
            );
            clear_alert(wid).await;
            request_batch_cooldown_reset(batch_id);
        }
        crate::social_task::IgPageState::Suspended(detail) => {
            record_verification_alert(wid, "", "Instagram Suspended", detail).await;
        }
        crate::social_task::IgPageState::Checkpoint(detail) => {
            record_verification_alert(wid, "", "Instagram Checkpoint", detail).await;
        }
        crate::social_task::IgPageState::LoginRequired(detail) => {
            record_verification_alert(wid, "", "Login Required", detail).await;
        }
        crate::social_task::IgPageState::Loading => {}
    }

    Some(state)
}

/// Probe a worker port and auto-resolve or sync alert status based on live Instagram DOM state.
pub async fn reconcile_worker_alert_from_browser(
    client: &reqwest::Client,
    wid: usize,
    batch_id: usize,
    w_port: u16,
) -> Option<crate::social_task::IgPageState> {
    let ep = format!("http://127.0.0.1:{w_port}/json/list");
    let res = client.get(&ep).send().await.ok()?;
    let targets = res.json::<Vec<serde_json::Value>>().await.ok()?;
    let alerts = load_alerts().await;
    let active_type = alerts
        .into_iter()
        .find(|a| !a.resolved && a.worker_id == wid)
        .map(|a| a.alert_type);
    reconcile_worker_targets(wid, batch_id, &targets, active_type.as_deref()).await
}

/// Pindai data status worker secara live
pub async fn scan_status(port: u16) -> StatusResponse {
    let local_ip = get_local_ip().unwrap_or_else(|| "127.0.0.1".into());
    let wifi_url = format!("http://{local_ip}:{port}");
    let local_url = format!("http://localhost:{port}");

    let alerts = load_alerts().await;
    let active_alerts: Vec<VerificationAlert> = alerts.into_iter().filter(|a| !a.resolved).collect();

    let engine_running = ENGINE_RUNNING.load(Ordering::Relaxed);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(300))
        .build()
        .unwrap_or_default();

    // Index logs directory once per poll instead of rescanning once per worker.
    let mut latest_log_by_worker: BTreeMap<usize, std::path::PathBuf> = BTreeMap::new();
    let mut all_log_files: Vec<std::path::PathBuf> = Vec::new();
    let log_dir = Path::new("logs");
    if log_dir.exists() {
        if let Ok(mut entries) = tokio::fs::read_dir(log_dir).await {
            while let Ok(Some(entry)) = entries.next_entry().await {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with("worker") && name.ends_with(".jsonl") {
                    let path = entry.path();
                    if let Some(wid_part) = name.strip_prefix("worker").and_then(|s| s.split('_').next()) {
                        if let Ok(w) = wid_part.parse::<usize>() {
                            let replace = latest_log_by_worker
                                .get(&w)
                                .map_or(true, |prev| path.file_name() > prev.file_name());
                            if replace {
                                latest_log_by_worker.insert(w, path.clone());
                            }
                        }
                    }
                    all_log_files.push(path);
                }
            }
        }
    }
    all_log_files.sort();

    let replacements = load_replacements().await;
    let base_port = BATCH_BASE_PORT.load(Ordering::SeqCst);
    let slots = active_worker_slots(&replacements);

    let card_futures = slots.into_iter().map(|(slot_wid, mapped_wid, batch_id)| {
        let client = client.clone();
        let active_alerts = active_alerts.clone();
        let latest_log = if mapped_wid > 0 {
            latest_log_by_worker.get(&mapped_wid).cloned()
        } else {
            latest_log_by_worker.get(&slot_wid).cloned()
        };

        async move {
            let disabled = mapped_wid == 0;
            let wid = if disabled { slot_wid } else { mapped_wid };
            let w_port = crate::batch_orchestrator::worker_port(base_port, wid);
            let replaced_from = if !disabled && wid != slot_wid { Some(slot_wid) } else { None };

            let mut online = false;
            let mut pr_ready = false;
            let mut ig_ready = false;

            if !disabled {
                let ep = format!("http://127.0.0.1:{w_port}/json/list");
                if let Ok(res) = client.get(&ep).send().await {
                    if let Ok(targets) = res.json::<Vec<serde_json::Value>>().await {
                        online = true;
                        for t in &targets {
                            if t.get("type").and_then(|v| v.as_str()) == Some("page") {
                                let url = t.get("url").and_then(|v| v.as_str()).unwrap_or("");
                                if url.contains("pr.social") {
                                    pr_ready = true;
                                }
                                if url.contains("instagram.com") {
                                    ig_ready = true;
                                }
                            }
                        }

                        if let Some(alert) = active_alerts.iter().find(|a| a.worker_id == wid) {
                            let _ = reconcile_worker_targets(
                                wid,
                                batch_id,
                                &targets,
                                Some(alert.alert_type.as_str()),
                            )
                            .await;
                        }
                    }
                }
            }

            let ig_username = get_cached_account(wid).await.unwrap_or_else(|| {
                let s_path = format!("modal_deploy/session_worker_{wid}.json");
                if Path::new(&s_path).exists() {
                    format!("Session Worker #{wid}")
                } else {
                    "-".into()
                }
            });

            let mut tasks_completed = 0;
            let mut last_active = "-".into();
            let mut last_task_url = "-".into();
            let mut last_task_status = "-".into();
            let mut last_task_dur_ms = 0;

            if let Some(latest) = latest_log {
                if let Ok(content) = tokio::fs::read_to_string(latest).await {
                    let lines: Vec<&str> = content.lines().filter(|l| !l.trim().is_empty()).collect();
                    tasks_completed = lines.iter().filter(|l| l.contains("\"status\":\"success\"")).count();
                    if let Some(last_line) = lines.last() {
                        if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(last_line) {
                            if let Some(ts) = parsed.get("timestamp").and_then(|v| v.as_str()) {
                                if ts.len() >= 19 {
                                    last_active = ts[11..19].to_string();
                                }
                            }
                            last_task_url = parsed.get("instagram_url").and_then(|v| v.as_str()).unwrap_or("-").into();
                            last_task_status = parsed.get("status").and_then(|v| v.as_str()).unwrap_or("-").into();
                            last_task_dur_ms = parsed.get("duration_ms").and_then(|v| v.as_u64()).unwrap_or(0);
                        }
                    }
                }
            }

            let active_alert = if disabled {
                None
            } else {
                active_alerts.iter().find(|a| a.worker_id == wid)
            };
            let status = if disabled {
                "disabled".into()
            } else if let Some(alert) = active_alert {
                alert_status_key(&alert.alert_type).into()
            } else if online {
                "online".into()
            } else {
                "offline".into()
            };

            WorkerCardInfo {
                id: wid,
                replaced_from,
                disabled,
                batch_id,
                port: w_port,
                online,
                pr_ready,
                ig_ready,
                ig_username,
                status,
                tasks_completed,
                last_active,
                last_task_url,
                last_task_status,
                last_task_dur_ms,
                data_bytes: crate::cdp::worker_traffic_bytes(wid),
            }
        }
    });

    let workers = futures_util::future::join_all(card_futures).await;
    let traffic = crate::cdp::traffic_snapshot();

    let recent_alerts = load_alerts().await;
    let active_alerts: Vec<VerificationAlert> = recent_alerts.into_iter().filter(|a| !a.resolved).collect();

    let mut recent_logs = Vec::new();
    for f in all_log_files.iter().rev().take(6) {
        if let Ok(content) = tokio::fs::read_to_string(f).await {
            for line in content.lines().rev().take(3) {
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(line) {
                    recent_logs.push(parsed);
                }
            }
        }
    }

    StatusResponse {
        engine_running,
        local_ip,
        port,
        wifi_url,
        local_url,
        active_alerts,
        workers,
        recent_logs,
        server_time: Local::now().format("%H:%M:%S").to_string(),
        data_usage: traffic.summary,
    }
}

/// Menjalankan server web ultra-ringan berbasis Tokio
pub async fn run_server(bind_addr: String, mut port: u16) -> Result<()> {
    let local_ip = get_local_ip().unwrap_or_else(|| "127.0.0.1".into());

    // Coba bind port yang diminta, jika sedang digunakan coba port berikutnya (8888, 8889, ...)
    let mut listener = None;
    for offset in 0..10 {
        let test_port = port + offset;
        let addr = format!("{bind_addr}:{test_port}");
        match TcpListener::bind(&addr).await {
            Ok(l) => {
                port = test_port;
                listener = Some(l);
                break;
            }
            Err(_) => {
                // Port sedang digunakan, coba port berikutnya
            }
        }
    }

    let listener = match listener {
        Some(l) => l,
        None => {
            let addr = format!("127.0.0.1:{port}");
            TcpListener::bind(&addr).await?
        }
    };

    if crate::tui::is_full_log() {
        println!("\n================================================================================");
        println!("  🌐 PR.SOCIAL LIVE WEB MONITOR (ALL-RUST ULTRA-LIGHTWEIGHT)");
        println!("================================================================================");
        println!("  Lokal PC   : http://localhost:{port}");
        println!("  WiFi / LAN : http://{local_ip}:{port}   <-- [BUKA LINK INI DI HP / DEVICE LAIN]");
        println!("  Status     : Aktif di port {port} (Bind: {bind_addr})");
        println!("  Penggunaan : Buka link WiFi di browser HP Anda pada jaringan WiFi yang sama.");
        println!("================================================================================\n");
    } else {
        crate::tui::batch_log(format!("Web Monitor aktif: http://{local_ip}:{port} (Lokal: http://localhost:{port})"));
    }

    spawn_cloud_pusher_if_configured(port);

    // Background watcher: auto-resolve alerts when user fixes IG in Chrome even if web dashboard isn't open.
    tokio::spawn(async {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(800))
            .build()
            .unwrap_or_default();
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let alerts = load_alerts().await;
            let active: Vec<VerificationAlert> = alerts.into_iter().filter(|a| !a.resolved).collect();
            if active.is_empty() {
                continue;
            }
            let replacements = load_replacements().await;
            let base_port = BATCH_BASE_PORT.load(Ordering::SeqCst);
            for alert in active {
                let wid = alert.worker_id;
                let batch_id = batch_id_for_worker(wid, &replacements);
                let w_port = crate::batch_orchestrator::worker_port(base_port, wid);
                let _ = reconcile_worker_alert_from_browser(&client, wid, batch_id, w_port).await;
            }
        }
    });

    loop {
        if let Ok((stream, _remote)) = listener.accept().await {
            tokio::spawn(async move {
                let _ = handle_connection(stream, port).await;
            });
        }
    }
}

async fn handle_connection(mut stream: TcpStream, port: u16) -> Result<()> {
    let mut buf = [0u8; 4096];
    let n = stream.read(&mut buf).await?;
    if n == 0 {
        return Ok(());
    }

    let req = String::from_utf8_lossy(&buf[..n]);
    let first_line = req.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let full_path = parts.next().unwrap_or("/");

    let (path, query) = match full_path.split_once('?') {
        Some((p, q)) => (p, q),
        None => (full_path, ""),
    };

    match (method, path) {
        ("GET", "/" | "/index.html") => {
            let html = get_dashboard_html();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-cache\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                html.len(),
                html
            );
            stream.write_all(resp.as_bytes()).await?;
        }
        ("GET", "/api/status") => {
            let status = scan_status(port).await;
            let json = serde_json::to_string(&status).unwrap_or_default();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nAccess-Control-Allow-Origin: *\r\nCache-Control: no-cache\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                json.len(),
                json
            );
            stream.write_all(resp.as_bytes()).await?;
        }
        ("POST", "/api/clear_alert") => {
            let wid = parse_query_param(query, "worker_id").and_then(|v| v.parse::<usize>().ok());
            if let Some(w) = wid {
                clear_alert(w).await;
                crate::tui::update_worker(w, None, Some("IDLE"), None, Some("Diaktifkan manual di web monitor"));
                let replacements = load_replacements().await;
                let b_id = batch_id_for_worker(w, &replacements);
                request_batch_cooldown_reset(b_id);
            } else {
                clear_all_alerts().await;
                for b in 1..=BATCH_COUNT.load(Ordering::SeqCst).max(8) {
                    request_batch_cooldown_reset(b);
                }
            }
            send_json_response(&mut stream, "200 OK", r#"{"success":true}"#).await?;
        }
        ("POST", "/api/replace_worker") => {
            let old_id = parse_query_param(query, "old_id").and_then(|v| v.parse::<usize>().ok());
            let new_id = parse_query_param(query, "new_id").and_then(|v| v.parse::<usize>().ok());
            match (old_id, new_id) {
                (Some(old_w), Some(new_w)) => match replace_worker(old_w, new_w).await {
                    Ok((slot_wid, batch_id)) => {
                        let base_port = BATCH_BASE_PORT.load(Ordering::SeqCst);
                        let new_port = if new_w > 0 {
                            crate::batch_orchestrator::worker_port(base_port, new_w)
                        } else {
                            0
                        };
                        let body = serde_json::json!({
                            "success": true,
                            "slot_worker_id": slot_wid,
                            "old_id": old_w,
                            "new_id": new_w,
                            "batch_id": batch_id,
                            "port": new_port
                        }).to_string();
                        send_json_response(&mut stream, "200 OK", &body).await?;
                    }
                    Err(e) => {
                        let body = serde_json::json!({ "success": false, "error": e.to_string() }).to_string();
                        send_json_response(&mut stream, "400 Bad Request", &body).await?;
                    }
                },
                _ => {
                    let body = serde_json::json!({ "success": false, "error": "Parameter old_id dan new_id wajib berupa angka >= 1." }).to_string();
                    send_json_response(&mut stream, "400 Bad Request", &body).await?;
                }
            }
        }
        ("POST", "/api/reset_replacements") => {
            let _ = reset_replacements().await;
            send_json_response(&mut stream, "200 OK", r#"{"success":true}"#).await?;
        }
        ("POST", "/api/launch_browser") => {
            let wid = parse_query_param(query, "worker_id").and_then(|v| v.parse::<usize>().ok()).unwrap_or(1);
            let base_port = BATCH_BASE_PORT.load(Ordering::SeqCst);
            let port = crate::batch_orchestrator::worker_port(base_port, wid);
            let replacements = load_replacements().await;
            let bid = batch_id_for_worker(wid, &replacements);
            if let Ok(c_path) = crate::batch_orchestrator::find_chrome_binary() {
                let _ = crate::batch_orchestrator::launch_worker_chrome_with_env(&c_path, wid, bid, port, 0, 1, false).await;
            }
            let body = serde_json::json!({ "success": true, "port": port }).to_string();
            send_json_response(&mut stream, "200 OK", &body).await?;
        }
        _ => {
            let body = "Not Found";
            let resp = format!(
                "HTTP/1.1 404 NOT FOUND\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).await?;
        }
    }

    stream.flush().await?;
    Ok(())
}

async fn send_json_response(stream: &mut TcpStream, status: &str, body: &str) -> Result<()> {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json; charset=utf-8\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    stream.write_all(resp.as_bytes()).await?;
    Ok(())
}

fn parse_query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(v);
            }
        }
    }
    None
}

/// Dashboard HTML responsif (Mobile First + Dark Theme)
fn get_dashboard_html() -> &'static str {
    r#"<!DOCTYPE html>
<html lang="id">
<head>
    <meta charset="UTF-8">
    <meta name="viewport" content="width=device-width, initial-scale=1.0, maximum-scale=1.0, user-scalable=no">
    <title>PR.Social Live Monitor</title>
    <style>
        :root {
            --bg: #090d16;
            --card-bg: #111827;
            --card-border: #1f2937;
            --text-main: #f9fafb;
            --text-muted: #9ca3af;
            --primary: #38bdf8;
            --green: #10b981;
            --red: #ef4444;
            --red-bg: rgba(239, 68, 68, 0.12);
            --yellow: #f59e0b;
        }
        * { box-sizing: border-box; margin: 0; padding: 0; -webkit-tap-highlight-color: transparent; }
        body {
            font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Helvetica, Arial, sans-serif;
            background: var(--bg);
            color: var(--text-main);
            padding: 16px;
            line-height: 1.5;
        }
        .container { max-width: 1100px; margin: 0 auto; }
        
        /* Header */
        header {
            background: var(--card-bg);
            border: 1px solid var(--card-border);
            border-radius: 14px;
            padding: 16px 20px;
            margin-bottom: 16px;
            display: flex;
            flex-direction: column;
            gap: 12px;
        }
        @media (min-width: 640px) {
            header { flex-direction: row; justify-content: space-between; align-items: center; }
        }
        .logo-area h1 { font-size: 19px; font-weight: 800; display: flex; align-items: center; gap: 8px; }
        .logo-area p { font-size: 13px; color: var(--text-muted); }
        .pills { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
        .pill {
            background: rgba(255,255,255,0.06);
            border: 1px solid var(--card-border);
            padding: 4px 10px;
            border-radius: 20px;
            font-size: 12px;
            font-weight: 600;
            display: inline-flex;
            align-items: center;
            gap: 6px;
        }
        .pill.wifi { background: rgba(56, 189, 248, 0.15); border-color: rgba(56, 189, 248, 0.4); color: var(--primary); }
        .dot { width: 8px; height: 8px; border-radius: 50%; }
        .dot.green { background: var(--green); box-shadow: 0 0 8px var(--green); }
        .dot.red { background: var(--red); box-shadow: 0 0 8px var(--red); }

        /* Alert Section (VERIFIKASI / CHECKPOINT) */
        .alert-section { margin-bottom: 20px; }
        .alert-box {
            background: var(--red-bg);
            border: 2px solid var(--red);
            border-radius: 14px;
            padding: 16px 20px;
            margin-bottom: 12px;
            animation: pulse 2s infinite;
        }
        .alert-box.is-checkpoint {
            background: rgba(245, 158, 11, 0.12);
            border-color: var(--yellow);
            animation: none;
        }
        .alert-box.is-checkpoint .alert-title { color: #fbbf24; }
        .alert-box.is-login {
            background: rgba(56, 189, 248, 0.10);
            border-color: var(--primary);
            animation: none;
        }
        .alert-box.is-login .alert-title { color: #7dd3fc; }
        @keyframes pulse {
            0% { box-shadow: 0 0 0 0 rgba(239, 68, 68, 0.4); }
            70% { box-shadow: 0 0 0 10px rgba(239, 68, 68, 0); }
            100% { box-shadow: 0 0 0 0 rgba(239, 68, 68, 0); }
        }
        .alert-header { display: flex; justify-content: space-between; align-items: flex-start; gap: 10px; }
        .alert-title { font-size: 16px; font-weight: 800; color: #ff6b6b; display: flex; align-items: center; gap: 8px; }
        .alert-details { margin-top: 8px; font-size: 14px; }
        .alert-username { font-size: 17px; font-weight: 800; color: #fff; background: rgba(0,0,0,0.3); padding: 2px 8px; border-radius: 6px; display: inline-block; margin: 4px 0; }
        .alert-actions { margin-top: 12px; display: flex; gap: 8px; flex-wrap: wrap; }
        .btn {
            background: #2563eb;
            color: #fff;
            border: none;
            padding: 8px 14px;
            border-radius: 8px;
            font-size: 13px;
            font-weight: 600;
            cursor: pointer;
            text-decoration: none;
            display: inline-flex;
            align-items: center;
            gap: 6px;
        }
        .btn.btn-danger { background: #dc2626; }
        .btn.btn-outline { background: transparent; border: 1px solid #64748b; color: var(--text-main); }
        .btn:hover:not(:disabled) { filter: brightness(1.1); }
        .btn:active:not(:disabled) { transform: scale(0.98); }
        button { cursor: pointer; font-family: inherit; }
        button:disabled { cursor: not-allowed; opacity: 0.6; }
        :focus-visible { outline: 2px solid var(--primary); outline-offset: 2px; }

        .btn-link {
            background: transparent;
            border: 1px solid #334155;
            color: var(--primary);
            font-size: 12px;
            font-weight: 600;
            padding: 4px 8px;
            border-radius: 6px;
        }
        .btn-link:hover:not(:disabled) { border-color: var(--primary); }
        .w-actions { display: flex; gap: 6px; flex-wrap: wrap; align-items: center; }
        .w-replaced { font-size: 12px; color: #fbbf24; font-weight: 600; }

        .notice {
            background: var(--card-bg);
            border: 1px solid #64748b;
            border-radius: 10px;
            padding: 10px 14px;
            margin-bottom: 14px;
            font-size: 13px;
            color: var(--text-main);
        }
        .notice.is-error { border-color: var(--red); color: #fca5a5; }

        dialog {
            margin: auto;
            width: min(92vw, 380px);
            background: var(--card-bg);
            color: var(--text-main);
            border: 1px solid #64748b;
            border-radius: 12px;
            padding: 18px;
        }
        dialog::backdrop { background: rgba(0, 0, 0, 0.72); }
        .dialog-title { font-size: 16px; font-weight: 700; margin-bottom: 6px; }
        .dialog-desc { font-size: 13px; color: var(--text-muted); margin-bottom: 14px; }
        .field-label { display: block; font-size: 13px; font-weight: 600; margin-bottom: 6px; color: var(--text-main); }
        .field-input {
            width: 100%;
            background: #0f172a;
            color: var(--text-main);
            border: 1px solid #64748b;
            border-radius: 8px;
            padding: 9px 12px;
            font-size: 15px;
        }
        .form-error { margin-top: 8px; font-size: 13px; color: #fca5a5; }
        .dialog-actions { margin-top: 16px; display: flex; justify-content: flex-end; gap: 8px; }

        .clean-state {
            background: rgba(16, 185, 129, 0.08);
            border: 1px solid rgba(16, 185, 129, 0.25);
            border-radius: 12px;
            padding: 14px 18px;
            display: flex;
            align-items: center;
            gap: 12px;
            color: #a7f3d0;
            font-size: 14px;
            font-weight: 600;
        }

        /* Section Headings */
        .sec-title { font-size: 16px; font-weight: 700; margin: 20px 0 12px; display: flex; align-items: center; justify-content: space-between; }
        .sec-title span { font-size: 12px; color: var(--text-muted); font-weight: 400; }

        /* Worker Grid */
        .worker-grid {
            display: grid;
            grid-template-columns: repeat(auto-fill, minmax(260px, 1fr));
            gap: 12px;
        }
        .w-card {
            background: var(--card-bg);
            border: 1px solid var(--card-border);
            border-radius: 12px;
            padding: 14px 16px;
            position: relative;
            transition: all 0.2s;
        }
        .w-card.is-checkpoint {
            border-color: var(--yellow);
            background: rgba(245, 158, 11, 0.08);
        }
        .w-card.is-suspended {
            border-color: var(--red);
            background: rgba(239, 68, 68, 0.10);
        }
        .w-card.is-login {
            border-color: var(--primary);
            background: rgba(56, 189, 248, 0.08);
        }
        .w-header { display: flex; justify-content: space-between; align-items: center; margin-bottom: 8px; }
        .w-title { font-size: 15px; font-weight: 700; }
        .w-badge { font-size: 11px; font-weight: 700; padding: 3px 8px; border-radius: 12px; text-transform: uppercase; }
        .badge-online { background: rgba(16, 185, 129, 0.15); color: var(--green); border: 1px solid rgba(16, 185, 129, 0.3); }
        .badge-offline { background: rgba(156, 163, 175, 0.1); color: var(--text-muted); border: 1px solid var(--card-border); }
        .badge-checkpoint { background: rgba(245, 158, 11, 0.2); color: #fbbf24; border: 1px solid var(--yellow); }
        .badge-suspended { background: rgba(239, 68, 68, 0.25); color: #ff6b6b; border: 1px solid var(--red); }
        .badge-login { background: rgba(56, 189, 248, 0.2); color: #7dd3fc; border: 1px solid var(--primary); }
        
        .w-info { font-size: 13px; color: var(--text-muted); display: flex; flex-direction: column; gap: 4px; }
        .w-account { color: #fff; font-weight: 600; word-break: break-all; }
        .w-stats { display: flex; justify-content: space-between; margin-top: 10px; padding-top: 8px; border-top: 1px solid var(--card-border); font-size: 12px; }
        .w-stats strong { color: var(--primary); }

        /* Logs Table */
        .log-box {
            background: var(--card-bg);
            border: 1px solid var(--card-border);
            border-radius: 12px;
            overflow: hidden;
            font-size: 13px;
        }
        .log-item {
            padding: 10px 14px;
            border-bottom: 1px solid rgba(255,255,255,0.04);
            display: flex;
            align-items: center;
            justify-content: space-between;
            gap: 10px;
        }
        .log-item:last-child { border-bottom: none; }
        .log-left { display: flex; align-items: center; gap: 8px; overflow: hidden; }
        .log-tag { font-size: 11px; font-weight: 700; padding: 2px 6px; border-radius: 4px; }
        .tag-success { background: rgba(16, 185, 129, 0.2); color: var(--green); }
        .tag-error { background: rgba(239, 68, 68, 0.2); color: var(--red); }
        .log-target { color: var(--text-muted); text-overflow: ellipsis; white-space: nowrap; overflow: hidden; max-width: 200px; }
        @media (min-width: 640px) { .log-target { max-width: 400px; } }
        .log-time { color: var(--text-muted); font-size: 12px; white-space: nowrap; }

        /* Floating refresh pill */
        .footer-note { text-align: center; margin: 24px 0 12px; font-size: 12px; color: var(--text-muted); }
    </style>
</head>
<body>
    <div class="container">
        <!-- Header -->
        <header>
            <div class="logo-area">
                <h1>⚡ PR.Social Live Monitor</h1>
                <p>Pemantau Realtime Multi-Worker & Deteksi Verifikasi Akun IG</p>
            </div>
            <div class="pills">
                <div class="pill">
                    📊 <span id="data-usage-pill">Data: 0 B</span>
                </div>
                <div class="pill wifi" id="wifi-pill">
                    📶 WiFi: <span id="wifi-link">Memuat...</span>
                </div>
                <div class="pill">
                    <span class="dot green" id="live-dot"></span>
                    <span id="live-text">Live 2s</span>
                </div>
            </div>
        </header>

        <!-- Status feedback banner -->
        <div id="status-notice" class="notice" role="status" aria-live="polite" hidden></div>

        <!-- Prominent Verification Alerts Banner -->
        <section class="alert-section" id="alert-container">
            <!-- Dynamic alerts or clean state will be injected here -->
            <div class="clean-state">
                <span>🔄 Memeriksa status verifikasi akun Instagram...</span>
            </div>
        </section>

        <!-- Workers Grid -->
        <div class="sec-title">
            <h2 style="font-size:16px;">STATUS WORKER & AKUN INSTAGRAM</h2>
            <span id="last-update">Update: -</span>
        </div>
        <div class="worker-grid" id="worker-grid">
            <!-- Dynamic worker cards -->
        </div>

        <!-- Recent Logs Activity -->
        <div class="sec-title">
            <h2 style="font-size:16px;">LOG AKTIVITAS TASK TERBARU</h2>
            <span>Otomatis refresh</span>
        </div>
        <div class="log-box" id="log-list">
            <div class="log-item" style="color:var(--text-muted); justify-content:center;">Belum ada log aktivitas.</div>
        </div>

        <div class="footer-note">
            PR.Social Click Engine &bull; Port Web Terbuka pada Jaringan Lokal (WiFi) &bull; Ringan &amp; Cepat
        </div>
    </div>

    <dialog id="swap-dialog" aria-labelledby="swap-dialog-title">
        <form id="swap-form">
            <h2 class="dialog-title" id="swap-dialog-title">Ganti Worker</h2>
            <p class="dialog-desc" id="swap-dialog-desc"></p>
            <label class="field-label" for="swap-new-id">Nomor Worker Pengganti (contoh: 9)</label>
            <input class="field-input" id="swap-new-id" type="number" min="1" max="99" step="1" required>
            <p class="form-error" id="swap-error" role="alert" hidden></p>
            <div class="dialog-actions">
                <button type="button" class="btn btn-outline" id="swap-cancel">Batal</button>
                <button type="submit" class="btn" id="swap-submit">Simpan Pengganti</button>
            </div>
        </form>
    </dialog>

    <script>
        async function fetchStatus() {
            try {
                const res = await fetch('/api/status');
                if (!res.ok) throw new Error("Gagal mengambil data");
                const data = await res.json();
                renderUI(data);
            } catch (err) {
                document.getElementById('live-dot').className = 'dot red';
                document.getElementById('live-text').innerText = 'Reconnecting...';
            }
        }

        function renderUI(data) {
            document.getElementById('live-dot').className = 'dot green';
            document.getElementById('live-text').innerText = 'Live ' + (data.server_time || '');
            document.getElementById('last-update').innerText = 'Pukul: ' + (data.server_time || '');
            
            if (data.wifi_url) {
                document.getElementById('wifi-link').innerText = data.wifi_url;
            }
            if (data.data_usage) {
                const du = data.data_usage;
                const fmtB = (b) => b >= 1073741824 ? (b/1073741824).toFixed(2)+' GB' : (b >= 1048576 ? (b/1048576).toFixed(1)+' MB' : Math.round(b/1024)+' KB');
                document.getElementById('data-usage-pill').innerText =
                    `Data: ${fmtB(du.total_bytes || 0)} (IG ${fmtB(du.ig_bytes || 0)} | Vid ${fmtB(du.media_bytes || 0)} | Img ${fmtB(du.image_bytes || 0)} | PR ${fmtB(du.pr_bytes || 0)})`;
            }

            // 1. Render Alerts Section
            const alertCont = document.getElementById('alert-container');
            if (data.active_alerts && data.active_alerts.length > 0) {
                let html = '';
                data.active_alerts.forEach(a => {
                    const t = (a.alert_type || '').toLowerCase();
                    const isSusp = t.includes('suspend') || t.includes('disabled');
                    const isRestricted = t.includes('try again later') || t.includes('restrict');
                    const isLogin = t.includes('login');
                    const boxClass = isSusp ? 'alert-box' : (isLogin ? 'alert-box is-login' : 'alert-box is-checkpoint');
                    const icon = isSusp ? '⛔' : (isRestricted ? '😴' : (isLogin ? '🔑' : '🛡️'));
                    const label = isSusp ? 'AKUN SUSPEND' : (isRestricted ? 'SLEEP (IG LIMIT)' : (isLogin ? 'PERLU LOGIN' : 'VERIFIKASI HUMAN'));
                    const resolveLabel = isRestricted ? 'Nyalakan Worker Kembali' : 'Tandai Selesai / Hapus Alert';
                    html += `
                    <div class="${boxClass}">
                        <div class="alert-header">
                            <div class="alert-title">
                                ${icon} ${label}: ${escapeHtml(a.alert_type)}
                            </div>
                            <span style="font-size:12px; color:#e2e8f0;">${escapeHtml(a.timestamp)}</span>
                        </div>
                        <div class="alert-details">
                            <div>Akun Instagram yang terkena:</div>
                            <div class="alert-username">@${escapeHtml(a.ig_username)}</div>
                            <div style="color:#e2e8f0; margin-top:4px;">
                                <strong>Worker #${a.worker_id}</strong> (Batch #${a.batch_id}) &bull; ${escapeHtml(a.message)}
                            </div>
                        </div>
                        <div class="alert-actions">
                            <button type="button" class="btn" onclick="launchBrowser(${a.worker_id})">Buka Chrome di Laptop</button>
                            <button type="button" class="btn btn-outline" onclick="openSwapDialog(${a.worker_id}, ${a.batch_id})">Ganti Worker</button>
                            <button type="button" class="btn btn-danger" onclick="disableWorker(${a.worker_id})">Matikan Worker</button>
                            <button type="button" class="btn btn-outline" onclick="clearAlert(${a.worker_id})">${resolveLabel}</button>
                        </div>
                    </div>`;
                });
                alertCont.innerHTML = html;
            } else {
                alertCont.innerHTML = `
                <div class="clean-state">
                    <span style="font-size:18px;">✅</span>
                    <div>
                        <strong>Semua Akun Aman:</strong> Tidak ada akun Instagram yang terkena verifikasi / checkpoint saat ini.
                    </div>
                </div>`;
            }

            // 2. Render Worker Grid
            const grid = document.getElementById('worker-grid');
            if (data.workers && data.workers.length > 0) {
                grid.innerHTML = data.workers.map(w => {
                    const isDisabled = !!w.disabled || w.status === 'disabled';
                    const isSusp = !isDisabled && w.status === 'suspended';
                    const isRestricted = !isDisabled && w.status === 'restricted';
                    const isCheckpoint = !isDisabled && w.status === 'checkpoint';
                    const isLogin = !isDisabled && w.status === 'login_required';
                    const isNotFound = !isDisabled && w.status === 'not_found';

                    let badgeClass = w.online ? 'badge-online' : 'badge-offline';
                    let badgeText = w.online ? 'ONLINE' : 'OFFLINE';
                    let cardClass = 'w-card';
                    if (isDisabled) {
                        badgeClass = 'badge-offline';
                        badgeText = 'NONAKTIF';
                    } else if (isSusp) {
                        badgeClass = 'badge-suspended';
                        badgeText = 'SUSPENDED';
                        cardClass = 'w-card is-suspended';
                    } else if (isRestricted) {
                        badgeClass = 'badge-suspended';
                        badgeText = 'SLEEP (LIMIT)';
                        cardClass = 'w-card is-suspended';
                    } else if (isCheckpoint) {
                        badgeClass = 'badge-checkpoint';
                        badgeText = 'CHECKPOINT';
                        cardClass = 'w-card is-checkpoint';
                    } else if (isLogin) {
                        badgeClass = 'badge-login';
                        badgeText = 'PERLU LOGIN';
                        cardClass = 'w-card is-login';
                    } else if (isNotFound) {
                        badgeClass = 'badge-suspended';
                        badgeText = 'NOT FOUND';
                        cardClass = 'w-card is-suspended';
                    }
                    const replacedNote = w.replaced_from
                        ? `<div class="w-replaced">Menggantikan Worker #${w.replaced_from}</div>`
                        : (isDisabled
                            ? `<div class="w-replaced">Worker dimatikan (dilewati saat giliran Batch #${w.batch_id})</div>`
                            : (isRestricted ? `<div class="w-replaced">Worker SLEEP (IG limit / Try Again Later) — cek manual lalu nyalakan</div>` : ''));
                    const restoreBtn = w.replaced_from
                        ? `<button type="button" class="btn-link" onclick="replaceWorker(${w.id}, ${w.replaced_from})">Kembalikan #${w.replaced_from}</button>`
                        : '';
                    const powerBtn = isDisabled
                        ? `<button type="button" class="btn-link" onclick="replaceWorker(${w.id}, ${w.id})">Aktifkan</button>`
                        : (isRestricted
                            ? `<button type="button" class="btn-link" style="color:#6ee7b7; border-color:#10b981;" onclick="clearAlert(${w.id})">Nyalakan</button>`
                            : `<button type="button" class="btn-link" style="color:#fca5a5; border-color:#ef4444;" onclick="disableWorker(${w.id})">Matikan</button>`);

                    return `
                    <div class="${cardClass}" style="${isDisabled ? 'opacity:0.78;' : ''}">
                        <div class="w-header">
                            <span class="w-title">Worker #${w.id} (Batch #${w.batch_id})</span>
                            <span class="w-badge ${badgeClass}">${badgeText}</span>
                        </div>
                        <div class="w-info">
                            ${replacedNote}
                            <div>Akun IG: <span class="w-account">${escapeHtml(w.ig_username)}</span></div>
                            <div>Port Debug: <strong>${w.port}</strong></div>
                            <div>PR.Social: ${w.pr_ready ? '🟢 Siap' : '⚪ -'} | Instagram: ${w.ig_ready ? '🟢 Siap' : '⚪ -'}</div>
                            <div>Selesai: <strong>${w.tasks_completed} task</strong> &bull; Aktif: ${w.last_active}</div>
                            <div>Data Sesi: <strong>${(() => { const b = w.data_bytes || 0; return b >= 1073741824 ? (b/1073741824).toFixed(2)+' GB' : (b >= 1048576 ? (b/1048576).toFixed(1)+' MB' : Math.round(b/1024)+' KB'); })()}</strong></div>
                        </div>
                        <div class="w-stats">
                            <span>Last: <span style="color:${w.last_task_status === 'success' ? '#10b981':'#f59e0b'}">${w.last_task_status}</span></span>
                            <div class="w-actions">
                                ${restoreBtn}
                                ${powerBtn}
                                <button type="button" class="btn-link" onclick="openSwapDialog(${w.id}, ${w.batch_id})">Ganti Worker</button>
                                <button type="button" class="btn-link" onclick="launchBrowser(${w.id})">Buka Chrome</button>
                            </div>
                        </div>
                    </div>`;
                }).join('');
            }

            // 3. Render Recent Logs
            const logList = document.getElementById('log-list');
            if (data.recent_logs && data.recent_logs.length > 0) {
                logList.innerHTML = data.recent_logs.map(l => {
                    const isOk = l.status === 'success';
                    const tagClass = isOk ? 'tag-success' : 'tag-error';
                    const time = l.timestamp ? l.timestamp.substring(11, 19) : '-';
                    const target = l.instagram_url || '-';
                    return `
                    <div class="log-item">
                        <div class="log-left">
                            <span class="log-tag ${tagClass}">W#${l.worker_id} ${l.status || 'LOG'}</span>
                            <span class="log-target">${escapeHtml(target)}</span>
                        </div>
                        <span class="log-time">${time}</span>
                    </div>`;
                }).join('');
            }
        }

        let activeSwapOld = null;

        function showNotice(msg, isError) {
            const box = document.getElementById('status-notice');
            box.textContent = msg;
            box.className = isError ? 'notice is-error' : 'notice';
            box.hidden = false;
        }

        function openSwapDialog(oldId, batchId) {
            activeSwapOld = oldId;
            document.getElementById('swap-dialog-desc').textContent =
                `Ganti Worker #${oldId} pada Batch #${batchId} dengan nomor worker lain. Perubahan aktif pada giliran Batch #${batchId} berikutnya.`;
            const input = document.getElementById('swap-new-id');
            input.value = '';
            const errEl = document.getElementById('swap-error');
            errEl.hidden = true;
            errEl.textContent = '';
            document.getElementById('swap-dialog').showModal();
            input.focus();
        }

        document.getElementById('swap-cancel').addEventListener('click', () => {
            document.getElementById('swap-dialog').close();
        });

        document.getElementById('swap-form').addEventListener('submit', async (e) => {
            e.preventDefault();
            if (!activeSwapOld) return;
            const newId = parseInt(document.getElementById('swap-new-id').value, 10);
            const errEl = document.getElementById('swap-error');
            const submitBtn = document.getElementById('swap-submit');
            if (!Number.isInteger(newId) || newId < 1) {
                errEl.textContent = 'Masukkan nomor worker minimal 1.';
                errEl.hidden = false;
                return;
            }
            submitBtn.disabled = true;
            submitBtn.textContent = 'Menyimpan...';
            const ok = await replaceWorker(activeSwapOld, newId, errEl);
            submitBtn.disabled = false;
            submitBtn.textContent = 'Simpan Pengganti';
            if (ok) {
                document.getElementById('swap-dialog').close();
            }
        });

        async function replaceWorker(oldId, newId, inlineErrEl) {
            try {
                const res = await fetch(`/api/replace_worker?old_id=${oldId}&new_id=${newId}`, { method: 'POST' });
                const data = await res.json();
                if (!res.ok || !data.success) {
                    const msg = (data && data.error) ? data.error : 'Gagal mengganti worker.';
                    if (inlineErrEl) {
                        inlineErrEl.textContent = msg;
                        inlineErrEl.hidden = false;
                    } else {
                        showNotice(msg, true);
                    }
                    return false;
                }
                showNotice(
                    newId === 0
                        ? `Worker #${oldId} pada Batch #${data.batch_id} dimatikan.`
                        : (newId === data.slot_worker_id
                            ? `Batch #${data.batch_id} diaktifkan kembali ke Worker #${newId} (Port ${data.port}).`
                            : `Worker #${oldId} pada Batch #${data.batch_id} diganti dengan Worker #${newId} (Port ${data.port}).`),
                    false
                );
                fetchStatus();
                return true;
            } catch (e) {
                const msg = 'Koneksi ke server monitor gagal.';
                if (inlineErrEl) {
                    inlineErrEl.textContent = msg;
                    inlineErrEl.hidden = false;
                } else {
                    showNotice(msg, true);
                }
                return false;
            }
        }

        async function disableWorker(workerId) {
            await replaceWorker(workerId, 0);
        }

        async function clearAlert(workerId) {
            try {
                await fetch(`/api/clear_alert?worker_id=${workerId}`, { method: 'POST' });
                fetchStatus();
            } catch(e) {}
        }

        async function launchBrowser(workerId) {
            try {
                const res = await fetch(`/api/launch_browser?worker_id=${workerId}`, { method: 'POST' });
                const data = await res.json();
                showNotice(`Membuka Chrome untuk Worker #${workerId} (Port ${data.port}) di layar laptop.`, false);
                fetchStatus();
            } catch(e) {}
        }

        function escapeHtml(str) {
            if (!str) return '';
            return String(str).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
        }

        // Poll every 2 seconds
        setInterval(fetchStatus, 2000);
        fetchStatus();
    </script>
</body>
</html>
"#
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::social_task::IgPageState;
    use serde_json::json;

    #[test]
    fn alert_status_key_distinguishes_checkpoint_and_suspended() {
        assert_eq!(alert_status_key("Instagram Checkpoint"), "checkpoint");
        assert_eq!(alert_status_key("Instagram Suspended"), "suspended");
        assert_eq!(alert_status_key("Account Disabled"), "suspended");
        assert_eq!(alert_status_key("Instagram Try Again Later"), "restricted");
        assert_eq!(alert_status_key("Login Required"), "login_required");
        assert_eq!(alert_status_key("Account Not Found"), "not_found");
    }

    #[tokio::test]
    async fn probe_ig_tab_state_from_targets_classifies_urls() {
        // /accounts/suspended must NOT be assumed Suspended from URL alone without CDP HTML inspection
        let susp_without_ws = vec![json!({
            "type": "page",
            "url": "https://www.instagram.com/accounts/suspended/?next=/?__coig_ufac=1#"
        })];
        assert!(probe_ig_tab_state_from_targets(&susp_without_ws).await.is_none());

        let cp = vec![json!({
            "type": "page",
            "url": "https://www.instagram.com/challenge/123/"
        })];
        assert!(matches!(
            probe_ig_tab_state_from_targets(&cp).await,
            Some(IgPageState::Checkpoint(_))
        ));

        let login = vec![json!({
            "type": "page",
            "url": "https://www.instagram.com/accounts/login/"
        })];
        assert!(matches!(
            probe_ig_tab_state_from_targets(&login).await,
            Some(IgPageState::LoginRequired(_))
        ));
    }

    #[test]
    fn is_ig_resolvable_alert_protects_pr_login_and_not_found() {
        assert!(is_ig_resolvable_alert("Instagram Checkpoint"));
        assert!(is_ig_resolvable_alert("Instagram Suspended"));
        assert!(is_ig_resolvable_alert("Login Required"));
        assert!(!is_ig_resolvable_alert("Instagram Try Again Later"));
        assert!(!is_ig_resolvable_alert("PR.Social Login Required"));
        assert!(!is_ig_resolvable_alert("Account Not Found"));
    }

    #[test]
    fn active_worker_slots_includes_active_batches_and_isolates_replacement() {
        set_batch_topology(5, 2, 9222);
        set_active_batches(&[4, 5, 6, 7, 8, 1, 2, 3]);
        let mut replacements = BTreeMap::new();
        replacements.insert(7, 15);
        let slots = active_worker_slots(&replacements);
        assert_eq!(slots.len(), 16);
        assert!(slots.contains(&(3, 3, 2)));
        assert!(slots.contains(&(4, 4, 2)));
        assert!(slots.contains(&(5, 5, 3)));
        assert!(slots.contains(&(7, 15, 4)));
        assert!(slots.contains(&(15, 15, 8)));
        assert!(slots.contains(&(16, 16, 8)));
    }

    #[tokio::test]
    async fn cloud_push_once_sends_bearer_token_and_machine_id() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        let server_task = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut data = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = sock.read(&mut chunk).await.expect("read");
                if n == 0 {
                    break;
                }
                data.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&data);
                if let Some(hdr_end) = text.find("\r\n\r\n") {
                    let content_len = text[..hdr_end]
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    if data.len() >= hdr_end + 4 + content_len {
                        break;
                    }
                }
            }
            let req = String::from_utf8_lossy(&data).to_string();
            let _ = sock
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}")
                .await;
            let _ = sock.flush().await;
            let _ = sock.shutdown().await;
            req
        });

        let cfg = CloudMonitorConfig {
            monitor_url: format!("http://{addr}"),
            monitor_token: Some("secret-123".to_string()),
            machine_id: "laptop-2".to_string(),
            machine_label: "Laptop Cadangan".to_string(),
        };
        let client = reqwest::Client::new();
        push_status_once(&client, &cfg, 8888)
            .await
            .expect("push succeeds");

        let captured = server_task.await.expect("join");
        let lower = captured.to_ascii_lowercase();
        assert!(captured.starts_with("POST /api/ingest"));
        assert!(lower.contains("authorization: bearer secret-123"));
        assert!(captured.contains("\"machine_id\":\"laptop-2\""));
    }

    #[test]
    fn parse_dotenv_value_handles_quotes_and_comments() {
        let sample = "# Cloud relay\nMONITOR_URL=\"https://example.workers.dev\"\nMONITOR_TOKEN='rustengine'\n";
        assert_eq!(
            parse_dotenv_value(sample, "MONITOR_URL").as_deref(),
            Some("https://example.workers.dev")
        );
        assert_eq!(
            parse_dotenv_value(sample, "MONITOR_TOKEN").as_deref(),
            Some("rustengine")
        );
        assert_eq!(parse_dotenv_value(sample, "MACHINE_ID"), None);
    }
}
