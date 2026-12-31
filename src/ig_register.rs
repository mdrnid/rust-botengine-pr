use crate::browser::Browser;
use crate::input;
use anyhow::{anyhow, bail, Context, Result};
use chrono::Local;
use rand::Rng;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::Write;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tokio::task::spawn_blocking;

const OUTPUT_PATH: &str = "data/ig_register_accounts.jsonl";
const SIGNUP_URL: &str = "https://www.instagram.com/accounts/emailsignup/";
const IMAP_HOST: &str = "imap.gmail.com";
const IMAP_PORT: u16 = 993;

fn default_accounts_per_gmail() -> usize {
    1
}

fn default_alias_prefix() -> String {
    "ig".to_string()
}

fn default_delay_min() -> u64 {
    20
}

fn default_delay_max() -> u64 {
    45
}

fn default_otp_timeout() -> u64 {
    180
}

fn default_username_number_start() -> u64 {
    1
}

fn default_username_number_pad() -> usize {
    2
}

fn default_true() -> bool {
    true
}

fn default_sheet_path() -> String {
    "data/Instagram_Auto.xlsx".to_string()
}

fn default_sheet_name() -> String {
    "Instagram Auto".to_string()
}

#[derive(Debug, Clone, Deserialize)]
pub struct LocalSheetConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_sheet_path")]
    pub path: String,
    #[serde(default = "default_sheet_name", alias = "sheetName")]
    pub sheet_name: String,
}

impl Default for LocalSheetConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            path: default_sheet_path(),
            sheet_name: default_sheet_name(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct GmailCredential {
    #[serde(alias = "gmail", alias = "address")]
    pub email: String,
    #[serde(alias = "appPassword", alias = "app-password", alias = "password")]
    pub app_password: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FixedBirthday {
    pub day: u32,
    pub month: u32,
    pub year: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RegisterConfig {
    #[serde(alias = "accounts")]
    pub gmails: Vec<GmailCredential>,
    #[serde(alias = "password", alias = "basePassword")]
    pub base_password: String,
    #[serde(default = "default_alias_prefix", alias = "aliasPrefix")]
    pub alias_prefix: String,
    #[serde(default, alias = "usernamePrefix")]
    pub username_prefix: Option<String>,
    #[serde(default = "default_username_number_start", alias = "usernameNumberStart")]
    pub username_number_start: u64,
    #[serde(default = "default_username_number_pad", alias = "usernameNumberPad")]
    pub username_number_pad: usize,
    #[serde(default = "default_accounts_per_gmail", alias = "accountsPerGmail")]
    pub accounts_per_gmail: usize,
    #[serde(default, alias = "maxAccounts")]
    pub max_accounts: Option<usize>,
    #[serde(default, alias = "passwordNumberStart")]
    pub password_number_start: u64,
    #[serde(default)]
    pub names: Vec<String>,
    #[serde(default)]
    pub birthday: Option<FixedBirthday>,
    #[serde(default = "default_delay_min", alias = "delayMinSecs")]
    pub delay_min_secs: u64,
    #[serde(default = "default_delay_max", alias = "delayMaxSecs")]
    pub delay_max_secs: u64,
    #[serde(default = "default_otp_timeout", alias = "otpTimeoutSecs")]
    pub otp_timeout_secs: u64,
    #[serde(default, alias = "localSheet")]
    pub local_sheet: LocalSheetConfig,
}

#[derive(Debug, Clone)]
struct Birthday {
    day: u32,
    month: u32,
    year: u32,
}

impl Birthday {
    fn display(&self) -> String {
        format!("{:02}-{:02}-{}", self.day, self.month, self.year)
    }
}

#[derive(Debug, Clone)]
struct AccountPlan {
    sequence: u64,
    username_number: u64,
    gmail: String,
    app_password: String,
    alias_email: String,
    password: String,
    username: String,
    full_name: String,
    birthday: Birthday,
}

#[derive(Debug, Serialize, Clone)]
struct AccountRecord {
    created_at: String,
    status: String,
    email: String,
    gmail: String,
    username: String,
    password: String,
    full_name: String,
    birthday: String,
    note: Option<String>,
}

const FIRST_NAMES: &[&str] = &[
    "Budi", "Siti", "Andi", "Dewi", "Rizky", "Putri", "Agus", "Ayu", "Fajar", "Nadia",
    "Dimas", "Intan", "Bayu", "Sari", "Yoga", "Maya", "Hendra", "Lestari", "Arif", "Wulan",
    "Rangga", "Citra", "Doni", "Ratna", "Eko", "Mega", "Galih", "Tari", "Ilham", "Fitri",
    "Joko", "Nina", "Kevin", "Clara", "Daniel", "Sophia", "Michael", "Amanda", "Rudi", "Tika",
];

const LAST_NAMES: &[&str] = &[
    "Santoso", "Wijaya", "Pratama", "Saputra", "Hidayat", "Nugroho", "Kusuma", "Setiawan",
    "Wibowo", "Permata", "Ramadhan", "Maulana", "Handoko", "Firmansyah", "Purnama", "Suryana",
    "Anggraini", "Halim", "Gunawan", "Syahputra",
];

fn rand_range(min: u64, max: u64) -> u64 {
    if max <= min {
        min
    } else {
        rand::rng().random_range(min..=max)
    }
}

fn random_delay_secs(min: u64, max: u64) -> u64 {
    rand_range(min, max)
}

fn random_tag(len: usize) -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::rng();
    let mut out = String::with_capacity(len);
    for _ in 0..len {
        let idx = rng.random_range(0..CHARS.len());
        out.push(CHARS[idx] as char);
    }
    out
}

fn generate_alias(email: &str, prefix: &str) -> String {
    let trimmed = email.trim();
    let (local, domain) = trimmed.split_once('@').unwrap_or((trimmed, "gmail.com"));
    let local_base = local.split('+').next().unwrap_or(local);
    let tag = random_tag(6);
    format!("{local_base}+{prefix}{tag}@{domain}")
}

fn format_password(base: &str, sequence: u64) -> String {
    if base.contains("{n}") {
        base.replace("{n}", &sequence.to_string())
    } else {
        base.to_string()
    }
}

fn sanitize_username_base(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dot = false;
    for ch in raw.to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' {
            if ch == '.' {
                if prev_dot || out.is_empty() {
                    continue;
                }
                prev_dot = true;
            } else {
                prev_dot = false;
            }
            out.push(ch);
        }
    }
    while out.ends_with('.') {
        out.pop();
    }
    out
}

fn generate_username(
    prefix: Option<&str>,
    full_name: &str,
    number: u64,
    pad_width: usize,
) -> String {
    if let Some(p) = prefix {
        let base = sanitize_username_base(p.trim());
        let base = if base.is_empty() {
            "user".to_string()
        } else {
            base
        };
        let num = format!("{:0width$}", number, width = pad_width.clamp(1, 6));
        let max_base_len = 30usize.saturating_sub(num.len());
        let mut trimmed = base;
        if trimmed.len() > max_base_len {
            trimmed.truncate(max_base_len);
            while trimmed.ends_with('.') {
                trimmed.pop();
            }
        }
        if trimmed.is_empty() {
            return format!("user{num}");
        }
        return format!("{trimmed}{num}");
    }

    let base_source = full_name
        .split_whitespace()
        .map(sanitize_username_base)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(".");
    let mut base = sanitize_username_base(&base_source);
    if base.is_empty() {
        base = "user".to_string();
    }
    let suffix = rand::rng().random_range(1000u32..=9999u32).to_string();
    let max_base_len = 30usize.saturating_sub(suffix.len());
    if base.len() > max_base_len {
        base.truncate(max_base_len);
        while base.ends_with('.') {
            base.pop();
        }
    }
    if base.is_empty() {
        base = "user".to_string();
    }
    format!("{base}{suffix}")
}

fn random_birthday() -> Birthday {
    let mut rng = rand::rng();
    Birthday {
        day: rng.random_range(1..=28),
        month: rng.random_range(1..=12),
        year: rng.random_range(1988..=2004),
    }
}

fn pick_full_name(cfg: &RegisterConfig) -> String {
    if !cfg.names.is_empty() {
        let idx = rand::rng().random_range(0..cfg.names.len());
        let name = cfg.names[idx].trim();
        if !name.is_empty() {
            return name.to_string();
        }
    }
    let first = FIRST_NAMES[rand::rng().random_range(0..FIRST_NAMES.len())];
    let last = LAST_NAMES[rand::rng().random_range(0..LAST_NAMES.len())];
    format!("{first} {last}")
}

