use crate::browser::Browser;
use crate::social_task::{LoopResult, SafetyBreakDetails, SocialAutomation};
use anyhow::{Context, Result};
use rand::Rng;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct BatchState {
    pub batch_id: usize,
    pub slot_worker_ids: Vec<usize>,
    pub cooldown_until: Option<Instant>,
    pub total_tasks: usize,
    pub runs_completed: usize,
}

// ponytail: 1 worker_id maps 1:1 to port (base_port + id - 1); add a port table only if ports decouple.
pub fn worker_port(base_port: u16, worker_id: usize) -> u16 {
    base_port.saturating_add(worker_id.saturating_sub(1) as u16)
}

pub fn find_chrome_binary() -> Result<std::path::PathBuf> {
    // 1. Check custom environment variable
    if let Ok(custom) = std::env::var("CHROME_PATH") {
        let p = std::path::PathBuf::from(custom);
        if p.exists() {
            return Ok(p);
        }
    }

    // 2. Linux / Container paths (Modal.com, Docker, Ubuntu)
    let linux_candidates = [
        "/usr/bin/google-chrome",
        "/usr/bin/google-chrome-stable",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
        "/snap/bin/chromium",
    ];
    for c in &linux_candidates {
        let p = std::path::Path::new(c);
        if p.exists() {
            return Ok(p.to_path_buf());
        }
    }

    // 3. Windows paths (Google Chrome, Supermium, Brave)
    let program_files = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
    let program_files_x86 = std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| r"C:\Program Files (x86)".into());
    let local_app_data = std::env::var("LOCALAPPDATA").unwrap_or_default();

    let candidates = [
        format!(r"{program_files}\Google\Chrome\Application\chrome.exe"),
        format!(r"{program_files_x86}\Google\Chrome\Application\chrome.exe"),
        format!(r"{local_app_data}\Google\Chrome\Application\chrome.exe"),
        r"C:\Program Files\Google\Chrome\Application\chrome.exe".to_string(),
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe".to_string(),
        format!(r"{program_files}\Supermium\chrome.exe"),
        format!(r"{program_files_x86}\Supermium\chrome.exe"),
        format!(r"{program_files}\BraveSoftware\Brave-Browser\Application\brave.exe"),
    ];

    for c in &candidates {
        let p = std::path::Path::new(c);
        if p.exists() {
            return Ok(p.to_path_buf());
        }
    }

    anyhow::bail!("chrome / chromium binary tidak ditemukan. Silakan set environment variable CHROME_PATH.");
}

pub fn get_worker_profile(worker_id: usize) -> std::path::PathBuf {
    let home = std::env::var("USERPROFILE").unwrap_or_else(|_| std::env::var("HOME").unwrap_or_else(|_| ".".into()));
    if worker_id == 1 {
        std::path::PathBuf::from(home).join(".browser-automation-profile")
    } else {
        std::path::PathBuf::from(home).join(format!(".browser-automation-profile-{worker_id}"))
    }
}

pub mod win_zorder {
    use std::collections::{HashMap, HashSet};
    use std::sync::{Mutex, OnceLock};

    static PORT_PIDS: OnceLock<Mutex<HashMap<u16, u32>>> = OnceLock::new();
    static WORKER_PIDS: OnceLock<Mutex<HashSet<u32>>> = OnceLock::new();

