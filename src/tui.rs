use chrono::Local;
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

static TUI_ACTIVE: AtomicBool = AtomicBool::new(false);
static FULL_LOG: AtomicBool = AtomicBool::new(false);
static DIRTY: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone)]
pub struct WorkerRow {
    pub batch_id: usize,
    pub worker_id: usize,
    pub replaced_from: Option<usize>,
    pub done: usize,
    pub target: usize,
    pub status: String,
    pub ig_status: String,
    pub last_log: String,
}

struct TuiState {
    cycle: usize,
    web_url: String,
    banner: String,
    // Keyed by worker_id; batch orchestrator refreshes rows when topology or replacements change.
    rows: BTreeMap<usize, WorkerRow>,
    log_file: Option<File>,
}

static STATE: OnceLock<Mutex<TuiState>> = OnceLock::new();

fn state() -> &'static Mutex<TuiState> {
    STATE.get_or_init(|| {
        Mutex::new(TuiState {
            cycle: 1,
            web_url: String::new(),
            banner: "Menyiapkan sistem...".to_string(),
            rows: BTreeMap::new(),
            log_file: None,
        })
    })
}

pub fn is_full_log() -> bool {
    !TUI_ACTIVE.load(Ordering::Relaxed) || FULL_LOG.load(Ordering::Relaxed)
}

#[cfg(windows)]
fn enable_vt_mode() {
    use std::ffi::c_void;
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(nStdHandle: u32) -> *mut c_void;
        fn GetConsoleMode(hConsoleHandle: *mut c_void, lpMode: *mut u32) -> i32;
        fn SetConsoleMode(hConsoleHandle: *mut c_void, dwMode: u32) -> i32;
    }

    unsafe {
        let handle = GetStdHandle(STD_OUTPUT_HANDLE);
        if !handle.is_null() && handle as isize != -1 {
            let mut mode: u32 = 0;
            if GetConsoleMode(handle, &mut mode) != 0 {
                let _ = SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
            }
        }
    }
}

#[cfg(not(windows))]
fn enable_vt_mode() {}

pub fn init(rows: Vec<WorkerRow>, web_url: String, full_log: bool) {
    enable_vt_mode();
    FULL_LOG.store(full_log, Ordering::SeqCst);
    TUI_ACTIVE.store(true, Ordering::SeqCst);

    let _ = std::fs::create_dir_all("logs");
    let log_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open("logs/engine_runtime.log")
        .ok();

    {
        let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
        s.web_url = web_url;
        s.log_file = log_file;
        s.rows.clear();
        for r in rows {
            s.rows.insert(r.worker_id, r);
        }
    }

    if !full_log {
        print!("\x1B[2J\x1B[H");
        let _ = std::io::stdout().flush();
        DIRTY.store(true, Ordering::SeqCst);
    }

    // Read stdin lines so user can press 'l' + Enter to toggle Table <-> Full Log live.
    static STDIN_STARTED: AtomicBool = AtomicBool::new(false);
    if !STDIN_STARTED.swap(true, Ordering::SeqCst) {
        std::thread::spawn(|| {
            let stdin = std::io::stdin();
            for line in stdin.lock().lines().map_while(Result::ok) {
                let cmd = line.trim().to_ascii_lowercase();
                if matches!(cmd.as_str(), "l" | "log" | "t" | "table" | "tabel") {
                    let prev = FULL_LOG.load(Ordering::SeqCst);
                    let next = !prev;
                    FULL_LOG.store(next, Ordering::SeqCst);
                    if next {
                        println!("\n--- MODE FULL LOG AKTIF (ketik 'l' + Enter untuk kembali ke Tabel) ---");
                    } else {
                        print!("\x1B[2J\x1B[H");
                        let _ = std::io::stdout().flush();
                        DIRTY.store(true, Ordering::SeqCst);
                        render_now();
                    }
                }
            }
        });
    }

    static RENDERER_STARTED: AtomicBool = AtomicBool::new(false);
    if !RENDERER_STARTED.swap(true, Ordering::SeqCst) {
        tokio::spawn(async {
            loop {
                tokio::time::sleep(Duration::from_millis(250)).await;
                if TUI_ACTIVE.load(Ordering::Relaxed)
                    && !FULL_LOG.load(Ordering::Relaxed)
                    && DIRTY.swap(false, Ordering::SeqCst)
                {
                    render_now();
                }
            }
        });
    }
}