fn find_sheet_script() -> Option<std::path::PathBuf> {
    let direct = std::path::PathBuf::from("tools/ig_register_sheet.py");
    if direct.is_file() {
        return Some(direct);
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().take(5) {
            let candidate = ancestor.join("tools").join("ig_register_sheet.py");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

async fn append_to_local_sheet(
    cfg: &LocalSheetConfig,
    record: &AccountRecord,
    sheet_status: &str,
    note: &str,
) {
    if !cfg.enabled {
        return;
    }
    let Some(script) = find_sheet_script() else {
        println!(
            "[register-ig] Peringatan: tools/ig_register_sheet.py tidak ditemukan; spreadsheet lokal dilewati."
        );
        return;
    };
    let path = cfg.path.clone();
    let sheet_name = cfg.sheet_name.clone();
    let record = record.clone();
    let status = sheet_status.to_string();
    let note = note.to_string();
    let result = spawn_blocking(move || -> Result<()> {
        let output = std::process::Command::new("python")
            .arg(&script)
            .arg("append")
            .arg("--path")
            .arg(&path)
            .arg("--sheet")
            .arg(&sheet_name)
            .arg("--username")
            .arg(&record.username)
            .arg("--password")
            .arg(&record.password)
            .arg("--created-at")
            .arg(&record.created_at)
            .arg("--email")
            .arg(&record.email)
            .arg("--gmail")
            .arg(&record.gmail)
            .arg("--full-name")
            .arg(&record.full_name)
            .arg("--birthday")
            .arg(&record.birthday)
            .arg("--status")
            .arg(&status)
            .arg("--note")
            .arg(&note)
            .output()
            .context("Gagal menjalankan python untuk update spreadsheet lokal")?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            bail!(
                "script spreadsheet gagal: {}",
                format!("{stderr} {stdout}").trim()
            );
        }
        Ok(())
    })
    .await;
    match result {
        Ok(Ok(())) => println!(
            "[register-ig] Tercatat ke spreadsheet lokal: {} (tab '{}')",
            cfg.path, cfg.sheet_name
        ),
        Ok(Err(e)) => println!(
            "[register-ig] Peringatan: gagal update spreadsheet lokal ({e:#}); data tetap di JSONL."
        ),
        Err(e) => println!(
            "[register-ig] Peringatan: task spreadsheet error ({e}); data tetap di JSONL."
        ),
    }
}

fn existing_success_count(path: &Path) -> u64 {
    let Ok(content) = std::fs::read_to_string(path) else {
        return 0;
    };
    content
        .lines()
        .filter(|line| {
            serde_json::from_str::<Value>(line)
                .ok()
                .and_then(|v| {
                    v.get("status")
                        .and_then(Value::as_str)
                        .map(|s| s == "success")
                })
                .unwrap_or(false)
        })
        .count() as u64
}

fn append_record(path: &Path, record: &AccountRecord) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(file, "{}", serde_json::to_string(record)?)?;
    Ok(())
}

fn build_plans(
    cfg: &RegisterConfig,
    max_override: Option<usize>,
    base_offset: u64,
) -> Result<Vec<AccountPlan>> {
    if cfg.base_password.trim().is_empty() {
        bail!("'base_password' di config kosong.");
    }
    let valid_gmails: Vec<&GmailCredential> = cfg
        .gmails
        .iter()
        .filter(|gmail| !gmail.email.trim().is_empty())
        .collect();
    if valid_gmails.is_empty() {
        bail!("Daftar 'gmails' di config kosong.");
    }
    let per_gmail = cfg.accounts_per_gmail.max(1);
    let default_total = valid_gmails.len().saturating_mul(per_gmail);
    let cap = max_override
        .or(cfg.max_accounts)
        .unwrap_or(default_total);
    if cap == 0 {
        return Ok(Vec::new());
    }

    let mut plans = Vec::with_capacity(cap);
    for idx in 0..cap {
        let gmail = valid_gmails[idx % valid_gmails.len()];
        let email = gmail.email.trim();
        let index = idx as u64;
        let sequence = cfg.password_number_start + base_offset + index;
        let username_number = cfg.username_number_start + base_offset + index;
        let full_name = pick_full_name(cfg);
        let username = generate_username(
            cfg.username_prefix.as_deref(),
            &full_name,
            username_number,
            cfg.username_number_pad,
        );
        let birthday = match &cfg.birthday {
            Some(b) => Birthday {
                day: b.day.clamp(1, 31),
                month: b.month.clamp(1, 12),
                year: b.year.clamp(1900, 2100),
            },
            None => random_birthday(),
        };
        plans.push(AccountPlan {
            sequence,
            username_number,
            gmail: email.to_string(),
            app_password: gmail.app_password.clone(),
            alias_email: generate_alias(email, &cfg.alias_prefix),
            password: format_password(&cfg.base_password, sequence),
            username,
            full_name,
            birthday,
        });
    }
    Ok(plans)
}

fn pick_free_local_port() -> Result<u16> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .context("gagal mencari port debugging bebas")?;
    let port = listener
        .local_addr()
        .context("gagal membaca port lokal")?
        .port();
    drop(listener);
    Ok(port)
}

fn launch_register_chrome(profile_dir: &Path, port: u16) -> Result<std::process::Child> {
    let chrome = crate::batch_orchestrator::find_chrome_binary()
        .context("Chrome/Brave tidak ditemukan untuk register-ig")?;
    std::fs::create_dir_all(profile_dir)
        .with_context(|| format!("Gagal membuat profil Chrome: {}", profile_dir.display()))?;
    let args = vec![
        format!("--remote-debugging-port={port}"),
        "--remote-debugging-address=127.0.0.1".to_string(),
        format!("--user-data-dir={}", profile_dir.display()),
        "--disable-blink-features=AutomationControlled".to_string(),
        "--disable-features=IsolateOrigins,site-per-process,CalculateNativeWinOcclusion"
            .to_string(),
        "--disable-infobars".to_string(),
        "--disable-background-timer-throttling".to_string(),
        "--disable-backgrounding-occluded-windows".to_string(),
        "--disable-renderer-backgrounding".to_string(),
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
        "--disable-sync".to_string(),
        "--disable-extensions".to_string(),
        "--disable-default-apps".to_string(),
        "--disable-component-update".to_string(),
        "--mute-audio".to_string(),
        "--window-size=1366,900".to_string(),
        SIGNUP_URL.to_string(),
    ];
    std::process::Command::new(&chrome)
        .args(&args)
        .spawn()
        .with_context(|| format!("Gagal menjalankan Chrome baru: {}", chrome.display()))
}

