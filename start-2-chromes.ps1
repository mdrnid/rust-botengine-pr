# Start 2 Chrome browser instances side-by-side (Left & Right) fitted to screen WorkingArea
Add-Type -AssemblyName System.Windows.Forms
$wa = [System.Windows.Forms.Screen]::PrimaryScreen.WorkingArea
$w0 = [int][math]::Floor($wa.Width / 2)
$w1 = $wa.Width - $w0
$h = $wa.Height

$chrome = "$env:ProgramFiles\Google\Chrome\Application\chrome.exe"
if (!(Test-Path $chrome)) {
    $chrome = "${env:ProgramFiles(x86)}\Google\Chrome\Application\chrome.exe"
}
if (!(Test-Path $chrome)) {
    throw "Chrome executable not found. Edit `$chrome path in this script."
}

Write-Host "==========================================================" -ForegroundColor Cyan
Write-Host "   Starting 2 Chrome Instances (Side-by-Side: $($wa.Width)x$($wa.Height))" -ForegroundColor Cyan
Write-Host "==========================================================" -ForegroundColor Cyan

$workers = @(
    @{ Id = 1; Port = 9222; Profile = "$HOME\.browser-automation-profile";   X = $wa.X;         Y = $wa.Y; W = $w0; H = $h },
    @{ Id = 2; Port = 9223; Profile = "$HOME\.browser-automation-profile-2"; X = $wa.X + $w0;   Y = $wa.Y; W = $w1; H = $h }
)

foreach ($w in $workers) {
    $id = $w.Id
    $port = $w.Port
    $profile = $w.Profile
    $pos = "$($w.X),$($w.Y)"
    $size = "$($w.W),$($w.H)"

    # Check if this port is already listening so we don't open duplicates
    $alreadyRunning = Get-NetTCPConnection -LocalPort $port -State Listen -ErrorAction SilentlyContinue
    if ($alreadyRunning) {
        Write-Host "Worker #$id (Port $port) is ALREADY RUNNING. Skipping launch." -ForegroundColor Yellow
        continue
    }

    Write-Host "Launching Worker #$id -> Port: $port | Profile: $profile" -ForegroundColor Green

    Start-Process -FilePath $chrome -ArgumentList @(
        "--remote-debugging-port=$port",
        "--remote-debugging-address=127.0.0.1",
        "--user-data-dir=`"$profile`"",
        "--window-position=$pos",
        "--window-size=$size",
        "--disable-blink-features=AutomationControlled",
        "--disable-features=IsolateOrigins,site-per-process",
        "--disable-infobars",
        "--flag-switches-begin", "--flag-switches-end",
        "--disable-background-timer-throttling",
        "--disable-backgrounding-occluded-windows",
        "--disable-renderer-backgrounding",
        "--no-first-run",
        "--no-default-browser-check",
        "https://www.pr.social/tasks"
    )

    Start-Sleep -Milliseconds 800
}

Write-Host ""
Write-Host "2 Chrome windows ready!" -ForegroundColor Yellow
Write-Host "Jalankan bot dengan:" -ForegroundColor White
Write-Host "   cargo run --release -- auto-follow --workers 2 --fast" -ForegroundColor Cyan
Write-Host ""