pub fn sync_rows(rows: Vec<WorkerRow>) {
    let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
    let mut next_map = BTreeMap::new();
    for mut r in rows {
        if let Some(prev) = s.rows.get(&r.worker_id) {
            let is_alert_status = matches!(r.status.as_str(), "CHECKPOINT" | "SUSPENDED" | "RESTRICTED" | "LOGIN" | "NOT FOUND");
            if !is_alert_status && r.ig_status == "-" {
                r.ig_status = prev.ig_status.clone();
            }
            if r.last_log == "-" || (r.status != "OFF" && !is_alert_status && !prev.last_log.is_empty() && prev.last_log != "-") {
                r.last_log = prev.last_log.clone();
            }
            if r.done == 0 && prev.done > 0 {
                r.done = prev.done;
            }
        }
        next_map.insert(r.worker_id, r);
    }
    s.rows = next_map;
    DIRTY.store(true, Ordering::SeqCst);
}

pub fn set_cycle(cycle: usize) {
    let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
    s.cycle = cycle;
    DIRTY.store(true, Ordering::SeqCst);
}

pub fn set_banner(msg: impl Into<String>) {
    let msg = msg.into();
    {
        let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
        s.banner = msg.clone();
        write_log_file(&mut s.log_file, None, &msg);
    }
    if is_full_log() {
        println!("{msg}");
    } else {
        DIRTY.store(true, Ordering::SeqCst);
    }
}

pub fn update_worker(
    worker_id: usize,
    done_target: Option<(usize, usize)>,
    status: Option<&str>,
    ig_status: Option<&str>,
    log_msg: Option<&str>,
) {
    let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
    let row = s.rows.entry(worker_id).or_insert_with(|| WorkerRow {
        batch_id: (worker_id.saturating_sub(1)) / 2 + 1,
        worker_id,
        replaced_from: None,
        done: 0,
        target: 0,
        status: "ACTIVE".into(),
        ig_status: "-".into(),
        last_log: "-".into(),
    });

    if let Some((done, target)) = done_target {
        row.done = done;
        row.target = target;
    }
    if let Some(st) = status {
        row.status = st.to_string();
    }
    if let Some(ig) = ig_status {
        row.ig_status = ig.to_string();
    }
    if let Some(log) = log_msg {
        row.last_log = clean_single_line(log);
    }
    DIRTY.store(true, Ordering::SeqCst);
}

pub fn worker_log(worker_id: usize, msg: impl AsRef<str>) {
    let text = msg.as_ref();
    {
        let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(row) = s.rows.get_mut(&worker_id) {
            row.last_log = clean_single_line(text);
        }
        write_log_file(&mut s.log_file, Some(worker_id), text);
    }
    if is_full_log() {
        println!("[Worker #{worker_id}] {text}");
    } else {
        DIRTY.store(true, Ordering::SeqCst);
    }
}

pub fn batch_log(msg: impl AsRef<str>) {
    let text = msg.as_ref();
    {
        let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
        write_log_file(&mut s.log_file, None, text);
    }
    if is_full_log() {
        println!("{text}");
    }
}

fn write_log_file(file_opt: &mut Option<File>, worker_id: Option<usize>, msg: &str) {
    let Some(ref mut f) = file_opt else { return };
    let ts = Local::now().format("%H:%M:%S");
    let prefix = worker_id.map_or_else(String::new, |id| format!("[W#{id}] "));
    let _ = writeln!(f, "[{ts}] {prefix}{}", clean_single_line(msg));
}

fn clean_single_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn fit_col(s: &str, width: usize) -> String {
    let count = s.chars().count();
    if count <= width {
        format!("{s:<width$}")
    } else if width > 3 {
        let truncated: String = s.chars().take(width - 3).collect();
        format!("{truncated}...")
    } else {
        s.chars().take(width).collect()
    }
}

