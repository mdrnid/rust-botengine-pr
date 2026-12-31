mod batch_orchestrator;
mod browser;
mod cdp;
mod ig_register;
mod input;
mod inspector;
mod logger;
mod machine_profile;
mod server;
mod social_task;
mod tui;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(name = "browser-click", version, about = "Manual coordinate-based browser automation over Chrome CDP")]
struct Cli {
    /// Local Chrome/Brave/Chromium debugging endpoint
    #[arg(long, global = true, default_value = "http://127.0.0.1:9222")]
    endpoint: String,

    /// Select a page target whose URL contains this value
    #[arg(long, global = true)]
    target: Option<String>,

    /// Deployed Cloud Web Monitor URL for pushing status (env: MONITOR_URL)
    #[arg(long, global = true)]
    monitor_url: Option<String>,

    /// Bearer token for Cloud Web Monitor /api/ingest (env: MONITOR_TOKEN)
    #[arg(long, global = true)]
    monitor_token: Option<String>,

    /// Unique machine identifier for multi-laptop dashboard (env: MACHINE_ID)
    #[arg(long, global = true)]
    machine_id: Option<String>,

    /// Human-readable laptop label shown on Cloud Web Monitor (env: MACHINE_LABEL)
    #[arg(long, global = true)]
    machine_label: Option<String>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Show selected tab information
    Info,

    /// Inspect page DOM and discover interactive elements
    Inspect {
        /// CSS selector to query specific elements (e.g. 'button', '#submit', '.btn')
        #[arg(short, long)]
        selector: Option<String>,

        /// Inspect all DOM elements instead of only interactive elements
        #[arg(long, default_value_t = false)]
        all: bool,

        /// Only include visible elements (bounding box > 0, visible style)
        #[arg(long, default_value_t = false)]
        visible_only: bool,

        /// Filter elements by text, tag, id, class, or aria-label (case-insensitive)
        #[arg(short, long)]
        filter: Option<String>,

        /// Limit number of returned elements
        #[arg(short, long)]
        limit: Option<usize>,

        /// Inspect a specific element by its index
        #[arg(long)]
        index: Option<usize>,

        /// Output compact single-line JSON instead of pretty-printed JSON
        #[arg(long, default_value_t = false)]
        compact: bool,
    },

    /// Navigate selected tab
    Open { url: String },

    /// Click at CSS viewport coordinates (origin: top-left of webpage viewport)
    Click {
        x: f64,
        y: f64,
        #[arg(long, default_value_t = 1)]
        count: u8,
    },

    /// Click an element found by DOM inspection using its index
    ClickElement {
        /// Element index as returned by inspect
        index: usize,

        /// Number of clicks (1 for single click, 2 for double click)
        #[arg(long, default_value_t = 1)]
        count: u8,
    },

    /// Move pointer to CSS viewport coordinates without clicking
    Move { x: f64, y: f64 },

    /// Scroll the page by CSS pixel deltas
    Scroll {
        delta_y: f64,
        #[arg(long, default_value_t = 0.0)]
        delta_x: f64,
        #[arg(long, default_value_t = 500.0)]
        x: f64,
        #[arg(long, default_value_t = 500.0)]
        y: f64,
    },

    /// Type text using browser keyboard input
    Type { text: String },

    /// Press a common key: ENTER, TAB, ESC, BACKSPACE, SPACE
    Key { key: String },

    /// Save a screenshot of the current browser viewport
    Screenshot { path: String },

    /// Run automated PR.Social Instagram follow loop
    AutoFollow {
        /// Number of concurrent workers (default: 1)
        #[arg(short, long, default_value_t = 1)]
        workers: usize,

        /// Base port for workers (default: 9222, e.g. 9222, 9223, 9224, 9225)
        #[arg(long, default_value_t = 9222)]
        base_port: u16,

        /// Custom ports list (comma-separated, overrides --workers and --base-port, e.g. "9222,9223")
        #[arg(long)]
        ports: Option<String>,

        /// Minimum delay in seconds between tasks (default: 8)
        #[arg(long, default_value_t = 8)]
        min_delay: u64,

        /// Maximum delay in seconds between tasks (default: 25)
        #[arg(long, default_value_t = 25)]
        max_delay: u64,

        /// Maximum number of tasks to complete (default: unlimited)
        #[arg(short, long)]
        max: Option<usize>,

        /// Session limit: rest 15-30 min after this many tasks (default: 80, 0 = no limit)
        #[arg(long, default_value_t = 80)]
        session_limit: usize,

        /// Fast mode: disable random jitter, profile scrolling, deliberate pauses, and cooldowns
        #[arg(short, long, default_value_t = false)]
        fast: bool,

        /// Run without raising browser windows to front (stay in background)
        #[arg(long, default_value_t = false)]
        background: bool,

        /// Print full scrolling logs instead of live compact table
        #[arg(long, default_value_t = false)]
        full_log: bool,
    },

