# Cara Mengakses IG Worker Monitor Web dari HP

## 1. URL Akses
- **Dari Laptop/PC ini:**
  ```text
  http://127.0.0.1:8889
  ```
- **Dari HP (Wi-Fi yang sama):**
  ```text
  http://192.168.1.8:8889
  ```
  > Catatan: Pastikan pakai `http://` (bukan `https://`). Jika IP laptop berubah setelah restart/reconnect Wi-Fi, cek ulang dengan perintah `ipconfig` lalu lihat bagian **Wireless LAN adapter Wi-Fi -> IPv4 Address**.

---

## 2. Buka Port 8889 di Windows Firewall (Wajib jika HP tidak bisa konek)
Buka **PowerShell sebagai Administrator** (*klik kanan Start / Windows -> Terminal (Admin) / PowerShell (Admin)*), lalu jalankan perintah ini:

```powershell
New-NetFirewallRule -DisplayName "PR-RUST IG Monitor" -Direction Inbound -Protocol TCP -LocalPort 8889 -Profile Any -Action Allow
```

---

## 3. (Opsional) Ubah Profil Wi-Fi ke Private
Saat ini profil Wi-Fi `wifi_2.4` terbaca sebagai **Public**. Jika ingin mengubahnya ke **Private**, jalankan di **PowerShell (Admin)**:

```powershell
Set-NetConnectionProfile -InterfaceAlias "Wi-Fi" -NetworkCategory Private
```

Atau lewat Windows Settings:
`Settings` -> `Network & internet` -> `Wi-Fi` -> `wifi_2.4` -> ubah **Network profile type** menjadi **Private**.

---

## 4. Cek Jika Masih Tidak Bisa Diakses dari HP
1. Pastikan HP terhubung ke Wi-Fi yang sama (`wifi_2.4`), bukan data seluler atau Guest Wi-Fi.
2. Pastikan monitor web masih berjalan (port `8889` aktif).
3. Cek pengaturan router Wi-Fi jika fitur **AP Isolation / Client Isolation** aktif, karena fitur tersebut memblokir perangkat saling terhubung dalam satu Wi-Fi.