    fn port_pids() -> &'static Mutex<HashMap<u16, u32>> {
        PORT_PIDS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    fn worker_pids() -> &'static Mutex<HashSet<u32>> {
        WORKER_PIDS.get_or_init(|| Mutex::new(HashSet::new()))
    }

    pub fn parse_port(endpoint: &str) -> Option<u16> {
        endpoint
            .trim()
            .trim_end_matches('/')
            .rsplit(':')
            .next()?
            .parse::<u16>()
            .ok()
    }

    pub fn register_worker_pid(port: u16, pid: u32) {
        if let Ok(mut map) = port_pids().lock() {
            if let Some(old_pid) = map.insert(port, pid) {
                if old_pid != pid {
                    if let Ok(mut set) = worker_pids().lock() {
                        set.remove(&old_pid);
                    }
                }
            }
        }
        if let Ok(mut set) = worker_pids().lock() {
            set.insert(pid);
        }
    }

    pub fn unregister_worker_port(port: u16) {
        let removed_pid = port_pids().lock().ok().and_then(|mut map| map.remove(&port));
        if let Some(pid) = removed_pid {
            let still_mapped = port_pids()
                .lock()
                .ok()
                .map_or(false, |map| map.values().any(|&v| v == pid));
            if !still_mapped {
                if let Ok(mut set) = worker_pids().lock() {
                    set.remove(&pid);
                }
            }
        }
    }

    #[cfg(windows)]
    mod imp {
        use super::{is_any_worker_pid, parse_port, port_pids, register_worker_pid};
        use std::ffi::c_void;
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        use std::time::{Duration, Instant};

        type HWND = *mut c_void;
        type BOOL = i32;
        type LPARAM = isize;
        type UINT = u32;
        type DWORD = u32;

        const HWND_BOTTOM: HWND = 1isize as HWND;
        const SWP_NOSIZE: UINT = 0x0001;
        const SWP_NOMOVE: UINT = 0x0002;
        const SWP_NOACTIVATE: UINT = 0x0010;
        const GW_HWNDNEXT: UINT = 2;
        const GW_OWNER: UINT = 4;

        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentThreadId() -> DWORD;
        }

        #[link(name = "user32")]
        extern "system" {
            fn EnumWindows(
                lpEnumFunc: unsafe extern "system" fn(HWND, LPARAM) -> BOOL,
                lParam: LPARAM,
            ) -> BOOL;
            fn GetWindowThreadProcessId(hWnd: HWND, lpdwProcessId: *mut DWORD) -> DWORD;
            fn AttachThreadInput(idAttach: DWORD, idAttachTo: DWORD, fAttach: BOOL) -> BOOL;
            fn IsWindowVisible(hWnd: HWND) -> BOOL;
            fn IsIconic(hWnd: HWND) -> BOOL;
            fn GetWindow(hWnd: HWND, uCmd: UINT) -> HWND;
            fn GetWindowTextLengthW(hWnd: HWND) -> i32;
            fn GetClassNameW(hWnd: HWND, lpClassName: *mut u16, nMaxCount: i32) -> i32;
            fn SetWindowPos(
                hWnd: HWND,
                hWndInsertAfter: HWND,
                x: i32,
                y: i32,
                cx: i32,
                cy: i32,
                uFlags: UINT,
            ) -> BOOL;
            fn GetForegroundWindow() -> HWND;
            fn SetForegroundWindow(hWnd: HWND) -> BOOL;
            fn ShowWindow(hWnd: HWND, nCmdShow: i32) -> BOOL;
        }

        const SW_RESTORE: i32 = 9;

        struct EnumData {
            target_pid: u32,
            handles: Vec<HWND>,
        }

        unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let data = &mut *(lparam as *mut EnumData);
            let mut pid: DWORD = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == data.target_pid
                && IsWindowVisible(hwnd) != 0
                && GetWindow(hwnd, GW_OWNER).is_null()
            {
                data.handles.push(hwnd);
            }
            1
        }

        fn find_visible_windows(target_pid: u32) -> Vec<HWND> {
            let mut data = EnumData {
                target_pid,
                handles: Vec::new(),
            };
            unsafe {
                EnumWindows(enum_cb, &mut data as *mut EnumData as LPARAM);
            }
            data.handles
        }

        fn window_class_name(hwnd: HWND) -> String {
            let mut buf = [0u16; 64];
            let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
            if len > 0 {
                String::from_utf16_lossy(&buf[..len as usize])
            } else {
                String::new()
            }
        }

        /// Returns true if a non-worker visible titled window is sitting below `hwnd`,
        /// meaning `hwnd` moved above the user's open windows.
        fn is_above_non_worker_window(hwnd: HWND) -> bool {
            let mut next = unsafe { GetWindow(hwnd, GW_HWNDNEXT) };
            while !next.is_null() {
                unsafe {
                    if IsWindowVisible(next) != 0
                        && IsIconic(next) == 0
                        && GetWindow(next, GW_OWNER).is_null()
                        && GetWindowTextLengthW(next) > 0
                    {
                        let mut next_pid: DWORD = 0;
                        GetWindowThreadProcessId(next, &mut next_pid);
                        if !is_any_worker_pid(next_pid) {
                            let cls = window_class_name(next);
                            if cls != "Progman" && cls != "WorkerW" {
                                return true;
                            }
                        }
                    }
                    next = GetWindow(next, GW_HWNDNEXT);
                }
            }
            false
        }

        fn push_pid_windows_to_bottom(target_pid: u32, restore_fg_raw: isize, force: bool) -> bool {
            let handles = find_visible_windows(target_pid);
            if handles.is_empty() {
                return false;
            }

            let fg = unsafe { GetForegroundWindow() };
            let mut pushed = false;

            for hwnd in &handles {
                if force || *hwnd == fg || is_above_non_worker_window(*hwnd) {
                    unsafe {
                        SetWindowPos(
                            *hwnd,
                            HWND_BOTTOM,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                    pushed = true;
                }
            }

            if pushed && restore_fg_raw != 0 {
                let fg_after = unsafe { GetForegroundWindow() };
                if handles.contains(&fg_after) || handles.contains(&fg) {
                    let prev_hwnd = restore_fg_raw as HWND;
                    unsafe {
                        if IsWindowVisible(prev_hwnd) != 0 && IsIconic(prev_hwnd) == 0 {
                            let cur_tid = GetCurrentThreadId();
                            let fg_tid = if !fg_after.is_null() {
                                GetWindowThreadProcessId(fg_after, std::ptr::null_mut())
                            } else {
                                0
                            };
                            if fg_tid != 0 && fg_tid != cur_tid {
                                AttachThreadInput(cur_tid, fg_tid, 1);
                                SetForegroundWindow(prev_hwnd);
                                AttachThreadInput(cur_tid, fg_tid, 0);
                            } else {
                                SetForegroundWindow(prev_hwnd);
                            }
                        }
                    }
                }
            }

            true
        }

        pub fn current_foreground_raw() -> isize {
            unsafe { GetForegroundWindow() as isize }
        }

        pub fn bring_endpoint_to_front_now(endpoint: &str) {
            let Some(port) = parse_port(endpoint) else {
                return;
            };
            let pid = port_pids().lock().ok().and_then(|m| m.get(&port).copied());
            let Some(pid) = pid else {
                return;
            };
            let handles = find_visible_windows(pid);
            if handles.is_empty() {
                return;
            }
            let fg = unsafe { GetForegroundWindow() };
            let cur_tid = unsafe { GetCurrentThreadId() };
            let fg_tid = if !fg.is_null() {
                unsafe { GetWindowThreadProcessId(fg, std::ptr::null_mut()) }
            } else {
                0
            };
            if fg_tid != 0 && fg_tid != cur_tid {
                unsafe { AttachThreadInput(cur_tid, fg_tid, 1) };
            }
            for hwnd in handles {
                unsafe {
                    if IsIconic(hwnd) != 0 {
                        ShowWindow(hwnd, SW_RESTORE);
                    }
                    SetForegroundWindow(hwnd);
                }
            }
            if fg_tid != 0 && fg_tid != cur_tid {
                unsafe { AttachThreadInput(cur_tid, fg_tid, 0) };
            }
        }

        pub async fn bring_endpoint_to_front(endpoint: &str) {
            ensure_endpoint_pid(endpoint).await;
            bring_endpoint_to_front_now(endpoint);
        }

        fn resolve_non_worker_foreground_raw() -> isize {
            let fg = unsafe { GetForegroundWindow() };
            if fg.is_null() || unsafe { IsWindowVisible(fg) } == 0 {
                return 0;
            }
            let mut pid: DWORD = 0;
            unsafe {
                GetWindowThreadProcessId(fg, &mut pid);
            }
            if is_any_worker_pid(pid) {
                0
            } else {
                fg as isize
            }
        }

        /// Menempatkan jendela proses Chrome worker ke lapisan paling belakang (HWND_BOTTOM)
        /// tanpa mencuri fokus dari aplikasi yang sedang dikerjakan user.
        pub fn spawn_send_to_back_watcher(target_pid: u32, prev_fg_raw: isize) {
            std::thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(8);
                let mut pushed_once = false;
                let mut settle_checks = 0u8;

                while Instant::now() < deadline {
                    if push_pid_windows_to_bottom(target_pid, prev_fg_raw, !pushed_once) {
                        pushed_once = true;
                        settle_checks += 1;
                        // Pantau ~2 detik setelah jendela muncul jika Chrome mencoba mengambil fokus lagi saat memuat tab
                        if settle_checks >= 25 {
                            break;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(80));
                }
            });
        }

        pub async fn ensure_endpoint_pid(endpoint: &str) {
            let Some(port) = parse_port(endpoint) else {
                return;
            };
            if let Ok(map) = port_pids().lock() {
                if let Some(&pid) = map.get(&port) {
                    if !find_visible_windows(pid).is_empty() {
                        return;
                    }
                }
            }

            let found_pid = tokio::task::spawn_blocking(move || {
                let ps_cmd = format!(
                    "Get-CimInstance Win32_Process -Filter \"Name='chrome.exe' OR Name='brave.exe' OR Name='chromium.exe' OR Name='msedge.exe'\" -ErrorAction SilentlyContinue | Where-Object {{ $_.CommandLine -like '*remote-debugging-port={port}*' -and $_.CommandLine -notlike '*--type=*' }} | Select-Object -First 1 -ExpandProperty ProcessId"
                );
                let out = std::process::Command::new("powershell")
                    .args(["-NoProfile", "-Command", &ps_cmd])
                    .output()
                    .ok()?;
                let text = String::from_utf8_lossy(&out.stdout);
                text.trim().parse::<u32>().ok()
            })
            .await
            .ok()
            .flatten();

            if let Some(pid) = found_pid {
                register_worker_pid(port, pid);
                let restore_fg = resolve_non_worker_foreground_raw();
                push_pid_windows_to_bottom(pid, restore_fg, true);
            }
        }

        pub struct BackgroundTabSwitchGuard {
            done: Arc<AtomicBool>,
        }

        impl BackgroundTabSwitchGuard {
            pub fn finish(self) {
                self.done.store(true, Ordering::Release);
            }
        }

        impl Drop for BackgroundTabSwitchGuard {
            fn drop(&mut self) {
                self.done.store(true, Ordering::Release);
            }
        }

        /// Pastikan window worker untuk endpoint tetap berada di bawah window non-worker yang terbuka.
        pub fn ensure_below_non_worker(endpoint: &str) {
            let Some(port) = parse_port(endpoint) else {
                return;
            };
            let target_pid = port_pids().lock().ok().and_then(|m| m.get(&port).copied());
            let Some(pid) = target_pid else {
                return;
            };
            let restore_fg = resolve_non_worker_foreground_raw();
            let _ = push_pid_windows_to_bottom(pid, restore_fg, false);
        }

        /// Guard singkat saat CDP Page.bringToFront dipanggil dalam background_mode:
        /// mengaktifkan tab di dalam Chrome secara nyata, sekaligus langsung menahan
        /// jendela Chrome tetap di HWND_BOTTOM tanpa mencuri fokus window user.
        pub fn begin_background_tab_switch(endpoint: &str) -> BackgroundTabSwitchGuard {
            let done = Arc::new(AtomicBool::new(false));
            let Some(port) = parse_port(endpoint) else {
                done.store(true, Ordering::Release);
                return BackgroundTabSwitchGuard { done };
            };
            let target_pid = port_pids().lock().ok().and_then(|m| m.get(&port).copied());
            let Some(pid) = target_pid else {
                done.store(true, Ordering::Release);
                return BackgroundTabSwitchGuard { done };
            };

            let restore_fg = resolve_non_worker_foreground_raw();
            let done_thread = Arc::clone(&done);

            std::thread::spawn(move || {
                let max_wait = Instant::now() + Duration::from_millis(4000);
                let mut settle_deadline: Option<Instant> = None;

                while Instant::now() < max_wait {
                    let is_done = done_thread.load(Ordering::Acquire);
                    let _ = push_pid_windows_to_bottom(pid, restore_fg, is_done);

                    if is_done {
                        let until = *settle_deadline.get_or_insert_with(|| Instant::now() + Duration::from_millis(180));
                        if Instant::now() >= until {
                            break;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(4));
                }
            });

            BackgroundTabSwitchGuard { done }
        }
    }

    fn is_any_worker_pid(pid: u32) -> bool {
        worker_pids()
            .lock()
            .ok()
            .map_or(false, |set| set.contains(&pid))
    }

    #[cfg(not(windows))]
    mod imp {
        pub struct BackgroundTabSwitchGuard;
        impl BackgroundTabSwitchGuard {
            pub fn finish(self) {}
        }
        pub fn current_foreground_raw() -> isize { 0 }
        pub fn spawn_send_to_back_watcher(_target_pid: u32, _prev_fg_raw: isize) {}
        pub async fn ensure_endpoint_pid(_endpoint: &str) {}
        pub fn bring_endpoint_to_front_now(_endpoint: &str) {}
        pub async fn bring_endpoint_to_front(_endpoint: &str) {}
        pub fn ensure_below_non_worker(_endpoint: &str) {}
        pub fn begin_background_tab_switch(_endpoint: &str) -> BackgroundTabSwitchGuard {
            BackgroundTabSwitchGuard
        }
    }

    #[allow(unused_imports)]
    pub use imp::{
        begin_background_tab_switch, bring_endpoint_to_front, current_foreground_raw,
        ensure_below_non_worker, ensure_endpoint_pid, spawn_send_to_back_watcher,
        BackgroundTabSwitchGuard,
    };
}