pub fn render_now() {
    let snapshot = {
        let s = state().lock().unwrap_or_else(|e| e.into_inner());
        (
            s.cycle,
            s.web_url.clone(),
            s.banner.clone(),
            s.rows.values().cloned().collect::<Vec<_>>(),
        )
    };

    let (cycle, web_url, banner, mut rows) = snapshot;
    rows.sort_by_key(|r| (r.batch_id, r.worker_id));

    let alert_items: Vec<String> = rows
        .iter()
        .filter(|r| matches!(r.status.as_str(), "CHECKPOINT" | "SUSPENDED" | "RESTRICTED" | "LOGIN" | "NOT FOUND"))
        .map(|r| format!("W#{} ({} - {})", r.worker_id, r.ig_status, r.status))
        .collect();
    let alert_line = if alert_items.is_empty() {
        "Alert: Semua akun aman".to_string()
    } else {
        format!("ALERT: {}", alert_items.join(" | "))
    };

    let traffic = crate::cdp::traffic_snapshot();
    let sep = "+-------+----------+---------+-----------+--------------+-----------------------+--------------------------------------+";
    let mut out = String::with_capacity(2048);
    out.push_str("\x1B[H");
    out.push_str(&format!(
        "PR.Social Engine | Siklus #{cycle} | Web: {web_url} | Ketik 'l' + Enter: Full Log\x1B[K\n"
    ));
    out.push_str(&format!(
        "Data Sesi: {} (IG: {} | Vid: {} | Img: {} | PR: {})\x1B[K\n",
        crate::cdp::format_bytes(traffic.summary.total_bytes),
        crate::cdp::format_bytes(traffic.summary.ig_bytes),
        crate::cdp::format_bytes(traffic.summary.media_bytes),
        crate::cdp::format_bytes(traffic.summary.image_bytes),
        crate::cdp::format_bytes(traffic.summary.pr_bytes),
    ));
    out.push_str(&format!("Info: {}\x1B[K\n", fit_col(&banner, 108)));
    out.push_str(&format!("{}\x1B[K\n", fit_col(&alert_line, 114)));
    out.push_str(&format!("{sep}\x1B[K\n"));
    out.push_str(&format!(
        "| {} | {} | {} | {} | {} | {} | {} |\x1B[K\n",
        fit_col("Batch", 5),
        fit_col("Worker", 8),
        fit_col("Task", 7),
        fit_col("Data", 9),
        fit_col("Status", 12),
        fit_col("IG", 21),
        fit_col("Log (Aktivitas Worker)", 36),
    ));
    out.push_str(&format!("{sep}\x1B[K\n"));

    for r in rows {
        let batch_col = format!("#{}", r.batch_id);
        let worker_col = match r.replaced_from {
            Some(orig) => format!("W#{}<-{}", r.worker_id, orig),
            None => format!("W#{}", r.worker_id),
        };
        let task_col = if r.target > 0 {
            format!("{}/{}", r.done, r.target)
        } else if r.done > 0 {
            format!("{}", r.done)
        } else {
            "-".to_string()
        };
        let data_bytes = traffic.by_worker.get(&r.worker_id).copied().unwrap_or(0);
        let data_col = if data_bytes > 0 {
            crate::cdp::format_bytes(data_bytes)
        } else {
            "-".to_string()
        };

        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} |\x1B[K\n",
            fit_col(&batch_col, 5),
            fit_col(&worker_col, 8),
            fit_col(&task_col, 7),
            fit_col(&data_col, 9),
            fit_col(&r.status, 12),
            fit_col(&r.ig_status, 21),
            fit_col(&r.last_log, 36),
        ));
    }

    out.push_str(&format!("{sep}\x1B[K\n"));
    out.push_str("Log lengkap otomatis disimpan di: logs/engine_runtime.log | Ctrl+C untuk berhenti\x1B[K\n\x1B[J");

    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(out.as_bytes());
    let _ = stdout.flush();
}
