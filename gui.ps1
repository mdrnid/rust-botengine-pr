# Lightweight Web Management Interface for PR.Social Multi-Worker Engine
# Runs a zero-dependency local web server on http://127.0.0.1:8889

Add-Type -AssemblyName System.Windows.Forms
$script:ScreenWorkArea = [System.Windows.Forms.Screen]::PrimaryScreen.WorkingArea

$port = 8889
$url = "http://127.0.0.1:$port/"
$chromePath = "$env:ProgramFiles\Google\Chrome\Application\chrome.exe"
if (!(Test-Path $chromePath)) {
    $chromePath = "${env:ProgramFiles(x86)}\Google\Chrome\Application\chrome.exe"
}
if (!(Test-Path $chromePath)) {
    $chromePath = "$env:ProgramFiles\Supermium\chrome.exe"
}
if (!(Test-Path $chromePath)) {
    $chromePath = "${env:ProgramFiles(x86)}\Supermium\chrome.exe"
}
if (!(Test-Path $chromePath) -and (Test-Path "$env:LOCALAPPDATA\Google\Chrome\Application\chrome.exe")) {
    $chromePath = "$env:LOCALAPPDATA\Google\Chrome\Application\chrome.exe"
}

Write-Host "================================================================================" -ForegroundColor Cyan
Write-Host "      PR.SOCIAL MULTI-WORKER WEB CONTROL CENTER                                 " -ForegroundColor Yellow
Write-Host "================================================================================" -ForegroundColor Cyan
Write-Host "Menjalankan local dashboard di: $url" -ForegroundColor Green
Write-Host "Tekan Ctrl+C di terminal ini untuk mematikan control center." -ForegroundColor Gray
Write-Host ""

$listener = New-Object System.Net.HttpListener
$listener.Prefixes.Add($url)
try {
    $listener.Start()
} catch {
    Write-Host "Gagal membuka port $port. Kemungkinan port sedang digunakan: $_" -ForegroundColor Red
    exit 1
}

# Auto-open browser
Start-Process $url

function Get-StatusJson {
    $engineProc = Get-Process -Name "rust-browser-click-engine" -ErrorAction SilentlyContinue
    $engineRunning = $false
    $enginePid = $null
    if ($engineProc) {
        $engineRunning = $true
        $enginePid = $engineProc.Id
    }

    # 1. Instant Port Scan (~5-10ms)
    $activePorts = [System.Collections.Generic.HashSet[int]]::new()
    try {
        $conns = Get-NetTCPConnection -State Listen -ErrorAction SilentlyContinue
        foreach ($c in $conns) {
            $null = $activePorts.Add([int]$c.LocalPort)
        }
    } catch {}

    # 2. Temukan semua profil worker yang ada di $HOME
    $homeDir = [System.Environment]::GetFolderPath('UserProfile')
    $localIds = [System.Collections.Generic.SortedSet[int]]::new()
    $modalIds = [System.Collections.Generic.SortedSet[int]]::new()

    # Default local workers 1..8
    1..8 | ForEach-Object { $null = $localIds.Add($_) }

    # Cek profil lokal di folder user
    if (Test-Path "$homeDir\.browser-automation-profile") { $null = $localIds.Add(1) }
    Get-ChildItem -Path $homeDir -Directory -Filter ".browser-automation-profile-*" -ErrorAction SilentlyContinue | ForEach-Object {
        if ($_.Name -match '\.browser-automation-profile-(\d+)') {
            $id = [int]$matches[1]
            if ($id -ge 20) {
                $null = $modalIds.Add($id)
            } else {
                $null = $localIds.Add($id)
            }
        }
    }

    # Default Modal workers: 20 s/d 23 (4 Batch, 1 Worker each)
    20..23 | ForEach-Object { $null = $modalIds.Add($_) }

    # Cek berkas session cookies JSON di folder modal_deploy
    $modalDeployDir = Join-Path $PSScriptRoot "modal_deploy"
    $modalSessions = @{}
    if (Test-Path $modalDeployDir) {
        Get-ChildItem -Path $modalDeployDir -Filter "session_worker_*.json" -ErrorAction SilentlyContinue | ForEach-Object {
            if ($_.Name -match 'session_worker_(\d+)\.json') {
                $id = [int]$matches[1]
                $null = $modalIds.Add($id)
                $modalSessions[$id] = $true
            }
        }
    }

    # Scan status local workers
    $localWorkers = @()
    foreach ($wid in $localIds) {
        $p = 9221 + $wid
        $online = $activePorts.Contains($p)
        $prFound = $false
        $igFound = $false
        $pageCount = 0

        if ($online) {
            try {
                $resp = Invoke-RestMethod -Uri "http://127.0.0.1:$p/json/list" -Method Get -TimeoutSec 1 -ErrorAction SilentlyContinue
                if ($resp) {
                    $pageCount = ($resp | Where-Object { $_.type -eq "page" }).Count
                    $prTab = $resp | Where-Object { $_.url -like "*pr.social*" } | Select-Object -First 1
                    $igTab = $resp | Where-Object { $_.url -like "*instagram.com*" } | Select-Object -First 1
                    if ($prTab) { $prFound = $true }
                    if ($igTab) { $igFound = $true }
                }
            } catch {}
        }

        $localWorkers += @{
            id = $wid
            port = $p
            online = $online
            pageCount = $pageCount
            prFound = $prFound
            igFound = $igFound
        }
    }

    # Scan status modal workers
    $modalWorkers = @()
    foreach ($wid in $modalIds) {
        $p = 9221 + $wid
        $online = $activePorts.Contains($p)
        $hasSession = if ($modalSessions.ContainsKey($wid)) { $true } else { $false }
        $prFound = $false
        $igFound = $false

        if ($online) {
            try {
                $resp = Invoke-RestMethod -Uri "http://127.0.0.1:$p/json/list" -Method Get -TimeoutSec 1 -ErrorAction SilentlyContinue
                if ($resp) {
                    $prTab = $resp | Where-Object { $_.url -like "*pr.social*" } | Select-Object -First 1
                    $igTab = $resp | Where-Object { $_.url -like "*instagram.com*" } | Select-Object -First 1
                    if ($prTab) { $prFound = $true }
                    if ($igTab) { $igFound = $true }
                }
            } catch {}
        }

        $modalWorkers += @{
            id = $wid
            port = $p
            online = $online
            hasSession = $hasSession
            prFound = $prFound
            igFound = $igFound
        }
    }

    # Logs
    $recentLogs = @()
    $logDir = Join-Path $PSScriptRoot "logs"
    if (Test-Path $logDir) {
        $logFiles = Get-ChildItem -Path $logDir -Filter "worker*.jsonl" -ErrorAction SilentlyContinue | Sort-Object LastWriteTime -Descending | Select-Object -First 8
        foreach ($f in $logFiles) {
            $last = Get-Content -Path $f.FullName -Tail 1 -ErrorAction SilentlyContinue
            if ($last) {
                try {
                    $json = $last | ConvertFrom-Json
                    $recentLogs += @{
                        file = $f.Name
                        time = $json.timestamp
                        worker_id = $json.worker_id
                        task_number = $json.task_number
                        url = $json.instagram_url
                        status = $json.status
                        duration_ms = $json.duration_ms
                    }
                } catch {}
            }
        }
    }

    $data = @{
        engineRunning = $engineRunning
        enginePid = $enginePid
        localWorkers = $localWorkers
        modalWorkers = $modalWorkers
        recentLogs = $recentLogs
    }

    return ($data | ConvertTo-Json -Depth 4)
}

