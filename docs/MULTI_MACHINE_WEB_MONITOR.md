# Arsitektur Web Monitor Ter-deploy untuk Multi-Laptop

Dokumen ini menjelaskan rancangan paling sederhana agar **Web Monitor bisa di-deploy online** (diakses dari HP/mana saja), sementara **engine bot tetap berjalan lokal di 1 atau 2 laptop secara bersamaan** tanpa port forwarding router atau ngrok.

---

## 1. Masalah Saat Ini & Prinsip Solusi

Saat ini [src/server.rs](../src/server.rs) menjalankan HTTP server lokal di port `8888` (`run_server`) dan melayani:
- `GET /` (HTML dashboard)
- `GET /api/status` (mengembalikan `StatusResponse` dari `scan_status`)
- `POST /api/clear_alert`, `POST /api/replace_worker`, `POST /api/reset_replacements`, `POST /api/launch_browser`

Kendala jika UI di-deploy ke cloud:
- Laptop berada di belakang WiFi/NAT rumah, sehingga server cloud **tidak bisa** memanggil `http://laptop:8888`.
- Ada **2 laptop** berbeda yang bisa menyala sendiri-sendiri atau bersamaan.

**Solusi paling sederhana (Push-Relay):**
- Engine di tiap laptop yang sedang menyala **mendorong (`POST`)** snapshot `StatusResponse` ke server web yang di-deploy setiap `4` detik.
- Web yang di-deploy berperan sebagai **Hub / Relay** yang menyimpan snapshot terakhir berdasarkan `machine_id` masing-masing laptop.

```text
+---------------------------+
| Laptop 1 (Engine Lokal)   |
| machine_id = "laptop-1"   |--\
| scan_status() tiap 4 dtk  |   \   HTTPS POST /api/ingest
+---------------------------+    \  (Bearer Token)
                                  +--> +----------------------------+
+---------------------------+    /     | Deployed Web Monitor Hub   | <--- Buka dari HP
| Laptop 2 (Engine Lokal)   |   /      | Map<machine_id, Snapshot>  |      (GET / &
| machine_id = "laptop-2"   |--/       | Offline jika >15 dtk diam  |       GET /api/status)
| scan_status() tiap 4 dtk  |          +----------------------------+
+---------------------------+
```

Kenapa pola ini dipilih:
- Hanya memakai `reqwest::Client` yang sudah ada di `Cargo.toml` (tanpa tambah crate/WebSocket/tunnel).
- Tidak perlu buka port router atau install ngrok/Tailscale di tiap laptop.
- Laptop 1 mati → Laptop 2 tetap jalan dan lapor normal; dua-duanya menyala → keduanya tampil bersamaan.

---

## 2. Identitas Laptop & Deteksi Online/Offline

Tiap engine lokal mengirim payload pembungkus atas `StatusResponse` yang sudah ada di [src/server.rs](../src/server.rs):

```json
{
  "machine_id": "laptop-1",
  "machine_label": "Laptop Utama",
  "pushed_at_unix": 1764748800,
  "status": {
    "engine_running": true,
    "local_ip": "192.168.1.8",
    "port": 8888,
    "wifi_url": "http://192.168.1.8:8888",
    "local_url": "http://localhost:8888",
    "active_alerts": [],
    "workers": [],
    "recent_logs": [],
    "server_time": "13:30:00"
  }
}
```

Aturan di Deployed Hub:
1. Key penyimpanan adalah `machine_id` (huruf kecil, unik per laptop, misalnya `laptop-1` dan `laptop-2`).
2. Saat `POST /api/ingest` masuk, Hub menyimpan `{ ...payload, last_seen_unix: now }`.
3. Saat UI memanggil `GET /api/status`, Hub menghitung status hidup per laptop di tempat:
   - `online = (now - last_seen_unix) <= 15` detik
   - Jika salah satu laptop dimatikan (`Ctrl+C`) atau putus internet, status laptop tersebut otomatis berubah menjadi **`OFFLINE`** dalam ~15 detik tanpa mengganggu data laptop satunya.

---

## 3. Perubahan di Engine Lokal (Rust)

Perubahan dibuat sekecil mungkin dan tetap **100% kompatibel mundur**: jika `--monitor-url` tidak diisi, engine berjalan lokal seperti biasa.

### 3.1 Konfigurasi Baru (CLI Flags / Env Vars)

Tambahkan 3 opsi di `src/main.rs` (atau baca env var langsung di `src/server.rs` dengan CLI override opsional):