async fn wait_chrome_ready(endpoint: &str, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if Browser::fetch_targets(endpoint).await.is_ok() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

async fn stop_register_chrome(port: u16, mut child: std::process::Child) {
    crate::batch_orchestrator::close_chrome_at_port(port).await;
    for _ in 0..10 {
        match child.try_wait() {
            Ok(Some(_)) => return,
            _ => tokio::time::sleep(Duration::from_millis(150)).await,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

pub async fn run_register(
    endpoint: &str,
    config_path: &str,
    max_override: Option<usize>,
    dry_run: bool,
    use_existing_browser: bool,
) -> Result<()> {
    let cfg_path = Path::new(config_path);
    let raw = std::fs::read_to_string(cfg_path).with_context(|| {
        format!(
            "Tidak bisa membaca config '{}'. Buat file JSON sesuai contoh ig_register.example.json.",
            cfg_path.display()
        )
    })?;
    let cfg: RegisterConfig = serde_json::from_str(&raw)
        .with_context(|| format!("Format JSON config tidak valid: '{}'", cfg_path.display()))?;

    let output_path = Path::new(OUTPUT_PATH);
    let base_offset = existing_success_count(output_path);
    let mut plans = build_plans(&cfg, max_override, base_offset)?;
    if plans.is_empty() {
        bail!("Tidak ada akun yang direncanakan (cek gmails / accounts_per_gmail / max_accounts).");
    }

    println!(
        "[register-ig] {} akun direncanakan, dijalankan satu per satu (sequential).",
        plans.len()
    );
    if dry_run {
        for (i, plan) in plans.iter().enumerate() {
            println!(
                "[DRY-RUN {}/{}] email={} | username={} | password={} | nama={} | lahir={}",
                i + 1,
                plans.len(),
                plan.alias_email,
                plan.username,
                plan.password,
                plan.full_name,
                plan.birthday.display()
            );
        }
        return Ok(());
    }

    let existing_browser = if use_existing_browser {
        Some(
            Browser::ensure_tab_for_worker(endpoint, "instagram.com", SIGNUP_URL, 1)
                .await
                .with_context(|| {
                    format!(
                        "Tidak bisa terhubung ke Chrome di {endpoint}. Jalankan Chrome dengan remote debugging atau jalankan tanpa --use-existing-browser."
                    )
                })?,
        )
    } else {
        None
    };
    if let Some(browser) = existing_browser.as_ref() {
        let _ = browser.block_video_urls().await;
    }

    let total = plans.len();
    let mut ok_count = 0usize;
    let mut fail_count = 0usize;

    for (i, plan) in plans.iter_mut().enumerate() {
        let profile_rel = format!("profiles/ig_register/{}", plan.username);
        println!();
        println!(
            "[register-ig] ({}/{}) Mulai: {} (gmail: {})",
            i + 1,
            total,
            plan.alias_email,
            plan.gmail
        );
        if existing_browser.is_none() {
            println!("[register-ig] Memakai profil Chrome baru: {profile_rel}");
        }

        let result: Result<Option<String>> = if let Some(browser) = existing_browser.as_ref() {
            register_one(browser, endpoint, &cfg, plan).await
        } else {
            let profile_dir = Path::new(&profile_rel);
            if profile_dir.exists() {
                if let Err(e) = std::fs::remove_dir_all(profile_dir) {
                    println!(
                        "[register-ig] Peringatan: gagal membersihkan profil lama {}: {e}",
                        profile_dir.display()
                    );
                }
            }
            let launched = std::fs::create_dir_all(profile_dir)
                .map_err(anyhow::Error::from)
                .and_then(|_| std::fs::canonicalize(profile_dir).map_err(anyhow::Error::from))
                .and_then(|abs| {
                    let port = pick_free_local_port()?;
                    let child = launch_register_chrome(&abs, port)?;
                    Ok((port, child))
                });
            match launched {
                Ok((port, child)) => {
                    let managed_endpoint = format!("http://127.0.0.1:{port}");
                    if !wait_chrome_ready(&managed_endpoint, Duration::from_secs(25)).await {
                        stop_register_chrome(port, child).await;
                        Err(anyhow!(
                            "Chrome profil baru tidak siap di {managed_endpoint}"
                        ))
                    } else {
                        match Browser::ensure_tab_for_worker(
                            &managed_endpoint,
                            "instagram.com",
                            SIGNUP_URL,
                            1,
                        )
                        .await
                        {
                            Ok(browser) => {
                                let _ = browser.block_video_urls().await;
                                let res =
                                    register_one(&browser, &managed_endpoint, &cfg, plan).await;
                                if let Err(_) = res {
                                    dump_failure_artifacts(&browser, &plan.alias_email).await;
                                }
                                stop_register_chrome(port, child).await;
                                res
                            }
                            Err(e) => {
                                stop_register_chrome(port, child).await;
                                Err(e).with_context(|| {
                                    format!(
                                        "Gagal terhubung ke Chrome profil baru di {managed_endpoint}"
                                    )
                                })
                            }
                        }
                    }
                }
                Err(e) => Err(e),
            }
        };

        match result {
            Ok(warning) => {
                ok_count += 1;
                let record = AccountRecord {
                    created_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                    status: "success".to_string(),
                    email: plan.alias_email.clone(),
                    gmail: plan.gmail.clone(),
                    username: plan.username.clone(),
                    password: plan.password.clone(),
                    full_name: plan.full_name.clone(),
                    birthday: plan.birthday.display(),
                    note: warning.clone(),
                };
                if let Err(e) = append_record(output_path, &record) {
                    println!("[register-ig] Gagal menulis log kredensial: {e}");
                }
                println!(
                    "[register-ig] BERHASIL: email={} | username={} | password={} | nama={} | lahir={}",
                    plan.alias_email,
                    plan.username,
                    plan.password,
                    plan.full_name,
                    plan.birthday.display()
                );
                let (sheet_status, sheet_note) = match warning.as_deref() {
                    Some(w) => {
                        let note = if existing_browser.is_none() {
                            format!("{w} | Profil Chrome: {profile_rel}")
                        } else {
                            w.to_string()
                        };
                        ("need_verify", note)
                    }
                    None => ("active", String::new()),
                };
                append_to_local_sheet(&cfg.local_sheet, &record, sheet_status, &sheet_note).await;
                if let Some(w) = warning {
                    println!("[register-ig] CATATAN: {w}");
                    if existing_browser.is_none() {
                        println!(
                            "[register-ig] Profil Chrome untuk verifikasi manual nanti: {profile_rel}"
                        );
                    }
                }
            }
            Err(err) => {
                fail_count += 1;
                let note = format!("{err:#}");
                println!("[register-ig] GAGAL {}: {}", plan.alias_email, note);
                let record = AccountRecord {
                    created_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                    status: "failed".to_string(),
                    email: plan.alias_email.clone(),
                    gmail: plan.gmail.clone(),
                    username: plan.username.clone(),
                    password: plan.password.clone(),
                    full_name: plan.full_name.clone(),
                    birthday: plan.birthday.display(),
                    note: Some(note),
                };
                if let Err(e) = append_record(output_path, &record) {
                    println!("[register-ig] Gagal menulis log kegagalan: {e}");
                }
                if let Some(browser) = existing_browser.as_ref() {
                    dump_failure_artifacts(browser, &plan.alias_email).await;
                }
            }
        }
        if i + 1 < total {
            let delay = random_delay_secs(cfg.delay_min_secs, cfg.delay_max_secs);
            if delay > 0 {
                println!("[register-ig] Jeda {} detik sebelum akun berikutnya...", delay);
                tokio::time::sleep(Duration::from_secs(delay)).await;
            }
        }
    }

    println!();
    println!(
        "[register-ig] Selesai. Sukses: {ok_count}, Gagal: {fail_count}. Log kredensial: {}",
        output_path.display()
    );
    Ok(())
}

#[derive(Debug, Clone, Deserialize)]
struct FieldRect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    #[serde(default)]
    value: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct SnapFields {
    email: Option<FieldRect>,
    #[serde(rename = "fullName")]
    full_name: Option<FieldRect>,
    username: Option<FieldRect>,
    password: Option<FieldRect>,
    code: Option<FieldRect>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct SnapBirthday {
    month: Option<FieldRect>,
    day: Option<FieldRect>,
    year: Option<FieldRect>,
}

#[derive(Debug, Clone, Deserialize)]
struct SnapButton {
    idx: usize,
    text: String,
    #[serde(default)]
    disabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct SimpleRect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[derive(Debug, Clone, Deserialize)]
struct Snap {
    url: String,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    body: String,
    #[serde(default)]
    fields: SnapFields,
    #[serde(default)]
    birthday: SnapBirthday,
    #[serde(default)]
    buttons: Vec<SnapButton>,
}

const SUCCESS_CUES: &[&str] = &[
    "save your login info",
    "add profile photo",
    "add a profile photo",
    "add profile picture",
    "find friends",
    "find people",
    "follow some profiles",
    "welcome to instagram",
    "your account has been created",
    "turn on notifications",
    "profile photo",
];

const CHALLENGE_CUES: &[&str] = &[
    "verify you are human",
    "confirm you're human",
    "confirm you are human",
    "confirm you're not a robot",
    "confirm you are not a robot",
    "i'm not a robot",
    "security check",
    "just a moment",
    "checkpoint_required",
    "challenge_required",
    "help us confirm it's you",
    "we need to confirm it's you",
    "suspicious login attempt",
];

const USERNAME_TAKEN_CUES: &[&str] = &[
    "username isn't available",
    "username is not available",
    "that username is taken",
    "this username is already taken",
    "username already taken",
    "username is already in use",
    "username taken",
];

const EMAIL_IN_USE_CUES: &[&str] = &[
    "email isn't available",
    "email is not available",
    "email is already in use",
    "email address is already",
    "email already in use",
    "an account with this email",
    "email has already been taken",
    "email already taken",
];

const WRONG_CODE_CUES: &[&str] = &[
    "code you entered is incorrect",
    "code is incorrect",
    "incorrect code",
    "wrong code",
    "invalid code",
    "code doesn't match",
    "kode yang anda masukkan salah",
    "kode salah",
    "verification code is incorrect",
];

const GENERIC_ERROR_CUES: &[&str] = &[
    "something went wrong",
    "sorry, something went wrong",
    "an error occurred",
    "please try again later",
];

fn match_cue<'a>(body_lower: &str, cues: &'a [&'a str]) -> Option<&'a str> {
    cues.iter()
        .find(|cue| body_lower.contains(**cue))
        .copied()
}

fn norm_button_text(text: &str) -> String {
    text.to_lowercase()
        .trim()
        .trim_end_matches(['.', '!', ','])
        .to_string()
}

fn find_cookie_button(buttons: &[SnapButton]) -> Option<&SnapButton> {
    buttons.iter().find(|b| {
        let t = norm_button_text(&b.text);
        !b.disabled
            && (t.contains("allow all cookies")
                || t.contains("allow essential and optional cookies")
                || t.contains("accept all")
                || t.contains("only allow essential cookies")
                || t.contains("decline optional cookies")
                || t.contains("izinkan semua cookie")
                || t.contains("terima semua")
                || t.contains("tolak cookie opsional")
                || t.contains("izinkan cookie esensial"))
    })
}

fn find_create_account_button(buttons: &[SnapButton]) -> Option<&SnapButton> {
    buttons.iter().find(|b| {
        let t = norm_button_text(&b.text);
        !b.disabled
            && (t.contains("create new account")
                || t == "sign up"
                || t == "create account"
                || t == "get started"
                || t == "daftar"
                || t == "buat akun baru")
    })
}

fn find_submit_button(buttons: &[SnapButton]) -> Option<&SnapButton> {
    let is_exact = |t: &str| {
        matches!(
            t,
            "next"
                | "sign up"
                | "submit"
                | "create account"
                | "confirm"
                | "verify"
                | "continue"
                | "ok"
                | "done"
                | "finish"
                | "save"
                | "berikutnya"
                | "selanjutnya"
                | "daftar"
                | "konfirmasi"
                | "verifikasi"
                | "lanjutkan"
                | "kirim"
                | "buat akun"
        )
    };
    if let Some(btn) = buttons.iter().find(|b| {
        let t = norm_button_text(&b.text);
        !b.disabled && is_exact(&t)
    }) {
        return Some(btn);
    }
    buttons.iter().find(|b| {
        let t = norm_button_text(&b.text);
        !b.disabled
            && (t.starts_with("next")
                || t.starts_with("sign up")
                || t.starts_with("confirm")
                || t.starts_with("verify")
                || t.starts_with("create account")
                || t.starts_with("berikutnya")
                || t.starts_with("konfirmasi"))
    })
}

fn cooldown_ok(last: Option<Instant>, cooldown: Duration) -> bool {
    last.map_or(true, |t| t.elapsed() >= cooldown)
}

const SIGNUP_SNAPSHOT_JS: &str = r#"
(() => {
  const norm = (s) => (s || '').replace(/\s+/g, ' ').trim();
  const isVisible = (el) => {
    if (!el || !el.getBoundingClientRect) return false;
    const r = el.getBoundingClientRect();
    if (r.width < 2 || r.height < 2) return false;
    const st = window.getComputedStyle(el);
    if (!st) return true;
    return st.display !== 'none' && st.visibility !== 'hidden' && parseFloat(st.opacity || '1') > 0.05;
  };
  document.querySelectorAll('[data-igreg-field],[data-igreg-btn],[data-igreg-bday]').forEach(e => {
    e.removeAttribute('data-igreg-field');
    e.removeAttribute('data-igreg-btn');
    e.removeAttribute('data-igreg-bday');
  });
  const rectOf = (el) => {
    if (!el) return null;
    const r = el.getBoundingClientRect();
    return { x: r.x, y: r.y, w: r.width, h: r.height, value: typeof el.value === 'string' ? el.value : norm(el.innerText || '') };
  };
  const fieldDesc = (el) => {
    const bits = [];
    const add = (v) => { if (v) bits.push(v); };
    add(el.getAttribute('aria-label'));
    add(el.getAttribute('placeholder'));
    add(el.getAttribute('name'));
    add(el.getAttribute('autocomplete'));
    if (el.labels) { for (const l of el.labels) add(l.innerText || l.textContent || ''); }
    const wrap = el.closest('label');
    if (wrap) add(wrap.innerText || wrap.textContent || '');
    return norm(bits.join(' ')).toLowerCase();
  };
  const bodyText = norm(document.body ? document.body.innerText : '');
  const lower = bodyText.toLowerCase();
  const allInputs = Array.from(document.querySelectorAll('input, textarea, select')).filter(el => isVisible(el) && !el.disabled);
  let emailEl = null, fullNameEl = null, usernameEl = null, passwordEl = null, codeEl = null;
  for (const el of allInputs) {
    const tag = el.tagName.toLowerCase();
    const desc = fieldDesc(el);
    const type = (el.getAttribute('type') || '').toLowerCase();
    if (!passwordEl && (type === 'password' || desc.includes('password'))) { passwordEl = el; continue; }
    if (!usernameEl && desc.includes('username')) { usernameEl = el; continue; }
    if (!fullNameEl && tag !== 'select' && (desc.includes('full name') || (/\bname\b/.test(desc) && !desc.includes('username')))) { fullNameEl = el; continue; }
    if (!emailEl && tag !== 'select' && (type === 'email' || desc.includes('email') || desc.includes('mobile') || desc.includes('phone'))) { emailEl = el; continue; }
    if (!codeEl && (desc.includes('confirmation code') || desc.includes('verification code') || desc.includes('one-time') || desc.includes('enter code') || desc.includes('kode'))) { codeEl = el; continue; }
  }
  if (!codeEl && /enter the code|enter confirmation code|we sent|check your inbox|masukkan kode|kode yang kami kirim/i.test(lower)) {
    for (const el of allInputs) {
      if (el === emailEl || el === fullNameEl || el === usernameEl || el === passwordEl) continue;
      const type = (el.getAttribute('type') || 'text').toLowerCase();
      if (type === 'text' || type === 'tel' || type === 'number' || type === 'search' || type === '' || el.getAttribute('inputmode') === 'numeric' || el.getAttribute('autocomplete') === 'one-time-code') {
        codeEl = el;
        break;
      }
    }
  }
  const mark = (el, name) => { if (el) el.setAttribute('data-igreg-field', name); return el; };
  mark(emailEl, 'email');
  mark(fullNameEl, 'fullName');
  mark(usernameEl, 'username');
  mark(passwordEl, 'password');
  mark(codeEl, 'code');

  const findSelect = (labels) => {
    for (const el of document.querySelectorAll('select')) {
      if (!isVisible(el)) continue;
      const t = ((el.getAttribute('aria-label') || '') + ' ' + (el.getAttribute('title') || '') + ' ' + (el.getAttribute('name') || '') + ' ' + (el.id || '')).toLowerCase();
      for (const lab of labels) { if (t.includes(lab)) return el; }
    }
    return null;
  };
  const findCombo = (labels) => {
    for (const el of document.querySelectorAll('[role="combobox"]')) {
      if (!isVisible(el) || el.tagName === 'INPUT') continue;
      const t = ((el.getAttribute('aria-label') || '') + ' ' + (el.getAttribute('title') || '') + ' ' + (el.getAttribute('name') || '') + ' ' + (el.id || '')).toLowerCase();
      for (const lab of labels) { if (t.includes(lab)) return el; }
    }
    return null;
  };
  let monthSel = findSelect(['month', 'bulan']) || findCombo(['select month', 'month', 'bulan']);
  let daySel = findSelect(['day', 'tanggal', 'hari']) || findCombo(['select day', 'day', 'tanggal', 'hari']);
  let yearSel = findSelect(['year', 'tahun']) || findCombo(['select year', 'year', 'tahun']);
  if (!monthSel && !daySel && !yearSel) {
    const sels = Array.from(document.querySelectorAll('select')).filter(isVisible);
    if (sels.length >= 3 && /birthday|tanggal lahir|ulang tahun/.test(lower)) {
      monthSel = sels[0];
      daySel = sels[1];
      yearSel = sels[2];
    }
  }
  const markBday = (el, name) => { if (el) el.setAttribute('data-igreg-bday', name); return el; };
  markBday(monthSel, 'month');
  markBday(daySel, 'day');
  markBday(yearSel, 'year');

  const buttons = [];
  const seen = new Set();
  for (const el of document.querySelectorAll('button, [role="button"], input[type="submit"], a')) {
    if (!isVisible(el)) continue;
    let text = norm(el.innerText || el.textContent || '');
    if (!text && el.tagName === 'INPUT') text = norm(el.value || '');
    if (!text && el.getAttribute('aria-label')) text = norm(el.getAttribute('aria-label'));
    if (!text) continue;
    const r = el.getBoundingClientRect();
    const key = text + '|' + Math.round(r.x) + '|' + Math.round(r.y);
    if (seen.has(key)) continue;
    seen.add(key);
    const idx = buttons.length;
    el.setAttribute('data-igreg-btn', String(idx));
    buttons.push({ idx, text, disabled: !!(el.disabled || el.getAttribute('aria-disabled') === 'true') });
    if (buttons.length >= 160) break;
  }

  return JSON.stringify({
    url: location.href,
    hidden: document.hidden || document.visibilityState === 'hidden',
    title: document.title || '',
    body: bodyText.slice(0, 12000),
    fields: {
      email: rectOf(emailEl),
      fullName: rectOf(fullNameEl),
      username: rectOf(usernameEl),
      password: rectOf(passwordEl),
      code: rectOf(codeEl),
    },
    birthday: { month: rectOf(monthSel), day: rectOf(daySel), year: rectOf(yearSel) },
    buttons,
  });
})()
"#;

const FILL_FALLBACK_JS: &str = r#"
(() => {
  const el = document.querySelector('[data-igreg-field="__FIELD__"]');
  if (!el) return false;
  try {
    const value = __VALUE__;
    const proto = el.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    const desc = Object.getOwnPropertyDescriptor(proto, 'value');
    if (desc && desc.set) desc.set.call(el, value); else el.value = value;
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
    return el.value === value;
  } catch (e) {
    return false;
  }
})()
"#;

const BDAY_COMBO_RECT_JS: &str = r#"
(() => {
  const key = "__LABEL__";
  const alt = key === 'month' ? ['select month', 'month', 'bulan'] : (key === 'day' ? ['select day', 'day', 'tanggal', 'hari'] : ['select year', 'year', 'tahun']);
  const isVisible = (el) => { const r = el.getBoundingClientRect(); return r.width >= 2 && r.height >= 2; };
  let el = document.querySelector('[data-igreg-bday="' + key + '"]');
  if (!el) {
    el = Array.from(document.querySelectorAll('[role="combobox"]')).filter(isVisible).find(c => {
      const t = ((c.getAttribute('aria-label') || '') + ' ' + (c.getAttribute('title') || '') + ' ' + (c.getAttribute('name') || '')).toLowerCase();
      return alt.some(a => t.includes(a));
    });
  }
  if (!el) return null;
  el.scrollIntoView({ block: 'center', inline: 'center' });
  const r = el.getBoundingClientRect();
  return JSON.stringify({ x: r.x, y: r.y, w: r.width, h: r.height });
})()
"#;

const BDAY_COMBO_OPTION_JS: &str = r#"
(() => {
  const key = "__LABEL__";
  const target = "__TEXT__".toLowerCase();
  const combo = document.querySelector('[data-igreg-bday="' + key + '"]');
  if (!combo) return JSON.stringify({ status: 'no-combo' });
  let listbox = null;
  const controls = combo.getAttribute('aria-controls');
  if (controls) listbox = document.getElementById(controls);
  if (!listbox) {
    let p = combo.parentElement;
    for (let i = 0; i < 5 && p && !listbox; i++) {
      listbox = p.querySelector('[role="listbox"]');
      p = p.parentElement;
    }
  }
  if (!listbox) return JSON.stringify({ status: 'no-listbox' });
  const opts = Array.from(listbox.querySelectorAll('[role="option"]'));
  const opt = opts.find(o => ((o.innerText || o.textContent || '').trim().toLowerCase()) === target);
  if (!opt) return JSON.stringify({ status: 'no-option' });
  opt.scrollIntoView({ block: 'center', inline: 'center' });
  const r = opt.getBoundingClientRect();
  return JSON.stringify({ status: 'ok', x: r.x, y: r.y, w: r.width, h: r.height });
})()
"#;

const SET_BIRTHDAY_JS: &str = r#"
(() => {
  const label = "__LABEL__";
  const n = __N__;
  const monthName = "__MONTH__";
  const isVisible = (el) => { const r = el.getBoundingClientRect(); return r.width >= 2 && r.height >= 2; };
  const sels = Array.from(document.querySelectorAll('select')).filter(isVisible);
  let sel = null;
  for (const el of sels) {
    const t = ((el.getAttribute('aria-label') || '') + ' ' + (el.getAttribute('title') || '') + ' ' + (el.getAttribute('name') || '') + ' ' + (el.id || '')).toLowerCase();
    const alt = label === 'month' ? ['month', 'bulan'] : (label === 'day' ? ['day', 'tanggal', 'hari'] : ['year', 'tahun']);
    if (alt.some(a => t.includes(a))) { sel = el; break; }
  }
  if (!sel && sels.length >= 3) {
    const idx = label === 'month' ? 0 : (label === 'day' ? 1 : 2);
    sel = sels[idx];
  }
  if (!sel) return false;
  const want = [String(n), String(n).padStart(2, '0')];
  if (monthName) want.push(monthName);
  let opt = Array.from(sel.options).find(o => want.includes((o.value || '').trim().toLowerCase()) || want.includes((o.text || '').trim().toLowerCase()));
  if (!opt) opt = Array.from(sel.options).find(o => parseInt(o.value, 10) === n || parseInt(o.text, 10) === n);
  if (!opt) return false;
  sel.value = opt.value;
  sel.dispatchEvent(new Event('input', { bubbles: true }));
  sel.dispatchEvent(new Event('change', { bubbles: true }));
  return sel.value === opt.value;
})()
"#;

async fn snapshot(browser: &Browser) -> Result<Snap> {
    let raw = browser.evaluate(SIGNUP_SNAPSHOT_JS).await?;
    let text = match raw {
        Value::String(s) => s,
        other => other.to_string(),
    };
    serde_json::from_str(&text).context("gagal parse snapshot halaman signup")
}

async fn send_select_all(browser: &Browser) -> Result<()> {
    browser
        .cdp
        .command(
            "Input.dispatchKeyEvent",
            json!({
                "type": "keyDown", "modifiers": 2, "key": "a", "code": "KeyA", "windowsVirtualKeyCode": 65
            }),
        )
        .await?;
    browser
        .cdp
        .command(
            "Input.dispatchKeyEvent",
            json!({
                "type": "keyUp", "modifiers": 2, "key": "a", "code": "KeyA", "windowsVirtualKeyCode": 65
            }),
        )
        .await?;
    Ok(())
}

fn parse_rect_value(raw: Value) -> Result<Option<SimpleRect>> {
    if raw.is_null() {
        return Ok(None);
    }
    let text = match raw {
        Value::String(s) => s,
        other => other.to_string(),
    };
    if text == "null" || text.is_empty() {
        return Ok(None);
    }
    let rect: SimpleRect = serde_json::from_str(&text).context("gagal parse rect elemen")?;
    Ok(Some(rect))
}

async fn marked_selector_rect(browser: &Browser, selector: &str) -> Result<Option<SimpleRect>> {
    let js = format!(
        r#"(() => {{
            const el = document.querySelector({sel});
            if (!el) return null;
            el.scrollIntoView({{ block: 'center', inline: 'center' }});
            const r = el.getBoundingClientRect();
            return JSON.stringify({{ x: r.x, y: r.y, w: r.width, h: r.height }});
        }})()"#,
        sel = serde_json::to_string(selector)?
    );
    let raw = browser.evaluate(&js).await?;
    parse_rect_value(raw)
}

async fn click_button(browser: &Browser, btn: &SnapButton) -> Result<()> {
    let selector = format!("[data-igreg-btn=\"{}\"]", btn.idx);
    if let Some(rect) = marked_selector_rect(browser, &selector).await? {
        if rect.x.is_finite() && rect.y.is_finite() && rect.w > 2.0 && rect.h > 2.0 {
            if input::fast_cdp_click(browser, rect.x, rect.y, rect.w, rect.h)
                .await
                .is_ok()
            {
                return Ok(());
            }
        }
    }
    let js = format!(
        r#"(() => {{
            const el = document.querySelector('[data-igreg-btn="{}"]');
            if (!el) return false;
            el.scrollIntoView({{ block: 'center' }});
            el.click();
            return true;
        }})()"#,
        btn.idx
    );
    let ok = browser.evaluate(&js).await?;
    if ok.as_bool().unwrap_or(false) {
        Ok(())
    } else {
        bail!("Tombol '{}' tidak ditemukan lagi di halaman", btn.text)
    }
}

async fn read_field_value(browser: &Browser, field: &str) -> Result<String> {
    let js = format!(
        "(() => {{ const el = document.querySelector('[data-igreg-field=\"{field}\"]'); return el && typeof el.value === 'string' ? el.value : ''; }})()"
    );
    let val = browser.evaluate(&js).await?;
    Ok(val.as_str().unwrap_or("").to_string())
}

async fn fill_field(browser: &Browser, field: &str, value: &str) -> Result<()> {
    if value.is_empty() {
        bail!("Nilai yang akan diisi kosong");
    }
    let selector = format!("[data-igreg-field=\"{field}\"]");
    let rect = marked_selector_rect(browser, &selector)
        .await?
        .ok_or_else(|| anyhow!("Field '{field}' tidak ditemukan di halaman"))?;
    if !rect.x.is_finite() || !rect.y.is_finite() || rect.w <= 2.0 || rect.h <= 2.0 {
        bail!("Field '{field}' tidak valid untuk diisi");
    }
    input::fast_cdp_click(browser, rect.x, rect.y, rect.w, rect.h).await?;
    tokio::time::sleep(Duration::from_millis(rand_range(120, 260))).await;
    send_select_all(browser).await?;
    tokio::time::sleep(Duration::from_millis(rand_range(40, 90))).await;
    input::press_key(browser, "BACKSPACE").await?;
    tokio::time::sleep(Duration::from_millis(rand_range(70, 140))).await;

    for (idx, ch) in value.chars().enumerate() {
        browser
            .cdp
            .command("Input.insertText", json!({ "text": ch.to_string() }))
            .await?;
        let mut delay = rand_range(35, 105);
        if ch == ' ' {
            delay = rand_range(80, 170);
        }
        tokio::time::sleep(Duration::from_millis(delay)).await;
        if idx > 0 && idx % 7 == 0 {
            tokio::time::sleep(Duration::from_millis(rand_range(40, 100))).await;
        }
    }
    tokio::time::sleep(Duration::from_millis(rand_range(120, 220))).await;

    let actual = read_field_value(browser, field).await?;
    if actual != value {
        let value_json = serde_json::to_string(value)?;
        let js = FILL_FALLBACK_JS
            .replace("__FIELD__", field)
            .replace("__VALUE__", &value_json);
        let ok = browser.evaluate(&js).await?;
        if !ok.as_bool().unwrap_or(false) {
            let actual = read_field_value(browser, field).await?;
            bail!(
                "Nilai field tidak cocok setelah diketik (actual={:?})",
                actual
            );
        }
    }
    Ok(())
}

fn month_name(n: u32) -> &'static str {
    match n {
        1 => "january",
        2 => "february",
        3 => "march",
        4 => "april",
        5 => "may",
        6 => "june",
        7 => "july",
        8 => "august",
        9 => "september",
        10 => "october",
        11 => "november",
        12 => "december",
        _ => "",
    }
}