pub fn build_chrome_launch_args(
    worker_id: usize,
    port: u16,
    slot_idx: usize,
    total_workers_in_batch: usize,
    machine: &crate::machine_profile::MachineIdentity,
    proxy_server: Option<&str>,
) -> Vec<String> {
    let profile = get_worker_profile(worker_id);

    // Dynamic grid layout: tiles up to 8 windows neatly on screen
    let (x, y, w, h) = if total_workers_in_batch <= 2 {
        if slot_idx % 2 == 0 {
            (0, 0, 765, 820)
        } else {
            (770, 0, 765, 820)
        }
    } else if total_workers_in_batch <= 4 {
        match slot_idx {
            0 => (0, 0, 765, 430),
            1 => (770, 0, 765, 430),
            2 => (0, 440, 765, 430),
            _ => (770, 440, 765, 430),
        }
    } else {
        // 5..8 workers: 4 columns x 2 rows grid
        let col = (slot_idx % 4) as i32;
        let row = ((slot_idx / 4) % 2) as i32;
        (col * 480, row * 440, 475, 430)
    };

    let cache_dir = std::env::current_dir()
        .unwrap_or_else(|_| std::path::PathBuf::from("."))
        .join(".chrome-cache")
        .join(format!("worker-{worker_id}"));

    let mut args = vec![
        format!("--remote-debugging-port={port}"),
        "--remote-debugging-address=127.0.0.1".into(),
        format!("--user-data-dir={}", profile.display()),
        format!("--disk-cache-dir={}", cache_dir.display()),
        format!("--window-position={x},{y}"),
        format!("--window-size={w},{h}"),
        "--disable-features=IsolateOrigins,site-per-process".into(),
        "--disable-infobars".into(),
        "--disable-background-timer-throttling".into(),
        "--disable-backgrounding-occluded-windows".into(),
        "--disable-renderer-backgrounding".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--js-flags=--max-old-space-size=512".into(),
        "--disk-cache-size=209715200".into(),
        "--media-cache-size=20971520".into(),
        "--autoplay-policy=document-user-activation-required".into(),
        "--disable-extensions".into(),
        "--disable-component-update".into(),
        "--disable-sync".into(),
        "--disable-default-apps".into(),
        "--mute-audio".into(),
        "--renderer-process-limit=2".into(),
        "--disable-speech-api".into(),
        "--disable-breakpad".into(),
        "--disable-domain-reliability".into(),
    ];

    if let Some(proxy) = proxy_server {
        if !proxy.is_empty() {
            args.push(format!("--proxy-server={proxy}"));
            // Prevent real public/LAN IP leaks via WebRTC when running through a proxy
            args.push("--force-webrtc-ip-handling-policy=disable_non_proxied_udp".into());
        }
    }

    if let Some(ref locale) = machine.locale {
        if !locale.trim().is_empty() {
            args.push(format!("--lang={}", locale.trim()));
        }
    }

    #[cfg(not(windows))]
    args.push("--disable-gpu".into());

    args.push("https://www.instagram.com/accounts/edit/".into());
    args.push("https://www.pr.social/tasks".into());
    args
}

pub fn launch_worker_chrome(
    chrome_path: &std::path::Path,
    worker_id: usize,
    port: u16,
    slot_idx: usize,
    total_workers_in_batch: usize,
    background: bool,
    machine: &crate::machine_profile::MachineIdentity,
    proxy_server: Option<&str>,
) -> Result<()> {
    let args = build_chrome_launch_args(
        worker_id,
        port,
        slot_idx,
        total_workers_in_batch,
        machine,
        proxy_server,
    );

    #[cfg(windows)]
    let prev_fg_raw = if background {
        win_zorder::current_foreground_raw()
    } else {
        0
    };

    ensure_ig_images_blocked_in_profile(&get_worker_profile(worker_id));
    let cache_dir = std::env::current_dir()
        .unwrap_or_else(|_| std::path::PathBuf::from("."))
        .join(".chrome-cache")
        .join(format!("worker-{worker_id}"));
    let _ = std::fs::create_dir_all(&cache_dir);

    let child = std::process::Command::new(chrome_path)
        .args(&args)
        .spawn()
        .with_context(|| format!("Gagal meluncurkan Chrome Worker #{worker_id} pada port {port}"))?;

    win_zorder::register_worker_pid(port, child.id());

    #[cfg(windows)]
    if background {
        win_zorder::spawn_send_to_back_watcher(child.id(), prev_fg_raw);
    }

    #[cfg(not(windows))]
    let _ = background;

    Ok(())
}

pub async fn launch_worker_chrome_with_env(
    chrome_path: &std::path::Path,
    worker_id: usize,
    batch_id: usize,
    port: u16,
    slot_idx: usize,
    total_workers_in_batch: usize,
    background: bool,
) -> Result<()> {
    match crate::machine_profile::resolve_worker_environment(worker_id, batch_id) {
        Ok(env) => {
            let proxy_label = env
                .proxy
                .as_ref()
                .map(|p| p.masked_display())
                .unwrap_or_else(|| "Direct IP".to_string());
            let proxy_arg = match env.proxy.as_ref() {
                Some(spec) => match crate::machine_profile::prepare_chrome_proxy_server(spec).await {
                    Ok(s) => Some(s),
                    Err(e) => {
                        crate::tui::worker_log(worker_id, format!("Gagal siapkan proxy ({proxy_label}): {e:#}"));
                        None
                    }
                },
                None => None,
            };
            crate::tui::worker_log(
                worker_id,
                format!(
                    "Profil Mesin #{} ({}c/{}GB, {}x{}) | Proxy: {}",
                    env.machine.machine_id,
                    env.machine.cores,
                    env.machine.memory_gb,
                    env.machine.screen_width,
                    env.machine.screen_height,
                    proxy_label
                ),
            );
            launch_worker_chrome(
                chrome_path,
                worker_id,
                port,
                slot_idx,
                total_workers_in_batch,
                background,
                &env.machine,
                proxy_arg.as_deref(),
            )
        }
        Err(e) => {
            crate::tui::worker_log(worker_id, format!("Konfigurasi proxy/mesin tidak valid: {e:#}"));
            let fallback_machine = crate::machine_profile::build_machine_identity(batch_id, None, None);
            launch_worker_chrome(
                chrome_path,
                worker_id,
                port,
                slot_idx,
                total_workers_in_batch,
                background,
                &fallback_machine,
                None,
            )
        }
    }
}