    /// Run multi-batch rotation system (default: 4 batches, 2 workers per batch, 50 tasks each)
    BatchFollow {
        /// Base debugging port (default: 9222 -> Batch 1: 9222-9223, Batch 2: 9224-9225, etc.)
        #[arg(long, default_value_t = 9222)]
        base_port: u16,

        /// Number of batches (default: 4)
        #[arg(short, long, default_value_t = 4)]
        batches: usize,

        /// Custom list of active batches (comma-separated, e.g. "2,3" or "2,3,4" to skip batch 1)
        #[arg(long)]
        active_batches: Option<String>,

        /// Number of concurrent workers per batch (default: 2)
        #[arg(short, long, default_value_t = 2)]
        workers_per_batch: usize,

        /// Number of tasks per worker in each batch before switching (default: 50)
        #[arg(short, long, default_value_t = 50)]
        tasks: usize,

        /// Total rotation cycles to run (default: unlimited)
        #[arg(short, long)]
        cycles: Option<usize>,

        /// Minimum extra jitter in seconds when safety break timeout is encountered (default: 3)
        #[arg(long, default_value_t = 3)]
        min_break_jitter: u64,

        /// Maximum extra jitter in seconds when safety break timeout is encountered (default: 10)
        #[arg(long, default_value_t = 10)]
        max_break_jitter: u64,

        /// Keep browsers open in background instead of closing inactive batches
        #[arg(long, default_value_t = false)]
        keep_open: bool,

        /// Show worker windows in front of screen (default: launch in backmost window so it doesn't disturb you)
        #[arg(long, default_value_t = false)]
        foreground: bool,

        /// Replace a problematic worker inside a batch (e.g. "3=9", "3=off", "3=9,5=off", or "reset")
        #[arg(long)]
        replace_worker: Option<String>,

        /// Optional JSON file configuring per-batch / per-worker proxies and machine groups (default: logs/batch_proxies.json)
        #[arg(long)]
        proxy_config: Option<String>,

        /// Print full scrolling logs instead of live compact table
        #[arg(long, default_value_t = false)]
        full_log: bool,
    },

    /// Register Instagram accounts one-by-one using Gmail alias (+tag) and IMAP OTP
    RegisterIg {
        /// Path to JSON config file (gmails + app passwords, base password, dll)
        #[arg(long, default_value = "data/ig_register.json")]
        config: String,

        /// Maximum number of accounts to register this run (overrides config max_accounts)
        #[arg(long)]
        max: Option<usize>,

        /// Only print the generated account plan, without touching the browser
        #[arg(long, default_value_t = false)]
        dry_run: bool,

        /// Attach to the Chrome at --endpoint instead of launching a fresh profile per account
        #[arg(long, default_value_t = false)]
        use_existing_browser: bool,
    },