async fn set_birthday_select(browser: &Browser, label: &str, n: u32) -> Result<bool> {
    let js = SET_BIRTHDAY_JS
        .replace("__LABEL__", label)
        .replace("__N__", &n.to_string())
        .replace(
            "__MONTH__",
            if label == "month" { month_name(n) } else { "" },
        );
    let res = browser.evaluate(&js).await?;
    Ok(res.as_bool().unwrap_or(false))
}

async fn select_custom_birthday(browser: &Browser, label: &str, option_text: &str) -> Result<bool> {
    let rect_js = BDAY_COMBO_RECT_JS.replace("__LABEL__", label);
    let raw = browser.evaluate(&rect_js).await?;
    let Some(rect) = parse_rect_value(raw)? else {
        return Ok(false);
    };
    if !rect.x.is_finite() || !rect.y.is_finite() || rect.w <= 2.0 || rect.h <= 2.0 {
        return Ok(false);
    }
    input::fast_cdp_click(browser, rect.x, rect.y, rect.w, rect.h).await?;
    tokio::time::sleep(Duration::from_millis(rand_range(350, 550))).await;

    let opt_js = BDAY_COMBO_OPTION_JS
        .replace("__LABEL__", label)
        .replace("__TEXT__", option_text);
    let raw = browser.evaluate(&opt_js).await?;
    let text = match raw {
        Value::String(s) => s,
        other => other.to_string(),
    };
    let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if value.get("status").and_then(Value::as_str) != Some("ok") {
        return Ok(false);
    }
    let x = value["x"].as_f64().unwrap_or(0.0);
    let y = value["y"].as_f64().unwrap_or(0.0);
    let w = value["w"].as_f64().unwrap_or(0.0);
    let h = value["h"].as_f64().unwrap_or(0.0);
    if !x.is_finite() || !y.is_finite() || w <= 2.0 || h <= 2.0 {
        return Ok(false);
    }
    input::fast_cdp_click(browser, x, y, w, h).await?;
    tokio::time::sleep(Duration::from_millis(rand_range(250, 450))).await;

    let verify_js = format!(
        "(() => {{ const el = document.querySelector('[data-igreg-bday=\"{label}\"]'); return el ? (el.innerText || '') : ''; }})()"
    );
    let combo_text = browser.evaluate(&verify_js).await?;
    let lowered = combo_text.as_str().unwrap_or("").to_lowercase();
    let target = option_text.to_lowercase();
    Ok(lowered
        .split_whitespace()
        .any(|token| token == target.as_str()))
}

