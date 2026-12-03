# Start 4 Chrome browser instances for parallel multi-worker automation (2x2 Grid fitted to WorkingArea)
Add-Type -AssemblyName System.Windows.Forms
$wa = [System.Windows.Forms.Screen]::PrimaryScreen.WorkingArea
$w0 = [int][math]::Floor($wa.Width / 2)
$w1 = $wa.Width - $w0
$h0 = [int][math]::Floor($wa.Height / 2)
$h1 = $wa.Height - $h0

$chrome = "$env:ProgramFiles\Google\Chrome\Application\chrome.exe"
if (!(Test-Path $chrome)) {
    $chrome = "${env:ProgramFiles(x86)}\Google\Chrome\Application\chrome.exe"
}
if (!(Test-Path $chrome)) {
    throw "Chrome executable not found. Edit `$chrome path in this script."
}

Write-Host "==========================================================" -ForegroundColor Cyan
Write-Host "   Starting 4 Chrome Instances (2x2 Grid: $($wa.Width)x$($wa.Height))" -ForegroundColor Cyan
Write-Host "==========================================================" -ForegroundColor Cyan

$workers = @(
    @{ Id = 1; Port = 9222; X = $wa.X;       Y = $wa.Y;       W = $w0; H = $h0 },
    @{ Id = 2; Port = 9223; X = $wa.X + $w0; Y = $wa.Y;       W = $w1; H = $h0 },
    @{ Id = 3; Port = 9224; X = $wa.X;       Y = $wa.Y + $h0; W = $w0; H = $h1 },
    @{ Id = 4; Port = 9225; X = $wa.X + $w0; Y = $wa.Y + $h0; W = $w1; H = $h1 }
)

foreach ($w in $workers) {
    $id = $w.Id
    $port = $w.Port
    $profile = "$HOME\.browser-automation-profile-$id"
    $pos = "$($w.X),$($w.Y)"
    $size = "$($w.W),$($w.H)"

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

    Start-Sleep -Milliseconds 600
}

Write-Host ""
Write-Host "All 4 Chrome windows started successfully!" -ForegroundColor Yellow
Write-Host "Petunjuk:" -ForegroundColor White
Write-Host "1. Pastikan login ke akun PR.Social dan Instagram di masing-masing jendela browser." -ForegroundColor White
Write-Host "2. Untuk menjalankan 4 worker secara paralel, jalankan:" -ForegroundColor White
Write-Host "   cargo run --release -- auto-follow --workers 4" -ForegroundColor Cyan
Write-Host ""