pub async fn wait_for_endpoint_ready(endpoint: &str, timeout_secs: u64) -> bool {
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    while Instant::now() < deadline {
        if let Ok((_base, targets)) = Browser::fetch_targets(endpoint).await {
            let has_page = targets.iter().any(|t| t.get("type").and_then(|v| v.as_str()) == Some("page"));
            if has_page {
                return true;
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    false
}

pub async fn inject_session_if_available(worker_id: usize, endpoint: &str) -> Result<()> {
    let candidate_paths = [
        format!("/root/persistent_profiles/session_worker_{worker_id}.json"),
        format!("modal_deploy/session_worker_{worker_id}.json"),
        format!("session_worker_{worker_id}.json"),
    ];

    let session_path = candidate_paths.iter().find(|p| std::path::Path::new(p).exists());
    let Some(path) = session_path else {
        return Ok(());
    };

    crate::tui::worker_log(worker_id, format!("Menyuntikkan session cloud ({path})..."));

    let content = match tokio::fs::read_to_string(path).await {
        Ok(c) => c,
        Err(e) => {
            crate::tui::worker_log(worker_id, format!("Gagal membaca session: {e}"));
            return Ok(());
        }
    };

    let session_json: serde_json::Value = match serde_json::from_str(&content) {
        Ok(j) => j,
        Err(e) => {
            crate::tui::worker_log(worker_id, format!("Gagal parse session JSON: {e}"));
            return Ok(());
        }
    };

    if let Ok(browser) = Browser::connect(endpoint, None).await {
        let _ = browser.cdp.command("Network.enable", serde_json::json!({})).await;

        if let Some(cookies) = session_json.get("cookies").and_then(serde_json::Value::as_array) {
            if !cookies.is_empty() {
                let _ = browser.cdp.command(
                    "Network.setCookies",
                    serde_json::json!({ "cookies": cookies }),
                ).await;
                crate::tui::worker_log(worker_id, format!("Berhasil menyuntikkan {} cookies", cookies.len()));
            }
        }

        if let Some(ls) = session_json.get("local_storage").and_then(serde_json::Value::as_object) {
            if !ls.is_empty() {
                let mut js_stmts = String::new();
                for (k, v) in ls {
                    if let Some(v_str) = v.as_str() {
                        js_stmts.push_str(&format!(
                            "window.localStorage.setItem({}, {});",
                            serde_json::to_string(k).unwrap_or_default(),
                            serde_json::to_string(v_str).unwrap_or_default()
                        ));
                    }
                }
                if !js_stmts.is_empty() {
                    let _ = browser.evaluate(&js_stmts).await;
                    crate::tui::worker_log(worker_id, "Berhasil menyuntikkan localStorage token");
                }
            }
        }

        let _ = browser.navigate("https://www.pr.social/tasks").await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
    }

    Ok(())
}

pub async fn close_chrome_at_port(port: u16) {
    win_zorder::unregister_worker_port(port);

    // 1. Tutup elegan via CDP Browser.close
    let client = reqwest::Client::builder().timeout(Duration::from_millis(1500)).build();
    if let Ok(client) = client {
        let version_url = format!("http://127.0.0.1:{port}/json/version");
        if let Ok(res) = client.get(&version_url).send().await {
            if let Ok(json) = res.json::<serde_json::Value>().await {
                if let Some(ws_url) = json.get("webSocketDebuggerUrl").and_then(|v| v.as_str()) {
                    if let Ok(cdp) = crate::cdp::CdpClient::connect(ws_url).await {
                        let _ = cdp.command("Browser.close", serde_json::json!({})).await;
                        tokio::time::sleep(Duration::from_millis(800)).await;
                    }
                }
            }
        }
    }

    // 2. Fallback jika masih aktif di Windows
    #[cfg(windows)]
    {
        let check_url = format!("http://127.0.0.1:{port}/json/version");
        let still_alive = reqwest::Client::builder()
            .timeout(Duration::from_millis(500))
            .build()
            .ok()
            .map(|c| c.get(&check_url).send());

        let is_running = if let Some(req) = still_alive {
            req.await.is_ok()
        } else {
            false
        };

        if is_running {
            let _ = std::process::Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-Command",
                    &format!(
                        "Get-Process chrome -ErrorAction SilentlyContinue | Where-Object {{ $_.CommandLine -like '*remote-debugging-port={port}*' }} | Stop-Process -Force -ErrorAction SilentlyContinue"
                    ),
                ])
                .output();
        }
    }

    // 3. Fallback jika masih aktif di Linux / Unix
    #[cfg(unix)]
    {
        let _ = std::process::Command::new("pkill")
            .args(["-9", "-f", &format!("remote-debugging-port={port}")])
            .output();
    }
}

fn alert_status_label(alert_type: &str) -> &'static str {
    match crate::server::alert_status_key(alert_type) {
        "suspended" => "SUSPENDED",
        "restricted" => "RESTRICTED",
        "login_required" => "LOGIN",
        "not_found" => "NOT FOUND",
        _ => "CHECKPOINT",
    }
}

async fn build_tui_rows(
    batches: &[BatchState],
    replacements: &std::collections::BTreeMap<usize, usize>,
    active_alerts: &[crate::server::VerificationAlert],
    tasks_per_worker: usize,
) -> Vec<crate::tui::WorkerRow> {
    let mut rows = Vec::new();
    for b in batches {
        for &slot in &b.slot_worker_ids {
            let mapped = *replacements.get(&slot).unwrap_or(&slot);
            if mapped == 0 {
                rows.push(crate::tui::WorkerRow {
                    batch_id: b.batch_id,
                    worker_id: slot,
                    replaced_from: None,
                    done: 0,
                    target: tasks_per_worker,
                    status: "OFF".into(),
                    ig_status: "-".into(),
                    last_log: "Dimatikan user".into(),
                });
            } else {
                let cached_user = crate::server::get_cached_account(mapped).await;
                let replaced_from = if mapped != slot { Some(slot) } else { None };
                let active_alert = active_alerts.iter().find(|a| !a.resolved && a.worker_id == mapped);

                let (status, ig_name, last_log) = if let Some(alert) = active_alert {
                    let st = alert_status_label(&alert.alert_type);
                    let ig = match &cached_user {
                        Some(u) => format!("@{u} ({st})"),
                        None => st.into(),
                    };
                    (st.into(), ig, alert.message.clone())
                } else {
                    let ig = cached_user
                        .map(|u| format!("@{u}"))
                        .unwrap_or_else(|| "-".into());
                    let (st, log) = match b.cooldown_until {
                        Some(d) if d > Instant::now() => {
                            let rem = (d - Instant::now()).as_secs();
                            (format!("BREAK {}m", (rem + 59) / 60), "Menunggu cooldown batch".into())
                        }
                        _ => ("IDLE".into(), "Menunggu giliran batch".into()),
                    };
                    (st, ig, log)
                };

                rows.push(crate::tui::WorkerRow {
                    batch_id: b.batch_id,
                    worker_id: mapped,
                    replaced_from,
                    done: 0,
                    target: tasks_per_worker,
                    status,
                    ig_status: ig_name,
                    last_log,
                });
            }
        }
    }
    rows
}