async fn set_birthday(browser: &Browser, bday: &Birthday) -> u32 {
    let mut ok = 0;
    let month_text = month_name(bday.month);
    let day_text = bday.day.to_string();
    let year_text = bday.year.to_string();
    let items: [(&str, u32, &str); 3] = [
        ("month", bday.month, month_text),
        ("day", bday.day, day_text.as_str()),
        ("year", bday.year, year_text.as_str()),
    ];
    for (label, number, text) in items {
        let done = match set_birthday_select(browser, label, number).await {
            Ok(true) => true,
            _ => select_custom_birthday(browser, label, text)
                .await
                .unwrap_or(false),
        };
        if done {
            ok += 1;
        }
    }
    ok
}

async fn dump_failure_artifacts(browser: &Browser, alias: &str) {
    let safe: String = alias
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let stamp = Local::now().format("%Y%m%d_%H%M%S");
    let _ = std::fs::create_dir_all("logs");
    let png_path = format!("logs/ig_register_fail_{safe}_{stamp}.png");
    if browser.screenshot(&png_path).await.is_ok() {
        println!("[register-ig] Screenshot kegagalan: {png_path}");
    }
    if let Ok(html) = browser
        .evaluate("document.documentElement ? document.documentElement.outerHTML : ''")
        .await
    {
        if let Some(html_str) = html.as_str() {
            let html_path = format!("logs/ig_register_fail_{safe}_{stamp}.html");
            let _ = std::fs::write(&html_path, html_str);
            println!("[register-ig] HTML kegagalan: {html_path}");
        }
    }
}

async fn fetch_otp_for_plan(
    plan: &AccountPlan,
    baseline_uid: u32,
    timeout_secs: u64,
) -> Result<String> {
    let email = plan.gmail.clone();
    let app_password = plan.app_password.clone();
    let alias = plan.alias_email.clone();
    let timeout = Duration::from_secs(timeout_secs);
    let outer_timeout = Duration::from_secs(timeout_secs.saturating_add(25));
    let join_res = tokio::time::timeout(
        outer_timeout,
        spawn_blocking(move || wait_for_otp(&email, &app_password, baseline_uid, &alias, timeout)),
    )
    .await
    .map_err(|_| anyhow!("Waktu tunggu OTP habis (timeout)"))?
    .map_err(|e| anyhow!("Task IMAP gagal: {e}"))?;
    join_res
}