| Flag CLI | Env Var | Default | Fungsi |
| --- | --- | --- | --- |
| `--monitor-url <URL>` | `MONITOR_URL` | Kosong (mati) | URL web deploy tujuan push, mis. `https://monitor-ig.up.railway.app` |
| `--monitor-token <SECRET>` | `MONITOR_TOKEN` | Kosong | Shared secret di header `Authorization: Bearer <token>` |
| `--machine-id <ID>` | `MACHINE_ID` | `COMPUTERNAME` (Windows) / `"laptop-default"` | ID unik per laptop agar Laptop 1 & Laptop 2 tidak saling menimpa |

### 3.2 Loop Pusher di `src/server.rs`

Saat engine dijalankan (`batch-follow` / `auto-follow` / `web`) dan `MONITOR_URL` terisi:
1. Spawn 1 background task Tokio (`spawn_cloud_monitor_pusher`).
2. Loop setiap `4` detik:
   - Panggil `let status = scan_status(port).await;` (fungsi yang sudah ada).
   - Bungkus dengan `machine_id` dan `pushed_at_unix`.
   - Kirim `POST {monitor_url}/api/ingest` dengan timeout singkat (`3s`) dan header `Authorization: Bearer {token}`.
   - Jika request gagal (internet putus atau server deploy restart), **hanya log error ringkas** dan ulangi di siklus berikutnya — jangan sampai gagal jaringan menghentikan proses bot Chrome.

**Catatan keamanan & privasi:**
- Jangan pernah mengirim isi `logs/batch_proxies.json` (berisi username/password proxy) atau cookie session browser dalam payload `/api/ingest`. `StatusResponse` saat ini hanya mengirim ringkasan card worker, alert, dan recent task logs.

---

## 4. Desain Deployed Web Monitor Hub

### 4.1 Pilihan Hosting Gratis Tanpa Kartu Kredit

| Platform | Kartu Kredit? | Penyimpanan State | Catatan |
| --- | --- | --- | --- |
| **Cloudflare Workers + Durable Objects (`new_sqlite_classes`)** | **Tidak perlu** | Built-in SQLite DO (Free: 100k req/hari, 1M DO req/bln) | **Rekomendasi utama.** Tidak pernah sleep, deploy 1 perintah (`npx wrangler deploy`), file konfigurasi tersedia di `web-relay/wrangler.toml` dan `web-relay/worker.mjs`. |
| **Node.js lokal / VPS** | Tergantung VPS | In-memory `Map` | Gunakan `web-relay/server.mjs` jika ingin host di VPS sendiri. |

Dengan interval push tiap **8 detik** (`STALE_AFTER_SECS=25`), 2 laptop yang berjalan nonstop hanya memakai ~21.600 request/hari (jauh di bawah kuota gratis Cloudflare 100.000/hari).

### 4.2 Kontrak Endpoint di Deployed Web

1. **`POST /api/ingest`** (dipanggil oleh Laptop 1 & Laptop 2)
   - Cek header `Authorization: Bearer <MONITOR_TOKEN>`. Jika tidak cocok → balas `401 Unauthorized`.
   - Validasi `machine_id` tidak kosong.
   - Simpan `machines.set(machine_id, { machine_id, machine_label, last_seen_unix: now, status })`.
   - Balas `200 OK`: `{ "ok": true, "commands": [...] }`.

2. **`GET /api/status`** (di-poll setiap 2–3 detik oleh Web UI di HP)
   - Hitung `online = (now - m.last_seen_unix) <= 15` untuk setiap laptop di `machines`.
   - Urutkan berdasarkan `machine_id`.
   - Kembalikan JSON gabungan:
     ```json
     {
       "server_time_unix": 1764748804,
       "machines": [
         {
           "machine_id": "laptop-1",
           "machine_label": "Laptop 1",
           "online": true,
           "seconds_since_seen": 2,
           "status": { "..." : "StatusResponse laptop-1" }
         },
         {
           "machine_id": "laptop-2",
           "machine_label": "Laptop 2",
           "online": false,
           "seconds_since_seen": 42,
           "status": { "..." : "StatusResponse terakhir laptop-2" }
         }
       ]
     }
     ```

