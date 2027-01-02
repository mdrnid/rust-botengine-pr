    use crate::browser::Browser;
use crate::input;
use crate::logger::{TaskLogger, TaskRecord};
use anyhow::{Context, Result};
use chrono::Local;
use rand::Rng;
use serde_json::Value;
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SafetyBreakDetails {
    pub detected: bool,
    #[serde(rename = "untilMs")]
    pub until_ms: Option<f64>,
    #[serde(rename = "displayDuration", default)]
    pub display_duration: String,
    #[serde(rename = "remainingSeconds", default)]
    pub remaining_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IgPageState {
    Healthy,
    ActionRestricted(String),
    Checkpoint(String),
    Suspended(String),
    LoginRequired(String),
    Loading,
}

#[derive(Debug, Clone)]
enum FollowOutcome {
    Followed,
    TargetUnavailable,
    FollowButtonNotFound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrCheckResolution {
    Completed,
    StuckAfterChecks,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PrCheckDomState {
    NotLoggedIn(String),
    CloudflareChallenge(String),
    SafetyBreak,
    FollowsBeingChecked,
    AccountNotFound,
    NextReady,
    OpenThatTask,
    CheckReady { too_fast: bool, text: String },
    CheckPending,
    ModalClosed,
    WaitingNext,
    ModalLoading,
}

#[derive(Debug, Clone)]
pub enum LoopResult {
    Completed(usize),
    FollowsBeingChecked(usize),
    SafetyBreak(SafetyBreakDetails),
    AccountNotFound(String),
    InstagramCheckpoint(String),
    InstagramSuspended(String),
    InstagramActionRestricted(String),
    InstagramLoginRequired(String),
    NotLoggedIn(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    PrSocial,
    Instagram,
}

pub struct SocialAutomation {
    pub worker_id: usize,
    pub endpoint: String,
    pr_browser: Browser,
    ig_browser: Browser,
    logger: TaskLogger,
    min_delay_secs: u64,
    max_delay_secs: u64,
    batch_min: usize,
    batch_max: usize,
    cooldown_min_secs: u64,
    cooldown_max_secs: u64,
    skip_chance_pct: u32,
    initial_delay_secs: u64,
    pub fast_mode: bool,
    pub background_mode: bool,
    pub ig_username: String,
    active_tab: Option<ActiveTab>,
    pending_unfinished_task: bool,
}

const PR_START_TASK_JS: &str = r#"
        (() => {
            document.querySelectorAll('[data-pr-click-target]').forEach(e => e.removeAttribute('data-pr-click-target'));
            const prepClick = (el) => {
                el.scrollIntoView({ behavior: 'instant', block: 'center' });
                el.setAttribute('data-pr-click-target', '1');
                const r = el.getBoundingClientRect();
                return { x: r.x, y: r.y, width: r.width, height: r.height };
            };

            const rawText = (document.body ? (document.body.innerText || document.body.textContent || '') : '').toLowerCase();
            const cleanText = rawText.replace(/\s+/g, ' ');

            const curUrl = window.location.href;
            const curTitle = document.title || '';

            // Check if user is redirected to Login / Auth page
            const lowerUrl = curUrl.toLowerCase();
            if (lowerUrl.includes('/login') || lowerUrl.includes('/auth') || lowerUrl.includes('/signin') ||
                (cleanText.includes('sign in') && cleanText.includes('password') && !cleanText.includes('task'))) {
                return { status: "not_logged_in", url: curUrl, title: curTitle };
            }

            // Check if Cloudflare / Bot challenge
            if (curTitle.toLowerCase().includes('just a moment') ||
                curTitle.toLowerCase().includes('attention required') ||
                cleanText.includes('verify you are human') ||
                cleanText.includes('security check')) {
                return { status: "cloudflare_challenge", url: curUrl, title: curTitle };
            }

            // Check for "A break to keep your accounts safe"
            if (cleanText.includes('a break to keep your account') || cleanText.includes('a break to keep your accounts safe')) {
                return { status: "account_safety_break" };
            }

            // Check for "Your follows are being checked"
            if (cleanText.includes('your follows are being checked') || cleanText.includes('we are checking the follows you have sent')) {
                return { status: "follows_being_checked" };
            }

            const isVisible = (el) => {
                if (!el) return false;
                const style = window.getComputedStyle(el);
                if (style.display === 'none' || style.visibility === 'hidden' || style.opacity === '0') return false;
                const rect = el.getBoundingClientRect();
                return (el.offsetParent !== null || style.position === 'fixed') && rect.width > 0 && rect.height > 0;
            };

            // Check for "We cannot/couldn't find your Instagram account" (hanya pada elemen yang terlihat di layar)
            const missingAccountEl = Array.from(document.querySelectorAll('b, strong, .alert, .note, .warn, .popup, .modal, [class*="error"], [class*="alert"], p, div, span, h2, h3')).find(el => {
                if (!isVisible(el)) return false;
                const t = (el.innerText || '').toLowerCase().replace(/\s+/g, ' ');
                return t.includes('cannot find your instagram') ||
                       t.includes('cannot find your account') ||
                       t.includes("can't find your instagram") ||
                       t.includes("can't find your account") ||
                       t.includes("couldn't find your instagram") ||
                       t.includes("couldn't find your account") ||
                       t.includes('could not find your instagram') ||
                       t.includes('could not find your account');
            });
            if (missingAccountEl) {
                return { status: "account_not_found" };
            }

            // Check for "No tasks on Instagram right now" (hanya jika elemen benar-benar terlihat & tidak ada row aktif)
            const emptyEl = Array.from(document.querySelectorAll('h1, h2, h3, h4, div, p, span, .alert, .note')).find(el => {
                const t = (el.innerText || el.textContent || '').trim().toLowerCase();
                return (t.includes('no tasks on instagram right now') || t.includes('no tasks right now') || t === 'no tasks available')
                    && el.offsetParent !== null;
            });
            const visibleRowCandidates = Array.from(document.querySelectorAll('.trow, button.trow, a.trow, div.trow, [data-coach="row"], [data-row], [class*="trow"]')).filter(r => r.offsetParent !== null);
            if (emptyEl && visibleRowCandidates.length === 0) {
                return { status: "no_tasks_right_now" };
            }

            // Check for "You have another task in progress"
            const hasTaskInProgress = cleanText.includes('you have another task in progress')
                || cleanText.includes('finish “follow on instagram”')
                || cleanText.includes('finish "follow on instagram"')
                || cleanText.includes('then you can start this one');

            if (hasTaskInProgress) {
                const btns = Array.from(document.querySelectorAll('button, a, .btn, .btn-p, [role="button"], span.btn'));
                const openTaskBtn = btns.find(b => {
                    if (!isVisible(b) || b.disabled) return false;
                    const t = (b.innerText || b.textContent || '').toLowerCase();
                    return t.includes('open that task') || t.includes('open task') || t.includes('open this task');
                });

                if (openTaskBtn) {
                    return { status: "clicked_open_that_task", rect: prepClick(openTaskBtn) };
                }
            }

            // Check for "A little too fast"
            const hasTooFast = Array.from(document.querySelectorAll('h3, h2, h1, b, strong, p, div, span, .note, .warn, .alert')).some(el => {
                if (!isVisible(el)) return false;
                const t = (el.innerText || el.textContent || '').toLowerCase();
                return t.includes('a little too fast');
            });
            if (hasTooFast) {
                return { status: "detected_too_fast" };
            }

            // Check "All places are taken" warning
            const noteWarn = document.querySelector('.note.warn, .note, div.warn');
            const hasTakenWarning = (noteWarn && isVisible(noteWarn) && (noteWarn.innerText || '').toLowerCase().includes('all places are taken'))
                || cleanText.includes('all places are taken')
                || cleanText.includes('someone took the last place');

            if (hasTakenWarning) {
                let nextBtn = Array.from(document.querySelectorAll('button[data-go="next"], [data-go="next"]')).find(isVisible);
                if (!nextBtn) {
                    const btns = Array.from(document.querySelectorAll('button, .btn-p, [role="button"]'));
                    nextBtn = btns.find(b => isVisible(b) && (b.innerText || '').toLowerCase().includes('next'));
                }
                if (nextBtn && !nextBtn.disabled) {
                    return { status: "places_taken_clicked_next", rect: prepClick(nextBtn) };
                }
                return { status: "places_taken_waiting_next" };
            }

            // Check for unwanted task types (Like on Instagram, Comment on Instagram, etc.)
            const tkHeader = document.querySelector('.tk-h, [class*="tk-h"]');
            const modalH2 = document.querySelector('.tk-h h2, h2, h1');
            const h2Text = modalH2 ? (modalH2.innerText || modalH2.textContent || '').trim().toLowerCase() : '';
            const headerText = tkHeader ? (tkHeader.innerText || tkHeader.textContent || '').trim().toLowerCase() : '';

            const isUnwantedType = (txt) => {
                if (!txt) return false;
                // Pastikan mencocokkan kata aksi task secara utuh (word boundary), bukan substring username seperti @sukardi atau @likeme
                return /\b(like|likes|suka|sukai|menyukai|comment|comments|komentar|komentari|лайк|коммент)\b/i.test(txt);
            };

            // If active task modal is for Like or Comment: close it immediately and go back to feed!
            const modalTitle = h2Text || headerText;
            if (modalTitle && isUnwantedType(modalTitle)) {
                const closeBtn = document.querySelector('button.xbtn[data-go="feed"], button[data-go="feed"], button.xbtn, [data-go="feed"], button[aria-label="Close"]');
                if (closeBtn) {
                    return { status: "skipped_unwanted_task", taskType: modalTitle, rect: prepClick(closeBtn) };
                }
            }

            // 1. Cek tombol Next task (jika task lama sudah terverifikasi dan menunggu Next)
            let nextBtn = Array.from(document.querySelectorAll('button[data-go="next"], [data-go="next"]')).find(isVisible);
            if (!nextBtn) {
                const btns = Array.from(document.querySelectorAll('button, .btn-p, [role="button"]'));
                nextBtn = btns.find(b => {
                    if (!isVisible(b)) return false;
                    const t = (b.innerText || '').toLowerCase().trim();
                    return t === 'next' || t === 'next task';
                });
            }
            if (nextBtn && !nextBtn.disabled) {
                return { status: "clicked_next_task", rect: prepClick(nextBtn) };
            }

            // 2. Klik tombol Start terlebih dahulu jika modal task baru dibuka
            const startBtn = Array.from(document.querySelectorAll('button[data-go="start"], [data-go="start"]')).find(isVisible);
            if (startBtn && !startBtn.disabled) {
                if (isUnwantedType(h2Text) || isUnwantedType(headerText)) {
                    const closeBtn = document.querySelector('button.xbtn[data-go="feed"], button[data-go="feed"], button.xbtn, [data-go="feed"], button[aria-label="Close"]');
                    if (closeBtn) {
                        return { status: "skipped_unwanted_task", taskType: h2Text || headerText, rect: prepClick(closeBtn) };
                    }
                    return { status: "skipped_unwanted_task", taskType: h2Text || headerText };
                }
                return { status: "clicked_start", text: (startBtn.innerText || startBtn.textContent || 'Start').trim(), rect: prepClick(startBtn) };
            }

            // 3. PRIORITAS UTAMA setelah Start: tombol langsung Open Instagram (<a class="qb" data-go="do-open" aria-label="Open Instagram" href="...">)
            const modalRoot = Array.from(document.querySelectorAll(
                '.tk-modal, .tk-box, .tk-h, [role="dialog"], [class*="modal"]'
            )).find(isVisible) || null;

            const isPostUrl = (u) => {
                const clean = (u || '').toLowerCase();
                return clean.includes('/p/') || clean.includes('/reel/') || clean.includes('/tv/');
            };
            const skipPostTask = () => {
                const closeBtn = document.querySelector('button.xbtn[data-go="feed"], button[data-go="feed"], button.xbtn, [data-go="feed"], button[aria-label="Close"]');
                if (closeBtn) {
                    return { status: "skipped_unwanted_task", taskType: "Post Link (Like/Comment)", rect: prepClick(closeBtn) };
                }
                return { status: "skipped_unwanted_task", taskType: "Post Link (Like/Comment)" };
            };

            const openIgBtn = Array.from((modalRoot || document).querySelectorAll(
                'a[data-go="do-open"], [data-go="do-open"], a.qb[aria-label="Open Instagram"], a[aria-label="Open Instagram"]'
            )).find(isVisible);
            if (openIgBtn) {
                const href = (openIgBtn.getAttribute('href') || openIgBtn.href || '').trim();
                if (href && href.toLowerCase().includes('instagram.com')) {
                    if (isPostUrl(href)) {
                        return skipPostTask();
                    }
                    return { status: "found_link", link: href, isDoOpen: true, rect: prepClick(openIgBtn) };
                }
            }

            const buildModalFoundResult = (link, fallbackBtn) => {
                if (openIgBtn && !openIgBtn.disabled) {
                    return { status: "found_link", link: link, isDoOpen: true, rect: prepClick(openIgBtn) };
                }
                if (fallbackBtn && isVisible(fallbackBtn) && !fallbackBtn.disabled) {
                    return { status: "found_link", link: link, rect: prepClick(fallbackBtn) };
                }
                return { status: "found_link", link: link };
            };

            // Cadangan hanya di dalam modal aktif (jangan pernah ambil link global di halaman feed!)
            if (modalRoot) {
                const allCopyBtns = Array.from(modalRoot.querySelectorAll('button[data-copy], [data-copy]'));
                for (const btn of allCopyBtns) {
                    let link = (btn.getAttribute('data-copy') || '').trim();
                    if (link) {
                        if (!link.includes('instagram.com') && !link.includes('http') && !link.includes(' ') && link.length > 1) {
                            link = 'https://www.instagram.com/' + link.replace(/^@/, '');
                        }
                        if (link.includes('instagram.com')) {
                            if (isPostUrl(link)) {
                                return skipPostTask();
                            }
                            return buildModalFoundResult(link, btn);
                        }
                    }
                }

                const textLinks = Array.from(modalRoot.querySelectorAll('b, span, p, a, .tk-h'));
                for (const el of textLinks) {
                    const t = (el.innerText || el.textContent || '').trim();
                    if (t.includes('instagram.com/') && !t.includes(' ')) {
                        const link = t.startsWith('http') ? t : 'https://' + t;
                        if (!isPostUrl(link)) {
                            return buildModalFoundResult(link, null);
                        }
                    }
                }
            }

            // 4. CADANGAN: Jika link tidak ditemukan sama sekali di modal, tetapi tombol Check my follow ada
            let checkBtn = Array.from(document.querySelectorAll('button[data-go="apicheck"], [data-go="apicheck"]')).find(isVisible);
            if (!checkBtn) {
                const btns = Array.from(document.querySelectorAll('button, .btn-p, [role="button"]'));
                checkBtn = btns.find(b => {
                    if (!isVisible(b)) return false;
                    const t = (b.innerText || '').trim().toLowerCase();
                    return t.includes('check my follow') || t.includes('check again');
                });
            }
            if (checkBtn && !checkBtn.disabled) {
                return { status: "clicked_check_my_follow", text: (checkBtn.innerText || checkBtn.textContent || '').trim(), rect: prepClick(checkBtn) };
            }

            // 5. PROTEKSI PENTING: Jika modal task sedang terbuka, JANGAN klik baris di latar belakang feed!
            const isModalOpen = Array.from(document.querySelectorAll(
                '.tk-h, .tk-modal, .tk-box, button.xbtn[data-go="feed"], [data-go="start"], [data-go="do-open"], [data-go="apicheck"], [data-go="next"]'
            )).some(isVisible);
            if (isModalOpen) {
                return { status: "waiting_modal", preview: "Modal task aktif sedang memuat..." };
            }

            // Click available task row (STRICTLY Follow tasks only, ignore Like and Comment)
            let rows = Array.from(document.querySelectorAll(
                '.trow, button.trow, a.trow, div.trow, [data-coach="row"], [data-row], [class*="trow"], [class*="task-row"], [class*="taskRow"]'
            ));

            // Fallback: Jika class .trow tidak ditemukan, cari elemen dengan teks "Follow on Instagram"
            if (rows.length === 0) {
                const textNodes = Array.from(document.querySelectorAll('button, a, div[role="button"], div, span, p, h3, h4'));
                const followNodes = textNodes.filter(el => {
                    const t = (el.innerText || el.textContent || '').trim().toLowerCase();
                    return t === 'follow on instagram' || t.startsWith('follow on instagram');
                });
                rows = followNodes.map(el => {
                    return el.closest('button, a, [role="button"], div[tabindex], [class*="row"], .trow') || el;
                });
            }

            const getRowTitle = (el) => {
                const titleEl = el.querySelector('h1, h2, h3, h4, .title, [class*="title"], b, strong');
                if (titleEl) {
                    return (titleEl.innerText || titleEl.textContent || '').trim().toLowerCase();
                }
                const full = (el.innerText || el.textContent || '').trim().toLowerCase();
                return full.split('\n')[0] || full.substring(0, 40);
            };

            // STRICT: Hanya ambil row yang BENAR-BENAR merupakan task Follow
            let availableRow = rows.find(r => {
                const title = getRowTitle(r);
                const full = (r.innerText || r.textContent || '').toLowerCase();
                const isFollow = /\b(follow|ikuti|berlangganan|подпис)\b/i.test(title) || 
                                 full.includes('follow on instagram') || 
                                 full.includes('ikuti di instagram') ||
                                 /\bfollow\b/i.test(full);
                const isBad = isUnwantedType(title) || 
                              isUnwantedType(full) || 
                              full.includes('paid') || 
                              full.includes('on review');
                return isFollow && !isBad;
            });

            if (availableRow && isVisible(availableRow)) {
                return {
                    status: "clicked_row",
                    text: (availableRow.innerText || availableRow.textContent || '').trim(),
                    rect: prepClick(availableRow)
                };
            }

            // Check if rows exist in feed but ALL of them are Like/Comment tasks
            if (rows.length > 0 && !availableRow) {
                return { status: "no_follow_tasks_available" };
            }

            return {
                status: "waiting",
                url: curUrl,
                title: curTitle,
                preview: cleanText.substring(0, 100)
            };
        })()
"#;

impl SocialAutomation {
    pub async fn connect(
        worker_id: usize,
        endpoint: &str,
        min_delay_secs: u64,
        max_delay_secs: u64,
        initial_delay_secs: u64,
        fast_mode: bool,
        background_mode: bool,
    ) -> Result<Self> {
        if background_mode {
            crate::batch_orchestrator::win_zorder::ensure_endpoint_pid(endpoint).await;
        }

        crate::tui::worker_log(worker_id, format!("Menghubungkan tab PR.Social di {endpoint}..."));
        let pr_browser = Browser::connect_for_worker(endpoint, Some("pr.social"), worker_id).await
            .with_context(|| format!("[Worker #{worker_id}] Cannot find PR.Social tab on {endpoint}. Ensure PR.Social is open."))?;

        crate::tui::worker_log(worker_id, format!("Menyiapkan tab Instagram di {endpoint}..."));
        let ig_browser = if background_mode {
            let guard = crate::batch_orchestrator::win_zorder::begin_background_tab_switch(endpoint);
            let res = Browser::ensure_tab_for_worker(endpoint, "instagram.com", "https://www.instagram.com/accounts/edit/", worker_id).await;
            guard.finish();
            res
        } else {
            Browser::ensure_tab_for_worker(endpoint, "instagram.com", "https://www.instagram.com/accounts/edit/", worker_id).await
        }
        .with_context(|| format!("[Worker #{worker_id}] Cannot connect to Instagram tab on {endpoint}."))?;
        let _ = ig_browser.block_video_urls().await;

        let ig_username = Self::fetch_ig_username(&ig_browser).await.unwrap_or_default();
        let ig_label = if !ig_username.is_empty() {
            crate::server::cache_account(worker_id, &ig_username).await;
            format!("@{ig_username} (ACTIVE)")
        } else {
            crate::server::get_cached_account(worker_id)
                .await
                .map(|u| format!("@{u} (ACTIVE)"))
                .unwrap_or_else(|| "-".into())
        };
        crate::tui::update_worker(worker_id, None, Some("ACTIVE"), Some(&ig_label), Some("Terhubung, siap mulai"));

        let logger = TaskLogger::new(worker_id)?;

        let mut instance = Self {
            worker_id,
            endpoint: endpoint.to_string(),
            pr_browser,
            ig_browser,
            logger,
            min_delay_secs,
            max_delay_secs,
            batch_min: if fast_mode { usize::MAX } else { 12 },
            batch_max: if fast_mode { usize::MAX } else { 20 },
            cooldown_min_secs: if fast_mode { 0 } else { 90 },
            cooldown_max_secs: if fast_mode { 0 } else { 180 },
            skip_chance_pct: if fast_mode { 0 } else { 5 },
            initial_delay_secs: if fast_mode { 0 } else { initial_delay_secs },
            fast_mode,
            background_mode,
            ig_username,
            active_tab: None,
            pending_unfinished_task: false,
        };

        // Selalu aktifkan tab PR.Social agar tab yang terbuka sesuai dengan task yang dikerjakan;
        // di background_mode, window Chrome tetap ditahan di HWND_BOTTOM.
        let _ = instance.focus_tab(ActiveTab::PrSocial).await;
        tokio::time::sleep(Duration::from_millis(500)).await;

        Ok(instance)
    }

    /// Mengaktifkan tab target secara nyata di dalam jendela Chrome (Page.bringToFront).
    /// Saat `background_mode` aktif, guard Z-order menahan jendela Chrome di HWND_BOTTOM
    /// tanpa mencuri fokus dari window user yang sedang terbuka.
    async fn focus_tab(&mut self, tab: ActiveTab) -> Result<()> {
        if self.active_tab == Some(tab) {
            return Ok(());
        }
        let browser = match tab {
            ActiveTab::PrSocial => &self.pr_browser,
            ActiveTab::Instagram => &self.ig_browser,
        };

        if self.background_mode {
            let guard = crate::batch_orchestrator::win_zorder::begin_background_tab_switch(&self.endpoint);
            let res = browser.bring_to_front().await;
            guard.finish();
            res?;
        } else {
            browser.bring_to_front().await?;
        }

        self.active_tab = Some(tab);
        Ok(())
    }

    async fn recover_tab(&mut self, tab: ActiveTab) -> Result<()> {
        let (target_filter, default_url) = match tab {
            ActiveTab::PrSocial => ("pr.social", "https://www.pr.social/tasks"),
            ActiveTab::Instagram => ("instagram.com", "https://www.instagram.com/accounts/edit/"),
        };

        let browser = if self.background_mode {
            let guard = crate::batch_orchestrator::win_zorder::begin_background_tab_switch(&self.endpoint);
            let res = Browser::ensure_tab_for_worker(&self.endpoint, target_filter, default_url, self.worker_id).await;
            guard.finish();
            res?
        } else {
            Browser::ensure_tab_for_worker(&self.endpoint, target_filter, default_url, self.worker_id).await?
        };

        match tab {
            ActiveTab::PrSocial => self.pr_browser = browser,
            ActiveTab::Instagram => {
                let _ = browser.block_video_urls().await;
                self.ig_browser = browser;
            }
        }
        self.active_tab = None;
        Ok(())
    }

    fn ensure_background_zorder(&self) {
        if self.background_mode {
            crate::batch_orchestrator::win_zorder::ensure_below_non_worker(&self.endpoint);
        }
    }

    /// Klik fisik via CDP mouse events pada elemen PR.Social yang ditandai `data-pr-click-target="1"`.
    async fn click_pr_rect_or_fallback(&self, res: &Value) -> Result<()> {
        let clicked_cdp = if let Some(rect) = res.get("rect") {
            let rx = rect["x"].as_f64().unwrap_or(0.0);
            let ry = rect["y"].as_f64().unwrap_or(0.0);
            let rw = rect["width"].as_f64().unwrap_or(0.0);
            let rh = rect["height"].as_f64().unwrap_or(0.0);
            if rw > 2.0 && rh > 2.0 {
                input::fast_cdp_click(&self.pr_browser, rx, ry, rw, rh).await.is_ok()
            } else {
                false
            }
        } else {
            false
        };

        if !clicked_cdp {
            let _ = self.pr_browser.evaluate(r#"
                (() => {
                    const el = document.querySelector('[data-pr-click-target="1"]');
                    if (el) {
                        el.removeAttribute('data-pr-click-target');
                        el.click();
                    }
                })()
            "#).await;
        } else {
            let _ = self.pr_browser.evaluate(r#"
                (() => {
                    document.querySelectorAll('[data-pr-click-target]').forEach(e => e.removeAttribute('data-pr-click-target'));
                })()
            "#).await;
        }
        Ok(())
    }

    pub async fn run_loop(&mut self, max_tasks: Option<usize>, session_limit: Option<usize>) -> Result<LoopResult> {
        let wid = self.worker_id;
        let session_start = Instant::now();
        let target_total = max_tasks.unwrap_or(0);
        crate::tui::update_worker(wid, Some((0, target_total)), Some("ACTIVE"), None, Some("Memulai loop task..."));

        // Catch accounts that already open onto an IG checkpoint/suspended/login screen.
        let _ = self.focus_tab(ActiveTab::Instagram).await;
        let startup_state = self.inspect_instagram_account_health().await;
        match startup_state {
            IgPageState::Checkpoint(detail) => {
                let ig_label = if self.ig_username.is_empty() {
                    "CHECKPOINT".to_string()
                } else {
                    format!("@{} (CHECKPOINT)", self.ig_username)
                };
                crate::tui::update_worker(wid, Some((0, target_total)), Some("CHECKPOINT"), Some(&ig_label), Some("Butuh verifikasi manual IG"));
                crate::tui::worker_log(wid, format!("FATAL: Akun Instagram sudah dalam status Checkpoint/Verifikasi! ({detail})"));
                crate::server::record_verification_alert(wid, &self.ig_username, "Instagram Checkpoint", &detail).await;
                return Ok(LoopResult::InstagramCheckpoint(detail));
            }
            IgPageState::Suspended(detail) => {
                let ig_label = if self.ig_username.is_empty() {
                    "SUSPENDED".to_string()
                } else {
                    format!("@{} (SUSPENDED)", self.ig_username)
                };
                crate::tui::update_worker(wid, Some((0, target_total)), Some("SUSPENDED"), Some(&ig_label), Some("Akun IG ditangguhkan / suspended"));
                crate::tui::worker_log(wid, format!("FATAL: Akun Instagram terkena SUSPEND! ({detail})"));
                crate::server::record_verification_alert(wid, &self.ig_username, "Instagram Suspended", &detail).await;
                return Ok(LoopResult::InstagramSuspended(detail));
            }
            IgPageState::LoginRequired(detail) => {
                let ig_label = if self.ig_username.is_empty() {
                    "LOGIN".to_string()
                } else {
                    format!("@{} (LOGIN)", self.ig_username)
                };
                crate::tui::update_worker(wid, Some((0, target_total)), Some("LOGIN"), Some(&ig_label), Some("Perlu login ulang IG"));
                crate::tui::worker_log(wid, format!("FATAL: Akun Instagram belum login / sesi habis! ({detail})"));
                crate::server::record_verification_alert(wid, &self.ig_username, "Login Required", &detail).await;
                return Ok(LoopResult::InstagramLoginRequired(detail));
            }
            IgPageState::Healthy | IgPageState::ActionRestricted(_) | IgPageState::Loading => {
                // Jika worker sebelumnya kena alert tetapi sekarang akun sudah normal, bersihkan alert lama otomatis.
                crate::server::clear_alert(wid).await;
            }
        }

        // Kembalikan tab aktif ke PR.Social sebelum menunggu / mencari task
        let _ = self.focus_tab(ActiveTab::PrSocial).await;

        if !self.fast_mode && self.initial_delay_secs > 0 {
            crate::tui::worker_log(wid, format!("Desync delay {}s sebelum mulai", self.initial_delay_secs));
            tokio::time::sleep(Duration::from_secs(self.initial_delay_secs)).await;
        }

        let mut completed: usize = 0;
        let mut errors: usize = 0;
        let mut consecutive_errors: usize = 0;
        let mut consecutive_stuck_errors: usize = 0;
        let mut consecutive_action_restricted: usize = 0;
        let mut session_completed: usize = 0;
        let mut pr_missing_quick_reloads: u8 = 0;
        let mut pr_missing_waited_one_min: bool = false;
        let mut next_batch_target = if self.fast_mode {
            usize::MAX
        } else {
            rand::rng().random_range(self.batch_min..=self.batch_max)
        };

        let session_cap = if self.fast_mode {
            None
        } else {
            session_limit.map(|base| {
                let jitter = rand::rng().random_range(0..=15);
                let cap = base.saturating_sub(8) + jitter;
                crate::tui::worker_log(wid, format!("Session limit: istirahat panjang setelah {cap} task"));
                cap
            })
        };

        if self.fast_mode {
            crate::tui::worker_log(wid, format!("Fast mode aktif (jeda antar-task {}s)", self.min_delay_secs));
        } else {
            crate::tui::worker_log(wid, format!("Jeda antar-task {}-{}s", self.min_delay_secs, self.max_delay_secs));
        }

        loop {
            if let Some(max) = max_tasks {
                if completed >= max {
                    crate::tui::update_worker(wid, Some((completed, target_total)), Some("DONE"), None, Some("Target task batch tercapai"));
                    crate::tui::worker_log(wid, format!("Mencapai target {max} task. Selesai."));
                    break;
                }
            }

            if !self.fast_mode {
                if let Some(cap) = session_cap {
                    if session_completed >= cap {
                        let break_secs = rand::rng().random_range(900..=1800);
                        crate::tui::update_worker(wid, None, Some("BREAK"), None, Some("Session break panjang"));
                        crate::tui::worker_log(wid, format!("Session break {:.0} menit...", break_secs as f64 / 60.0));
                        countdown(wid, break_secs, 60).await;
                        session_completed = 0;
                        let new_cap = session_limit.unwrap_or(80).saturating_sub(8) + rand::rng().random_range(0..=15_usize);
                        crate::tui::worker_log(wid, format!("Session berikutnya setelah {new_cap} task"));
                        next_batch_target = completed + rand::rng().random_range(self.batch_min..=self.batch_max);
                    }
                }
            }

            if !self.fast_mode && self.skip_chance_pct > 0 {
                if rand::rng().random_range(0..100_u32) < self.skip_chance_pct {
                    crate::tui::worker_log(wid, "Melewati task (random skip)");
                    let _ = self.focus_tab(ActiveTab::PrSocial).await;
                    let _ = self.click_next_task_js().await;
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                }
            }

            crate::tui::update_worker(wid, Some((completed, target_total)), Some("ACTIVE"), None, Some(&format!("Task #{} mencari di PR.Social", completed + 1)));
            let task_start = Instant::now();

            match self.execute_single_task(target_total).await {
                Ok(info) => {
                    completed += 1;
                    session_completed += 1;
                    consecutive_errors = 0;
                    consecutive_stuck_errors = 0;
                    consecutive_action_restricted = 0;
                    self.pending_unfinished_task = false;
                    pr_missing_quick_reloads = 0;
                    pr_missing_waited_one_min = false;
                    let dur = task_start.elapsed().as_millis() as u64;
                    let handle = short_ig_target(&info);
                    crate::tui::update_worker(wid, Some((completed, target_total)), Some("ACTIVE"), None, Some(&format!("OK {handle} ({dur}ms)")));
                    crate::tui::worker_log(wid, format!("[OK] Task #{completed} ({dur}ms): {info}"));
                    if completed % 5 == 0 {
                        let snap = crate::cdp::traffic_snapshot();
                        let w_bytes = snap.by_worker.get(&wid).copied().unwrap_or(0);
                        crate::tui::worker_log(
                            wid,
                            format!(
                                "Data W#{wid}: {} | Total sesi: {} (IG {} | Vid {} | Img {} | PR {})",
                                crate::cdp::format_bytes(w_bytes),
                                crate::cdp::format_bytes(snap.summary.total_bytes),
                                crate::cdp::format_bytes(snap.summary.ig_bytes),
                                crate::cdp::format_bytes(snap.summary.media_bytes),
                                crate::cdp::format_bytes(snap.summary.image_bytes),
                                crate::cdp::format_bytes(snap.summary.pr_bytes),
                            ),
                        );
                    }

                    if let Err(e) = self.logger.log_task(&TaskRecord {
                        timestamp: Local::now().to_rfc3339(),
                        worker_id: wid,
                        task_number: completed,
                        instagram_url: info.clone(),
                        action: "followed".into(),
                        duration_ms: dur,
                        status: "success".into(),
                        error: None,
                    }) {
                        crate::tui::worker_log(wid, format!("Log error: {e}"));
                    }

                    if should_take_ten_task_cooldown(self.fast_mode, completed, max_tasks) {
                        crate::tui::update_worker(wid, None, Some("COOLDOWN"), None, Some("Istirahat 60s setiap 10 task"));
                        crate::tui::worker_log(wid, format!("Cooldown 60 detik setelah {completed} task..."));
                        countdown(wid, 60, 10).await;
                        let _ = self.focus_tab(ActiveTab::PrSocial).await;
                        let _ = self.pr_browser.reload().await;
                        self.ensure_background_zorder();
                        tokio::time::sleep(Duration::from_millis(2000)).await;

                        let break_info = self.check_safety_break_details().await.unwrap_or_default();
                        if break_info.detected {
                            crate::tui::update_worker(wid, None, Some("BREAK"), None, Some("Terdeteksi safety break PR.Social"));
                            let total_secs = session_start.elapsed().as_secs();
                            let _ = self.logger.write_summary(completed, errors, total_secs);
                            return Ok(LoopResult::SafetyBreak(break_info));
                        }
                    } else if !self.fast_mode && completed >= next_batch_target {
                        let cool = rand::rng().random_range(self.cooldown_min_secs..=self.cooldown_max_secs);
                        crate::tui::update_worker(wid, None, Some("COOLDOWN"), None, Some(&format!("Batch cooldown {cool}s")));
                        countdown(wid, cool, 15).await;
                        let next_step = rand::rng().random_range(self.batch_min..=self.batch_max);
                        next_batch_target = completed + next_step;
                    }
                }
                Err(e) => {
                    errors += 1;
                    let dur = task_start.elapsed().as_millis() as u64;
                    let err_msg = format!("{e:#}");

                    if err_msg.contains("FOLLOWS_BEING_CHECKED") {
                        crate::tui::update_worker(
                            wid,
                            Some((completed, target_total)),
                            Some("DONE"),
                            None,
                            Some("PR cek follow — tunggu worker lain"),
                        );
                        crate::tui::worker_log(
                            wid,
                            format!("PR.Social 'Your follows are being checked' terdeteksi setelah {completed} task. Menyelesaikan worker ini dan menunggu worker lain di batch yang sama."),
                        );
                        let total_secs = session_start.elapsed().as_secs();
                        let _ = self.logger.write_summary(completed, errors.saturating_sub(1), total_secs);
                        return Ok(LoopResult::FollowsBeingChecked(completed));
                    }

                    if err_msg.contains("SAFETY_BREAK_DETECTED") {
                        let details = self.check_safety_break_details().await.unwrap_or_default();
                        crate::tui::update_worker(
                            wid,
                            Some((completed, target_total)),
                            Some("BREAK"),
                            None,
                            Some(&format!("Safety break {}", details.display_duration)),
                        );
                        crate::tui::worker_log(wid, format!("Safety break terdeteksi ({} / sisa {}s)", details.display_duration, details.remaining_seconds));
                        let total_secs = session_start.elapsed().as_secs();
                        let _ = self.logger.write_summary(completed, errors, total_secs);
                        return Ok(LoopResult::SafetyBreak(details));
                    }

                    if let Some(detail) = err_msg.strip_prefix("INSTAGRAM_SUSPENDED:").map(|s| s.trim().to_string()) {
                        let ig_label = if self.ig_username.is_empty() {
                            "SUSPENDED".to_string()
                        } else {
                            format!("@{} (SUSPENDED)", self.ig_username)
                        };
                        crate::tui::update_worker(
                            wid,
                            Some((completed, target_total)),
                            Some("SUSPENDED"),
                            Some(&ig_label),
                            Some("Akun IG ditangguhkan / suspended"),
                        );
                        crate::tui::worker_log(wid, format!("FATAL: Akun Instagram terkena SUSPEND! ({detail})"));
                        let total_secs = session_start.elapsed().as_secs();
                        let _ = self.logger.write_summary(completed, errors, total_secs);
                        crate::server::record_verification_alert(wid, &self.ig_username, "Instagram Suspended", &detail).await;
                        return Ok(LoopResult::InstagramSuspended(detail));
                    }

                    if let Some(detail) = err_msg.strip_prefix("INSTAGRAM_CHECKPOINT:").map(|s| s.trim().to_string()) {
                        let ig_label = if self.ig_username.is_empty() {
                            "CHECKPOINT".to_string()
                        } else {
                            format!("@{} (CHECKPOINT)", self.ig_username)
                        };
                        crate::tui::update_worker(
                            wid,
                            Some((completed, target_total)),
                            Some("CHECKPOINT"),
                            Some(&ig_label),
                            Some("Butuh verifikasi manual IG"),
                        );
                        crate::tui::worker_log(wid, format!("FATAL: Instagram Checkpoint terdeteksi! ({detail})"));
                        let total_secs = session_start.elapsed().as_secs();
                        let _ = self.logger.write_summary(completed, errors, total_secs);
                        crate::server::record_verification_alert(wid, &self.ig_username, "Instagram Checkpoint", &detail).await;
                        return Ok(LoopResult::InstagramCheckpoint(detail));
                    }

                    if let Some(detail) = err_msg.strip_prefix("INSTAGRAM_ACTION_RESTRICTED:").map(|s| s.trim().to_string()) {
                        consecutive_action_restricted += 1;
                        if consecutive_action_restricted >= 10 {
                            let ig_label = if self.ig_username.is_empty() {
                                "RESTRICTED".to_string()
                            } else {
                                format!("@{} (RESTRICTED)", self.ig_username)
                            };
                            crate::tui::update_worker(
                                wid,
                                Some((completed, target_total)),
                                Some("RESTRICTED"),
                                Some(&ig_label),
                                Some("SLEEP: IG Limit 10x berturut-turut"),
                            );
                            crate::tui::worker_log(wid, format!("SLEEP: Warning 'We limit how often' muncul 10x berturut-turut! ({detail}) — nyalakan manual di localhost:8888 setelah pulih"));
                            let total_secs = session_start.elapsed().as_secs();
                            let _ = self.logger.write_summary(completed, errors, total_secs);
                            crate::server::record_verification_alert(wid, &self.ig_username, "Instagram Try Again Later", &detail).await;
                            return Ok(LoopResult::InstagramActionRestricted(detail));
                        }

                        crate::tui::update_worker(
                            wid,
                            Some((completed, target_total)),
                            Some("RETRY"),
                            None,
                            Some(&format!("IG Limit ({consecutive_action_restricted}/10)")),
                        );
                        crate::tui::worker_log(wid, format!("Warning IG limit ({consecutive_action_restricted}/10 berturut-turut): {detail} — reload PR.Social & lanjut..."));
                        let _ = self.focus_tab(ActiveTab::PrSocial).await;
                        let _ = self.pr_browser.navigate("https://www.pr.social/tasks").await;
                        self.ensure_background_zorder();
                        let err_wait = if self.fast_mode { 2 } else { 5 };
                        tokio::time::sleep(Duration::from_secs(err_wait)).await;
                        continue;
                    }

                    if let Some(detail) = err_msg.strip_prefix("INSTAGRAM_LOGIN_REQUIRED:").map(|s| s.trim().to_string()) {
                        let ig_label = if self.ig_username.is_empty() {
                            "LOGIN".to_string()
                        } else {
                            format!("@{} (LOGIN)", self.ig_username)
                        };
                        crate::tui::update_worker(
                            wid,
                            Some((completed, target_total)),
                            Some("LOGIN"),
                            Some(&ig_label),
                            Some("Perlu login ulang IG"),
                        );
                        crate::tui::worker_log(wid, format!("FATAL: Sesi Instagram perlu login ulang! ({detail})"));
                        let total_secs = session_start.elapsed().as_secs();
                        let _ = self.logger.write_summary(completed, errors, total_secs);
                        crate::server::record_verification_alert(wid, &self.ig_username, "Login Required", &detail).await;
                        return Ok(LoopResult::InstagramLoginRequired(detail));
                    }

                    if !err_msg.contains("FOLLOW_BUTTON_NOT_FOUND")
                        && !err_msg.contains("PR_CHECK_STUCK")
                        && !err_msg.contains("UNFINISHED_TASK_STUCK")
                        && !err_msg.contains("INSTAGRAM_ACTION_RESTRICTED")
                    {
                        match self.inspect_instagram_state().await {
                            Ok(IgPageState::Suspended(detail)) => {
                                let ig_label = if self.ig_username.is_empty() {
                                    "SUSPENDED".to_string()
                                } else {
                                    format!("@{} (SUSPENDED)", self.ig_username)
                                };
                                crate::tui::update_worker(wid, Some((completed, target_total)), Some("SUSPENDED"), Some(&ig_label), Some("Akun IG ditangguhkan / suspended"));
                                crate::tui::worker_log(wid, format!("FATAL: Akun Instagram terkena SUSPEND! ({detail})"));
                                let total_secs = session_start.elapsed().as_secs();
                                let _ = self.logger.write_summary(completed, errors, total_secs);
                                crate::server::record_verification_alert(wid, &self.ig_username, "Instagram Suspended", &detail).await;
                                return Ok(LoopResult::InstagramSuspended(detail));
                            }
                            Ok(IgPageState::Checkpoint(detail)) => {
                                let ig_label = if self.ig_username.is_empty() {
                                    "CHECKPOINT".to_string()
                                } else {
                                    format!("@{} (CHECKPOINT)", self.ig_username)
                                };
                                crate::tui::update_worker(wid, Some((completed, target_total)), Some("CHECKPOINT"), Some(&ig_label), Some("Butuh verifikasi manual IG"));
                                crate::tui::worker_log(wid, format!("FATAL: Instagram Checkpoint terdeteksi! ({detail})"));
                                let total_secs = session_start.elapsed().as_secs();
                                let _ = self.logger.write_summary(completed, errors, total_secs);
                                crate::server::record_verification_alert(wid, &self.ig_username, "Instagram Checkpoint", &detail).await;
                                return Ok(LoopResult::InstagramCheckpoint(detail));
                            }
                            Ok(IgPageState::LoginRequired(detail)) => {
                                let ig_label = if self.ig_username.is_empty() {
                                    "LOGIN".to_string()
                                } else {
                                    format!("@{} (LOGIN)", self.ig_username)
                                };
                                crate::tui::update_worker(wid, Some((completed, target_total)), Some("LOGIN"), Some(&ig_label), Some("Perlu login ulang IG"));
                                crate::tui::worker_log(wid, format!("FATAL: Sesi Instagram perlu login ulang! ({detail})"));
                                let total_secs = session_start.elapsed().as_secs();
                                let _ = self.logger.write_summary(completed, errors, total_secs);
                                crate::server::record_verification_alert(wid, &self.ig_username, "Login Required", &detail).await;
                                return Ok(LoopResult::InstagramLoginRequired(detail));
                            }
                            _ => {}
                        }
                    }

                    let is_account_missing = err_msg.contains("ACCOUNT_NOT_FOUND")
                        || self.check_account_not_found().await.unwrap_or(false);

                    if is_account_missing {
                        if pr_missing_quick_reloads < 3 {
                            pr_missing_quick_reloads += 1;
                            crate::tui::update_worker(
                                wid,
                                Some((completed, target_total)),
                                Some("RETRY"),
                                None,
                                Some(&format!("PR.Social delay, reload ({pr_missing_quick_reloads}/3)")),
                            );
                            crate::tui::worker_log(
                                wid,
                                format!("PR.Social menampilkan 'cannot/couldn't find IG' (kemungkinan delay sync), reload ({pr_missing_quick_reloads}/3)..."),
                            );
                            let _ = self.focus_tab(ActiveTab::PrSocial).await;
                            let _ = self.pr_browser.navigate("https://www.pr.social/tasks").await;
                            self.ensure_background_zorder();
                            tokio::time::sleep(Duration::from_millis(2500)).await;
                            continue;
                        }

                        if !pr_missing_waited_one_min {
                            pr_missing_waited_one_min = true;
                            crate::tui::worker_log(
                                wid,
                                "PR.Social masih menampilkan 'cannot/couldn't find IG'. Menunggu 1 menit lalu reload & coba lagi...",
                            );
                            countdown(wid, 60, 15).await;
                            let _ = self.focus_tab(ActiveTab::PrSocial).await;
                            let _ = self.pr_browser.navigate("https://www.pr.social/tasks").await;
                            self.ensure_background_zorder();
                            tokio::time::sleep(Duration::from_millis(2500)).await;
                            continue;
                        }

                        let ig_label = if self.ig_username.is_empty() {
                            "SLEEP".to_string()
                        } else {
                            format!("@{} (SLEEP)", self.ig_username)
                        };
                        crate::tui::update_worker(
                            wid,
                            Some((completed, target_total)),
                            Some("SLEEP"),
                            Some(&ig_label),
                            Some("PR.Social delay — tidur hingga batch berikutnya"),
                        );
                        crate::tui::worker_log(
                            wid,
                            "PR.Social masih belum update setelah reload & tunggu 1 menit. Worker tidur sementara hingga ditugaskan batch kembali.",
                        );
                        let total_secs = session_start.elapsed().as_secs();
                        let _ = self.logger.write_summary(completed, errors, total_secs);
                        return Ok(LoopResult::AccountNotFound("PR.Social delay: couldn't/cannot find your Instagram account".into()));
                    }

                    let is_not_logged_in = err_msg.contains("NOT_LOGGED_IN")
                        || self.check_pr_not_logged_in().await.unwrap_or(false);

                    if is_not_logged_in {
                        crate::tui::worker_log(wid, "PR.Social mengarah ke /login (belum login). Menjeda worker...");
                        let total_secs = session_start.elapsed().as_secs();
                        let _ = self.logger.write_summary(completed, errors, total_secs);
                        crate::server::record_verification_alert(
                            wid,
                            "",
                            "PR.Social Login Required",
                            "PR.Social mengarah ke /login (belum login)",
                        )
                        .await;
                        crate::tui::update_worker(
                            wid,
                            Some((completed, target_total)),
                            Some("LOGIN"),
                            None,
                            Some("PR.Social /login (belum login)"),
                        );
                        return Ok(LoopResult::NotLoggedIn("PR.Social redirected to /login".into()));
                    }

                    consecutive_errors += 1;
                    if err_msg.contains("PR_CHECK_STUCK") || err_msg.contains("UNFINISHED_TASK_STUCK") {
                        self.pending_unfinished_task = true;
                        consecutive_stuck_errors += 1;
                    } else {
                        consecutive_stuck_errors = 0;
                    }

                    crate::tui::update_worker(wid, Some((completed, target_total)), Some("ERROR"), None, Some(&format!("Retry: {err_msg}")));
                    crate::tui::worker_log(wid, format!("[ERROR] Task gagal: {e:#}"));

                    let _ = self.logger.log_task(&TaskRecord {
                        timestamp: Local::now().to_rfc3339(),
                        worker_id: wid,
                        task_number: completed + 1,
                        instagram_url: String::new(),
                        action: "error".into(),
                        duration_ms: dur,
                        status: "error".into(),
                        error: Some(format!("{e:#}")),
                    });

                    if consecutive_stuck_errors >= 3 {
                        crate::tui::worker_log(
                            wid,
                            "Task PR.Social masih macet setelah 3x Check my follow. Menghentikan worker batch ini agar tidak loop terus.",
                        );
                        let total_secs = session_start.elapsed().as_secs();
                        let _ = self.logger.write_summary(completed, errors, total_secs);
                        return Err(e);
                    }

                    if consecutive_errors >= 8 {
                        crate::tui::worker_log(
                            wid,
                            "Error berturut-turut mencapai 8x tanpa task selesai. Menghentikan worker batch ini agar tidak loop tanpa henti.",
                        );
                        let total_secs = session_start.elapsed().as_secs();
                        let _ = self.logger.write_summary(completed, errors, total_secs);
                        return Err(e);
                    }

                    if err_msg.contains("closed connection") || err_msg.contains("CDP command") || err_msg.contains("WebSocket") || err_msg.contains("Target") {
                        crate::tui::worker_log(wid, "Koneksi tab terputus, memulihkan tab...");
                        let _ = self.recover_tab(ActiveTab::PrSocial).await;
                        let _ = self.recover_tab(ActiveTab::Instagram).await;
                    }

                    crate::tui::worker_log(wid, "Reload PR.Social ke /tasks sebelum retry...");
                    let _ = self.focus_tab(ActiveTab::PrSocial).await;
                    let _ = self.pr_browser.navigate("https://www.pr.social/tasks").await;
                    self.ensure_background_zorder();

                    let err_wait = if self.fast_mode { 2 } else { 5 };
                    tokio::time::sleep(Duration::from_secs(err_wait)).await;
                }
            }

            let task_delay = if self.fast_mode {
                self.min_delay_secs
            } else {
                weighted_delay(self.min_delay_secs, self.max_delay_secs)
            };

            if task_delay > 0 {
                crate::tui::worker_log(wid, format!("Jeda antar-task {task_delay}s..."));
                tokio::time::sleep(Duration::from_secs(task_delay)).await;
            }
        }

        let total_secs = session_start.elapsed().as_secs();
        let _ = self.logger.write_summary(completed, errors, total_secs);
        crate::tui::worker_log(wid, format!("Selesai: {completed} task, {errors} error ({total_secs}s). Log: {}", self.logger.path().display()));

        Ok(LoopResult::Completed(completed))
    }

    pub async fn execute_single_task(&mut self, _target_total: usize) -> Result<String> {
        let wid = self.worker_id;

        self.focus_tab(ActiveTab::PrSocial).await?;
        let switch_wait = if self.fast_mode { 100 } else { rand::rng().random_range(500..=1200_u64) };
        tokio::time::sleep(Duration::from_millis(switch_wait)).await;

        if !self.fast_mode {
            let read_wait = rand::rng().random_range(1200..=3000_u64);
            tokio::time::sleep(Duration::from_millis(read_wait)).await;
        }

        let target_url = self.start_task_and_get_link().await?;
        let handle = short_ig_target(&target_url);
        crate::tui::worker_log(wid, format!("Buka profil {handle}"));

        if self.focus_tab(ActiveTab::Instagram).await.is_err() {
            crate::tui::worker_log(wid, "Memulihkan tab Instagram...");
            if self.recover_tab(ActiveTab::Instagram).await.is_ok() {
                let _ = self.focus_tab(ActiveTab::Instagram).await;
            }
        }

        let tab_switch_wait = if self.fast_mode { 100 } else { rand::rng().random_range(600..=1500_u64) };
        tokio::time::sleep(Duration::from_millis(tab_switch_wait)).await;

        if let Err(e) = self.ig_browser.navigate(&target_url).await {
            let e_str = format!("{e:#}");
            if e_str.contains("closed connection") || e_str.contains("CDP command") {
                crate::tui::worker_log(wid, "Reconnect tab Instagram setelah putus...");
                if self.recover_tab(ActiveTab::Instagram).await.is_ok() {
                    let _ = self.focus_tab(ActiveTab::Instagram).await;
                    self.ig_browser.navigate(&target_url).await?;
                } else {
                    return Err(e);
                }
            } else {
                return Err(e);
            }
        }
        self.ensure_background_zorder();

        let load_wait = if self.fast_mode { 1200 } else { rand::rng().random_range(2500..=4000_u64) };
        tokio::time::sleep(Duration::from_millis(load_wait)).await;

        match self.inspect_instagram_state().await? {
            IgPageState::Suspended(detail) => anyhow::bail!("INSTAGRAM_SUSPENDED: {detail}"),
            IgPageState::Checkpoint(detail) => anyhow::bail!("INSTAGRAM_CHECKPOINT: {detail}"),
            IgPageState::LoginRequired(detail) => anyhow::bail!("INSTAGRAM_LOGIN_REQUIRED: {detail}"),
            IgPageState::ActionRestricted(detail) => {
                crate::tui::worker_log(wid, format!("Dialog IG terlihat sebelum follow ({detail}) — tutup lalu coba follow"));
                let _ = self.dismiss_ig_restriction_dialog().await;
            }
            IgPageState::Healthy | IgPageState::Loading => {}
        }

        if self.is_ig_target_unavailable().await.unwrap_or(false) {
            return self.finish_pr_task_with_check(&target_url, "Akun IG target tidak tersedia").await;
        }

        let scroll_amount = rand::rng().random_range(120.0..=220.0);
        let _ = input::fast_micro_scroll(&self.ig_browser, scroll_amount).await;
        let scroll_wait = if self.fast_mode { 200 } else { 500 };
        tokio::time::sleep(Duration::from_millis(scroll_wait)).await;

        if !self.fast_mode {
            self.browse_instagram_profile().await;
        }

        crate::tui::worker_log(wid, format!("Klik Follow {handle}"));
        let follow_outcome = self.click_instagram_follow().await?;

        let check_jitter_ms = match follow_outcome {
            FollowOutcome::Followed => rand::rng().random_range(1500..=2500_u64),
            FollowOutcome::TargetUnavailable
            | FollowOutcome::FollowButtonNotFound => {
                if self.fast_mode { 350 } else { 800 }
            }
        };
        crate::tui::worker_log(wid, format!("Jeda {:.1}s sebelum verifikasi...", check_jitter_ms as f64 / 1000.0));
        tokio::time::sleep(Duration::from_millis(check_jitter_ms)).await;

        let reason = match follow_outcome {
            FollowOutcome::Followed => "Follow selesai",
            FollowOutcome::TargetUnavailable => "Target IG tidak tersedia",
            FollowOutcome::FollowButtonNotFound => "Tombol Follow tidak ditemukan / akun restricted",
        };
        crate::tui::worker_log(wid, "Kembali ke PR.Social, klik Check my follow...");
        self.finish_pr_task_with_check(&target_url, reason).await
    }

    async fn finish_pr_task_with_check(&mut self, target_url: &str, reason: &str) -> Result<String> {
        let wid = self.worker_id;
        self.focus_tab(ActiveTab::PrSocial).await?;
        let _ = self.ig_browser.evaluate(
            "(() => { try { window.stop(); document.querySelectorAll('video').forEach(v => v.pause()); } catch (_) {} })()"
        ).await;
        let return_wait = if self.fast_mode { 400 } else { rand::rng().random_range(700..=1500_u64) };
        tokio::time::sleep(Duration::from_millis(return_wait)).await;

        match self.complete_pr_task_via_check(reason).await? {
            PrCheckResolution::Completed => {
                self.pending_unfinished_task = false;
                Ok(target_url.to_string())
            }
            PrCheckResolution::StuckAfterChecks => {
                crate::tui::worker_log(
                    wid,
                    format!("{reason}: Next task tidak muncul setelah Check my follow, tutup modal & reload feed PR.Social..."),
                );
                let _ = self.close_pr_task_modal_or_reload().await;
                self.pending_unfinished_task = true;
                anyhow::bail!("PR_CHECK_STUCK: Next task tidak muncul setelah Check my follow ({reason})")
            }
        }
    }

    async fn start_task_and_get_link(&mut self) -> Result<String> {
        let wid = self.worker_id;
        let script = PR_START_TASK_JS;

        let mut resuming_unfinished = self.pending_unfinished_task;
        let mut open_task_clicks: u8 = 0;
        let mut waiting_modal_count: u8 = 0;
        let mut check_resolve_attempts: u8 = 0;

        for _attempt in 1..=40 {
            let res = self.pr_browser.evaluate(script).await?;
            let status = res.get("status").and_then(Value::as_str).unwrap_or("waiting");

            match status {
                "not_logged_in" => {
                    let page_url = res.get("url").and_then(Value::as_str).unwrap_or("");
                    anyhow::bail!("NOT_LOGGED_IN: PR.Social belum login / mengarah ke '{page_url}'.");
                }
                "cloudflare_challenge" => {
                    let page_title = res.get("title").and_then(Value::as_str).unwrap_or("");
                    anyhow::bail!("CLOUDFLARE_CHALLENGE: Terdeteksi proteksi Cloudflare / Bot Challenge di PR.Social ('{page_title}'). IP server diblokir oleh PR.Social.");
                }
                "found_link" => {
                    if resuming_unfinished {
                        crate::tui::worker_log(wid, "Task belum selesai terbuka — langsung tekan Check my follow tanpa buka ulang IG...");
                        match self.complete_pr_task_via_check("Task belum selesai").await? {
                            PrCheckResolution::Completed => {
                                resuming_unfinished = false;
                                self.pending_unfinished_task = false;
                                check_resolve_attempts = 0;
                                waiting_modal_count = 0;
                                tokio::time::sleep(Duration::from_millis(if self.fast_mode { 300 } else { 700 })).await;
                                continue;
                            }
                            PrCheckResolution::StuckAfterChecks => {
                                check_resolve_attempts += 1;
                                let _ = self.close_pr_task_modal_or_reload().await;
                                if check_resolve_attempts >= 2 {
                                    self.pending_unfinished_task = true;
                                    anyhow::bail!("UNFINISHED_TASK_STUCK: Task tertunda tetap belum selesai setelah Check my follow");
                                }
                                tokio::time::sleep(Duration::from_millis(800)).await;
                                continue;
                            }
                        }
                    }
                    if let Some(link) = res.get("link").and_then(Value::as_str) {
                        if res.get("rect").is_some() {
                            let is_do_open = res.get("isDoOpen").and_then(Value::as_bool).unwrap_or(false);
                            if is_do_open {
                                let _ = self.pr_browser.evaluate(r#"
                                    (() => {
                                        if (!window.__prBlockDoOpenNav) {
                                            window.__prBlockDoOpenNav = (e) => {
                                                if (e.target && e.target.closest && e.target.closest('[data-go="do-open"], a[aria-label="Open Instagram"]')) {
                                                    e.preventDefault();
                                                }
                                            };
                                        }
                                        window.addEventListener('click', window.__prBlockDoOpenNav, false);
                                        if (!window.__prOrigWindowOpen) {
                                            window.__prOrigWindowOpen = window.open;
                                        }
                                        window.open = () => null;
                                    })()
                                "#).await;
                            }
                            let _ = self.click_pr_rect_or_fallback(&res).await;
                            if is_do_open {
                                let _ = self.pr_browser.evaluate(r#"
                                    (() => {
                                        if (window.__prBlockDoOpenNav) {
                                            window.removeEventListener('click', window.__prBlockDoOpenNav, false);
                                        }
                                        if (window.__prOrigWindowOpen) {
                                            window.open = window.__prOrigWindowOpen;
                                        }
                                    })()
                                "#).await;
                            }
                        }
                        return Ok(link.to_string());
                    }
                }
                "account_safety_break" => {
                    anyhow::bail!("SAFETY_BREAK_DETECTED: A break to keep your accounts safe");
                }
                "follows_being_checked" => {
                    anyhow::bail!("FOLLOWS_BEING_CHECKED: Your follows are being checked");
                }
                "account_not_found" => {
                    anyhow::bail!("ACCOUNT_NOT_FOUND: We cannot find your Instagram account");
                }
                "no_tasks_right_now" => {
                    resuming_unfinished = false;
                    self.pending_unfinished_task = false;
                    waiting_modal_count = 0;
                    crate::tui::worker_log(wid, "Tidak ada task tersedia, reload feed...");
                    let _ = self.pr_browser.navigate("https://www.pr.social/tasks").await;
                    self.ensure_background_zorder();
                    tokio::time::sleep(Duration::from_millis(if self.fast_mode { 150 } else { 600 })).await;
                    continue;
                }
                "clicked_open_that_task" => {
                    open_task_clicks += 1;
                    resuming_unfinished = true;
                    waiting_modal_count = 0;
                    if open_task_clicks > 3 {
                        anyhow::bail!("UNFINISHED_TASK_STUCK: Gagal membuka task belum selesai setelah {open_task_clicks}x percobaan");
                    }
                    self.click_pr_rect_or_fallback(&res).await?;
                    crate::tui::worker_log(wid, "Task belum selesai terdeteksi, klik Open that task -> lanjut Check my follow...");
                    let wait = if self.fast_mode { 700 } else { 1400 };
                    tokio::time::sleep(Duration::from_millis(wait)).await;
                    continue;
                }
                "clicked_check_my_follow" | "detected_too_fast" => {
                    let label = if status == "detected_too_fast" {
                        "A little too fast pada modal"
                    } else {
                        "Modal tanpa link IG"
                    };
                    match self.complete_pr_task_via_check(label).await? {
                        PrCheckResolution::Completed => {
                            resuming_unfinished = false;
                            self.pending_unfinished_task = false;
                            check_resolve_attempts = 0;
                            waiting_modal_count = 0;
                            tokio::time::sleep(Duration::from_millis(if self.fast_mode { 300 } else { 700 })).await;
                            continue;
                        }
                        PrCheckResolution::StuckAfterChecks => {
                            check_resolve_attempts += 1;
                            let _ = self.close_pr_task_modal_or_reload().await;
                            if check_resolve_attempts >= 2 {
                                self.pending_unfinished_task = true;
                                anyhow::bail!("UNFINISHED_TASK_STUCK: Check my follow tidak memunculkan Next task");
                            }
                            tokio::time::sleep(Duration::from_millis(800)).await;
                            continue;
                        }
                    }
                }
                "clicked_next_task" => {
                    self.click_pr_rect_or_fallback(&res).await?;
                    resuming_unfinished = false;
                    self.pending_unfinished_task = false;
                    waiting_modal_count = 0;
                    crate::tui::worker_log(wid, "Klik 'Next task' pada task tertunda");
                    let wait = if self.fast_mode { 400 } else { 1000 };
                    tokio::time::sleep(Duration::from_millis(wait)).await;
                    continue;
                }
                "waiting_modal" => {
                    waiting_modal_count += 1;
                    if waiting_modal_count >= 10 {
                        waiting_modal_count = 0;
                        crate::tui::worker_log(wid, "Modal task macet memuat (10x), reload feed PR.Social...");
                        let _ = self.pr_browser.navigate("https://www.pr.social/tasks").await;
                        self.ensure_background_zorder();
                        tokio::time::sleep(Duration::from_millis(if self.fast_mode { 400 } else { 1000 })).await;
                        continue;
                    }
                    crate::tui::worker_log(wid, "Menunggu modal task termuat...");
                    let wait = if self.fast_mode { 350 } else { 800 };
                    tokio::time::sleep(Duration::from_millis(wait)).await;
                    continue;
                }
                "places_taken_clicked_next" => {
                    self.click_pr_rect_or_fallback(&res).await?;
                    waiting_modal_count = 0;
                    crate::tui::worker_log(wid, "Slot task habis, lanjut Next...");
                    tokio::time::sleep(Duration::from_millis(if self.fast_mode { 300 } else { 1200 })).await;
                }
                "places_taken_waiting_next" => {
                    waiting_modal_count += 1;
                    if waiting_modal_count >= 10 {
                        waiting_modal_count = 0;
                        let _ = self.pr_browser.navigate("https://www.pr.social/tasks").await;
                        self.ensure_background_zorder();
                    }
                    crate::tui::worker_log(wid, "Slot habis, tunggu tombol Next...");
                    tokio::time::sleep(Duration::from_millis(if self.fast_mode { 250 } else { 500 })).await;
                }
                "clicked_start" => {
                    self.click_pr_rect_or_fallback(&res).await?;
                    waiting_modal_count = 0;
                    crate::tui::worker_log(wid, "Klik Start task...");
                    let wait = if self.fast_mode { 350 } else { rand::rng().random_range(1000..=2000_u64) };
                    tokio::time::sleep(Duration::from_millis(wait)).await;
                }
                "clicked_row" => {
                    self.click_pr_rect_or_fallback(&res).await?;
                    resuming_unfinished = false;
                    self.pending_unfinished_task = false;
                    waiting_modal_count = 0;
                    crate::tui::worker_log(wid, "Klik baris task...");
                    let wait = if self.fast_mode { 250 } else { rand::rng().random_range(800..=1500_u64) };
                    tokio::time::sleep(Duration::from_millis(wait)).await;
                }
                "skipped_unwanted_task" => {
                    if res.get("rect").is_some() {
                        let _ = self.click_pr_rect_or_fallback(&res).await;
                    }
                    resuming_unfinished = false;
                    waiting_modal_count = 0;
                    let task_type = res.get("taskType").and_then(Value::as_str).unwrap_or("Like/Comment");
                    crate::tui::worker_log(wid, format!("Lewati task non-follow ({task_type})"));
                    let _ = self.pr_browser.navigate("https://www.pr.social/tasks").await;
                    self.ensure_background_zorder();
                    tokio::time::sleep(Duration::from_millis(if self.fast_mode { 150 } else { 500 })).await;
                    continue;
                }
                "no_follow_tasks_available" => {
                    resuming_unfinished = false;
                    self.pending_unfinished_task = false;
                    waiting_modal_count = 0;
                    crate::tui::worker_log(wid, "Hanya ada Like/Comment, tunggu sebelum reload feed...");
                    tokio::time::sleep(Duration::from_millis(if self.fast_mode { 2500 } else { 3000 })).await;
                    let _ = self.pr_browser.navigate("https://www.pr.social/tasks").await;
                    self.ensure_background_zorder();
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    continue;
                }
                _ => {
                    if self.check_account_not_found().await.unwrap_or(false) {
                        anyhow::bail!("ACCOUNT_NOT_FOUND: We cannot find your Instagram account");
                    }
                    if _attempt == 14 || _attempt == 28 {
                        crate::tui::worker_log(wid, format!("Belum ketemu task (#{_attempt}), reload..."));
                        let _ = self.pr_browser.navigate("https://www.pr.social/tasks").await;
                        self.ensure_background_zorder();
                        tokio::time::sleep(Duration::from_millis(if self.fast_mode { 150 } else { 500 })).await;
                    } else {
                        tokio::time::sleep(Duration::from_millis(if self.fast_mode { 100 } else { 300 })).await;
                    }
                }
            }
        }

        anyhow::bail!("[Worker #{wid}] Timed out mencari task di PR.Social")
    }

    /// Browse the Instagram profile like a human: scroll around, look at posts.
    async fn browse_instagram_profile(&self) {
        let wid = self.worker_id;

        let scroll_amount = rand::rng().random_range(200.0..=550.0_f64);
        let browse_time = rand::rng().random_range(3000..=7000_u64);
        let scroll_back_ratio = rand::rng().random_range(0.6..=0.9_f64);

        crate::tui::worker_log(wid, format!("Melihat-lihat profil ({:.1}s)...", browse_time as f64 / 1000.0));

        if let Err(e) = input::human_scroll(&self.ig_browser, scroll_amount).await {
            crate::tui::worker_log(wid, format!("Scroll down warning: {e}"));
        }

        let midpoint_wait = rand::rng().random_range((browse_time / 2)..=browse_time);
        tokio::time::sleep(Duration::from_millis(midpoint_wait)).await;

        if let Err(e) = input::human_scroll(&self.ig_browser, -(scroll_amount * scroll_back_ratio)).await {
            crate::tui::worker_log(wid, format!("Scroll up warning: {e}"));
        }

        let remaining = browse_time.saturating_sub(midpoint_wait);
        if remaining > 300 {
            tokio::time::sleep(Duration::from_millis(remaining)).await;
        }
    }

    async fn is_ig_target_unavailable(&self) -> Result<bool> {
        let res = self.ig_browser.evaluate(IG_TARGET_UNAVAILABLE_JS).await?;
        Ok(res.as_bool().unwrap_or(false))
    }

    async fn handle_post_follow_state(&self) -> Result<()> {
        let wid = self.worker_id;
        match self.inspect_instagram_state().await? {
            IgPageState::Suspended(detail) => anyhow::bail!("INSTAGRAM_SUSPENDED: {detail}"),
            IgPageState::Checkpoint(detail) => anyhow::bail!("INSTAGRAM_CHECKPOINT: {detail}"),
            IgPageState::LoginRequired(detail) => anyhow::bail!("INSTAGRAM_LOGIN_REQUIRED: {detail}"),
            IgPageState::ActionRestricted(detail) => {
                crate::tui::worker_log(wid, format!("Follow gagal dengan warning Try Again Later / Action Restricted ({detail})"));
                let _ = self.dismiss_ig_restriction_dialog().await;
                anyhow::bail!("INSTAGRAM_ACTION_RESTRICTED: {detail}");
            }
            IgPageState::Healthy | IgPageState::Loading => Ok(()),
        }
    }

    async fn click_instagram_follow(&self) -> Result<FollowOutcome> {
        let wid = self.worker_id;

        let find_and_click_script = r#"
        (() => {
            const candidates = Array.from(document.querySelectorAll('button, [role="button"], div[role="button"], a[role="button"]'));

            // 1. Cek apakah sudah di-follow (termasuk 'Requested' untuk akun private)
            const alreadyFollowed = candidates.find(el => {
                const text = (el.innerText || el.textContent || '').trim().toLowerCase();
                return text === 'following' || text === 'requested' || 
                       text === 'mengikuti' || text === 'diminta' ||
                       text.includes('following') || text.includes('mengikuti') ||
                       text.includes('requested') || text.includes('diminta');
            });
            if (alreadyFollowed) {
                return { action: "already_followed", text: alreadyFollowed.innerText.trim() };
            }

            // 2. Cari tombol Follow dengan selector teks fleksibel (Inggris & Indonesia)
            const followBtn = candidates.find(el => {
                const text = (el.innerText || el.textContent || '').trim().toLowerCase();
                return text === 'follow' || text === 'follow back' || 
                       text === 'ikuti' || text === 'ikuti balik' ||
                       text === 'follow back?' || text === 'ikuti kembali';
            }) || candidates.find(el => {
                const text = (el.innerText || el.textContent || '').trim().toLowerCase();
                const isExclude = text.includes('message') || text.includes('pesan') || 
                                  text.includes('share') || text.includes('bagikan') ||
                                  text.includes('contact') || text.includes('kontak') ||
                                  text.includes('edit');
                return !isExclude && (text.startsWith('follow') || text.startsWith('ikuti'));
            });

            if (followBtn) {
                // Gunakan 'instant' agar koordinat rect langsung tepat tanpa delay animasi smooth
                followBtn.scrollIntoView({ behavior: 'instant', block: 'center' });
                const rect = followBtn.getBoundingClientRect();
                return {
                    action: "found",
                    text: followBtn.innerText.trim(),
                    rect: { x: rect.x, y: rect.y, width: rect.width, height: rect.height }
                };
            }

            return { action: "not_found" };
        })()
        "#;

        crate::tui::worker_log(wid, "Mencari tombol Follow di Instagram...");
        let max_attempts = if self.fast_mode { 12 } else { 18 };

        for _attempt in 1..=max_attempts {
            let res = self.ig_browser.evaluate(find_and_click_script).await?;
            let action = res.get("action").and_then(Value::as_str).unwrap_or("not_found");

            match action {
                "already_followed" => {
                    let text = res.get("text").and_then(Value::as_str).unwrap_or("Following");
                    crate::tui::worker_log(wid, format!("Akun sudah di-follow ({text})"));
                    return Ok(FollowOutcome::Followed);
                }
                "found" => {
                    let btn_text = res.get("text").and_then(Value::as_str).unwrap_or("Follow");
                    if let Some(rect) = res.get("rect") {
                        let rx = rect["x"].as_f64().unwrap_or(0.0);
                        let ry = rect["y"].as_f64().unwrap_or(0.0);
                        let rw = rect["width"].as_f64().unwrap_or(80.0);
                        let rh = rect["height"].as_f64().unwrap_or(30.0);

                        input::fast_cdp_click(&self.ig_browser, rx, ry, rw, rh).await?;
                        crate::tui::worker_log(wid, format!("Tombol '{btn_text}' diklik"));
                    } else {
                        self.ig_browser.evaluate(r#"
                            (() => {
                                const btns = Array.from(document.querySelectorAll('button, [role="button"]'));
                                const b = btns.find(el => {
                                    const t = (el.innerText || el.textContent || '').trim().toLowerCase();
                                    return t === 'follow' || t === 'follow back' || t === 'ikuti' || t === 'ikuti balik';
                                });
                                if (b) b.click();
                            })()
                        "#).await?;
                        crate::tui::worker_log(wid, format!("Tombol '{btn_text}' diklik (fallback JS)"));
                    }

                    let verify_script = r#"
                    (() => {
                        const btns = Array.from(document.querySelectorAll('button, [role="button"], div[role="button"]'));
                        const match = btns.find(el => {
                            const t = (el.innerText || el.textContent || '').trim().toLowerCase();
                            return t === 'following' || t === 'requested' || t === 'mengikuti' || t === 'diminta';
                        });
                        return match ? (match.innerText || match.textContent || '').trim() : null;
                    })()
                    "#;
                    let mut verified_state: Option<String> = None;
                    let poll_delay = Duration::from_millis(if self.fast_mode { 350 } else { 450 });
                    for _ in 0..5 {
                        tokio::time::sleep(poll_delay).await;
                        if let Ok(val) = self.ig_browser.evaluate(verify_script).await {
                            if let Some(label) = val.as_str() {
                                verified_state = Some(label.to_string());
                                break;
                            }
                        }
                    }

                    if let Some(label) = verified_state {
                        crate::tui::worker_log(wid, format!("Follow terverifikasi ('{label}')"));
                        return Ok(FollowOutcome::Followed);
                    }

                    self.handle_post_follow_state().await?;
                    let _ = self.ig_browser.evaluate(r#"
                        (() => {
                            const btns = Array.from(document.querySelectorAll('button, [role="button"]'));
                            const b = btns.find(el => {
                                const t = (el.innerText || el.textContent || '').trim().toLowerCase();
                                return t === 'follow' || t === 'follow back' || t === 'ikuti' || t === 'ikuti balik';
                            });
                            if (b) b.click();
                        })()
                    "#).await;
                    crate::tui::worker_log(wid, "Klik ulang cadangan tombol Follow...");
                    tokio::time::sleep(Duration::from_millis(600)).await;
                    if let Ok(val) = self.ig_browser.evaluate(verify_script).await {
                        if let Some(label) = val.as_str() {
                            crate::tui::worker_log(wid, format!("Follow terverifikasi setelah klik ulang ('{label}')"));
                            return Ok(FollowOutcome::Followed);
                        }
                    }
                    self.handle_post_follow_state().await?;
                    return Ok(FollowOutcome::Followed);
                }
                _ => {
                    self.handle_post_follow_state().await?;
                    if self.is_ig_target_unavailable().await.unwrap_or(false) {
                        return Ok(FollowOutcome::TargetUnavailable);
                    }
                    tokio::time::sleep(Duration::from_millis(if self.fast_mode { 250 } else { 500 })).await;
                }
            }
        }

        crate::tui::worker_log(wid, format!("Tombol Follow tidak ditemukan ({max_attempts}x) — tetap lanjut Check my follow"));
        Ok(FollowOutcome::FollowButtonNotFound)
    }

    async fn complete_pr_task_via_check(&mut self, reason: &str) -> Result<PrCheckResolution> {
        let wid = self.worker_id;
        let _ = self.focus_tab(ActiveTab::PrSocial).await;

        const MAX_CHECK_CLICKS: u8 = 3;
        let mut check_clicks: u8 = 0;
        let mut clicked_open_task = false;
        let mut wait_polls: u8 = 0;

        for _outer in 1..=20 {
            let res = self.pr_browser.evaluate(PR_CHECK_STATE_JS).await?;
            match parse_pr_check_dom_state(&res) {
                PrCheckDomState::NotLoggedIn(url) => {
                    anyhow::bail!("NOT_LOGGED_IN: PR.Social belum login / mengarah ke '{url}'.");
                }
                PrCheckDomState::CloudflareChallenge(title) => {
                    anyhow::bail!("CLOUDFLARE_CHALLENGE: Terdeteksi proteksi Cloudflare / Bot Challenge di PR.Social ('{title}').");
                }
                PrCheckDomState::SafetyBreak => {
                    anyhow::bail!("SAFETY_BREAK_DETECTED: A break to keep your accounts safe");
                }
                PrCheckDomState::FollowsBeingChecked => {
                    anyhow::bail!("FOLLOWS_BEING_CHECKED: Your follows are being checked");
                }
                PrCheckDomState::AccountNotFound => {
                    anyhow::bail!("ACCOUNT_NOT_FOUND: We cannot find your Instagram account");
                }
                PrCheckDomState::NextReady => {
                    self.click_pr_rect_or_fallback(&res).await?;
                    crate::tui::worker_log(wid, "'Next task' diklik");
                    tokio::time::sleep(Duration::from_millis(if self.fast_mode { 250 } else { 600 })).await;
                    return Ok(PrCheckResolution::Completed);
                }
                PrCheckDomState::ModalClosed => {
                    if should_accept_modal_closed(check_clicks) {
                        crate::tui::worker_log(wid, format!("Modal task tertutup bersih di feed ({reason})"));
                        return Ok(PrCheckResolution::Completed);
                    }
                    crate::tui::worker_log(
                        wid,
                        format!("Modal task tidak terbuka / sudah tertutup sebelum Check my follow ({reason})"),
                    );
                    self.pending_unfinished_task = false;
                    anyhow::bail!("PR_MODAL_NOT_OPEN: Modal task tidak terbuka sebelum Check my follow ({reason})");
                }
                PrCheckDomState::OpenThatTask => {
                    if clicked_open_task {
                        return Ok(PrCheckResolution::StuckAfterChecks);
                    }
                    clicked_open_task = true;
                    self.click_pr_rect_or_fallback(&res).await?;
                    crate::tui::worker_log(wid, "Membuka task tertunda (Open that task)...");
                    tokio::time::sleep(Duration::from_millis(if self.fast_mode { 700 } else { 1300 })).await;
                }
                PrCheckDomState::CheckReady { too_fast, text } => {
                    if check_clicks >= MAX_CHECK_CLICKS {
                        crate::tui::worker_log(
                            wid,
                            format!("Sudah klik '{text}' {check_clicks}x ({reason}) tapi Next task belum muncul"),
                        );
                        return Ok(PrCheckResolution::StuckAfterChecks);
                    }

                    if too_fast {
                        let pre_delay = rand::rng().random_range(1200..=1800_u64);
                        crate::tui::worker_log(wid, format!("'A little too fast', jeda {:.1}s sebelum '{text}'...", pre_delay as f64 / 1000.0));
                        tokio::time::sleep(Duration::from_millis(pre_delay)).await;
                        // Re-evaluate rect after delay in case DOM shifted.
                        let fresh = self.pr_browser.evaluate(PR_CHECK_STATE_JS).await?;
                        match parse_pr_check_dom_state(&fresh) {
                            PrCheckDomState::NextReady => {
                                self.click_pr_rect_or_fallback(&fresh).await?;
                                crate::tui::worker_log(wid, "'Next task' diklik");
                                tokio::time::sleep(Duration::from_millis(if self.fast_mode { 250 } else { 600 })).await;
                                return Ok(PrCheckResolution::Completed);
                            }
                            PrCheckDomState::ModalClosed => {
                                if should_accept_modal_closed(check_clicks) {
                                    crate::tui::worker_log(wid, format!("Modal task tertutup bersih di feed ({reason})"));
                                    return Ok(PrCheckResolution::Completed);
                                }
                                self.pending_unfinished_task = false;
                                anyhow::bail!("PR_MODAL_NOT_OPEN: Modal task tertutup sebelum Check my follow ({reason})");
                            }
                            PrCheckDomState::FollowsBeingChecked => anyhow::bail!("FOLLOWS_BEING_CHECKED: Your follows are being checked"),
                            PrCheckDomState::SafetyBreak => anyhow::bail!("SAFETY_BREAK_DETECTED: A break to keep your accounts safe"),
                            PrCheckDomState::AccountNotFound => anyhow::bail!("ACCOUNT_NOT_FOUND: We cannot find your Instagram account"),
                            PrCheckDomState::CheckReady { text: fresh_text, .. } => {
                                self.click_pr_rect_or_fallback(&fresh).await?;
                                check_clicks += 1;
                                crate::tui::worker_log(wid, format!("Tombol '{fresh_text}' diklik (#{check_clicks}/{MAX_CHECK_CLICKS})"));
                            }
                            _ => continue,
                        }
                    } else {
                        self.click_pr_rect_or_fallback(&res).await?;
                        check_clicks += 1;
                        crate::tui::worker_log(wid, format!("Tombol '{text}' diklik (#{check_clicks}/{MAX_CHECK_CLICKS})"));
                    }

                    // Tunggu respons API PR.Social tanpa spam klik tombol Check lagi.
                    let poll_limit: u8 = if self.fast_mode { 12 } else { 15 };
                    let poll_ms: u64 = if self.fast_mode { 350 } else { 450 };
                    for poll in 1..=poll_limit {
                        tokio::time::sleep(Duration::from_millis(poll_ms)).await;
                        let post = self.pr_browser.evaluate(PR_CHECK_STATE_JS).await?;
                        match parse_pr_check_dom_state(&post) {
                            PrCheckDomState::NotLoggedIn(url) => anyhow::bail!("NOT_LOGGED_IN: PR.Social belum login / mengarah ke '{url}'."),
                            PrCheckDomState::CloudflareChallenge(title) => anyhow::bail!("CLOUDFLARE_CHALLENGE: '{title}'"),
                            PrCheckDomState::SafetyBreak => anyhow::bail!("SAFETY_BREAK_DETECTED: A break to keep your accounts safe"),
                            PrCheckDomState::FollowsBeingChecked => anyhow::bail!("FOLLOWS_BEING_CHECKED: Your follows are being checked"),
                            PrCheckDomState::AccountNotFound => anyhow::bail!("ACCOUNT_NOT_FOUND: We cannot find your Instagram account"),
                            PrCheckDomState::NextReady => {
                                self.click_pr_rect_or_fallback(&post).await?;
                                crate::tui::worker_log(wid, "'Next task' diklik");
                                tokio::time::sleep(Duration::from_millis(if self.fast_mode { 250 } else { 600 })).await;
                                return Ok(PrCheckResolution::Completed);
                            }
                            PrCheckDomState::ModalClosed => {
                                crate::tui::worker_log(wid, "Task selesai (modal tertutup)");
                                return Ok(PrCheckResolution::Completed);
                            }
                            PrCheckDomState::CheckReady { too_fast: true, .. } => {
                                // Server minta ulang setelah rate-limit singkat -> keluar dari poll untuk jeda & klik Check again
                                break;
                            }
                            PrCheckDomState::CheckReady { too_fast: false, .. } => {
                                // Jika tombol Check tetap aktif setelah >~2s, biarkan outer loop putuskan retry/stop
                                if poll >= 6 {
                                    break;
                                }
                            }
                            PrCheckDomState::CheckPending | PrCheckDomState::WaitingNext | PrCheckDomState::ModalLoading => {}
                            PrCheckDomState::OpenThatTask => break,
                        }
                    }
                }
                PrCheckDomState::CheckPending | PrCheckDomState::WaitingNext | PrCheckDomState::ModalLoading => {
                    wait_polls += 1;
                    if wait_polls >= 12 {
                        return Ok(PrCheckResolution::StuckAfterChecks);
                    }
                    tokio::time::sleep(Duration::from_millis(if self.fast_mode { 350 } else { 550 })).await;
                }
            }
        }

        Ok(PrCheckResolution::StuckAfterChecks)
    }

    async fn close_pr_task_modal_or_reload(&self) -> Result<()> {
        if let Ok(res) = self.pr_browser.evaluate(r#"
            (() => {
                document.querySelectorAll('[data-pr-click-target]').forEach(e => e.removeAttribute('data-pr-click-target'));
                const closeBtn = document.querySelector('button.xbtn[data-go="feed"], button[data-go="feed"], button.xbtn, [data-go="feed"], button[aria-label="Close"]');
                if (closeBtn && closeBtn.offsetParent !== null) {
                    closeBtn.scrollIntoView({ behavior: 'instant', block: 'center' });
                    closeBtn.setAttribute('data-pr-click-target', '1');
                    const r = closeBtn.getBoundingClientRect();
                    return { clicked: true, rect: { x: r.x, y: r.y, width: r.width, height: r.height } };
                }
                return { clicked: false };
            })()
        "#).await {
            if res.get("clicked").and_then(Value::as_bool) == Some(true) {
                let _ = self.click_pr_rect_or_fallback(&res).await;
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
        let _ = self.pr_browser.navigate("https://www.pr.social/tasks").await;
        self.ensure_background_zorder();
        Ok(())
    }

    pub async fn check_safety_break_details(&self) -> Result<SafetyBreakDetails> {
        let script = r#"
        (() => {
            const rawBody = document.body ? document.body.innerText : '';
            const text = rawBody.toLowerCase();
            const headings = Array.from(document.querySelectorAll('h3, h2, h1, b, strong, p, div, span'));
            const hasSafetyBreak = headings.some(el => (el.innerText || '').toLowerCase().includes('a break to keep your accounts safe'))
                || text.includes('a break to keep your accounts safe')
                || text.includes('a break to keep your account');

            if (!hasSafetyBreak) {
                return { detected: false, untilMs: null, displayDuration: "", remainingSeconds: 0 };
            }

            const untilEl = document.querySelector('span[data-until], [data-until], [data-say="dur"]');
            let untilMs = null;
            let displayDuration = "";

            if (untilEl) {
                const rawUntil = (untilEl.getAttribute('data-until') || '').trim();
                if (rawUntil) {
                    const num = Number(rawUntil);
                    if (Number.isFinite(num) && num > 0) {
                        untilMs = num < 1e12 ? num * 1000 : num;
                    } else {
                        const parsed = Date.parse(rawUntil);
                        if (Number.isFinite(parsed) && parsed > 0) {
                            untilMs = parsed;
                        }
                    }
                }
                displayDuration = (untilEl.innerText || untilEl.textContent || '').trim();
            }

            if (!/\d/.test(displayDuration)) {
                const match = rawBody.match(/\b(?:\d{1,2}:\d{2}(?::\d{2})?|(?:\d+\s*(?:h|hr|hrs|hours?|m|min|mins|minutes?|s|sec|secs|seconds?)\s*)+)/i);
                if (match) {
                    displayDuration = match[0].trim();
                }
            }

            const now = Date.now();
            let remainingSeconds = 0;
            if (untilMs && untilMs > now) {
                remainingSeconds = Math.round((untilMs - now) / 1000);
            }

            return {
                detected: true,
                untilMs: untilMs,
                displayDuration: displayDuration,
                remainingSeconds: remainingSeconds
            };
        })()
        "#;
        let res = self.pr_browser.evaluate(script).await?;
        let mut parsed: SafetyBreakDetails = serde_json::from_value(res).unwrap_or_default();
        if parsed.detected {
            parsed.remaining_seconds = resolve_safety_break_seconds(parsed.remaining_seconds, &parsed.display_duration);
        }
        Ok(parsed)
    }

    pub async fn check_pr_not_logged_in(&self) -> Result<bool> {
        let res = self.pr_browser.evaluate(r#"
            (() => {
                const u = (location.href || '').toLowerCase();
                return u.includes('/login') || u.includes('/auth') || u.includes('/signin');
            })()
        "#).await?;
        Ok(res.as_bool().unwrap_or(false))
    }

    pub async fn check_account_not_found(&self) -> Result<bool> {
        let script = r#"
        (() => {
            const isVisible = (el) => {
                if (!el) return false;
                const style = window.getComputedStyle(el);
                if (style.display === 'none' || style.visibility === 'hidden' || style.opacity === '0') return false;
                const rect = el.getBoundingClientRect();
                return (el.offsetParent !== null || style.position === 'fixed') && rect.width > 0 && rect.height > 0;
            };

            const targets = Array.from(document.querySelectorAll(
                'b, strong, .alert, .note, .warn, .popup, .modal, [class*="error"], [class*="alert"], p, div, span, h2, h3'
            ));

            return targets.some(el => {
                if (!isVisible(el)) return false;
                const t = (el.innerText || '').toLowerCase().replace(/\s+/g, ' ');
                return t.includes('cannot find your instagram') ||
                       t.includes('cannot find your account') ||
                       t.includes("can't find your instagram") ||
                       t.includes("can't find your account") ||
                       t.includes("couldn't find your instagram") ||
                       t.includes("couldn't find your account") ||
                       t.includes('could not find your instagram') ||
                       t.includes('could not find your account');
            });
        })()
        "#;
        let res = self.pr_browser.evaluate(script).await?;
        Ok(res.as_bool().unwrap_or(false))
    }

    pub async fn inspect_instagram_state(&self) -> Result<IgPageState> {
        let res = self.ig_browser.evaluate(IG_HEALTH_CHECK_JS).await?;
        let state = parse_ig_state_value(&res);
        if matches!(state, IgPageState::Loading) {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if let Ok(retry_res) = self.ig_browser.evaluate(IG_HEALTH_CHECK_JS).await {
                return Ok(parse_ig_state_value(&retry_res));
            }
        }
        Ok(state)
    }

    /// Memeriksa kesehatan akun sendiri pada tab IG; bila tab masih berada di halaman profil target,
    /// verifikasi ulang di beranda `instagram.com` agar halaman target yang error tidak dianggap checkpoint akun sendiri.
    pub async fn inspect_instagram_account_health(&self) -> IgPageState {
        let first = self.inspect_instagram_state().await.unwrap_or(IgPageState::Healthy);
        match first {
            IgPageState::Checkpoint(_) | IgPageState::Suspended(_) | IgPageState::LoginRequired(_) => first,
            _ => {
                // Pastikan tidak terjebak di halaman profil target yang error saat startup.
                let cur_path = self
                    .ig_browser
                    .evaluate("location.pathname || '/'")
                    .await
                    .ok()
                    .and_then(|v| v.as_str().map(|s| s.to_string()))
                    .unwrap_or_else(|| "/".into());
                if cur_path != "/" && !cur_path.starts_with("/accounts/edit") && !cur_path.is_empty() {
                    let _ = self.ig_browser.navigate("https://www.instagram.com/accounts/edit/").await;
                    tokio::time::sleep(Duration::from_millis(800)).await;
                    return self.inspect_instagram_state().await.unwrap_or(IgPageState::Healthy);
                }
                first
            }
        }
    }

    async fn dismiss_ig_restriction_dialog(&self) -> Result<bool> {
        let script = r#"
        (() => {
            const containers = Array.from(document.querySelectorAll('._a9-v, [role="dialog"], [role="alertdialog"]'));
            for (const c of containers) {
                const btns = Array.from(c.querySelectorAll('button, [role="button"]'));
                const okBtn = btns.find(b => {
                    const t = (b.innerText || b.textContent || '').trim().toLowerCase();
                    return t === 'ok' || t === 'oke' || t === 'close' || t === 'tutup';
                });
                if (okBtn) {
                    okBtn.click();
                    return true;
                }
            }
            return false;
        })()
        "#;
        let res = self.ig_browser.evaluate(script).await?;
        Ok(res.as_bool().unwrap_or(false))
    }

    pub async fn fetch_ig_username(ig_browser: &Browser) -> Option<String> {
        let script = r#"
        (() => {
            const img = document.querySelector('nav img[alt*="profile picture"], [role="navigation"] img[alt*="profile picture"], header img');
            if (img && img.alt) {
                const m = img.alt.match(/(.+?)'s profile picture/i) || img.alt.match(/foto profil (.+)/i);
                if (m) return m[1].trim();
            }
            const links = Array.from(document.querySelectorAll('a[href^="/"]'));
            for (const a of links) {
                const href = a.getAttribute('href') || '';
                if (href.length > 2 && !['/explore', '/reels', '/direct', '/stories', '/your_activity'].some(x => href.startsWith(x))) {
                    if (a.querySelector('svg[aria-label="Profile"], svg[aria-label="Profil"], img')) {
                        return href.replace(/\//g, '').trim();
                    }
                }
            }
            return "";
        })()
        "#;
        if let Ok(val) = ig_browser.evaluate(script).await {
            if let Some(s) = val.as_str() {
                if !s.is_empty() {
                    return Some(s.to_string());
                }
            }
        }
        None
    }

    async fn click_next_task_js(&self) -> Result<()> {
        let res = self.pr_browser.evaluate(r#"
            (() => {
                document.querySelectorAll('[data-pr-click-target]').forEach(e => e.removeAttribute('data-pr-click-target'));
                const btn = document.querySelector('button[data-go="next"], [data-go="next"]');
                if (btn && btn.offsetParent !== null && !btn.disabled) {
                    btn.scrollIntoView({ behavior: 'instant', block: 'center' });
                    btn.setAttribute('data-pr-click-target', '1');
                    const r = btn.getBoundingClientRect();
                    return { clicked: true, rect: { x: r.x, y: r.y, width: r.width, height: r.height } };
                }
                return { clicked: false };
            })()
        "#).await?;
        if res.get("clicked").and_then(Value::as_bool) == Some(true) {
            let _ = self.click_pr_rect_or_fallback(&res).await;
        }
        Ok(())
    }
}

/// Run multiple workers concurrently with desynchronized starts.
pub async fn run_multi_workers(
    endpoints: Vec<String>,
    min_delay_secs: u64,
    max_delay_secs: u64,
    max_tasks: Option<usize>,
    session_limit: Option<usize>,
    fast_mode: bool,
    background_mode: bool,
    full_log: bool,
) -> Result<()> {
    let num_workers = endpoints.len();
    let worker_pairs: Vec<(usize, String)> = endpoints
        .into_iter()
        .enumerate()
        .map(|(i, ep)| {
            let port_parsed: usize = ep
                .split(':')
                .last()
                .and_then(|p| p.trim_matches('/').parse().ok())
                .unwrap_or(9222);
            let worker_id = if port_parsed >= 9222 {
                port_parsed - 9221
            } else {
                i + 1
            };
            (worker_id, ep)
        })
        .collect();

    let mut init_rows = Vec::new();
    for &(worker_id, _) in &worker_pairs {
        let ig_name = crate::server::get_cached_account(worker_id)
            .await
            .map(|u| format!("@{u}"))
            .unwrap_or_else(|| "-".into());
        init_rows.push(crate::tui::WorkerRow {
            batch_id: (worker_id.saturating_sub(1)) / 2 + 1,
            worker_id,
            replaced_from: None,
            done: 0,
            target: max_tasks.unwrap_or(0),
            status: "STARTING".into(),
            ig_status: ig_name,
            last_log: "Menghubungkan...".into(),
        });
    }
    let local_ip = crate::server::get_local_ip().unwrap_or_else(|| "127.0.0.1".into());
    crate::tui::init(init_rows, format!("http://{local_ip}:8888"), full_log);
    crate::tui::set_banner(format!("Menjalankan {num_workers} worker paralel (fast_mode: {fast_mode})"));

    let mut handles = Vec::new();

    for (i, (worker_id, ep)) in worker_pairs.into_iter().enumerate() {
        let port_parsed: usize = ep.split(':').last()
            .and_then(|p| p.trim_matches('/').parse().ok())
            .unwrap_or(9222);
        let initial_delay = if fast_mode { 0 } else { (i as u64) * 3 };
        let sl = session_limit;

        let handle = tokio::spawn(async move {
            match SocialAutomation::connect(worker_id, &ep, min_delay_secs, max_delay_secs, initial_delay, fast_mode, background_mode).await {
                Ok(mut runner) => {
                    let remaining_target = max_tasks;
                    loop {
                        match runner.run_loop(remaining_target, sl).await {
                            Ok(LoopResult::Completed(_)) => {
                                crate::tui::worker_log(worker_id, "Target task tercapai. Selesai!");
                                break;
                            }
                            Ok(LoopResult::FollowsBeingChecked(_)) => {
                                crate::tui::worker_log(worker_id, "PR.Social sedang memeriksa follow, tunggu 3 menit sebelum cek lagi...");
                                countdown(worker_id, 180, 30).await;
                                let _ = runner.focus_tab(ActiveTab::PrSocial).await;
                                let _ = runner.pr_browser.navigate("https://www.pr.social/tasks").await;
                                runner.ensure_background_zorder();
                                tokio::time::sleep(Duration::from_millis(2000)).await;
                            }
                            Ok(LoopResult::SafetyBreak(details)) => {
                                let mut remaining = details.remaining_seconds;
                                if remaining == 0 {
                                    remaining = 38 * 60;
                                }
                                let jitter = rand::rng().random_range(60..=120_u64);
                                let total_wait = remaining + jitter;
                                crate::tui::worker_log(worker_id, format!("Safety break {}, tunggu {:.1} menit", details.display_duration, total_wait as f64 / 60.0));
                                countdown(worker_id, total_wait, 15).await;

                                let _ = runner.focus_tab(ActiveTab::PrSocial).await;
                                let _ = runner.pr_browser.navigate("https://www.pr.social/tasks").await;
                                runner.ensure_background_zorder();
                                tokio::time::sleep(Duration::from_millis(2000)).await;

                                if let Some(target) = remaining_target {
                                    if target <= runner.worker_id {
                                        break;
                                    }
                                }
                            }
                            Ok(LoopResult::AccountNotFound(msg)) => {
                                crate::tui::worker_log(worker_id, format!("Berhenti permanen: {msg}. Menutup browser..."));
                                crate::batch_orchestrator::close_chrome_at_port(port_parsed as u16).await;
                                break;
                            }
                            Ok(LoopResult::InstagramCheckpoint(msg)) => {
                                crate::tui::worker_log(worker_id, format!("Berhenti (Checkpoint): {msg}. Menutup browser..."));
                                crate::batch_orchestrator::close_chrome_at_port(port_parsed as u16).await;
                                break;
                            }
                            Ok(LoopResult::InstagramSuspended(msg)) => {
                                crate::tui::worker_log(worker_id, format!("Berhenti (Suspended): {msg}. Menutup browser..."));
                                crate::batch_orchestrator::close_chrome_at_port(port_parsed as u16).await;
                                break;
                            }
                            Ok(LoopResult::InstagramActionRestricted(msg)) => {
                                crate::tui::worker_log(worker_id, format!("Worker SLEEP (Try Again Later / IG Limit): {msg}. Menutup browser..."));
                                crate::batch_orchestrator::close_chrome_at_port(port_parsed as u16).await;
                                break;
                            }
                            Ok(LoopResult::InstagramLoginRequired(msg)) => {
                                crate::tui::worker_log(worker_id, format!("Berhenti (Perlu Login IG): {msg}. Menutup browser..."));
                                crate::batch_orchestrator::close_chrome_at_port(port_parsed as u16).await;
                                break;
                            }
                            Ok(LoopResult::NotLoggedIn(msg)) => {
                                crate::tui::worker_log(worker_id, format!("Dimatikan otomatis: {msg}"));
                                break;
                            }
                            Err(e) => {
                                crate::tui::worker_log(worker_id, format!("Error: {e:#}"));
                                break;
                            }
                        }
                    }
                }
                Err(e) => {
                    crate::tui::update_worker(worker_id, None, Some("ERROR"), None, Some(&format!("Gagal terhubung: {e:#}")));
                    crate::tui::worker_log(worker_id, format!("Gagal terhubung ke {ep}: {e:#}"));
                }
            }
        });

        handles.push(handle);
    }

    futures_util::future::join_all(handles).await;
    crate::tui::set_banner("Semua worker selesai.");
    Ok(())
}

fn short_ig_target(url: &str) -> String {
    let trimmed = url.trim_end_matches('/');
    if let Some(last) = trimmed.rsplit('/').next() {
        if !last.is_empty() && !last.contains("instagram.com") {
            return format!("@{}", last.trim_start_matches('@'));
        }
    }
    url.to_string()
}

fn weighted_delay(min: u64, max: u64) -> u64 {
    if min >= max {
        return min;
    }
    let a = rand::rng().random_range(min..=max);
    let b = rand::rng().random_range(min..=max);
    (a + b) / 2
}

async fn countdown(wid: usize, total_secs: u64, print_interval: u64) {
    for remaining in (1..=total_secs).rev() {
        let mins = remaining / 60;
        let secs = remaining % 60;
        crate::tui::update_worker(wid, None, Some(&format!("WAIT {:02}m{:02}s", mins, secs)), None, Some("Menunggu cooldown..."));
        if crate::tui::is_full_log() && (remaining % print_interval == 0 || remaining <= 5) {
            println!("  [Worker #{wid}] Countdown: {remaining}s ...");
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

pub const IG_TARGET_UNAVAILABLE_JS: &str = r#"
(() => {
    const isVisible = (el) => {
        if (!el) return false;
        const rect = el.getBoundingClientRect();
        return el.offsetParent !== null || (rect.width > 0 && rect.height > 0);
    };

    const hasFollowOrFollowedBtn = Array.from(document.querySelectorAll('button, [role="button"]')).some(b => {
        if (!isVisible(b)) return false;
        const t = (b.innerText || b.textContent || '').trim().toLowerCase();
        return t === 'follow' || t === 'follow back' || t === 'following' || t === 'requested' ||
               t === 'ikuti' || t === 'ikuti balik' || t === 'mengikuti' || t === 'diminta';
    });
    if (hasFollowOrFollowedBtn) {
        return false;
    }

    const bodyText = (document.body ? (document.body.innerText || '') : '').toLowerCase().replace(/\s+/g, ' ').trim();
    return (
        bodyText.includes("sorry, this page isn't available") ||
        bodyText.includes("sorry this page isn't available") ||
        bodyText.includes("this page isn't available") ||
        bodyText.includes('the link you followed may be broken') ||
        bodyText.includes('the page may have been removed') ||
        bodyText.includes('maaf, halaman ini tidak tersedia') ||
        bodyText.includes('halaman ini tidak tersedia') ||
        bodyText.includes('tautan yang anda ikuti mungkin rusak') ||
        bodyText.includes('halaman mungkin telah dihapus') ||
        bodyText.includes("profile isn't available") ||
        bodyText.includes('profil ini tidak tersedia')
    );
})()
"#;

pub const IG_HEALTH_CHECK_JS: &str = r#"
(() => {
    const href = (location.href || '').toLowerCase();
    const path = (location.pathname || '').toLowerCase();
    const ready = document.readyState || '';
    const isSuspendedPath = path.startsWith('/accounts/suspended') || path.startsWith('/accounts/disabled');

    const isVisible = (el) => {
        if (!el) return false;
        const rect = el.getBoundingClientRect();
        return el.offsetParent !== null || (rect.width > 0 && rect.height > 0);
    };

    // 1. Human Verification Checkpoint / Challenge / Two-factor URL checks
    if (
        path.startsWith('/challenge') ||
        path.startsWith('/checkpoint') ||
        path.startsWith('/accounts/login/two_factor') ||
        path.startsWith('/two_factor') ||
        path.startsWith('/accounts/confirm_email') ||
        href.includes('/challenge/') ||
        href.includes('/checkpoint/') ||
        href.includes('accountscenter.instagram.com')
    ) {
        return { state: 'checkpoint', detail: 'URL diarahkan ke ' + path };
    }

    // 2. Login page check
    if (path.startsWith('/accounts/login')) {
        return { state: 'login_required', detail: 'Halaman login Instagram terbuka' };
    }

    if (ready === 'loading') {
        return { state: 'loading', detail: 'Halaman sedang memuat' };
    }

    const bodyText = (document.body ? (document.body.innerText || '') : '').toLowerCase().replace(/\s+/g, ' ').trim();

    // On /accounts/suspended or /accounts/disabled, wait briefly if React SPA hasn't hydrated yet
    if (isSuspendedPath && bodyText.length < 15) {
        const anyInputOrFrame = Array.from(document.querySelectorAll('input, button, iframe')).some(isVisible);
        if (!anyInputOrFrame) {
            return { state: 'loading', detail: 'Menunggu HTML halaman ' + path + ' selesai dimuat' };
        }
    }

    // 3. Visible security/challenge inputs (OTP / Email / SMS verification) & Captcha widgets
    const secInput = Array.from(document.querySelectorAll(
        'form input[name="security_code"], form input[name="verificationCode"], input[autocomplete="one-time-code"], input[name="confirmationCode"], #checkpointSubmitButton'
    )).find(isVisible);
    if (secInput) {
        return { state: 'checkpoint', detail: 'Terdeteksi form input kode verifikasi keamanan' };
    }

    if (isSuspendedPath || href.includes('__coig_ufac')) {
        const ufacInput = Array.from(document.querySelectorAll(
            'input[name="email"], input[name="phone_number"], input[type="tel"], input[type="email"], input[name="code"]'
        )).find(isVisible);
        if (ufacInput) {
            return { state: 'checkpoint', detail: 'Terdeteksi form input verifikasi pada ' + path };
        }
    }

    const hasCaptcha = Array.from(document.querySelectorAll(
        'iframe[src*="captcha"], iframe[src*="recaptcha"], iframe[src*="arkose"], iframe[src*="hcaptcha"], [data-testid*="captcha"], [id*="captcha"], [class*="captcha"]'
    )).some(isVisible);
    if (hasCaptcha) {
        return { state: 'checkpoint', detail: 'Terdeteksi widget captcha verifikasi pada ' + path };
    }

    const matchesSuspended = (t) => (
        t.includes('your account has been suspended') ||
        t.includes('we suspended your account') ||
        t.includes("we've suspended your account") ||
        t.includes('account has been suspended') ||
        t.includes('your account has been disabled') ||
        t.includes('we disabled your account') ||
        t.includes('account has been disabled') ||
        t.includes('akun anda telah ditangguhkan') ||
        t.includes('kami menangguhkan akun anda') ||
        t.includes('akun anda dinonaktifkan')
    );

    const matchesHumanCheckpoint = (t) => (
        t.includes("confirm you're human") ||
        t.includes('confirm you are human') ||
        t.includes("help us confirm you're human") ||
        t.includes('help us confirm you are human') ||
        t.includes("confirm that you're human") ||
        t.includes("let us know you're human") ||
        t.includes('konfirmasi bahwa anda manusia') ||
        t.includes('konfirmasi anda manusia') ||
        t.includes('verifikasi bahwa anda bukan robot') ||
        t.includes('help us confirm that you own this account') ||
        t.includes('help us confirm you own this account') ||
        t.includes("help us confirm it's you") ||
        t.includes("confirm it's you") ||
        t.includes("verify it's you") ||
        t.includes('confirm your identity') ||
        t.includes('verify your account') ||
        t.includes('suspicious activity detected') ||
        t.includes('we noticed unusual activity') ||
        t.includes('enter the 6-digit code') ||
        t.includes('enter your security code') ||
        t.includes('enter confirmation code') ||
        t.includes('enter the code') ||
        t.includes('check your email') ||
        t.includes('check your sms') ||
        t.includes('check your whatsapp') ||
        t.includes('check your notifications on another device') ||
        t.includes('take a video selfie') ||
        t.includes('record a video selfie') ||
        t.includes('upload your id') ||
        t.includes('upload a photo of your id') ||
        t.includes('you submitted an appeal') ||
        t.includes('submitted an appeal') ||
        t.includes('submit a different id') ||
        t.includes("we couldn't confirm your identity") ||
        t.includes('bantu kami mengonfirmasi') ||
        t.includes('konfirmasi bahwa ini anda') ||
        t.includes('konfirmasi identitas') ||
        t.includes('verifikasi akun') ||
        t.includes('periksa email anda') ||
        t.includes('periksa notifikasi anda di perangkat lain') ||
        t.includes('aktivitas yang tidak biasa') ||
        t.includes('ambil video selfie') ||
        t.includes('unggah tanda pengenal')
    );

    const matchesSoftRestriction = (t) => (
        t.includes('we limit how often you can do certain things') ||
        t.includes('kami membatasi seberapa sering anda dapat melakukan hal tertentu')
    );

    // 4. Inspect visible dialog / alert overlays FIRST (check human verification before suspended)
    const dialogNodes = Array.from(document.querySelectorAll(
        '._a9-v, [role="dialog"], [role="alert"], [role="alertdialog"], .challenge, [data-testid="challenge-container"]'
    ));
    for (const el of dialogNodes) {
        if (!isVisible(el)) continue;
        const t = (el.innerText || '').toLowerCase().replace(/\s+/g, ' ').trim();
        if (!t) continue;
        if (matchesHumanCheckpoint(t)) return { state: 'checkpoint', detail: t.slice(0, 160) };
        if (matchesSuspended(t)) return { state: 'suspended', detail: t.slice(0, 160) };
        if (matchesSoftRestriction(t)) return { state: 'action_restricted', detail: t.slice(0, 160) };
    }

    const restrictionToastNodes = Array.from(document.querySelectorAll(
        '[role="status"], [aria-live="polite"], [aria-live="assertive"]'
    ));
    for (const el of restrictionToastNodes) {
        if (!isVisible(el)) continue;
        const t = (el.innerText || '').toLowerCase().replace(/\s+/g, ' ').trim();
        if (!t) continue;
        if (matchesSoftRestriction(t)) return { state: 'action_restricted', detail: t.slice(0, 160) };
    }

    if (
        bodyText.includes('we limit how often you can do certain things') ||
        bodyText.includes('kami membatasi seberapa sering anda dapat melakukan hal tertentu')
    ) {
        return { state: 'action_restricted', detail: bodyText.slice(0, 160) };
    }

    // 5. Inspect visible main headings for full-page checkpoint/suspend notices
    const headingNodes = Array.from(document.querySelectorAll('main h1, main h2, main h3, h1, h2, h3'));
    let suspendedHeadingDetail = null;
    for (const el of headingNodes) {
        if (!isVisible(el)) continue;
        const t = (el.innerText || '').toLowerCase().replace(/\s+/g, ' ').trim();
        if (!t) continue;
        if (matchesHumanCheckpoint(t)) return { state: 'checkpoint', detail: t.slice(0, 160) };
        if (!suspendedHeadingDetail && matchesSuspended(t)) suspendedHeadingDetail = t.slice(0, 160);
    }

    // If on /accounts/suspended, check full body for human verification BEFORE treating a suspended heading as final
    if (isSuspendedPath && matchesHumanCheckpoint(bodyText)) {
        return { state: 'checkpoint', detail: 'Verifikasi human terdeteksi di HTML (' + path + '): ' + bodyText.slice(0, 130) };
    }
    if (suspendedHeadingDetail) {
        return { state: 'suspended', detail: suspendedHeadingDetail };
    }

    // 6. Visible login form
    const hasLoginForm = isVisible(document.querySelector('input[name="username"]')) &&
                         isVisible(document.querySelector('input[name="password"]'));
    if (hasLoginForm) {
        return { state: 'login_required', detail: 'Form login Instagram terlihat' };
    }

    // 7. Positive healthy guard: regular profile actions or logged-in IG navigation
    if (!isSuspendedPath) {
        const hasProfileAction = Array.from(document.querySelectorAll('button, [role="button"]')).some(b => {
            if (!isVisible(b)) return false;
            const t = (b.innerText || b.textContent || '').trim().toLowerCase();
            return t === 'follow' || t === 'following' || t === 'requested' ||
                   t === 'ikuti' || t === 'mengikuti' || t === 'diminta' ||
                   t === 'edit profile' || t === 'edit profil';
        });
        const hasIgNav = !!document.querySelector(
            'nav, svg[aria-label="Home"], svg[aria-label="Beranda"], svg[aria-label="Search"], svg[aria-label="Cari"], a[href="/explore/"]'
        );

        if (hasProfileAction || hasIgNav) {
            return { state: 'healthy', detail: 'Tab Instagram aktif normal' };
        }
    }

    // 8. Fallback body check when not on a normal profile/nav (or when on /accounts/suspended)
    if (matchesHumanCheckpoint(bodyText)) {
        return { state: 'checkpoint', detail: 'Teks verifikasi checkpoint terdeteksi di halaman: ' + bodyText.slice(0, 130) };
    }
    if (matchesSuspended(bodyText)) {
        return { state: 'suspended', detail: 'Teks akun ditangguhkan/dinonaktifkan terdeteksi di halaman: ' + bodyText.slice(0, 130) };
    }

    if (isSuspendedPath) {
        if (path.startsWith('/accounts/disabled')) {
            return { state: 'suspended', detail: 'Halaman akun dinonaktifkan (' + path + '): ' + bodyText.slice(0, 120) };
        }
        const hasVerifyBtn = Array.from(document.querySelectorAll('button, [role="button"], a')).some(el => {
            if (!isVisible(el)) return false;
            const t = (el.innerText || el.textContent || '').trim().toLowerCase();
            return ['continue', 'next', 'verify', 'confirm', 'send code', 'lanjutkan', 'berikutnya', 'verifikasi', 'konfirmasi', 'kirim kode'].includes(t);
        });
        if (href.includes('__coig_ufac') || hasVerifyBtn) {
            return { state: 'checkpoint', detail: 'Halaman verifikasi Instagram (' + path + '): ' + bodyText.slice(0, 120) };
        }
        return { state: 'suspended', detail: 'Halaman suspend Instagram (' + path + '): ' + bodyText.slice(0, 120) };
    }

    return { state: 'healthy', detail: 'Tab Instagram termuat tanpa indikasi checkpoint/suspend' };
})()
"#;

pub fn parse_ig_state_value(val: &Value) -> IgPageState {
    let state = val.get("state").and_then(Value::as_str).unwrap_or("healthy");
    let detail = val
        .get("detail")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    match state {
        "suspended" => IgPageState::Suspended(detail),
        "checkpoint" => IgPageState::Checkpoint(detail),
        "action_restricted" => IgPageState::ActionRestricted(detail),
        "login_required" => IgPageState::LoginRequired(detail),
        "loading" => IgPageState::Loading,
        _ => IgPageState::Healthy,
    }
}

pub fn parse_duration_text(text: &str) -> Option<u64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }

    for token in trimmed.split(|c: char| !c.is_ascii_digit() && c != ':') {
        if token.contains(':') {
            let parts: Vec<&str> = token.split(':').filter(|p| !p.is_empty()).collect();
            if parts.len() == 2 {
                if let (Ok(m), Ok(s)) = (parts[0].parse::<u64>(), parts[1].parse::<u64>()) {
                    if s < 60 {
                        return Some(m * 60 + s);
                    }
                }
            } else if parts.len() == 3 {
                if let (Ok(h), Ok(m), Ok(s)) = (
                    parts[0].parse::<u64>(),
                    parts[1].parse::<u64>(),
                    parts[2].parse::<u64>(),
                ) {
                    if m < 60 && s < 60 {
                        return Some(h * 3600 + m * 60 + s);
                    }
                }
            }
        }
    }

    let chars: Vec<char> = trimmed.to_ascii_lowercase().chars().collect();
    let mut i = 0;
    let mut total_secs: u64 = 0;
    let mut matched = false;

    while i < chars.len() {
        if !chars[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let num_start = i;
        while i < chars.len() && chars[i].is_ascii_digit() {
            i += 1;
        }
        let Ok(val) = chars[num_start..i].iter().collect::<String>().parse::<u64>() else {
            continue;
        };
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        let unit_start = i;
        while i < chars.len() && chars[i].is_ascii_alphabetic() {
            i += 1;
        }
        let unit: String = chars[unit_start..i].iter().collect();
        match unit.as_str() {
            "h" | "hr" | "hrs" | "hour" | "hours" => {
                total_secs += val * 3600;
                matched = true;
            }
            "m" | "min" | "mins" | "minute" | "minutes" => {
                total_secs += val * 60;
                matched = true;
            }
            "s" | "sec" | "secs" | "second" | "seconds" => {
                total_secs += val;
                matched = true;
            }
            _ => {}
        }
    }

    matched.then_some(total_secs)
}

pub fn resolve_safety_break_seconds(until_remaining_secs: u64, display_duration: &str) -> u64 {
    let Some(text_secs) = parse_duration_text(display_duration) else {
        return until_remaining_secs;
    };

    if text_secs == 0 || until_remaining_secs == 0 {
        return text_secs;
    }

    let lower = display_duration.to_ascii_lowercase();
    let has_seconds_precision = lower.contains(':')
        || lower.split(|c: char| !c.is_ascii_alphabetic()).any(|w| {
            matches!(w, "s" | "sec" | "secs" | "second" | "seconds")
        });

    if has_seconds_precision || until_remaining_secs.abs_diff(text_secs) > 90 {
        text_secs
    } else {
        until_remaining_secs
    }
}

pub fn should_take_ten_task_cooldown(fast_mode: bool, completed: usize, max_tasks: Option<usize>) -> bool {
    fast_mode && completed > 0 && completed % 10 == 0 && max_tasks.map_or(true, |m| completed < m)
}

pub fn should_accept_modal_closed(check_clicks: u8) -> bool {
    check_clicks > 0
}

const PR_CHECK_STATE_JS: &str = r#"
(() => {
    document.querySelectorAll('[data-pr-click-target]').forEach(e => e.removeAttribute('data-pr-click-target'));
    const isVisible = (el) => {
        if (!el) return false;
        const style = window.getComputedStyle(el);
        if (style.display === 'none' || style.visibility === 'hidden' || style.opacity === '0') return false;
        const rect = el.getBoundingClientRect();
        return (el.offsetParent !== null || style.position === 'fixed') && rect.width > 0 && rect.height > 0;
    };
    const prepClick = (el) => {
        el.scrollIntoView({ behavior: 'instant', block: 'center' });
        el.setAttribute('data-pr-click-target', '1');
        const r = el.getBoundingClientRect();
        return { x: r.x, y: r.y, width: r.width, height: r.height };
    };

    const rawText = (document.body ? (document.body.innerText || document.body.textContent || '') : '').toLowerCase();
    const cleanText = rawText.replace(/\s+/g, ' ');
    const curUrl = window.location.href || '';
    const curTitle = document.title || '';
    const lowerUrl = curUrl.toLowerCase();

    if (lowerUrl.includes('/login') || lowerUrl.includes('/auth') || lowerUrl.includes('/signin') ||
        (cleanText.includes('sign in') && cleanText.includes('password') && !cleanText.includes('task'))) {
        return { status: "not_logged_in", url: curUrl, title: curTitle };
    }

    if (curTitle.toLowerCase().includes('just a moment') ||
        curTitle.toLowerCase().includes('attention required') ||
        cleanText.includes('verify you are human') ||
        cleanText.includes('security check')) {
        return { status: "cloudflare_challenge", url: curUrl, title: curTitle };
    }

    if (cleanText.includes('a break to keep your account') || cleanText.includes('a break to keep your accounts safe')) {
        return { status: "account_safety_break" };
    }

    if (cleanText.includes('your follows are being checked') || cleanText.includes('we are checking the follows you have sent')) {
        return { status: "follows_being_checked" };
    }

    const missingAccountEl = Array.from(document.querySelectorAll('b, strong, .alert, .note, .warn, .popup, .modal, [class*="error"], [class*="alert"], p, div, span, h2, h3')).find(el => {
        if (!isVisible(el)) return false;
        const t = (el.innerText || '').toLowerCase().replace(/\s+/g, ' ');
        return t.includes('cannot find your instagram') ||
               t.includes('cannot find your account') ||
               t.includes("can't find your instagram") ||
               t.includes("can't find your account") ||
               t.includes("couldn't find your instagram") ||
               t.includes("couldn't find your account") ||
               t.includes('could not find your instagram') ||
               t.includes('could not find your account');
    });
    if (missingAccountEl) {
        return { status: "account_not_found" };
    }

    const findNextBtn = () => {
        const direct = Array.from(document.querySelectorAll('button[data-go="next"], [data-go="next"]')).find(isVisible);
        if (direct) return direct;
        return Array.from(document.querySelectorAll('button, .btn-p, [role="button"]')).find(b => {
            if (!isVisible(b)) return false;
            const t = (b.innerText || b.textContent || '').trim().toLowerCase();
            return t === 'next' || t === 'next task';
        });
    };

    const nextBtn = findNextBtn();
    if (nextBtn && !nextBtn.disabled) {
        return {
            status: "next_ready",
            text: (nextBtn.innerText || nextBtn.textContent || 'Next').trim(),
            rect: prepClick(nextBtn)
        };
    }

    const hasTakenWarning = cleanText.includes('all places are taken') || cleanText.includes('someone took the last place');
    if (hasTakenWarning) {
        return { status: "waiting_next" };
    }

    const hasTaskInProgress = cleanText.includes('you have another task in progress')
        || cleanText.includes('finish “follow on instagram”')
        || cleanText.includes('finish "follow on instagram"')
        || cleanText.includes('then you can start this one');
    if (hasTaskInProgress) {
        const openTaskBtn = Array.from(document.querySelectorAll('button, a, .btn, .btn-p, [role="button"], span.btn')).find(b => {
            if (!isVisible(b) || b.disabled) return false;
            const t = (b.innerText || b.textContent || '').toLowerCase();
            return t.includes('open that task') || t.includes('open task') || t.includes('open this task');
        });
        if (openTaskBtn) {
            return { status: "open_that_task", rect: prepClick(openTaskBtn) };
        }
    }

    const tooFastVisible = Array.from(document.querySelectorAll('h3, h2, h1, b, strong, p, div, span, .note, .warn, .alert')).some(el => {
        if (!isVisible(el)) return false;
        const t = (el.innerText || el.textContent || '').toLowerCase();
        return t.includes('a little too fast');
    });

    let checkBtn = Array.from(document.querySelectorAll('button[data-go="apicheck"], [data-go="apicheck"]')).find(isVisible);
    if (!checkBtn) {
        checkBtn = Array.from(document.querySelectorAll('button, .btn-p, [role="button"]')).find(b => {
            if (!isVisible(b)) return false;
            const t = (b.innerText || b.textContent || '').trim().toLowerCase();
            return t.includes('check my follow') || t.includes('check again') || t === 'check';
        });
    }

    if (checkBtn) {
        if (checkBtn.disabled) {
            return { status: "check_pending" };
        }
        return {
            status: "check_ready",
            tooFast: tooFastVisible,
            text: (checkBtn.innerText || checkBtn.textContent || 'Check my follow').trim(),
            rect: prepClick(checkBtn)
        };
    }

    const modalOpen = Array.from(document.querySelectorAll(
        '.tk-h, .tk-modal, .tk-box, button.xbtn[data-go="feed"], [data-go="start"], [data-go="apicheck"], [data-go="next"]'
    )).some(isVisible);

    if (!modalOpen) {
        return { status: "modal_closed" };
    }

    return { status: "modal_loading" };
})()
"#;

fn parse_pr_check_dom_state(val: &Value) -> PrCheckDomState {
    match val.get("status").and_then(Value::as_str).unwrap_or("modal_loading") {
        "not_logged_in" => PrCheckDomState::NotLoggedIn(
            val.get("url").and_then(Value::as_str).unwrap_or_default().to_string(),
        ),
        "cloudflare_challenge" => PrCheckDomState::CloudflareChallenge(
            val.get("title").and_then(Value::as_str).unwrap_or_default().to_string(),
        ),
        "account_safety_break" => PrCheckDomState::SafetyBreak,
        "follows_being_checked" => PrCheckDomState::FollowsBeingChecked,
        "account_not_found" => PrCheckDomState::AccountNotFound,
        "next_ready" => PrCheckDomState::NextReady,
        "open_that_task" => PrCheckDomState::OpenThatTask,
        "check_ready" => PrCheckDomState::CheckReady {
            too_fast: val.get("tooFast").and_then(Value::as_bool).unwrap_or(false),
            text: val
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("Check my follow")
                .to_string(),
        },
        "check_pending" => PrCheckDomState::CheckPending,
        "modal_closed" => PrCheckDomState::ModalClosed,
        "waiting_next" => PrCheckDomState::WaitingNext,
        _ => PrCheckDomState::ModalLoading,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_ig_state_separates_checkpoint_suspended_and_action_restricted() {
        assert_eq!(
            parse_ig_state_value(&json!({ "state": "action_restricted", "detail": "Try Again Later" })),
            IgPageState::ActionRestricted("Try Again Later".into())
        );
        assert_eq!(
            parse_ig_state_value(&json!({ "state": "checkpoint", "detail": "Confirm it's you" })),
            IgPageState::Checkpoint("Confirm it's you".into())
        );
        assert_eq!(
            parse_ig_state_value(&json!({ "state": "suspended", "detail": "Your account has been suspended" })),
            IgPageState::Suspended("Your account has been suspended".into())
        );
        assert_eq!(
            parse_ig_state_value(&json!({ "state": "login_required", "detail": "Login" })),
            IgPageState::LoginRequired("Login".into())
        );
        assert_eq!(
            parse_ig_state_value(&json!({ "state": "healthy", "detail": "ok" })),
            IgPageState::Healthy
        );
    }

    #[test]
    fn health_js_covers_try_again_later_restriction_dialog() {
        assert!(IG_HEALTH_CHECK_JS.contains("._a9-v"));
        assert!(IG_HEALTH_CHECK_JS.contains("we limit how often you can do certain things"));
        assert!(IG_HEALTH_CHECK_JS.contains("action_restricted"));
        assert!(IG_HEALTH_CHECK_JS.contains("restrictionToastNodes"));
        assert!(!IG_HEALTH_CHECK_JS.contains("something went wrong"));
        assert!(!IG_HEALTH_CHECK_JS.contains("review followers"));
    }

    #[test]
    fn action_restricted_triggers_permanent_stop_alert() {
        let src = include_str!("social_task.rs");
        assert!(src.contains("INSTAGRAM_ACTION_RESTRICTED:"));
        assert!(src.contains("Instagram Try Again Later"));
        assert!(src.contains("LoopResult::InstagramActionRestricted"));
    }

    #[test]
    fn health_js_inspects_html_for_suspended_urls() {
        // Must not prematurely return suspended solely from URL before checking HTML/DOM
        assert!(!IG_HEALTH_CHECK_JS.contains("return { state: 'suspended', detail: 'URL diarahkan ke ' + path }"));
        assert!(IG_HEALTH_CHECK_JS.contains("confirm you're human"));
        assert!(IG_HEALTH_CHECK_JS.contains("__coig_ufac"));
        assert!(IG_HEALTH_CHECK_JS.contains("isSuspendedPath && matchesHumanCheckpoint(bodyText)"));
        assert!(IG_HEALTH_CHECK_JS.contains("you submitted an appeal"));
    }

    #[test]
    fn pr_social_missing_account_phrases_cover_couldnt_and_cannot() {
        let src = include_str!("social_task.rs");
        assert!(src.contains("couldn't find your instagram"));
        assert!(src.contains("could not find your instagram"));
        assert!(src.contains("cannot find your instagram"));
        assert!(src.contains("your follows are being checked"));
        assert!(src.contains("we are checking the follows you have sent"));
    }

    #[test]
    fn unavailable_target_js_covers_sorry_page_not_available() {
        assert!(IG_TARGET_UNAVAILABLE_JS.contains("sorry, this page isn't available"));
        assert!(IG_TARGET_UNAVAILABLE_JS.contains("halaman ini tidak tersedia"));
        assert!(IG_TARGET_UNAVAILABLE_JS.contains("hasFollowOrFollowedBtn"));
    }

    #[test]
    fn parse_duration_text_handles_hms_mmss_and_seconds() {
        assert_eq!(parse_duration_text("14m 20s"), Some(14 * 60 + 20));
        assert_eq!(parse_duration_text("05:32"), Some(5 * 60 + 32));
        assert_eq!(parse_duration_text("1:05:30"), Some(3600 + 5 * 60 + 30));
        assert_eq!(parse_duration_text("45s"), Some(45));
        assert_eq!(parse_duration_text("1 hour 10 minutes"), Some(3600 + 10 * 60));
        assert_eq!(parse_duration_text("0s"), Some(0));
        assert_eq!(parse_duration_text("soon"), None);
    }

    #[test]
    fn resolve_safety_break_seconds_prefers_accurate_relative_duration_over_skewed_clock() {
        // Precise relative text beats local-clock skew
        assert_eq!(resolve_safety_break_seconds(1200, "14m 20s"), 860);
        // Coarse text + large skew (>90s) trusts relative text
        assert_eq!(resolve_safety_break_seconds(1800, "15 minutes"), 900);
        // Coarse text without clock skew keeps exact until_remaining_secs
        assert_eq!(resolve_safety_break_seconds(860, "15 minutes"), 860);
        // Website showing 0s immediately clears skewed data-until
        assert_eq!(resolve_safety_break_seconds(240, "0s"), 0);
        // Missing/expired until falls back to parsed text
        assert_eq!(resolve_safety_break_seconds(0, "05:32"), 332);
        // Empty text falls back to until_remaining_secs
        assert_eq!(resolve_safety_break_seconds(420, ""), 420);
    }

    #[test]
    fn should_take_ten_task_cooldown_rests_every_ten_before_batch_completion() {
        assert!(!should_take_ten_task_cooldown(true, 0, Some(20)));
        assert!(!should_take_ten_task_cooldown(true, 9, Some(20)));
        assert!(should_take_ten_task_cooldown(true, 10, Some(20)));
        assert!(!should_take_ten_task_cooldown(true, 20, Some(20)));
        assert!(should_take_ten_task_cooldown(true, 20, Some(50)));
        assert!(should_take_ten_task_cooldown(true, 20, None));
        assert!(!should_take_ten_task_cooldown(false, 10, Some(20)));
    }

    #[test]
    fn parse_pr_check_dom_state_maps_all_check_and_completion_states() {
        assert_eq!(
            parse_pr_check_dom_state(&json!({ "status": "next_ready" })),
            PrCheckDomState::NextReady
        );
        assert_eq!(
            parse_pr_check_dom_state(&json!({ "status": "check_ready", "tooFast": true, "text": "Check again" })),
            PrCheckDomState::CheckReady {
                too_fast: true,
                text: "Check again".into(),
            }
        );
        assert_eq!(
            parse_pr_check_dom_state(&json!({ "status": "check_pending" })),
            PrCheckDomState::CheckPending
        );
        assert_eq!(
            parse_pr_check_dom_state(&json!({ "status": "modal_closed" })),
            PrCheckDomState::ModalClosed
        );
        assert_eq!(
            parse_pr_check_dom_state(&json!({ "status": "open_that_task" })),
            PrCheckDomState::OpenThatTask
        );
        assert_eq!(
            parse_pr_check_dom_state(&json!({ "status": "follows_being_checked" })),
            PrCheckDomState::FollowsBeingChecked
        );
    }

    #[test]
    fn check_state_js_checks_visibility_and_exact_check_selectors() {
        assert!(PR_CHECK_STATE_JS.contains("isVisible"));
        assert!(PR_CHECK_STATE_JS.contains("data-go=\"apicheck\""));
        assert!(PR_CHECK_STATE_JS.contains("checkBtn.disabled"));
        assert!(PR_CHECK_STATE_JS.contains("modal_closed"));
    }

    #[test]
    fn start_task_js_uses_do_open_after_start_and_never_queries_global_ig_links() {
        let start_pos = PR_START_TASK_JS.find("data-go=\"start\"").expect("start button selector");
        let do_open_pos = PR_START_TASK_JS.find("data-go=\"do-open\"").expect("do-open selector");
        assert!(start_pos < do_open_pos, "Start must be checked before do-open");
        assert!(PR_START_TASK_JS.contains("aria-label=\"Open Instagram\""));
        assert!(PR_START_TASK_JS.contains("buildModalFoundResult"));
        assert!(!PR_START_TASK_JS.contains("document.querySelector('a[href*=\"instagram.com\"]')"));
    }

    #[test]
    fn should_accept_modal_closed_requires_at_least_one_check_click() {
        assert!(!should_accept_modal_closed(0));
        assert!(should_accept_modal_closed(1));
        assert!(should_accept_modal_closed(3));
    }
}