async fn register_one(
    browser: &Browser,
    endpoint: &str,
    cfg: &RegisterConfig,
    plan: &mut AccountPlan,
) -> Result<Option<String>> {
    crate::batch_orchestrator::win_zorder::bring_endpoint_to_front(endpoint).await;
    let _ = browser.bring_to_front().await;
    let baseline_uid = {
        let email = plan.gmail.clone();
        let app_password = plan.app_password.clone();
        tokio::time::timeout(
            Duration::from_secs(45),
            spawn_blocking(move || imap_max_uid(&email, &app_password)),
        )
        .await
        .map_err(|_| anyhow!("Cek koneksi IMAP timeout"))?
        .map_err(|e| anyhow!("Task IMAP gagal: {e}"))??
    };
    println!(
        "[register-ig] IMAP OK untuk {} (UID baseline: {})",
        plan.gmail, baseline_uid
    );

    let _ = browser
        .cdp
        .command("Network.clearBrowserCookies", json!({}))
        .await;
    let _ = browser
        .cdp
        .command(
            "Storage.clearDataForOrigin",
            json!({ "origin": "https://www.instagram.com", "storageTypes": "all" }),
        )
        .await;
    browser
        .navigate(SIGNUP_URL)
        .await
        .context("Gagal membuka halaman signup Instagram")?;
    tokio::time::sleep(Duration::from_millis(rand_range(2200, 4200))).await;

    let started = Instant::now();
    let max_duration = Duration::from_secs(420);
    let mut otp_code: Option<String> = None;
    let mut code_submitted_at: Option<Instant> = None;
    let mut last_submit_click: Option<Instant> = None;
    let mut last_create_click: Option<Instant> = None;
    let mut last_cookie_click: Option<Instant> = None;
    let mut last_birthday_set: Option<Instant> = None;
    let mut last_login_nav: Option<Instant> = None;
    let mut last_hidden_bring: Option<Instant> = None;
    let mut submit_guard_until: Option<Instant> = None;
    let mut username_regen_at: Option<Instant> = None;
    let mut username_regen_count = 0u32;
    let mut alias_regen_at: Option<Instant> = None;
    let mut alias_regen_count = 0u32;
    let mut birthday_fail_count = 0u32;
    let mut birthday_ready = false;
    let mut clean_after_code = 0u32;
    let mut last_state_sig = String::new();
    let mut last_progress = Instant::now();
    let mut page_snippet = String::new();

    loop {
        if started.elapsed() > max_duration {
            bail!(
                "Timeout {} detik pada halaman signup. Cuplikan: {}",
                max_duration.as_secs(),
                page_snippet
            );
        }

        let snap = match snapshot(browser).await {
            Ok(s) => s,
            Err(e) => {
                if started.elapsed() > max_duration {
                    bail!("Gagal membaca halaman signup: {e}");
                }
                tokio::time::sleep(Duration::from_millis(800)).await;
                continue;
            }
        };
        let body = snap.body.to_lowercase();
        page_snippet = body.chars().take(260).collect();

        if snap.hidden {
            if cooldown_ok(last_hidden_bring, Duration::from_millis(700)) {
                last_hidden_bring = Some(Instant::now());
                println!("[register-ig] Jendela Chrome ter-occlusion/minimize, dibawa ke depan...");
                crate::batch_orchestrator::win_zorder::bring_endpoint_to_front(endpoint).await;
                let _ = browser.bring_to_front().await;
            }
            last_progress = Instant::now();
            tokio::time::sleep(Duration::from_millis(350)).await;
            continue;
        }

        if let Some(until) = submit_guard_until {
            if Instant::now() < until {
                last_progress = Instant::now();
                tokio::time::sleep(Duration::from_millis(400)).await;
                continue;
            }
            submit_guard_until = None;
        }

        let has_email = snap.fields.email.is_some();
        let has_full_name = snap.fields.full_name.is_some();
        let has_username = snap.fields.username.is_some();
        let has_password = snap.fields.password.is_some();
        let has_code = snap.fields.code.is_some();
        let has_birthday = snap.birthday.month.is_some()
            || snap.birthday.day.is_some()
            || snap.birthday.year.is_some();

        let sig = format!(
            "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
            snap.url,
            has_email as u8,
            has_full_name as u8,
            has_username as u8,
            has_password as u8,
            has_code as u8,
            has_birthday as u8,
            snap.fields.code.as_ref().map(|r| r.value.len()).unwrap_or(0),
            snap.fields.email.as_ref().map(|r| r.value.len()).unwrap_or(0),
            otp_code.is_some() as u8
        );
        if sig != last_state_sig {
            last_state_sig = sig;
            last_progress = Instant::now();
        }
        if last_progress.elapsed() > Duration::from_secs(150) {
            bail!(
                "Tidak ada progres di halaman signup selama 150 detik. Cuplikan: {}",
                page_snippet
            );
        }

        let url_lower = snap.url.to_lowercase();
        if code_submitted_at.is_some()
            && (url_lower.contains("/accounts/suspended")
                || url_lower.contains("/challenge")
                || body.contains("confirm you're human")
                || body.contains("confirm you are human"))
        {
            return Ok(Some(
                "Akun berhasil dibuat, tetapi Instagram meminta verifikasi manual ('Confirm you're human'). Selesaikan verifikasi saat mau memakai akun ini."
                    .to_string(),
            ));
        }
        if let Some(cue) = match_cue(&body, CHALLENGE_CUES) {
            bail!("Terdeteksi challenge/verifikasi manual ({cue}).");
        }
        if let Some(cue) = match_cue(&body, WRONG_CODE_CUES) {
            bail!("Kode OTP ditolak Instagram ({cue}).");
        }

        let username_taken = match_cue(&body, USERNAME_TAKEN_CUES).is_some();
        if username_taken
            && snap.fields.username.is_some()
            && cooldown_ok(username_regen_at, Duration::from_secs(5))
        {
            if username_regen_count >= 4 {
                bail!("Username terus dianggap tidak tersedia setelah 4 percobaan.");
            }
            username_regen_count += 1;
            username_regen_at = Some(Instant::now());
            plan.username_number += 1;
            plan.username = generate_username(
                cfg.username_prefix.as_deref(),
                &plan.full_name,
                plan.username_number,
                cfg.username_number_pad,
            );
            println!(
                "[register-ig] Username bentrok, mencoba username baru: {}",
                plan.username
            );
            tokio::time::sleep(Duration::from_millis(700)).await;
            continue;
        }

        let email_in_use = match_cue(&body, EMAIL_IN_USE_CUES).is_some();
        if email_in_use
            && snap.fields.email.is_some()
            && cooldown_ok(alias_regen_at, Duration::from_secs(6))
        {
            if alias_regen_count >= 2 {
                bail!("Email alias dianggap sudah dipakai setelah 2 percobaan.");
            }
            alias_regen_count += 1;
            alias_regen_at = Some(Instant::now());
            plan.alias_email = generate_alias(&plan.gmail, &cfg.alias_prefix);
            println!(
                "[register-ig] Email bentrok, mencoba alias baru: {}",
                plan.alias_email
            );
            tokio::time::sleep(Duration::from_millis(700)).await;
            continue;
        }

        if let Some(cue) = match_cue(&body, GENERIC_ERROR_CUES) {
            bail!("Instagram menampilkan error ({cue}).");
        }

        let is_login = snap.url.to_lowercase().contains("/accounts/login")
            || body.contains("forgot password")
            || body.contains("log in to instagram");
        let code_page_text = body.contains("enter the code")
            || body.contains("enter confirmation code")
            || body.contains("enter the confirmation code")
            || body.contains("confirmation code we sent")
            || body.contains("we sent a confirmation code")
            || body.contains("we sent the code")
            || body.contains("we sent an email")
            || body.contains("check your inbox")
            || body.contains("masukkan kode")
            || body.contains("kode yang kami kirim");
        let any_form_fields = has_email || has_full_name || has_username || has_password;
        let any_signup_state = any_form_fields || has_code || has_birthday || code_page_text;

        if !any_signup_state && !is_login {
            let cue = match_cue(&body, SUCCESS_CUES);
            let url_lower = snap.url.to_lowercase();
            let left_signup_url = !url_lower.contains("emailsignup")
                && !url_lower.contains("/accounts/signup")
                && !url_lower.contains("confirm_email");
            if url_lower.contains("/accounts/suspended") || url_lower.contains("/challenge") {
                if code_submitted_at.is_some() {
                    return Ok(Some(
                        "Akun berhasil dibuat, tetapi Instagram meminta verifikasi manual. Selesaikan verifikasi saat mau memakai akun ini."
                            .to_string(),
                    ));
                }
            } else if cue.is_some() || (code_submitted_at.is_some() && left_signup_url) {
                return Ok(None);
            }
            if let Some(submitted) = code_submitted_at {
                if submitted.elapsed() > Duration::from_secs(2) {
                    clean_after_code += 1;
                    if clean_after_code >= 4 {
                        return Ok(None);
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(rand_range(900, 1400))).await;
            continue;
        }

        if let Some(btn) = find_cookie_button(&snap.buttons) {
            if cooldown_ok(last_cookie_click, Duration::from_secs(3)) {
                last_cookie_click = Some(Instant::now());
                let _ = click_button(browser, btn).await;
                tokio::time::sleep(Duration::from_millis(rand_range(900, 1500))).await;
                continue;
            }
        }

        if is_login {
            if let Some(btn) = find_create_account_button(&snap.buttons) {
                if cooldown_ok(last_create_click, Duration::from_secs(3)) {
                    last_create_click = Some(Instant::now());
                    last_progress = Instant::now();
                    let _ = click_button(browser, btn).await;
                    println!("[register-ig] Membuka halaman pendaftaran dari halaman login.");
                    tokio::time::sleep(Duration::from_millis(rand_range(1500, 2600))).await;
                } else {
                    tokio::time::sleep(Duration::from_millis(700)).await;
                }
                continue;
            }
            if cooldown_ok(last_login_nav, Duration::from_secs(8)) {
                last_login_nav = Some(Instant::now());
                let _ = browser.navigate(SIGNUP_URL).await;
                tokio::time::sleep(Duration::from_millis(rand_range(1500, 2400))).await;
            } else {
                tokio::time::sleep(Duration::from_millis(900)).await;
            }
            continue;
        }

        if has_code || code_page_text {
            if otp_code.is_none() {
                println!(
                    "[register-ig] Menunggu email OTP Instagram untuk {} (maks {} detik)...",
                    plan.alias_email, cfg.otp_timeout_secs
                );
                let code = fetch_otp_for_plan(plan, baseline_uid, cfg.otp_timeout_secs)
                    .await
                    .with_context(|| format!("Gagal mengambil OTP untuk {}", plan.alias_email))?;
                println!(
                    "[register-ig] OTP diterima untuk {}: {}",
                    plan.alias_email, code
                );
                otp_code = Some(code);
                last_progress = Instant::now();
            }
            let code_value = otp_code.clone().unwrap_or_default();
            if let Some(rect) = snap.fields.code.as_ref() {
                if rect.value.trim() != code_value {
                    fill_field(browser, "code", &code_value)
                        .await
                        .context("Gagal mengisi kode OTP")?;
                    println!("[register-ig] Field kode OTP diisi.");
                    last_progress = Instant::now();
                    tokio::time::sleep(Duration::from_millis(rand_range(500, 900))).await;
                    continue;
                }
            }
            if let Some(btn) = find_submit_button(&snap.buttons) {
                if cooldown_ok(last_submit_click, Duration::from_secs(4)) {
                    last_submit_click = Some(Instant::now());
                    code_submitted_at = Some(Instant::now());
                    last_progress = Instant::now();
                    if click_button(browser, btn).await.is_ok() {
                        submit_guard_until = Some(Instant::now() + Duration::from_secs(3));
                    }
                    println!("[register-ig] Mengirim kode OTP.");
                    tokio::time::sleep(Duration::from_millis(rand_range(1800, 2800))).await;
                } else {
                    tokio::time::sleep(Duration::from_millis(900)).await;
                }
            } else {
                tokio::time::sleep(Duration::from_millis(1000)).await;
            }
            continue;
        }

        if has_birthday && !any_form_fields {
            if !birthday_ready {
                if cooldown_ok(last_birthday_set, Duration::from_secs(2)) {
                    last_birthday_set = Some(Instant::now());
                    let ok_count = set_birthday(browser, &plan.birthday).await;
                    println!(
                        "[register-ig] Tanggal lahir diisi ({ok_count}/3): {}",
                        plan.birthday.display()
                    );
                    if ok_count >= 3 {
                        birthday_ready = true;
                        birthday_fail_count = 0;
                    } else {
                        birthday_fail_count += 1;
                        if birthday_fail_count >= 3 {
                            bail!("Tidak bisa memilih tanggal lahir pada halaman birthday (opsi tidak dikenali).");
                        }
                    }
                    last_progress = Instant::now();
                    tokio::time::sleep(Duration::from_millis(rand_range(500, 900))).await;
                } else {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
                continue;
            }
            if let Some(btn) = find_submit_button(&snap.buttons) {
                if !btn.disabled && cooldown_ok(last_submit_click, Duration::from_secs(4)) {
                    last_submit_click = Some(Instant::now());
                    last_progress = Instant::now();
                    if click_button(browser, btn).await.is_ok() {
                        submit_guard_until = Some(Instant::now() + Duration::from_secs(3));
                    }
                    tokio::time::sleep(Duration::from_millis(rand_range(1500, 2500))).await;
                    continue;
                }
            }
            tokio::time::sleep(Duration::from_millis(900)).await;
            continue;
        }

        if any_form_fields {
            let candidates: [(&str, Option<&FieldRect>, &str); 4] = [
                ("email", snap.fields.email.as_ref(), plan.alias_email.as_str()),
                ("fullName", snap.fields.full_name.as_ref(), plan.full_name.as_str()),
                ("username", snap.fields.username.as_ref(), plan.username.as_str()),
                ("password", snap.fields.password.as_ref(), plan.password.as_str()),
            ];
            let mut acted = false;
            for (name, rect_opt, desired) in candidates {
                if let Some(rect) = rect_opt {
                    if rect.value.trim() != desired {
                        fill_field(browser, name, desired)
                            .await
                            .with_context(|| format!("Gagal mengisi field {name}"))?;
                        println!("[register-ig] Field {name} diisi.");
                        last_progress = Instant::now();
                        tokio::time::sleep(Duration::from_millis(rand_range(450, 900))).await;
                        acted = true;
                        break;
                    }
                }
            }
            if acted {
                continue;
            }
            if has_birthday && !birthday_ready {
                if cooldown_ok(last_birthday_set, Duration::from_secs(2)) {
                    last_birthday_set = Some(Instant::now());
                    let ok_count = set_birthday(browser, &plan.birthday).await;
                    println!(
                        "[register-ig] Tanggal lahir diisi ({ok_count}/3): {}",
                        plan.birthday.display()
                    );
                    if ok_count >= 3 {
                        birthday_ready = true;
                        birthday_fail_count = 0;
                    } else {
                        birthday_fail_count += 1;
                        if birthday_fail_count >= 3 {
                            bail!("Tidak bisa memilih tanggal lahir pada form pendaftaran (opsi tidak dikenali).");
                        }
                    }
                    last_progress = Instant::now();
                    tokio::time::sleep(Duration::from_millis(rand_range(500, 900))).await;
                } else {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
                continue;
            }
            if let Some(btn) = find_submit_button(&snap.buttons) {
                if !btn.disabled && cooldown_ok(last_submit_click, Duration::from_secs(3)) {
                    last_submit_click = Some(Instant::now());
                    last_progress = Instant::now();
                    if click_button(browser, btn).await.is_ok() {
                        submit_guard_until = Some(Instant::now() + Duration::from_secs(3));
                    }
                    println!("[register-ig] Menekan tombol lanjut pada form pendaftaran.");
                    tokio::time::sleep(Duration::from_millis(rand_range(1600, 2600))).await;
                } else {
                    tokio::time::sleep(Duration::from_millis(900)).await;
                }
            } else {
                tokio::time::sleep(Duration::from_millis(1000)).await;
            }
            continue;
        }

        if let Some(btn) = find_create_account_button(&snap.buttons) {
            if cooldown_ok(last_create_click, Duration::from_secs(3)) {
                last_create_click = Some(Instant::now());
                last_progress = Instant::now();
                let _ = click_button(browser, btn).await;
                tokio::time::sleep(Duration::from_millis(rand_range(1400, 2400))).await;
                continue;
            }
        }

        tokio::time::sleep(Duration::from_millis(rand_range(900, 1500))).await;
    }
}

type ImapSession = imap::Session<native_tls::TlsStream<TcpStream>>;

fn imap_login(email: &str, app_password: &str) -> Result<ImapSession> {
    let addr = (IMAP_HOST, IMAP_PORT)
        .to_socket_addrs()
        .with_context(|| format!("Gagal resolve {IMAP_HOST}"))?
        .next()
        .ok_or_else(|| anyhow!("Alamat {IMAP_HOST} tidak ditemukan"))?;
    let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(12))
        .with_context(|| format!("Gagal konek ke {IMAP_HOST}:{IMAP_PORT}"))?;
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(35)));
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(35)));
    let tls_connector = native_tls::TlsConnector::builder()
        .build()
        .context("Gagal menyiapkan TLS")?;
    let tls_stream = tls_connector
        .connect(IMAP_HOST, tcp)
        .context("TLS handshake IMAP gagal")?;
    let mut client = imap::Client::new(tls_stream);
    client
        .read_greeting()
        .map_err(|e| anyhow!("IMAP greeting error: {e}"))?;
    let password = app_password.replace(' ', "");
    let session = client.login(email, password).map_err(|e| {
        anyhow!(
            "Login IMAP gagal (cek email, App Password 16 karakter, dan IMAP aktif): {}",
            e.0
        )
    })?;
    Ok(session)
}