3. **`GET /`** (Web Dashboard UI)
   - Menggunakan tampilan HTML monitor yang sudah ada di `src/server.rs`, ditambah:
     - **Filter / Tab Mesin** di bagian atas (`Semua Laptop`, `laptop-1`, `laptop-2`) beserta badge hijau **`ONLINE`** / abu-abu **`OFFLINE (42s ago)`**.
     - **Ringkasan gabungan**: total worker aktif, total checkpoint/suspended, total task selesai di kedua laptop.
     - Setiap kartu worker dan daftar alert menampilkan tag asal laptop (misalnya `[laptop-1] W#3`).

---

## 5. Kontrol Jarak Jauh dari Web UI (Opsional Tahap 2)

Di mode lokal, tombol **Clear Alert**, **Swap/Disable Worker**, dan **Launch Chrome** menembak laptop langsung (`POST /api/replace_worker`, dll). Saat web di-deploy di cloud, hub tidak bisa menembak balik laptop di WiFi rumah.

Jika nanti kontrol tombol dari HP di luar rumah dibutuhkan, gunakan **Command Queue Piggyback** (tanpa WebSocket baru):

1. Saat user menekan tombol di Web UI (misalnya `Disable Worker #3` pada `laptop-1`), Web UI mengirim `POST /api/command` ke Deployed Hub:
   ```json
   {
     "machine_id": "laptop-1",
     "action": "replace_worker",
     "params": { "old_id": 3, "new_id": 0 }
   }
   ```
2. Hub menaruh command tersebut ke `pending_commands.get("laptop-1")`.
3. Pada heartbeat `POST /api/ingest` berikutnya (maksimal 4 detik), Hub mengembalikan command di body respons `ingest` lalu mengosongkan antrean `laptop-1`.
4. Engine `laptop-1` mengeksekusi handler lokal yang sudah ada (`clear_alert`, `replace_worker`, `launch_browser`) dan snapshot berikutnya langsung mengirim hasil terbarunya ke Hub.

*Saran implementasi:* Kerjakan **Tahap 1 (Monitoring Read-Only)** terlebih dahulu sampai stabil di 2 laptop, lalu tambahkan **Tahap 2 (Command Queue)** hanya jika kontrol tombol dari luar jaringan WiFi benar-benar dipakai.

---

## 6. Rencana Langkah Implementasi

1. **Siapkan Web Relay Minimal**
   - Buat folder terpisah (mis. `web-relay/`) berisi server HTTP kecil (`POST /api/ingest`, `GET /api/status`, `GET /`) dan proteksi `MONITOR_TOKEN`.
   - Deploy ke Railway / Render / Fly.io / VPS dan catat URL HTTPS-nya.
2. **Tambahkan Push Loop ke Engine Rust**
   - Tambah env/arg `--monitor-url`, `--monitor-token`, `--machine-id` di [src/main.rs](../src/main.rs) dan [src/server.rs](../src/server.rs).
   - Spawn `push_status_loop` di `batch_orchestrator.rs` / `server.rs` saat URL monitor dikonfigurasi.
3. **Cara Menjalankan di Kedua Laptop**
   - **Laptop 1:**
     ```powershell
     $env:MONITOR_URL = "https://monitor-kamu.up.railway.app"
     $env:MONITOR_TOKEN = "rahasia-kamu"
     $env:MACHINE_ID = "laptop-1"
     cargo run --release -- batch-follow --workers-per-batch 3 --batches 4 --tasks 25 --active-batches "1,2,3,4"
     ```
   - **Laptop 2:**
     ```powershell
     $env:MONITOR_URL = "https://monitor-kamu.up.railway.app"
     $env:MONITOR_TOKEN = "rahasia-kamu"
     $env:MACHINE_ID = "laptop-2"
     cargo run --release -- batch-follow --workers-per-batch 3 --batches 4 --tasks 25 --active-batches "1,2,3,4"
     ```
4. **Checklist Uji Sebelum Dipakai Produksi**
   - [ ] Hanya Laptop 1 menyala → hanya `laptop-1` berstatus `ONLINE`.
   - [ ] Laptop 1 dan Laptop 2 menyala bersama → keduanya `ONLINE`, alert dan worker tidak tertukar.
   - [ ] Matikan Laptop 1 (`Ctrl+C`) → status `laptop-1` berubah `OFFLINE` dalam <= 15 detik, `laptop-2` tetap `ONLINE`.
   - [ ] Putuskan internet sementara atau arahkan `MONITOR_URL` ke port mati → engine `batch-follow` tetap berjalan normal tanpa crash.
   - [ ] Request ke `/api/ingest` tanpa `Bearer` token ditolak `401`.