    /// Start lightweight all-Rust web monitoring server (accessible on local network / WiFi)
    Web {
        /// Host to bind to (default: 0.0.0.0 for LAN/WiFi access)
        #[arg(long, default_value = "0.0.0.0")]
        bind: String,

        /// Port to listen on (default: 8888)
        #[arg(short, long, default_value_t = 8888)]
        port: u16,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    server::configure_cloud_monitor(
        cli.monitor_url.clone(),
        cli.monitor_token.clone(),
        cli.machine_id.clone(),
        cli.machine_label.clone(),
    );

    if let Command::AutoFollow {
        workers,
        base_port,
        ports,
        mut min_delay,
        mut max_delay,
        max,
        session_limit,
        fast,
        background,
        full_log,
    } = cli.command {
        // In fast mode, default to optimal 3-6s delay with jitter to prevent velocity flags
        if fast && min_delay == 8 && max_delay == 25 {
            min_delay = 3;
            max_delay = 6;
        }

        let endpoint_list: Vec<String> = if let Some(p_str) = ports {
            p_str
                .split(',')
                .map(|p| p.trim())
                .filter(|p| !p.is_empty())
                .map(|p| format!("http://127.0.0.1:{p}"))
                .collect()
        } else {
            let target_count = if workers > 1 { workers } else { 1 };
            let default_endpoints: Vec<String> = (0..target_count)
                .map(|i| format!("http://127.0.0.1:{}", base_port + i as u16))
                .collect();

            // Quick check apakah endpoint default (9222, 9223) sedang online
            let mut all_default_online = true;
            for ep in &default_endpoints {
                if browser::Browser::fetch_targets(ep).await.is_err() {
                    all_default_online = false;
                    break;
                }
            }

            if all_default_online {
                default_endpoints
            } else {
                // Auto-Discovery Pintar: memindai port 9222..9237 untuk mencari browser Chrome yang SEDANG AKTIF
                println!("🔍 Memindai browser Chrome yang sedang aktif di komputer...");
                let mut discovered = Vec::new();
                for p in 9222..=9237 {
                    let ep = format!("http://127.0.0.1:{p}");
                    if let Ok((_base, targets)) = browser::Browser::fetch_targets(&ep).await {
                        let has_page = targets.iter().any(|t| t.get("type").and_then(|v| v.as_str()) == Some("page"));
                        if has_page {
                            let wid = p - 9221;
                            println!("   [ONLINE] Menemukan Chrome aktif pada Port {p} (Worker #{wid})");
                            discovered.push(ep);
                            if discovered.len() >= target_count {
                                break;
                            }
                        }
                    }
                }

                if !discovered.is_empty() {
                    println!("🎯 Otomatis memilih {} worker yang sedang terbuka di layar: {:?}\n", discovered.len(), discovered);
                    discovered
                } else {
                    default_endpoints
                }
            }
        };

        let sl = if fast || session_limit == 0 { None } else { Some(session_limit) };

        server::set_engine_running(true);
        server::spawn_cloud_pusher_if_configured(8888);
        println!("Menjalankan {} worker pada endpoint: {:?}", endpoint_list.len(), endpoint_list);
        return social_task::run_multi_workers(endpoint_list, min_delay, max_delay, max, sl, fast, background, full_log).await;
    }

    if let Command::BatchFollow {
        base_port,
        batches,
        active_batches,
        workers_per_batch,
        tasks,
        cycles,
        min_break_jitter,
        max_break_jitter,
        keep_open,
        foreground,
        replace_worker,
        proxy_config,
        full_log,
    } = cli.command {
        server::set_engine_running(true);
        server::set_batch_topology(batches, workers_per_batch, base_port);
        if let Some(ref cfg_path) = proxy_config {
            machine_profile::set_proxy_config_path(cfg_path);
        }
        if let Some(ref spec) = replace_worker {
            server::apply_cli_replacements(spec).await?;
        }
        return batch_orchestrator::run_batch_system(
            base_port,
            batches,
            active_batches,
            workers_per_batch,
            tasks,
            cycles,
            min_break_jitter,
            max_break_jitter,
            !keep_open,
            !foreground,
            full_log,
        ).await;
    }

    if let Command::RegisterIg {
        config,
        max,
        dry_run,
        use_existing_browser,
    } = cli.command
    {
        return ig_register::run_register(
            &cli.endpoint,
            &config,
            max,
            dry_run,
            use_existing_browser,
        )
        .await;
    }

    if let Command::Web { bind, port } = cli.command {
        return server::run_server(bind, port).await;
    }

    let browser = browser::Browser::connect(&cli.endpoint, cli.target.as_deref()).await?;

    match cli.command {
        Command::Info => {
            let info = browser.evaluate(
                "JSON.stringify({title:document.title,url:location.href,viewport:{width:innerWidth,height:innerHeight},readyState:document.readyState})"
            ).await?;
            println!("{}", info.as_str().unwrap_or(&info.to_string()));
        }
        Command::Inspect {
            selector,
            all,
            visible_only,
            filter,
            limit,
            index,
            compact,
        } => {
            let options = inspector::InspectOptions {
                selector,
                all,
                visible_only,
                filter,
                limit,
                index,
            };
            let result = inspector::inspect(&browser, &options).await?;
            if compact {
                println!("{}", serde_json::to_string(&result)?);
            } else {
                println!("{}", serde_json::to_string_pretty(&result)?);
            }
        }
        Command::Open { url } => {
            browser.navigate(&url).await?;
            println!("Opened: {url}");
        }
        Command::Click { x, y, count } => {
            if count == 0 || count > 2 {
                anyhow::bail!("count must be 1 or 2");
            }
            input::click(&browser, x, y, count).await?;
            println!("Clicked viewport coordinate ({x}, {y})");
        }
        Command::ClickElement { index, count } => {
            if count == 0 || count > 2 {
                anyhow::bail!("count must be 1 or 2");
            }
            let options = inspector::InspectOptions {
                index: Some(index),
                ..Default::default()
            };
            let result = inspector::inspect(&browser, &options).await?;
            let el = result.elements.first().with_context(|| format!("Element with index {index} not found"))?;
            if !el.visible {
                anyhow::bail!("Element with index {index} (<{}>) is not visible", el.tag);
            }
            let x = el.rect.x + (el.rect.width / 2.0);
            let y = el.rect.y + (el.rect.height / 2.0);
            input::click(&browser, x, y, count).await?;
            println!("Clicked element #{index} <{}> at viewport center ({x:.1}, {y:.1})", el.tag);
        }
        Command::Move { x, y } => {
            input::move_to(&browser, x, y).await?;
            println!("Moved pointer to viewport coordinate ({x}, {y})");
        }
        Command::Scroll { delta_y, delta_x, x, y } => {
            input::scroll(&browser, x, y, delta_x, delta_y).await?;
            println!("Scrolled: delta_x={delta_x}, delta_y={delta_y}");
        }
        Command::Type { text } => {
            input::type_text(&browser, &text).await?;
            println!("Typed {} characters", text.chars().count());
        }
        Command::Key { key } => {
            input::press_key(&browser, &key).await?;
            println!("Pressed: {}", key.to_uppercase());
        }
        Command::Screenshot { path } => {
            browser.screenshot(&path).await?;
            println!("Saved screenshot: {path}");
        }
        Command::AutoFollow { .. } => unreachable!(),
        Command::BatchFollow { .. } => unreachable!(),
        Command::RegisterIg { .. } => unreachable!(),
        Command::Web { .. } => unreachable!(),
    }

    Ok(())
}