fn imap_max_uid(email: &str, app_password: &str) -> Result<u32> {
    let mut session = imap_login(email, app_password)?;
    session
        .select("INBOX")
        .context("Gagal membuka INBOX via IMAP")?;
    let uids = session
        .uid_search("ALL")
        .context("Gagal mencari UID di INBOX")?;
    let max_uid = uids.into_iter().max().unwrap_or(0);
    let _ = session.logout();
    Ok(max_uid)
}

fn wait_for_otp(
    email: &str,
    app_password: &str,
    baseline_uid: u32,
    alias: &str,
    timeout: Duration,
) -> Result<String> {
    let deadline = Instant::now() + timeout;
    let mut session = imap_login(email, app_password)?;
    let _ = session.select("INBOX");
    let mut seen: HashSet<u32> = HashSet::new();

    loop {
        let query = format!("UID {}:*", baseline_uid.saturating_add(1));
        match session.uid_search(&query) {
            Ok(uids) => {
                let mut new_uids: Vec<u32> = uids
                    .into_iter()
                    .filter(|uid| *uid > baseline_uid && !seen.contains(uid))
                    .collect();
                new_uids.sort_unstable();
                for uid in new_uids {
                    seen.insert(uid);
                    if let Ok(messages) = session.uid_fetch(uid.to_string(), "(BODY.PEEK[])") {
                        for msg in &messages {
                            if let Some(body) = msg.body() {
                                if let Some(code) = extract_otp_from_raw(body, alias) {
                                    let _ = session.logout();
                                    return Ok(code);
                                }
                            }
                        }
                    }
                }
            }
            Err(_) => {
                if let Ok(mut fresh) = imap_login(email, app_password) {
                    let _ = fresh.select("INBOX");
                    session = fresh;
                }
            }
        }

        if Instant::now() >= deadline {
            let _ = session.logout();
            bail!(
                "OTP tidak ditemukan dalam {} detik untuk {alias}. Pastikan email masuk dan app password benar.",
                timeout.as_secs()
            );
        }
        let _ = session.noop();
        std::thread::sleep(Duration::from_secs(4));
    }
}