function Get-WorkerWindowBounds([int]$slotIdx, [int]$totalWorkers) {
    $wa = $script:ScreenWorkArea
    $n = [math]::Max(1, $totalWorkers)
    if ($n -eq 1) {
        return @{ X = $wa.X; Y = $wa.Y; W = $wa.Width; H = $wa.Height }
    }
    if ($n -le 4) {
        $cols = 2
        $rows = if ($n -le 2) { 1 } else { 2 }
        $slot = $slotIdx % ($cols * $rows)
        $col = $slot % $cols
        $row = [int][math]::Floor($slot / $cols)

        $w0 = [int][math]::Floor($wa.Width / 2)
        $w1 = $wa.Width - $w0
        $h0 = if ($rows -eq 1) { $wa.Height } else { [int][math]::Floor($wa.Height / 2) }
        $h1 = $wa.Height - $h0

        return @{
            X = $wa.X + $(if ($col -eq 0) { 0 } else { $w0 })
            Y = $wa.Y + $(if ($row -eq 0) { 0 } else { $h0 })
            W = $(if ($col -eq 0) { $w0 } else { $w1 })
            H = $(if ($rows -eq 1 -or $row -eq 0) { $h0 } else { $h1 })
        }
    }

    $cols = 4
    $rows = [math]::Max(1, [int][math]::Ceiling([math]::Min($n, 8) / $cols))
    $slot = $slotIdx % ($cols * $rows)
    $col = $slot % $cols
    $row = [int][math]::Floor($slot / $cols)

    $minW = 500
    $cellW = [int][math]::Floor($wa.Width / $cols)
    if ($cellW -ge $minW) {
        $x = $wa.X + ($col * $cellW)
        $w = if ($col + 1 -eq $cols) { $wa.Width - ($cellW * ($cols - 1)) } else { $cellW }
    } else {
        $w = [math]::Min($minW, $wa.Width)
        $maxOff = [math]::Max(0, $wa.Width - $w)
        $x = $wa.X + [int][math]::Floor(($col * $maxOff) / ($cols - 1))
    }

    $cellH = [int][math]::Floor($wa.Height / $rows)
    $y = $wa.Y + ($row * $cellH)
    $h = if ($row + 1 -eq $rows) { $wa.Height - ($cellH * ($rows - 1)) } else { $cellH }
    return @{ X = $x; Y = $y; W = $w; H = $h }
}

function Launch-WorkerChrome([int]$workerId, [int]$perBatch = 2) {
    $port = 9221 + $workerId
    $profile = if ($workerId -eq 1) { "$HOME\.browser-automation-profile" } else { "$HOME\.browser-automation-profile-$workerId" }

    $running = Get-NetTCPConnection -LocalPort $port -State Listen -ErrorAction SilentlyContinue
    if ($running) {
        return @{ success = $false; message = "Worker #$workerId (Port $port) sudah aktif." }
    }

    $batchSize = [math]::Max(1, $perBatch)
    $slotIdx = ($workerId - 1) % $batchSize
    $bounds = Get-WorkerWindowBounds -slotIdx $slotIdx -totalWorkers $batchSize
    $pos = "$($bounds.X),$($bounds.Y)"
    $size = "$($bounds.W),$($bounds.H)"
    $cacheDir = Join-Path $PSScriptRoot ".chrome-cache\worker-$workerId"
    if (!(Test-Path $cacheDir)) { New-Item -ItemType Directory -Path $cacheDir -Force | Out-Null }

    Start-Process -FilePath $chromePath -ArgumentList @(
        "--remote-debugging-port=$port",
        "--remote-debugging-address=127.0.0.1",
        "--user-data-dir=`"$profile`"",
        "--disk-cache-dir=`"$cacheDir`"",
        "--window-position=$pos",
        "--window-size=$size",
        "--disable-features=IsolateOrigins,site-per-process",
        "--disable-infobars",
        "--disable-background-timer-throttling",
        "--disable-backgrounding-occluded-windows",
        "--disable-renderer-backgrounding",
        "--no-first-run",
        "--no-default-browser-check",
        "--js-flags=--max-old-space-size=512",
        "--disk-cache-size=209715200",
        "--media-cache-size=20971520",
        "--autoplay-policy=document-user-activation-required",
        "--disable-extensions",
        "--disable-component-update",
        "--disable-sync",
        "--disable-default-apps",
        "--mute-audio",
        "--renderer-process-limit=2",
        "--disable-speech-api",
        "--disable-breakpad",
        "--disable-domain-reliability",
        "https://www.instagram.com",
        "https://www.pr.social/tasks"
    )

    return @{ success = $true; message = "Worker #$workerId berhasil diluncurkan pada Port $port (Profil: $profile)." }
}

