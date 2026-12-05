# Script untuk membuka Chrome lokal dengan profil Worker Baru (Default: Worker #9)
# Profil ini terisolasi sepenuhnya dari Worker 1 s/d 8 yang sudah ada.

param(
    [int]$Id = 20,
    [int]$Port = 0
)

if ($Port -le 0) {
    $Port = 9221 + $Id
}

$chrome = "$env:ProgramFiles\Google\Chrome\Application\chrome.exe"
if (!(Test-Path $chrome)) {
    $chrome = "${env:ProgramFiles(x86)}\Google\Chrome\Application\chrome.exe"
}
if (!(Test-Path $chrome)) {
    throw "Google Chrome tidak ditemukan. Pastikan Chrome terpasang di komputer Anda."
}

$profile = "$HOME\.browser-automation-profile-$Id"

Write-Host "================================================================================" -ForegroundColor Cyan
Write-Host "   MEMBUKA CHROME UNTUK WORKER BARU (WORKER #$Id)                               " -ForegroundColor Yellow
Write-Host "================================================================================" -ForegroundColor Cyan
Write-Host "Direktori Profil: $profile" -ForegroundColor Green
Write-Host "Port Debugging  : $Port (Aman, terpisah dari port 9222-9229)" -ForegroundColor Gray
Write-Host ""
Write-Host "Instruksi:" -ForegroundColor White
Write-Host "1. Di jendela Chrome yang terbuka, silakan Login ke akun Instagram & PR.Social baru Anda."
Write-Host "2. Selesaikan verifikasi 2FA atau CAPTCHA jika diminta."
Write-Host "3. Setelah berhasil login, tutup jendela Chrome."
Write-Host "4. Masuk ke folder modal_deploy dan jalankan: python upload_profiles.py --worker-id $Id"
Write-Host "================================================================================" -ForegroundColor Cyan

Start-Process -FilePath $chrome -ArgumentList @(
    "--remote-debugging-port=$Port",
    "--remote-debugging-address=127.0.0.1",
    "--user-data-dir=`"$profile`"",
    "--window-size=1000,700",
    "--disable-blink-features=AutomationControlled",
    "--disable-infobars",
    "--no-first-run",
    "--no-default-browser-check",
    "https://www.instagram.com",
    "https://www.pr.social/tasks"
)