fn extract_otp_from_raw(raw: &[u8], alias: &str) -> Option<String> {
    let mail = mailparse::parse_mail(raw).ok()?;
    let mut from = String::new();
    let mut to = String::new();
    let mut subject = String::new();
    for header in &mail.headers {
        let key = header.get_key();
        let value = header.get_value();
        if key.eq_ignore_ascii_case("from") {
            from = value;
        } else if key.eq_ignore_ascii_case("to")
            || key.eq_ignore_ascii_case("delivered-to")
            || key.eq_ignore_ascii_case("x-original-to")
        {
            to.push_str(&value);
            to.push(' ');
        } else if key.eq_ignore_ascii_case("subject") {
            subject = value;
        }
    }
    if !from.to_lowercase().contains("instagram") {
        return None;
    }
    let alias_lower = alias.to_lowercase();
    let to_lower = to.to_lowercase();
    let alias_local = alias_lower.split('@').next().unwrap_or(&alias_lower);
    let alias_in_to = to_lower.contains(alias_local);
    if to_lower.contains('@') && !alias_in_to && to_lower.contains('+') {
        return None;
    }

    let mut text = String::new();
    text.push_str(&subject);
    text.push('\n');
    collect_mail_text(&mail, &mut text);
    extract_otp_code(&text)
}

fn collect_mail_text(part: &mailparse::ParsedMail<'_>, out: &mut String) {
    let mime = part.ctype.mimetype.to_lowercase();
    if part.subparts.is_empty() {
        if mime.starts_with("text/") {
            if let Ok(body) = part.get_body() {
                if mime.contains("html") {
                    out.push_str(&strip_html_tags(&body));
                } else {
                    out.push_str(&body);
                }
                out.push('\n');
            }
        }
        return;
    }
    for sub in &part.subparts {
        collect_mail_text(sub, out);
    }
}

fn strip_html_tags(input: &str) -> String {
    let mut lower = input.to_lowercase();
    for tag in ["style", "script"] {
        let open = format!("<{tag}");
        let close = format!("</{tag}>");
        loop {
            let Some(start) = lower.find(&open) else {
                break;
            };
            let Some(rel_end) = lower[start..].find(&close) else {
                break;
            };
            let end = start + rel_end + close.len();
            lower.replace_range(start..end, " ");
        }
    }
    let mut out = String::with_capacity(lower.len());
    let mut in_tag = false;
    for ch in lower.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&#39;", "'")
        .replace("&quot;", "\"")
}

fn extract_otp_code(text: &str) -> Option<String> {
    static OTP_RE: OnceLock<Regex> = OnceLock::new();
    let re = OTP_RE.get_or_init(|| Regex::new(r"\b(\d{6})\b").expect("valid otp regex"));
    let lower = text.to_lowercase();
    let keywords = [
        "code",
        "kode",
        "confirmation",
        "konfirmasi",
        "verification",
        "verifikasi",
        "otp",
        "verify",
    ];
    let mut fallback: Option<String> = None;
    for m in re.find_iter(&lower) {
        if lower[..m.start()].ends_with('#') {
            continue;
        }
        let code = m.as_str().to_string();
        if fallback.is_none() {
            fallback = Some(code.clone());
        }
        let mut before: String = lower[..m.start()].chars().rev().take(90).collect();
        before = before.chars().rev().collect();
        if keywords.iter().any(|k| before.contains(k)) {
            return Some(code);
        }
    }
    fallback
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alias_uses_plus_tag_and_keeps_domain() {
        let alias = generate_alias("budi.santoso@gmail.com", "ig");
        let (local, domain) = alias.split_once('@').unwrap();
        assert_eq!(domain, "gmail.com");
        assert!(local.starts_with("budi.santoso+ig"));
        assert_eq!(local.len(), "budi.santoso+ig".len() + 6);
        assert_ne!(alias, generate_alias("budi.santoso@gmail.com", "ig"));
    }

    #[test]
    fn alias_strips_existing_plus_tag() {
        let alias = generate_alias("budi+old@gmail.com", "ig");
        let local = alias.split('@').next().unwrap();
        assert!(local.starts_with("budi+ig"));
        assert_eq!(local.matches('+').count(), 1);
    }

    #[test]
    fn password_stays_same_unless_number_placeholder_used() {
        assert_eq!(format_password("Aryafahar499", 1), "Aryafahar499");
        assert_eq!(format_password("Aryafahar499", 7), "Aryafahar499");
        assert_eq!(format_password("Rahasia{n}Kuat", 12), "Rahasia12Kuat");
    }

    #[test]
    fn username_is_instagram_safe() {
        for _ in 0..50 {
            let username = generate_username(None, "Budi Santoso", 1, 2);
            assert!(username.len() <= 30);
            assert!(username
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '_'));
            assert!(!username.ends_with('.'));
            assert!(username.starts_with("budi.santoso"));
        }
        assert_eq!(
            generate_username(Some("hunk_res"), "Budi Santoso", 2, 2),
            "hunk_res02"
        );
        assert_eq!(
            generate_username(Some("hunk_res"), "Budi Santoso", 3, 2),
            "hunk_res03"
        );
        assert_eq!(
            generate_username(Some("hunk_res"), "Budi Santoso", 103, 2),
            "hunk_res103"
        );
    }

    #[test]
    fn birthday_is_valid_date_range() {
        for _ in 0..50 {
            let b = random_birthday();
            assert!((1..=28).contains(&b.day));
            assert!((1..=12).contains(&b.month));
            assert!((1988..=2004).contains(&b.year));
        }
    }

    #[test]
    fn otp_extraction_prefers_code_context() {
        let text = "Order #112233\nYour Instagram confirmation code is 482913.\nDon't share it.";
        assert_eq!(extract_otp_code(text), Some("482913".to_string()));

        let indo = "Hai! Kode konfirmasi Instagram Anda adalah 771204. Jangan bagikan kode ini.";
        assert_eq!(extract_otp_code(indo), Some("771204".to_string()));

        let hex = "color: #000000; background: #123456; border: 0;";
        assert_eq!(extract_otp_code(hex), None);
    }

    #[test]
    fn raw_email_otp_matches_alias_and_sender() {
        let raw = b"From: Instagram <security@mail.instagram.com>\r\nTo: user+igabc123@gmail.com\r\nSubject: Your confirmation code\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nYour Instagram confirmation code is 482913. Don't share it.\r\n";
        assert_eq!(
            extract_otp_from_raw(raw, "user+igabc123@gmail.com"),
            Some("482913".to_string())
        );
        assert_eq!(
            extract_otp_from_raw(raw, "user+igother999@gmail.com"),
            None
        );

        let other_sender = b"From: Someone <someone@example.com>\r\nTo: user+igabc123@gmail.com\r\nSubject: code\r\n\r\nYour code is 123456\r\n";
        assert_eq!(
            extract_otp_from_raw(other_sender, "user+igabc123@gmail.com"),
            None
        );
    }

    #[test]
    fn html_email_strips_style_and_tags() {
        let raw = b"From: Instagram <security@mail.instagram.com>\r\nTo: a+igx@gmail.com\r\nSubject: Code\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<html><head><style>.c{color:#000000}</style></head><body><p>Your confirmation code is <b>654321</b></p></body></html>\r\n";
        assert_eq!(
            extract_otp_from_raw(raw, "a+igx@gmail.com"),
            Some("654321".to_string())
        );
    }

    #[test]
    fn plan_caps_and_preserves_password_sequence() {
        let cfg = RegisterConfig {
            gmails: vec![GmailCredential {
                email: "a@gmail.com".to_string(),
                app_password: "abcd efgh ijkl mnop".to_string(),
            }],
            base_password: "Rahasia".to_string(),
            alias_prefix: "ig".to_string(),
            username_prefix: Some("hunk_res".to_string()),
            username_number_start: 2,
            username_number_pad: 2,
            accounts_per_gmail: 3,
            max_accounts: Some(2),
            password_number_start: 1,
            names: vec!["Budi Santoso".to_string()],
            birthday: None,
            delay_min_secs: 0,
            delay_max_secs: 0,
            otp_timeout_secs: 10,
            local_sheet: LocalSheetConfig::default(),
        };
        let plans = build_plans(&cfg, None, 5).unwrap();
        assert_eq!(plans.len(), 2);
        assert_eq!(plans[0].password, "Rahasia");
        assert_eq!(plans[1].password, "Rahasia");
        assert_eq!(plans[0].username, "hunk_res07");
        assert_eq!(plans[1].username, "hunk_res08");
        assert_eq!(plans[0].full_name, "Budi Santoso");
    }

    #[test]
    fn max_override_can_exceed_accounts_per_gmail_by_reusing_aliases() {
        let cfg = RegisterConfig {
            gmails: vec![GmailCredential {
                email: "a@gmail.com".to_string(),
                app_password: "abcd efgh ijkl mnop".to_string(),
            }],
            base_password: "Aryafahar499".to_string(),
            alias_prefix: "ig".to_string(),
            username_prefix: Some("hunk_res".to_string()),
            username_number_start: 2,
            username_number_pad: 2,
            accounts_per_gmail: 2,
            max_accounts: Some(2),
            password_number_start: 1,
            names: vec!["Budi Santoso".to_string()],
            birthday: None,
            delay_min_secs: 0,
            delay_max_secs: 0,
            otp_timeout_secs: 10,
            local_sheet: LocalSheetConfig::default(),
        };
        let plans = build_plans(&cfg, Some(5), 0).unwrap();
        assert_eq!(plans.len(), 5);
        assert!(plans.iter().all(|p| p.gmail == "a@gmail.com"));
        assert_eq!(plans[0].username, "hunk_res02");
        assert_eq!(plans[4].username, "hunk_res06");
        let aliases: std::collections::HashSet<&str> =
            plans.iter().map(|p| p.alias_email.as_str()).collect();
        assert_eq!(aliases.len(), 5);
    }
}