pub async fn run_batch_system(
    base_port: u16,
    num_batches: usize,
    active_batches: Option<String>,
    workers_per_batch: usize,
    tasks_per_worker: usize,
    max_cycles: Option<usize>,
    min_break_jitter: u64,
    max_break_jitter: u64,
    auto_manage_browser: bool,
    background_mode: bool,
    full_log: bool,
) -> Result<()> {
    let batch_ids: Vec<usize> = if let Some(ref ab) = active_batches {
        let parsed: Vec<usize> = ab
            .split(',')
            .filter_map(|s| s.trim().parse::<usize>().ok())
            .filter(|&id| id >= 1)
            .collect();
        if parsed.is_empty() {
            (1..=num_batches).collect()
        } else {
            parsed
        }
    } else {
        (1..=num_batches).collect()
    };

    let local_ip = crate::server::get_local_ip().unwrap_or_else(|| "127.0.0.1".into());
    if full_log {
        println!("================================================================================");
        println!("   PR.SOCIAL BATCH ROTATION ENGINE - ON-DEMAND AUTO-MANAGE");
        println!("================================================================================");
        println!("Konfigurasi Sistem:");
        println!("- Daftar Batch Aktif    : {:?}", batch_ids);
        println!("- Worker per Batch       : {}", workers_per_batch);
        println!("- Target Task per Worker : {} task", tasks_per_worker);
        println!("- Total per Batch        : {} task", workers_per_batch * tasks_per_worker);
        println!("- Manajemen Browser      : {}", if auto_manage_browser { "Auto Open-Close (Hemat RAM)" } else { "Tetap Standby" });
        println!("- Posisi Jendela         : {}", if background_mode { "Background (Window paling belakang)" } else { "Foreground" });
        println!("- Web Monitor (Lokal PC) : http://localhost:8888");
        println!("- Web Monitor (WiFi/HP)  : http://{local_ip}:8888");
        println!("--------------------------------------------------------------------------------");
    }

    crate::server::set_batch_topology(num_batches, workers_per_batch, base_port);
    crate::server::set_active_batches(&batch_ids);

    tokio::spawn(async {
        if let Err(e) = crate::server::run_server("0.0.0.0".to_string(), 8888).await {
            crate::tui::batch_log(format!("Gagal menjalankan Web Server: {e:#}"));
        }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;

    let mut batches: Vec<BatchState> = batch_ids
        .iter()
        .map(|&b_idx| {
            let slot_worker_ids: Vec<usize> = (0..workers_per_batch)
                .map(|w| (b_idx - 1) * workers_per_batch + w + 1)
                .collect();
            BatchState {
                batch_id: b_idx,
                slot_worker_ids,
                cooldown_until: None,
                total_tasks: 0,
                runs_completed: 0,
            }
        })
        .collect();

    let initial_replacements = crate::server::load_replacements().await;
    if full_log {
        for b in &batches {
            let mapped: Vec<String> = b.slot_worker_ids.iter().map(|&slot| {
                let wid = *initial_replacements.get(&slot).unwrap_or(&slot);
                if wid == 0 {
                    format!("Slot#{slot}:OFF")
                } else {
                    let port = worker_port(base_port, wid);
                    if wid != slot {
                        format!("W#{wid}<-#{slot}:{port}")
                    } else {
                        format!("W#{wid}:{port}")
                    }
                }
            }).collect();
            println!("  [Batch #{}] Worker & Port: {:?}", b.batch_id, mapped);
        }
        println!("================================================================================\n");
    }

    let initial_alerts = crate::server::load_alerts().await;
    let init_rows = build_tui_rows(&batches, &initial_replacements, &initial_alerts, tasks_per_worker).await;
    crate::tui::init(init_rows, format!("http://{local_ip}:8888"), full_log);

    let chrome_path = if auto_manage_browser {
        Some(find_chrome_binary()?)
    } else {
        None
    };

    let mut current_cycle = 1;
    let mut paused_in_session: std::collections::HashSet<usize> = initial_alerts
        .iter()
        .filter(|a| !a.resolved && crate::server::alert_status_key(&a.alert_type) == "restricted")
        .map(|a| a.worker_id)
        .collect();
    let mut checkpoint_recheck_at: std::collections::HashMap<usize, Instant> = std::collections::HashMap::new();
    let probe_client = reqwest::Client::builder()
        .timeout(Duration::from_millis(600))
        .build()
        .unwrap_or_default();

    loop {
        if let Some(max) = max_cycles {
            if current_cycle > max {
                crate::tui::set_banner(format!("Semua siklus batch ({max}) telah selesai!"));
                break;
            }
        }

        crate::tui::set_cycle(current_cycle);
        crate::tui::set_banner(format!("Memulai siklus rotasi ke-{current_cycle}"));

        let mut active_batches_run = 0;

        for b_idx in 0..batches.len() {
            let bid = batches[b_idx].batch_id;

            let replacements = crate::server::load_replacements().await;
            let pre_alerts = crate::server::load_alerts().await;
            let sync = build_tui_rows(&batches, &replacements, &pre_alerts, tasks_per_worker).await;
            crate::tui::sync_rows(sync);

            let active_preview: Vec<(usize, u16)> = batches[b_idx]
                .slot_worker_ids
                .iter()
                .filter_map(|&slot_wid| {
                    let wid = *replacements.get(&slot_wid).unwrap_or(&slot_wid);
                    if wid == 0 { None } else { Some((wid, worker_port(base_port, wid))) }
                })
                .collect();

            if active_preview.is_empty() {
                crate::tui::set_banner(format!("Batch #{bid} dilewati (semua worker dimatikan)"));
                continue;
            }

            // 1. Periksa apakah batch ini masih dalam cooldown safety break dari siklus sebelumnya
            if let Some(deadline) = batches[b_idx].cooldown_until {
                if crate::server::check_and_clear_cooldown_reset(bid) {
                    crate::tui::set_banner(format!("Batch #{bid} auto-resume setelah verifikasi/ganti worker"));
                    batches[b_idx].cooldown_until = None;
                } else {
                    let now = Instant::now();
                    if now < deadline {
                        let remaining = (deadline - now).as_secs();

                        let other_ready = batches.iter().enumerate().any(|(idx, other)| {
                            if idx == b_idx {
                                return false;
                            }
                            let has_enabled = other.slot_worker_ids.iter().any(|&s| *replacements.get(&s).unwrap_or(&s) > 0);
                            if !has_enabled {
                                return false;
                            }
                            match other.cooldown_until {
                                None => true,
                                Some(d) => Instant::now() >= d,
                            }
                        });

                        if remaining > 15 && other_ready {
                            crate::tui::set_banner(format!("Smart Skip Batch #{bid} (sisa cooldown {:.1}m)", remaining as f64 / 60.0));
                            continue;
                        } else {
                            let mut shortest_bid = bid;
                            let mut shortest_remaining = remaining;

                            if remaining > 15 {
                                for other in &batches {
                                    let has_enabled = other.slot_worker_ids.iter().any(|&s| *replacements.get(&s).unwrap_or(&s) > 0);
                                    if !has_enabled {
                                        continue;
                                    }
                                    if let Some(other_deadline) = other.cooldown_until {
                                        let rem = if other_deadline > Instant::now() {
                                            (other_deadline - Instant::now()).as_secs()
                                        } else {
                                            0
                                        };
                                        if rem < shortest_remaining {
                                            shortest_remaining = rem;
                                            shortest_bid = other.batch_id;
                                        }
                                    }
                                }
                            }

                            if shortest_bid != bid && shortest_remaining < remaining {
                                crate::tui::set_banner(format!("Smart Skip Batch #{bid}, Batch #{shortest_bid} lebih cepat siap"));
                                continue;
                            }

                            let wait_wids: Vec<usize> = active_preview
                                .iter()
                                .filter(|&&(w, _)| !paused_in_session.contains(&w))
                                .map(|&(w, _)| w)
                                .collect();
                            let msg = if remaining <= 15 {
                                format!("Menunggu sisa break Batch #{bid} ({remaining}d)")
                            } else {
                                format!("Semua batch cooldown. Menunggu Batch #{bid} ({:.1}m)", shortest_remaining as f64 / 60.0)
                            };
                            crate::tui::set_banner(msg);
                            let was_interrupted = countdown_display(bid, &wait_wids, shortest_remaining, 15).await;
                            if was_interrupted {
                                crate::tui::set_banner(format!("Cooldown Batch #{bid} dibatalkan (auto-resume)"));
                            }
                            batches[b_idx].cooldown_until = None;
                        }
                    } else {
                        batches[b_idx].cooldown_until = None;
                    }
                }
            }

            // Re-read replacements and active alerts after any countdown so swaps/resolutions take effect immediately.
            let replacements = crate::server::load_replacements().await;
            let mut active_alerts = crate::server::load_alerts().await;

            // Check any paused worker whose Chrome is currently open in case the user already resolved it.
            let paused_in_batch: Vec<usize> = batches[b_idx]
                .slot_worker_ids
                .iter()
                .filter_map(|&slot_wid| {
                    let wid = *replacements.get(&slot_wid).unwrap_or(&slot_wid);
                    if wid > 0 && paused_in_session.contains(&wid) {
                        Some(wid)
                    } else {
                        None
                    }
                })
                .collect();

            if !paused_in_batch.is_empty() {
                for wid in &paused_in_batch {
                    let port = worker_port(base_port, *wid);
                    let _ = crate::server::reconcile_worker_alert_from_browser(&probe_client, *wid, bid, port).await;
                }
                active_alerts = crate::server::load_alerts().await;
            }

            paused_in_session.retain(|&wid| active_alerts.iter().any(|a| !a.resolved && a.worker_id == wid));
            checkpoint_recheck_at.retain(|wid, _| paused_in_session.contains(wid));

            // Allow periodic re-verification for CHECKPOINT (not SUSPENDED) workers when Chrome was closed.
            let now_check = Instant::now();
            for &wid in &paused_in_batch {
                if !paused_in_session.contains(&wid) {
                    continue;
                }
                let is_checkpoint_only = active_alerts.iter().any(|a| {
                    !a.resolved
                        && a.worker_id == wid
                        && crate::server::alert_status_key(&a.alert_type) == "checkpoint"
                });
                if is_checkpoint_only && checkpoint_recheck_at.get(&wid).map_or(false, |&t| now_check >= t) {
                    crate::tui::worker_log(wid, "Mengecek ulang status checkpoint akun IG di browser...");
                    paused_in_session.remove(&wid);
                    checkpoint_recheck_at.remove(&wid);
                }
            }

            let worker_ports: Vec<(usize, u16)> = batches[b_idx]
                .slot_worker_ids
                .iter()
                .filter_map(|&slot_wid| {
                    let wid = *replacements.get(&slot_wid).unwrap_or(&slot_wid);
                    if wid == 0 || paused_in_session.contains(&wid) {
                        None
                    } else {
                        Some((wid, worker_port(base_port, wid)))
                    }
                })
                .collect();

            if worker_ports.is_empty() {
                crate::tui::set_banner(format!("Batch #{bid} dilewati (worker dimatikan / menunggu verifikasi)"));
                continue;
            }

            // 2. Jika auto_manage_browser aktif, luncurkan Chrome untuk batch ini
            if let Some(ref c_path) = chrome_path {
                crate::tui::set_banner(format!("Batch #{bid}: Meluncurkan {} Chrome...", worker_ports.len()));
                for (slot_idx, &(worker_id, port)) in worker_ports.iter().enumerate() {
                    crate::tui::update_worker(worker_id, Some((0, tasks_per_worker)), Some("LAUNCH"), None, Some("Membuka Chrome..."));
                    let ep = format!("http://127.0.0.1:{port}");
                    if Browser::fetch_targets(&ep).await.is_err() {
                        if let Err(e) = launch_worker_chrome_with_env(
                            c_path,
                            worker_id,
                            bid,
                            port,
                            slot_idx,
                            worker_ports.len(),
                            background_mode,
                        ).await {
                            crate::tui::worker_log(worker_id, format!("Gagal meluncurkan Chrome: {e:#}"));
                        }
                    }
                }

                let ready_futs = worker_ports.iter().map(|&(worker_id, port)| async move {
                    let ep = format!("http://127.0.0.1:{port}");
                    if wait_for_endpoint_ready(&ep, 12).await {
                        let _ = inject_session_if_available(worker_id, &ep).await;
                    }
                });
                futures_util::future::join_all(ready_futs).await;
            }

            // 3. Cek endpoint aktif pada batch ini secara paralel
            let probe_futs = worker_ports.iter().map(|&(worker_id, port)| async move {
                let ep = format!("http://127.0.0.1:{port}");
                if let Ok((_base, targets)) = Browser::fetch_targets(&ep).await {
                    let has_page = targets.iter().any(|t| t.get("type").and_then(|v| v.as_str()) == Some("page"));
                    if has_page {
                        return Some((worker_id, ep));
                    }
                }
                None
            });
            let online_endpoints: Vec<(usize, String)> = futures_util::future::join_all(probe_futs)
                .await
                .into_iter()
                .flatten()
                .collect();

            if online_endpoints.is_empty() {
                crate::tui::set_banner(format!("Batch #{bid} OFFLINE, lompat ke batch berikutnya"));
                for &(wid, _) in &worker_ports {
                    crate::tui::update_worker(wid, None, Some("OFFLINE"), None, Some("Browser tidak merespons"));
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }

            active_batches_run += 1;
            let total_online = online_endpoints.len();
            crate::tui::set_banner(format!("Menjalankan Batch #{bid} ({total_online} worker, target {tasks_per_worker} task/worker)"));

            let mut handles = Vec::new();
            for (worker_id, endpoint) in online_endpoints {
                let tasks = tasks_per_worker;

                let handle = tokio::spawn(async move {
                    let res = match SocialAutomation::connect(worker_id, &endpoint, 1, 2, 0, true, background_mode).await {
                        Ok(mut runner) => runner.run_loop(Some(tasks), None).await,
                        Err(e) => {
                            crate::tui::update_worker(worker_id, None, Some("ERROR"), None, Some(&format!("Connect gagal: {e:#}")));
                            Err(e)
                        }
                    };
                    (worker_id, res)
                });

                handles.push(handle);
            }

            let results = futures_util::future::join_all(handles).await;

            // 5. Analisis hasil kerja batch ini
            let mut safety_break_encountered: Option<SafetyBreakDetails> = None;
            let mut follows_checking_count = 0;
            let mut account_not_found_count = 0;
            let mut checkpoint_count = 0;
            let mut suspended_count = 0;
            let mut batch_tasks_done = 0;
            let mut auto_disabled_wids: Vec<usize> = Vec::new();

            for res in results {
                match res {
                    Ok((_wid, Ok(LoopResult::Completed(count)))) => {
                        batch_tasks_done += count;
                    }
                    Ok((wid, Ok(LoopResult::FollowsBeingChecked(count)))) => {
                        batch_tasks_done += count;
                        follows_checking_count += 1;
                        crate::tui::batch_log(format!(
                            "[Batch #{bid}] Worker #{wid} selesai ({count} task, PR.Social checking follows) — menunggu worker lain di batch ini"
                        ));
                    }
                    Ok((_wid, Ok(LoopResult::SafetyBreak(details)))) => {
                        safety_break_encountered = Some(details);
                    }
                    Ok((wid, Ok(LoopResult::AccountNotFound(msg)))) => {
                        account_not_found_count += 1;
                        checkpoint_recheck_at.remove(&wid);
                        auto_disabled_wids.push(wid);
                        crate::tui::batch_log(format!("[Batch #{bid}] Worker #{wid} tidur sementara hingga giliran batch berikutnya ({msg})"));
                    }
                    Ok((wid, Ok(LoopResult::InstagramCheckpoint(msg)))) => {
                        checkpoint_count += 1;
                        paused_in_session.insert(wid);
                        checkpoint_recheck_at.insert(wid, Instant::now() + Duration::from_secs(180));
                        auto_disabled_wids.push(wid);
                        crate::tui::batch_log(format!("[Batch #{bid}] Worker #{wid} terkena checkpoint: {msg}"));
                    }
                    Ok((wid, Ok(LoopResult::InstagramSuspended(msg)))) => {
                        suspended_count += 1;
                        paused_in_session.insert(wid);
                        checkpoint_recheck_at.remove(&wid);
                        auto_disabled_wids.push(wid);
                        crate::tui::batch_log(format!("[Batch #{bid}] Worker #{wid} terkena SUSPEND: {msg}"));
                    }
                    Ok((wid, Ok(LoopResult::InstagramActionRestricted(msg)))) => {
                        paused_in_session.insert(wid);
                        checkpoint_recheck_at.remove(&wid);
                        auto_disabled_wids.push(wid);
                        crate::tui::batch_log(format!("[Batch #{bid}] Worker #{wid} SLEEP (IG Limit / Try Again Later) hingga dinyalakan manual di localhost:8888: {msg}"));
                    }
                    Ok((wid, Ok(LoopResult::InstagramLoginRequired(msg)))) => {
                        paused_in_session.insert(wid);
                        checkpoint_recheck_at.insert(wid, Instant::now() + Duration::from_secs(180));
                        auto_disabled_wids.push(wid);
                        crate::tui::batch_log(format!("[Batch #{bid}] Worker #{wid} perlu login ulang IG: {msg}"));
                    }
                    Ok((wid, Ok(LoopResult::NotLoggedIn(msg)))) => {
                        paused_in_session.insert(wid);
                        checkpoint_recheck_at.remove(&wid);
                        auto_disabled_wids.push(wid);
                        crate::tui::batch_log(format!("[Batch #{bid}] Worker #{wid} dijeda (perlu login PR.Social): {msg}"));
                    }
                    Ok((wid, Err(e))) => {
                        let e_str = format!("{e:#}");
                        if e_str.contains("ACCOUNT_NOT_FOUND") {
                            account_not_found_count += 1;
                            checkpoint_recheck_at.remove(&wid);
                            auto_disabled_wids.push(wid);
                        } else if e_str.contains("INSTAGRAM_SUSPENDED") {
                            suspended_count += 1;
                            paused_in_session.insert(wid);
                            checkpoint_recheck_at.remove(&wid);
                            auto_disabled_wids.push(wid);
                        } else if e_str.contains("INSTAGRAM_ACTION_RESTRICTED") {
                            paused_in_session.insert(wid);
                            checkpoint_recheck_at.remove(&wid);
                            auto_disabled_wids.push(wid);
                        } else if e_str.contains("INSTAGRAM_CHECKPOINT") {
                            checkpoint_count += 1;
                            paused_in_session.insert(wid);
                            checkpoint_recheck_at.insert(wid, Instant::now() + Duration::from_secs(180));
                            auto_disabled_wids.push(wid);
                        } else if e_str.contains("INSTAGRAM_LOGIN_REQUIRED") {
                            paused_in_session.insert(wid);
                            checkpoint_recheck_at.insert(wid, Instant::now() + Duration::from_secs(180));
                            auto_disabled_wids.push(wid);
                        }
                        crate::tui::batch_log(format!("[Batch #{bid}] Error worker #{wid}: {e:#}"));
                    }
                    Err(e) => {
                        crate::tui::batch_log(format!("[Batch #{bid}] Join error: {e:#}"));
                    }
                }
            }

            batches[b_idx].total_tasks += batch_tasks_done;
            batches[b_idx].runs_completed += 1;

            let snap = crate::cdp::traffic_snapshot();
            crate::tui::batch_log(format!(
                "[Batch #{bid}] Data sesi total: {} (IG: {} | Vid: {} | Img: {} | PR: {})",
                crate::cdp::format_bytes(snap.summary.total_bytes),
                crate::cdp::format_bytes(snap.summary.ig_bytes),
                crate::cdp::format_bytes(snap.summary.media_bytes),
                crate::cdp::format_bytes(snap.summary.image_bytes),
                crate::cdp::format_bytes(snap.summary.pr_bytes),
            ));

            if checkpoint_count > 0 && (checkpoint_count >= total_online || batch_tasks_done == 0) {
                let cd_secs = 1200 + rand::rng().random_range(60..=180);
                crate::tui::set_banner(format!("Batch #{bid}: IG Checkpoint terdeteksi, istirahat {:.1}m", cd_secs as f64 / 60.0));
                batches[b_idx].cooldown_until = Some(Instant::now() + Duration::from_secs(cd_secs));
            } else if suspended_count > 0 && (suspended_count >= total_online || batch_tasks_done == 0) {
                let cd_secs = 900 + rand::rng().random_range(30..=90);
                crate::tui::set_banner(format!("Batch #{bid}: Akun IG terkena SUSPEND, istirahat {:.1}m", cd_secs as f64 / 60.0));
                batches[b_idx].cooldown_until = Some(Instant::now() + Duration::from_secs(cd_secs));
            } else if (account_not_found_count >= total_online && total_online > 0) || (account_not_found_count > 0 && batch_tasks_done == 0) {
                let cd_secs = 180 + rand::rng().random_range(15..=45);
                crate::tui::set_banner(format!("Batch #{bid}: PR.Social masih delay, tidur sementara ({:.1}m) hingga giliran berikutnya", cd_secs as f64 / 60.0));
                batches[b_idx].cooldown_until = Some(Instant::now() + Duration::from_secs(cd_secs));
            } else if (follows_checking_count >= total_online && total_online > 0) || (follows_checking_count > 0 && batch_tasks_done == 0) {
                let cd_secs = 180 + rand::rng().random_range(15..=45);
                crate::tui::set_banner(format!("Batch #{bid}: PR.Social sedang memeriksa follow, tunggu ({:.1}m) hingga giliran berikutnya", cd_secs as f64 / 60.0));
                batches[b_idx].cooldown_until = Some(Instant::now() + Duration::from_secs(cd_secs));
            } else if let Some(details) = safety_break_encountered {
                let total_wait = compute_safety_break_wait_secs(&details, min_break_jitter, max_break_jitter);

                batches[b_idx].cooldown_until = Some(Instant::now() + Duration::from_secs(total_wait));
                crate::tui::set_banner(format!("Batch #{bid}: Safety break website, istirahat {:.1}m", total_wait as f64 / 60.0));
                for &(wid, _) in &worker_ports {
                    if !auto_disabled_wids.contains(&wid) {
                        crate::tui::update_worker(
                            wid,
                            None,
                            Some(&format!("BREAK {}m", (total_wait + 59) / 60)),
                            None,
                            Some(&format!("Safety break {} ({:.1}m)", details.display_duration, total_wait as f64 / 60.0)),
                        );
                    }
                }
            } else {
                crate::tui::set_banner(format!("Batch #{bid} selesai ({batch_tasks_done} task)"));
                for &(wid, _) in &worker_ports {
                    if !auto_disabled_wids.contains(&wid) {
                        crate::tui::update_worker(wid, None, Some("IDLE"), None, Some("Menunggu giliran berikutnya"));
                    }
                }
            }

            // 6. Tutup browser batch ini secara paralel jika auto_manage_browser aktif
            if auto_manage_browser {
                crate::tui::batch_log(format!("[Batch #{bid}] Menutup browser Chrome Batch #{bid}..."));
                let close_futs = worker_ports.iter().map(|&(_, port)| close_chrome_at_port(port));
                futures_util::future::join_all(close_futs).await;
            }

            tokio::time::sleep(Duration::from_secs(2)).await;
        }

        if active_batches_run == 0 {
            crate::tui::set_banner("Tidak ada worker aktif berjalan. Mengecek lagi dalam 10s...");
            tokio::time::sleep(Duration::from_secs(10)).await;
        } else {
            current_cycle += 1;
        }
    }

    Ok(())
}

async fn countdown_display(bid: usize, worker_ids: &[usize], total_secs: u64, print_interval: u64) -> bool {
    for remaining in (1..=total_secs).rev() {
        if crate::server::check_and_clear_cooldown_reset(bid) {
            crate::tui::batch_log(format!("[AUTO-RESUME] Menghentikan istirahat Batch #{bid}..."));
            return true;
        }
        let mins = remaining / 60;
        let secs = remaining % 60;
        let label = format!("WAIT {:02}m{:02}s", mins, secs);
        for &wid in worker_ids {
            crate::tui::update_worker(wid, None, Some(&label), None, Some("Menunggu cooldown selesai"));
        }
        if crate::tui::is_full_log() && (remaining % print_interval == 0 || remaining <= 5) {
            println!("  [Batch #{bid}] Sisa waktu istirahat: {remaining} detik ({:.1} menit)...", remaining as f64 / 60.0);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    false
}

fn apply_ig_images_block_pref(prefs: &mut serde_json::Value) -> bool {
    let Some(root) = prefs.as_object_mut() else {
        return false;
    };
    let profile = root.entry("profile").or_insert_with(|| serde_json::json!({}));
    let Some(profile_obj) = profile.as_object_mut() else {
        return false;
    };
    let cs = profile_obj
        .entry("content_settings")
        .or_insert_with(|| serde_json::json!({}));
    let Some(cs_obj) = cs.as_object_mut() else {
        return false;
    };
    let exc = cs_obj
        .entry("exceptions")
        .or_insert_with(|| serde_json::json!({}));
    let Some(exc_obj) = exc.as_object_mut() else {
        return false;
    };
    let images = exc_obj
        .entry("images")
        .or_insert_with(|| serde_json::json!({}));
    let Some(images_obj) = images.as_object_mut() else {
        return false;
    };

    let mut changed = false;

    let already_blocked = images_obj
        .get("[*.]instagram.com,*")
        .and_then(|v| v.get("setting"))
        .and_then(|v| v.as_i64())
        == Some(2);
    if !already_blocked {
        images_obj.insert(
            "[*.]instagram.com,*".to_string(),
            serde_json::json!({
                "last_modified": "13441000000000000",
                "setting": 2
            }),
        );
        changed = true;
    }

    let net = root.entry("net").or_insert_with(|| serde_json::json!({}));
    if let Some(net_obj) = net.as_object_mut() {
        if net_obj.get("network_prediction_options").and_then(|v| v.as_i64()) != Some(2) {
            net_obj.insert("network_prediction_options".to_string(), serde_json::json!(2));
            changed = true;
        }
    }

    changed
}

fn ensure_ig_images_blocked_in_profile(profile_dir: &std::path::Path) {
    let pref_path = profile_dir.join("Default").join("Preferences");
    let Ok(raw) = std::fs::read_to_string(&pref_path) else {
        return;
    };
    let Ok(mut prefs) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return;
    };
    if apply_ig_images_block_pref(&mut prefs) {
        if let Ok(updated) = serde_json::to_string(&prefs) {
            let _ = std::fs::write(&pref_path, updated);
        }
    }
}

fn compute_safety_break_wait_secs(
    details: &SafetyBreakDetails,
    min_break_jitter: u64,
    max_break_jitter: u64,
) -> u64 {
    let (lo, hi) = if min_break_jitter <= max_break_jitter {
        (min_break_jitter, max_break_jitter)
    } else {
        (max_break_jitter, min_break_jitter)
    };
    let jitter = if lo == hi { lo } else { rand::rng().random_range(lo..=hi) };
    let parsed_zero = crate::social_task::parse_duration_text(&details.display_duration) == Some(0);
    let base_secs = if details.remaining_seconds > 0 || parsed_zero {
        details.remaining_seconds
    } else {
        15 * 60
    };
    base_secs + jitter
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_chrome_launch_args_applies_proxy_webrtc_guard_without_ua_spoofing() {
        let machine = crate::machine_profile::build_machine_identity(
            2,
            Some("Asia/Jakarta".into()),
            Some("id-ID".into()),
        );
        let args = build_chrome_launch_args(
            3,
            9224,
            0,
            2,
            &machine,
            Some("http://127.0.0.1:45678"),
        );

        assert!(args.iter().any(|a| a == "--proxy-server=http://127.0.0.1:45678"));
        assert!(args.iter().any(|a| a == "--force-webrtc-ip-handling-policy=disable_non_proxied_udp"));
        assert!(args.iter().any(|a| a == "--lang=id-ID"));
        assert!(args.iter().any(|a| a == "--disk-cache-size=209715200"));
        assert!(args.iter().any(|a| a.starts_with("--disk-cache-dir=") && a.contains("worker-3")));
        assert!(args.iter().any(|a| a == "--autoplay-policy=document-user-activation-required"));
        assert!(!args.iter().any(|a| a.starts_with("--user-agent=")));
        assert!(!args.iter().any(|a| a == "--no-sandbox" || a.contains("AutomationControlled")));

        let direct_args = build_chrome_launch_args(1, 9222, 0, 2, &machine, None);
        assert!(!direct_args.iter().any(|a| a.starts_with("--proxy-server=")));
        assert!(!direct_args.iter().any(|a| a.starts_with("--force-webrtc-ip-handling-policy=")));
    }

    #[test]
    fn compute_safety_break_wait_respects_zero_duration_and_bounded_fallback() {
        let zero_break = SafetyBreakDetails {
            detected: true,
            until_ms: None,
            display_duration: "0s".into(),
            remaining_seconds: 0,
        };
        assert_eq!(compute_safety_break_wait_secs(&zero_break, 3, 3), 3);

        let unparsed_break = SafetyBreakDetails {
            detected: true,
            until_ms: None,
            display_duration: "".into(),
            remaining_seconds: 0,
        };
        assert_eq!(compute_safety_break_wait_secs(&unparsed_break, 5, 5), 15 * 60 + 5);

        let exact_break = SafetyBreakDetails {
            detected: true,
            until_ms: None,
            display_duration: "04:10".into(),
            remaining_seconds: 250,
        };
        let wait = compute_safety_break_wait_secs(&exact_break, 10, 3);
        assert!((253..=260).contains(&wait));
    }

    #[test]
    fn apply_ig_images_block_pref_sets_rule_once_and_preserves_other_prefs() {
        let mut prefs = serde_json::json!({
            "profile": {
                "name": "Worker",
                "content_settings": {
                    "exceptions": {
                        "notifications": { "https://www.pr.social:443,*": { "setting": 1 } }
                    }
                }
            }
        });
        assert!(apply_ig_images_block_pref(&mut prefs));
        assert_eq!(
            prefs["profile"]["content_settings"]["exceptions"]["images"]["[*.]instagram.com,*"]["setting"],
            2
        );
        assert_eq!(prefs["net"]["network_prediction_options"], 2);
        assert_eq!(
            prefs["profile"]["content_settings"]["exceptions"]["notifications"]["https://www.pr.social:443,*"]["setting"],
            1
        );
        // Second call is a no-op
        assert!(!apply_ig_images_block_pref(&mut prefs));
    }
}