function Reset-WorkerProfile([int]$workerId) {
    $port = 9221 + $workerId
    $profile = if ($workerId -eq 1) { "$HOME\.browser-automation-profile" } else { "$HOME\.browser-automation-profile-$workerId" }

    Get-Process chrome -ErrorAction SilentlyContinue | Where-Object {
        $_.CommandLine -like "*remote-debugging-port=$port*" -or $_.CommandLine -like "*profile-$workerId*"
    } | Stop-Process -Force -ErrorAction SilentlyContinue

    Start-Sleep -Milliseconds 500

    if (Test-Path $profile) {
        try {
            Remove-Item -Recurse -Force $profile -ErrorAction Stop
            return @{ success = $true; message = "Profil Worker #$workerId ($profile) berhasil dihapus total. Profil siap digunakan untuk akun baru!" }
        } catch {
            return @{ success = $false; message = "Gagal menghapus folder profil: $_" }
        }
    } else {
        return @{ success = $true; message = "Profil Worker #$workerId belum ada (sudah bersih)." }
    }
}

$htmlPage = @'
<!DOCTYPE html>
<html lang="id">
<head>
    <meta charset="UTF-8">
    <meta name="viewport" content="width=device-width, initial-scale=1.0">
    <title>PR.Social Worker Control Center</title>
    <style>
        :root {
            --bg: #0b0f19;
            --card-bg: #111827;
            --border: #1f2937;
            --text-main: #f3f4f6;
            --text-muted: #9ca3af;
            --primary: #38bdf8;
            --primary-hover: #0284c7;
            --green: #10b981;
            --red: #ef4444;
            --yellow: #f59e0b;
            --purple: #a855f7;
        }
        * { box-sizing: border-box; margin: 0; padding: 0; }
        body {
            font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
            background: var(--bg);
            color: var(--text-main);
            padding: 24px;
            line-height: 1.5;
        }
        .container { max-width: 1280px; margin: 0 auto; }
        header {
            display: flex;
            justify-content: space-between;
            align-items: center;
            background: var(--card-bg);
            padding: 20px 24px;
            border-radius: 12px;
            border: 1px solid var(--border);
            margin-bottom: 20px;
        }
        .title h1 { font-size: 20px; font-weight: 700; color: #fff; }
        .title p { font-size: 13px; color: var(--text-muted); }
        .status-badge {
            display: inline-flex;
            align-items: center;
            gap: 8px;
            padding: 6px 14px;
            border-radius: 999px;
            font-size: 13px;
            font-weight: 600;
        }
        .status-badge.online { background: rgba(16, 185, 129, 0.15); color: var(--green); border: 1px solid rgba(16, 185, 129, 0.3); }
        .status-badge.offline { background: rgba(239, 68, 68, 0.15); color: var(--red); border: 1px solid rgba(239, 68, 68, 0.3); }

        /* Navigation Tabs */
        .tabs-nav {
            display: flex;
            gap: 12px;
            margin-bottom: 20px;
            border-bottom: 1px solid var(--border);
            padding-bottom: 12px;
        }
        .tab-btn {
            background: transparent;
            color: var(--text-muted);
            border: 1px solid var(--border);
            padding: 10px 20px;
            border-radius: 8px;
            font-size: 14px;
            font-weight: 700;
            cursor: pointer;
            transition: all 0.2s;
            display: inline-flex;
            align-items: center;
            gap: 8px;
        }
        .tab-btn:hover { background: #1e293b; color: #fff; }
        .tab-btn.active {
            background: var(--primary);
            color: #000;
            border-color: var(--primary);
        }
        .tab-btn.active.modal-tab {
            background: var(--purple);
            color: #fff;
            border-color: var(--purple);
        }

        .tab-content { display: none; }
        .tab-content.active { display: block; }

        .btn-group { display: flex; gap: 10px; margin-bottom: 20px; flex-wrap: wrap; }
        button {
            background: var(--card-bg);
            color: var(--text-main);
            border: 1px solid var(--border);
            padding: 9px 16px;
            border-radius: 8px;
            font-size: 13px;
            font-weight: 600;
            cursor: pointer;
            transition: all 0.2s;
            display: inline-flex;
            align-items: center;
            gap: 8px;
        }
        button:hover { background: #1e293b; border-color: var(--primary); }
        button.btn-primary { background: var(--primary); color: #000; border: none; }
        button.btn-primary:hover { background: var(--primary-hover); }
        button.btn-purple { background: var(--purple); color: #fff; border: none; }
        button.btn-purple:hover { background: #9333ea; }
        button.btn-danger { background: rgba(239, 68, 68, 0.2); color: var(--red); border-color: rgba(239, 68, 68, 0.4); }
        button.btn-danger:hover { background: var(--red); color: #fff; }

        .config-card {
            background: var(--card-bg);
            border: 1px solid var(--border);
            border-radius: 12px;
            padding: 18px 22px;
            margin-bottom: 20px;
        }
        .config-header {
            display: flex;
            align-items: center;
            gap: 10px;
            margin-bottom: 14px;
        }
        .config-header h2 { font-size: 15px; font-weight: 700; color: #fff; margin: 0; }
        .config-grid {
            display: grid;
            grid-template-columns: repeat(auto-fit, minmax(180px, 1fr));
            gap: 12px;
            align-items: end;
        }
        .form-group { display: flex; flex-direction: column; gap: 6px; }
        .form-group label { font-size: 12px; font-weight: 600; color: var(--text-muted); }
        .form-group select, .form-group input {
            background: #0b0f19;
            border: 1px solid var(--border);
            color: #fff;
            padding: 9px 12px;
            border-radius: 8px;
            font-size: 13px;
            outline: none;
            transition: border-color 0.2s;
        }
        .form-group select:focus, .form-group input:focus { border-color: var(--primary); }

        .batch-grid {
            display: grid;
            grid-template-columns: repeat(auto-fit, minmax(280px, 1fr));
            gap: 18px;
            margin-bottom: 24px;
        }
        .batch-card {
            background: var(--card-bg);
            border: 1px solid var(--border);
            border-radius: 12px;
            padding: 16px;
        }
        .batch-header {
            display: flex;
            justify-content: space-between;
            align-items: center;
            border-bottom: 1px solid var(--border);
            padding-bottom: 10px;
            margin-bottom: 12px;
        }
        .batch-title { font-size: 14px; font-weight: 700; color: var(--primary); }
        .batch-title.purple { color: #c084fc; }
        .worker-item {
            background: #0f172a;
            border: 1px solid #1e293b;
            border-radius: 8px;
            padding: 12px;
            margin-bottom: 10px;
        }
        .worker-item:last-child { margin-bottom: 0; }
        .worker-top { display: flex; justify-content: space-between; align-items: center; margin-bottom: 8px; }
        .worker-name { font-size: 14px; font-weight: 600; }
        .pill { font-size: 11px; padding: 2px 8px; border-radius: 99px; font-weight: 600; }
        .pill.green { background: rgba(16, 185, 129, 0.2); color: var(--green); }
        .pill.red { background: rgba(239, 68, 68, 0.2); color: var(--red); }
        .pill.purple { background: rgba(168, 85, 247, 0.2); color: #c084fc; }
        .worker-meta { font-size: 12px; color: var(--text-muted); margin-bottom: 8px; }
        .worker-tabs { display: flex; gap: 6px; font-size: 11px; margin-bottom: 10px; flex-wrap: wrap; }
        .tab-tag { padding: 2px 6px; border-radius: 4px; }
        .tab-tag.ok { background: rgba(16, 185, 129, 0.2); color: var(--green); }
        .tab-tag.missing { background: rgba(239, 68, 68, 0.2); color: var(--red); }
        .worker-actions { display: flex; gap: 6px; }
        .btn-sm { padding: 6px 10px; font-size: 12px; justify-content: center; flex: 1; }
        .btn-icon { flex: 0 0 auto; padding: 6px 10px; }

        .add-worker-bar {
            background: #070c16;
            border: 1px dashed var(--border);
            border-radius: 10px;
            padding: 14px 18px;
            margin-bottom: 20px;
            display: flex;
            align-items: center;
            justify-content: space-between;
            gap: 14px;
            flex-wrap: wrap;
        }
        .add-worker-bar input {
            background: #111827;
            border: 1px solid var(--border);
            color: #fff;
            padding: 8px 12px;
            border-radius: 6px;
            width: 90px;
            font-size: 13px;
        }

        .logs-panel {
            background: var(--card-bg);
            border: 1px solid var(--border);
            border-radius: 12px;
            padding: 20px;
            margin-top: 20px;
        }
        .logs-panel h2 { font-size: 15px; margin-bottom: 12px; color: #fff; }
        .log-item {
            display: flex;
            align-items: center;
            justify-content: space-between;
            font-size: 13px;
            padding: 8px 12px;
            border-bottom: 1px solid #1e293b;
        }
        .log-item:last-child { border-bottom: none; }
        .log-time { color: var(--text-muted); font-family: monospace; }
        .log-url { color: var(--primary); text-decoration: none; max-width: 380px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
    </style>
</head>
<body>
    <div class="container">
        <header>
            <div class="title">
                <h1>PR.Social Multi-Cluster Control Center</h1>
                <p>Dashboard Manajemen Worker Lokal & Modal.com Cloud Cluster</p>
            </div>
            <div id="engineStatus" class="status-badge offline">
                <span>&#9679;</span> Local Engine: STOPPED
            </div>
        </header>

        <!-- Navigation Tabs -->
        <div class="tabs-nav">
            <button class="tab-btn active" id="btnTabLocal" onclick="switchTab('local')">
                &#128421; Project Utama (Worker Lokal)
            </button>
            <button class="tab-btn modal-tab" id="btnTabModal" onclick="switchTab('modal')">
                &#9729;&#65039; Modal.com Cloud Cluster
            </button>
        </div>

        <!-- ================= TAB 1: LOCAL WORKERS ================= -->
        <div class="tab-content active" id="tabLocal">
            <div class="config-card">
                <div class="config-header">
                    <span style="font-size: 18px;">⚙️</span>
                    <h2>Peluncuran Bot Lokal Kustom (Bisa Atur 1 Worker per Batch)</h2>
                </div>
                <div class="config-grid">
                    <div class="form-group">
                        <label for="cfgWorkers">Worker per Batch</label>
                        <select id="cfgWorkers" onchange="updateBatchCheckboxes(); refreshData();">
                            <option value="2" selected>2 Worker per Batch (Default: 4 Batch x 2 Worker)</option>
                            <option value="1">1 Worker per Batch (Mode Hemat)</option>
                            <option value="3">3 Worker per Batch</option>
                            <option value="4">4 Worker per Batch (Grid 2x2)</option>
                        </select>
                    </div>
                    <div class="form-group">
                        <label for="cfgTasks">Target Task / Worker</label>
                        <input type="number" id="cfgTasks" value="50" min="5" max="200" step="5" />
                    </div>
                    <div class="form-group">
                        <label for="cfgBrowserMode">Manajemen Browser</label>
                        <select id="cfgBrowserMode">
                            <option value="auto" selected>Auto Buka-Tutup (Hemat RAM)</option>
                            <option value="keep">Tetap Buka di Background</option>
                        </select>
                    </div>
                    <div class="form-group">
                        <button class="btn-primary" style="width: 100%; justify-content: center;" onclick="launchCustomBatch()">
                            &#128640; Mulai Bot Lokal
                        </button>
                    </div>
                    <div class="form-group" style="grid-column: 1 / -1; background: #070c16; padding: 12px 14px; border-radius: 8px; border: 1px solid var(--border); margin-top: 4px;">
                        <label style="color: var(--primary); font-weight: 700; font-size: 13px;">
                            Pilih Batch Aktif yang Ingin Dijalankan:
                        </label>
                        <div id="batchCheckboxContainer" style="display: flex; gap: 20px; margin-top: 8px; flex-wrap: wrap;">
                            <!-- Populated dynamically based on worker count -->
                        </div>
                    </div>
                </div>
            </div>

            <div class="add-worker-bar">
                <div>
                    <b style="color: #fff; font-size: 13px;">Tambah Worker Lokal Baru:</b>
                    <span style="color: var(--text-muted); font-size: 12px; margin-left: 6px;">Bebas buat worker sebanyak berapapun tanpa batas.</span>
                </div>
                <div style="display: flex; gap: 8px; align-items: center;">
                    <label style="font-size: 12px; color: var(--text-muted);">Worker ID:</label>
                    <input type="number" id="newLocalWorkerId" value="9" min="1" max="99" />
                    <button class="btn-primary" onclick="addLocalWorker()">+ Buka Chrome</button>
                </div>
            </div>

            <div class="btn-group">
                <button onclick="startCommand('batch-follow --workers-per-batch 1 --batches 4 --tasks 50')">&#9889; 4 Batch (1 Worker/Batch)</button>
                <button onclick="startCommand('batch-follow --workers-per-batch 2 --batches 4 --tasks 50')">&#128640; 4 Batch (2 Worker/Batch)</button>
                <button onclick="startCommand('auto-follow --workers 1 --fast')">&#9889; 1 Worker Fast Standby</button>
                <button class="btn-danger" onclick="stopEngine()">&#128721; Hentikan Bot</button>
                <button onclick="refreshData()">&#128260; Refresh</button>
            </div>

            <div class="batch-grid" id="localBatchContainer">
                <!-- Local batches populated by JS -->
            </div>
        </div>

        <!-- ================= TAB 2: MODAL.COM CLOUD ================= -->
        <div class="tab-content" id="tabModal">
            <div class="config-card" style="border-color: rgba(168, 85, 247, 0.4);">
                <div class="config-header">
                    <span style="font-size: 18px;">&#9729;&#65039;</span>
                    <h2 style="color: #c084fc;">Rotasi Batch di Cloud Modal.com (Ultra-Hemat ~600MB)</h2>
                </div>
                <div class="config-grid">
                    <div class="form-group" style="grid-column: span 2;">
                        <label for="modalWorkersList">Daftar Worker untuk Rotasi Bergantian (Pisahkan dengan koma):</label>
                        <input type="text" id="modalWorkersList" value="20, 21, 22, 23" placeholder="Contoh: 20, 21, 22, 23" />
                        <span style="font-size: 11px; color: var(--text-muted);">Default: 4 Batch, 1 Worker bergantian secara otomatis.</span>
                    </div>
                    <div class="form-group">
                        <label for="modalTasks">Target Task / Worker</label>
                        <input type="number" id="modalTasks" value="20" min="5" max="200" step="5" />
                    </div>
                    <div class="form-group">
                        <label for="modalCooldown">Jeda Antar-Worker (detik)</label>
                        <input type="number" id="modalCooldown" value="45" min="10" max="300" step="5" />
                    </div>
                </div>
                <div style="font-size: 12px; color: #a855f7; margin-top: 8px;">
                    🔄 <b>Mode: Looping Nonstop (4 Batch Berputar Terus)</b> — Setelah Worker selesai target task, container otomatis beralih ke Worker berikutnya dan mengulang kembali tanpa henti.
                </div>
                <div style="display: flex; gap: 12px; margin-top: 16px; flex-wrap: wrap;">
                    <button class="btn-purple" onclick="launchModalBatch(true)">
                        &#128640; Jalankan di Modal Cloud (Background / Detach)
                    </button>
                    <button class="btn-purple" style="background: rgba(168, 85, 247, 0.2); border: 1px solid var(--purple);" onclick="launchModalBatch(false)">
                        &#128187; Jalankan di Terminal
                    </button>
                    <button class="btn-danger" onclick="stopModal()">
                        &#128721; Hentikan Modal
                    </button>
                    <button onclick="window.open('https://modal.com/apps', '_blank')">
                        &#127760; Buka Dashboard modal.com/apps
                    </button>
                </div>
            </div>

            <div class="add-worker-bar" style="border-color: rgba(168, 85, 247, 0.3);">
                <div>
                    <b style="color: #c084fc; font-size: 13px;">Tambah Modal Worker Baru:</b>
                    <span style="color: var(--text-muted); font-size: 12px; margin-left: 6px;">Bebas buat worker cloud berapapun (ID 20, 21, 22, 23, 24, dst.).</span>
                </div>
                <div style="display: flex; gap: 8px; align-items: center;">
                    <label style="font-size: 12px; color: var(--text-muted);">Worker ID:</label>
                    <input type="number" id="newModalWorkerId" value="24" min="20" max="99" />
                    <button class="btn-purple" onclick="addModalWorker()">+ Buka Chrome (Login)</button>
                </div>
            </div>

            <div class="batch-grid" id="modalBatchContainer">
                <!-- Modal workers populated by JS -->
            </div>
        </div>

        <div class="logs-panel">
            <h2>Aktivitas Task Terakhir (Live Logs)</h2>
            <div id="logsContainer">
                <p style="color: var(--text-muted); font-size: 13px;">Memuat riwayat task...</p>
            </div>
        </div>
    </div>

    <script>
        let isFetching = false;
        let activeTab = 'local';

        function switchTab(tab) {
            activeTab = tab;
            document.getElementById('btnTabLocal').className = tab === 'local' ? 'tab-btn active' : 'tab-btn';
            document.getElementById('btnTabModal').className = tab === 'modal' ? 'tab-btn active modal-tab' : 'tab-btn';
            document.getElementById('tabLocal').className = tab === 'local' ? 'tab-content active' : 'tab-content';
            document.getElementById('tabModal').className = tab === 'modal' ? 'tab-content active' : 'tab-content';
        }

        async function refreshData() {
            if (isFetching) return;
            isFetching = true;
            try {
                const res = await fetch('/api/status');
                if (res.ok) {
                    const data = await res.json();
                    renderUI(data);
                }
            } catch (err) {
            } finally {
                isFetching = false;
            }
        }

        function updateBatchCheckboxes() {
            const wPerBatch = parseInt(document.getElementById('cfgWorkers')?.value || 2);
            const container = document.getElementById('batchCheckboxContainer');
            let html = '';
            for (let b = 1; b <= 4; b++) {
                const startW = (b - 1) * wPerBatch + 1;
                const endW = b * wPerBatch;
                const labelText = wPerBatch === 1 ? `Worker ${startW}` : `Worker ${startW}..${endW}`;
                html += `
                    <label style="display: flex; align-items: center; gap: 8px; cursor: pointer; color: #fff; font-size: 13px;">
                        <input type="checkbox" id="chkBatch${b}" value="${b}" checked style="accent-color: var(--primary); width: 16px; height: 16px;">
                        <span><b>Batch ${b}</b> (${labelText})</span>
                    </label>
                `;
            }
            container.innerHTML = html;
        }

        function renderUI(data) {
            // Engine Status
            const badge = document.getElementById('engineStatus');
            if (data.engineRunning) {
                badge.className = 'status-badge online';
                badge.innerHTML = `<span>&#9679;</span> Engine: RUNNING (PID: ${data.enginePid})`;
            } else {
                badge.className = 'status-badge offline';
                badge.innerHTML = '<span>&#9679;</span> Engine: STOPPED';
            }

            // 1. Render Local Workers by Batches
            const localContainer = document.getElementById('localBatchContainer');
            localContainer.innerHTML = '';
            const wPerBatch = parseInt(document.getElementById('cfgWorkers')?.value || 2);

            // Tampilkan batch 1..4 (atau lebih sesuai jumlah worker yang ada)
            const maxLocalWid = data.localWorkers.reduce((max, w) => Math.max(max, w.id), 4);
            const totalBatches = Math.max(4, Math.ceil(maxLocalWid / wPerBatch));

            for (let b = 1; b <= totalBatches; b++) {
                const startW = (b - 1) * wPerBatch + 1;
                const endW = b * wPerBatch;
                const workersInBatch = data.localWorkers.filter(w => w.id >= startW && w.id <= endW);

                let workersHtml = '';
                workersInBatch.forEach(w => {
                    const statusPill = w.online ? `<span class="pill green">ONLINE</span>` : `<span class="pill red">OFFLINE</span>`;
                    const prTag = w.prFound ? `<span class="tab-tag ok">PR: OK</span>` : `<span class="tab-tag missing">PR: Missing</span>`;
                    const igTag = w.igFound ? `<span class="tab-tag ok">IG: OK</span>` : `<span class="tab-tag missing">IG: Missing</span>`;

                    const actionBtn = w.online 
                        ? `<div class="worker-actions">
                             <button class="btn-sm" disabled style="opacity: 0.6;">&#9989; Aktif (${w.port})</button>
                             <button class="btn-sm btn-danger btn-icon" title="Reset Profil" onclick="resetWorkerProfile(${w.id})">&#128465;</button>
                           </div>` 
                        : `<div class="worker-actions">
                             <button class="btn-sm" onclick="launchWorker(${w.id})">&#127760; Buka Chrome</button>
                             <button class="btn-sm btn-danger btn-icon" title="Reset Profil" onclick="resetWorkerProfile(${w.id})">&#128465;</button>
                           </div>`;

                    workersHtml += `
                        <div class="worker-item">
                            <div class="worker-top">
                                <span class="worker-name">Worker #${w.id}</span>
                                ${statusPill}
                            </div>
                            <div class="worker-meta">Port: ${w.port} | Profil: profile-${w.id}</div>
                            <div class="worker-tabs">${prTag} ${igTag}</div>
                            ${actionBtn}
                        </div>
                    `;
                });

                if (workersHtml) {
                    const card = document.createElement('div');
                    card.className = 'batch-card';
                    card.innerHTML = `
                        <div class="batch-header">
                            <span class="batch-title">LOCAL BATCH #${b}</span>
                            <span style="font-size: 12px; color: var(--text-muted);">${wPerBatch} Worker</span>
                        </div>
                        ${workersHtml}
                    `;
                    localContainer.appendChild(card);
                }
            }

            // 2. Render Modal Cloud Workers
            const modalContainer = document.getElementById('modalBatchContainer');
            modalContainer.innerHTML = '';

            data.modalWorkers.forEach(w => {
                const statusPill = w.online ? `<span class="pill green">ONLINE (Port ${w.port})</span>` : `<span class="pill purple">MODAL PROFILE</span>`;
                const sessionTag = w.hasSession ? `<span class="tab-tag ok">&#9989; Session Cookies Siap</span>` : `<span class="tab-tag missing">&#9888;&#65039; Perlu Ekstrak Cookies</span>`;

                const card = document.createElement('div');
                card.className = 'batch-card';
                card.style.borderColor = 'rgba(168, 85, 247, 0.3)';
                card.innerHTML = `
                    <div class="batch-header">
                        <span class="batch-title purple">WORKER #${w.id} (CLOUD)</span>
                        <span style="font-size: 11px; color: var(--text-muted);">Port: ${w.port}</span>
                    </div>
                    <div class="worker-item">
                        <div class="worker-top">
                            <span class="worker-name">Worker #${w.id}</span>
                            ${statusPill}
                        </div>
                        <div class="worker-meta">Profil: .browser-automation-profile-${w.id}</div>
                        <div class="worker-tabs">${sessionTag}</div>
                        <div class="worker-actions" style="flex-direction: column; gap: 6px;">
                            <button class="btn-sm btn-purple" onclick="launchModalChrome(${w.id})">&#127760; Buka Chrome</button>
                            <button class="btn-sm" style="border-color: var(--purple); color: #c084fc;" onclick="exportModalSession(${w.id})">&#128137; Ekstrak & Upload Cookies</button>
                        </div>
                    </div>
                `;
                modalContainer.appendChild(card);
            });

            // 3. Render Logs
            const logsEl = document.getElementById('logsContainer');
            if (data.recentLogs && data.recentLogs.length > 0) {
                logsEl.innerHTML = data.recentLogs.map(l => {
                    const t = l.time ? l.time.substring(11, 19) : '-';
                    const stColor = l.status === 'success' ? 'var(--green)' : 'var(--yellow)';
                    return `
                        <div class="log-item">
                            <span class="log-time">[${t}] Worker #${l.worker_id} - Task #${l.task_number}</span>
                            <span class="log-url">${l.url || '-'}</span>
                            <span style="color: ${stColor}; font-weight: 600;">[${l.status}] (${l.duration_ms}ms)</span>
                        </div>
                    `;
                }).join('');
            } else {
                logsEl.innerHTML = `<p style="color: var(--text-muted); font-size: 13px;">Belum ada aktivitas baru.</p>`;
            }
        }

        async function launchWorker(id) {
            const perBatch = parseInt(document.getElementById('cfgWorkers')?.value || 2);
            try {
                const res = await fetch(`/api/launch?worker=${id}&perBatch=${perBatch}`);
                const data = await res.json();
                alert(data.message);
                refreshData();
            } catch (err) { alert("Error: " + err); }
        }

        async function addLocalWorker() {
            const id = parseInt(document.getElementById('newLocalWorkerId').value);
            if (!id || id <= 0) { alert("Masukkan ID yang valid!"); return; }
            launchWorker(id);
        }

        async function launchModalChrome(id) {
            try {
                const res = await fetch(`/api/modal-launch?id=${id}`);
                const data = await res.json();
                alert(data.message);
                refreshData();
            } catch (err) { alert("Error: " + err); }
        }

        async function addModalWorker() {
            const id = parseInt(document.getElementById('newModalWorkerId').value);
            if (!id || id <= 0) { alert("Masukkan ID yang valid!"); return; }
            launchModalChrome(id);
        }

        async function exportModalSession(id) {
            try {
                const res = await fetch(`/api/modal-export?id=${id}`);
                const data = await res.json();
                alert(data.message);
                setTimeout(refreshData, 2000);
            } catch (err) { alert("Error: " + err); }
        }

        async function launchModalBatch(detach) {
            const workers = document.getElementById('modalWorkersList').value || '20';
            const tasks = document.getElementById('modalTasks').value || 50;
            const cd = document.getElementById('modalCooldown').value || 60;
            const detachParam = detach ? 1 : 0;

            try {
                const res = await fetch(`/api/modal-start-batch?workers=${encodeURIComponent(workers)}&tasks=${tasks}&cooldown=${cd}&detach=${detachParam}`);
                const data = await res.json();
                alert(data.message);
            } catch (err) { alert("Error: " + err); }
        }

        async function stopModal() {
            if (confirm("Hentikan bot yang sedang berjalan di Modal Cloud?")) {
                try {
                    const res = await fetch('/api/modal-stop');
                    const data = await res.json();
                    alert(data.message);
                } catch (err) { alert("Error: " + err); }
            }
        }

        async function resetWorkerProfile(id) {
            if (confirm(`Yakin ingin me-reset profil Worker #${id}?\n\nSemua data login dan cookies akan dihapus bersih.`)) {
                try {
                    const res = await fetch(`/api/reset?worker=${id}`);
                    const data = await res.json();
                    alert(data.message);
                    refreshData();
                } catch (err) { alert("Error: " + err); }
            }
        }

        function launchCustomBatch() {
            const w = document.getElementById('cfgWorkers').value || 1;
            const t = document.getElementById('cfgTasks').value || 50;
            const mode = document.getElementById('cfgBrowserMode').value;

            const checkedBatches = [];
            for (let i = 1; i <= 4; i++) {
                const el = document.getElementById('chkBatch' + i);
                if (el && el.checked) { checkedBatches.push(i); }
            }

            if (checkedBatches.length === 0) { alert("Pilih minimal satu batch!"); return; }

            const activeBatchesStr = checkedBatches.join(',');
            let cmd = `batch-follow --active-batches ${activeBatchesStr} --workers-per-batch ${w} --tasks ${t}`;
            if (mode === 'keep') { cmd += ' --keep-open'; }
            startCommand(cmd);
        }

        async function startCommand(cmd) {
            try {
                const res = await fetch(`/api/start-cmd?cmd=${encodeURIComponent(cmd)}`);
                const data = await res.json();
                alert(data.message);
                setTimeout(refreshData, 1500);
            } catch (err) { alert("Gagal: " + err); }
        }

        async function stopEngine() {
            if (confirm("Hentikan proses bot engine lokal sekarang?")) {
                try {
                    const res = await fetch('/api/stop');
                    const data = await res.json();
                    alert(data.message);
                    refreshData();
                } catch (err) { alert("Gagal: " + err); }
            }
        }

        updateBatchCheckboxes();
        refreshData();
        setInterval(refreshData, 2500);
    </script>
</body>
</html>
'@

# Main Server Loop
try {
    while ($listener.IsListening) {
        $context = $null
        try {
            $context = $listener.GetContext()
        } catch {
            break
        }

        try {
            $request = $context.Request
            $response = $context.Response
            $response.Headers.Add("Access-Control-Allow-Origin", "*")

            $rawUrl = $request.RawUrl
            $buffer = $null

            if ($rawUrl -eq "/" -or $rawUrl -eq "/index.html") {
                $response.ContentType = "text/html; charset=utf-8"
                $buffer = [System.Text.Encoding]::UTF8.GetBytes($htmlPage)
            }
            elseif ($rawUrl -eq "/api/status") {
                $response.ContentType = "application/json; charset=utf-8"
                $jsonStr = Get-StatusJson
                $buffer = [System.Text.Encoding]::UTF8.GetBytes($jsonStr)
            }
            elseif ($rawUrl -like "/api/launch?*") {
                $params = @{}
                $query = $rawUrl.Substring($rawUrl.IndexOf('?') + 1)
                $query.Split('&') | ForEach-Object {
                    $pair = $_.Split('=')
                    if ($pair.Length -eq 2) { $params[$pair[0]] = $pair[1] }
                }
                $wId = [int]$params['worker']
                $perBatch = if ($params.ContainsKey('perBatch')) { [int]$params['perBatch'] } else { 2 }
                $res = Launch-WorkerChrome -workerId $wId -perBatch $perBatch
                $response.ContentType = "application/json; charset=utf-8"
                $buffer = [System.Text.Encoding]::UTF8.GetBytes(($res | ConvertTo-Json))
            }
            elseif ($rawUrl -like "/api/reset?worker=*") {
                $wId = [int]($rawUrl.Split("=")[1])
                $res = Reset-WorkerProfile -workerId $wId
                $response.ContentType = "application/json; charset=utf-8"
                $buffer = [System.Text.Encoding]::UTF8.GetBytes(($res | ConvertTo-Json))
            }
            elseif ($rawUrl -like "/api/start-cmd?*") {
                $cmdParam = $rawUrl.Substring($rawUrl.IndexOf('=') + 1)
                $cmd = [System.Uri]::UnescapeDataString($cmdParam)
                $targetDir = $PSScriptRoot
                Start-Process powershell -ArgumentList "-NoExit", "-Command", "Set-Location '$targetDir'; cargo run --release -- $cmd"
                $res = @{ success = $true; message = "Bot dijalankan: cargo run --release -- $cmd" }
                $response.ContentType = "application/json; charset=utf-8"
                $buffer = [System.Text.Encoding]::UTF8.GetBytes(($res | ConvertTo-Json))
            }
            elseif ($rawUrl -eq "/api/stop") {
                Get-Process -Name "rust-browser-click-engine" -ErrorAction SilentlyContinue | Stop-Process -Force
                $res = @{ success = $true; message = "Engine bot berhasil dihentikan." }
                $response.ContentType = "application/json; charset=utf-8"
                $buffer = [System.Text.Encoding]::UTF8.GetBytes(($res | ConvertTo-Json))
            }
            elseif ($rawUrl -like "/api/modal-launch?id=*") {
                $mId = [int]($rawUrl.Split("=")[1])
                $scriptPath = Join-Path $PSScriptRoot "modal_deploy\start-modal-worker.ps1"
                Start-Process powershell -ArgumentList "-NoExit", "-File", "`"$scriptPath`"", "-Id", $mId
                $res = @{ success = $true; message = "Membuka Chrome Worker #$mId di laptop untuk login baru..." }
                $response.ContentType = "application/json; charset=utf-8"
                $buffer = [System.Text.Encoding]::UTF8.GetBytes(($res | ConvertTo-Json))
            }
            elseif ($rawUrl -like "/api/modal-export?id=*") {
                $mId = [int]($rawUrl.Split("=")[1])
                $workDir = Join-Path $PSScriptRoot "modal_deploy"
                Start-Process powershell -ArgumentList "-NoExit", "-Command", "Set-Location '$workDir'; python export_session.py --worker-id $mId"
                $res = @{ success = $true; message = "Mengekstrak & mengunggah cookies Worker #$mId ke Modal Cloud..." }
                $response.ContentType = "application/json; charset=utf-8"
                $buffer = [System.Text.Encoding]::UTF8.GetBytes(($res | ConvertTo-Json))
            }
            elseif ($rawUrl -like "/api/modal-start-batch?*") {
                $params = @{}
                $query = $rawUrl.Substring($rawUrl.IndexOf('?') + 1)
                $query.Split('&') | ForEach-Object {
                    $pair = $_.Split('=')
                    if ($pair.Length -eq 2) {
                        $params[$pair[0]] = [System.Uri]::UnescapeDataString($pair[1])
                    }
                }
                $wList = if ($params.ContainsKey('workers')) { $params['workers'] } else { "20" }
                $tasks = if ($params.ContainsKey('tasks')) { $params['tasks'] } else { "50" }
                $cooldown = if ($params.ContainsKey('cooldown')) { $params['cooldown'] } else { "60" }
                $detachFlag = if ($params.ContainsKey('detach') -and $params['detach'] -eq '1') { "--detach" } else { "" }

                $workDir = Join-Path $PSScriptRoot "modal_deploy"
                Start-Process powershell -ArgumentList "-NoExit", "-Command", "Set-Location '$workDir'; modal run $detachFlag modal_app.py --workers-list '$wList' --tasks $tasks --cycles 0 --cooldown $cooldown"
                $res = @{ success = $true; message = "Rotasi batch Modal diluncurkan (Looping Nonstop): workers=[$wList], target=$tasks task/worker." }
                $response.ContentType = "application/json; charset=utf-8"
                $buffer = [System.Text.Encoding]::UTF8.GetBytes(($res | ConvertTo-Json))
            }
            elseif ($rawUrl -eq "/api/modal-stop") {
                Start-Process powershell -ArgumentList "-NoExit", "-Command", "modal app stop pr-social-bot"
                $res = @{ success = $true; message = "Perintah stop dikirim ke Modal.com Cloud." }
                $response.ContentType = "application/json; charset=utf-8"
                $buffer = [System.Text.Encoding]::UTF8.GetBytes(($res | ConvertTo-Json))
            }
            else {
                $response.StatusCode = 404
            }

            if ($buffer) {
                $response.ContentLength64 = $buffer.Length
                $response.OutputStream.Write($buffer, 0, $buffer.Length)
            }
        }
        catch [System.Net.HttpListenerException] {
        }
        catch {
        }
        finally {
            if ($context -and $context.Response) {
                try { $context.Response.OutputStream.Close() } catch {}
            }
        }
    }
} finally {
    try { $listener.Stop() } catch {}
}
