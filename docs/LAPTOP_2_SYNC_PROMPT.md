# Prompt untuk AI Coding Agent di Laptop 2

> **Catatan cepat:** Jika Laptop 2 menggunakan repo Git yang sama dengan Laptop 1, cukup `git pull` dari `main` setelah perubahan Laptop 1 di-push, lalu jalankan dengan env `MACHINE_ID="laptop-2"`.
> Gunakan prompt di bawah ini jika Laptop 2 memiliki versi kode terpisah atau butuh AI coding agent di sana untuk menyelaraskan secara langsung.

---

```markdown
# TASK: Tambahkan Cloud Monitor Pusher ke Engine Rust Lokal (Laptop 2)

Sebelum mengedit file apa pun, baca `Cargo.toml`, `src/main.rs`, `src/server.rs`, dan `src/batch_orchestrator.rs` terlebih dahulu.

## Konteks
Kita men-deploy `web-relay` ke Cloudflare Workers + SQLite Durable Object (`new_sqlite_classes`) agar status dari beberapa laptop (`laptop-1`, `laptop-2`) tampil bersamaan di satu dashboard web gratis tanpa kartu kredit.
Engine dan browser Chrome tetap berjalan lokal di Laptop 2 ini, lalu background task mendorong snapshot status ke endpoint `POST /api/ingest` setiap 8 detik.

## Aturan Desain
1. Pakai dependency yang sudah ada di `Cargo.toml` (`reqwest` feature `json`, `serde_json`, `tokio`, `chrono`). Jangan tambah crate baru.
2. Re-use fungsi `crate::server::scan_status(port)` dan struct `StatusResponse` yang sudah ada. Jangan membuat scanner status duplikat.
3. Backward-compatible 100%: jika `MONITOR_URL` / `--monitor-url` kosong, perilaku lokal lama tidak berubah sama sekali.
4. Fail-safe: error jaringan, DNS, timeout, atau HTTP non-2xx saat push ke Render hanya boleh dicatat ringan (maksimal 1x sampai pulih) dan **tidak boleh menghentikan** loop worker/batch.
5. Keamanan: jangan pernah mengirim isi `logs/batch_proxies.json`, username/password proxy, atau file cookie/session ke Render.

## Spesifikasi Teknis Exact (Harus Sama Persis dengan Render Relay)

1. **Opsi CLI Global di `src/main.rs` + Fallback Env Var & `.env`:**
   Tambahkan 4 `#[arg(long, global = true)]` opsional di `struct Cli` (prioritas: CLI flag -> environment variable -> file `.env` di working directory via `std::fs::read_to_string(".env")`, tanpa tambah crate):
   - `--monitor-url <URL>` (`MONITOR_URL`)
   - `--monitor-token <TOKEN>` (`MONITOR_TOKEN`)
   - `--machine-id <ID>` (`MACHINE_ID`, lalu `COMPUTERNAME` / `HOSTNAME`, lalu `"laptop-default"`)
   - `--machine-label <LABEL>` (`MACHINE_LABEL`, lalu nilai `machine_id`)

2. **Pusher Loop di `src/server.rs`:**
   - Tambahkan `configure_cloud_monitor(...)`, `push_status_once(...)`, dan `spawn_cloud_pusher_if_configured(port: u16)` (pakai `OnceLock` + `AtomicBool` agar loop tidak ter-spawn ganda).
   - Setiap **8 detik**, panggil `scan_status(port).await` lalu kirim `POST {monitor_url}/api/ingest` dengan timeout **3 detik**:
     - Header wajib (jika token ada): `Authorization: Bearer <monitor_token>`
     - Body JSON persis:
       ```json
       {
         "machine_id": "<machine_id>",
         "machine_label": "<machine_label>",
         "pushed_at_unix": 1764748800,
         "status": { /* hasil StatusResponse dari scan_status(port) */ }
       }
       ```
   - Panggil `spawn_cloud_pusher_if_configured(port)` di dalam `run_server(...)` (sehingga otomatis aktif pada `batch-follow` dan `web`), dan di cabang `Command::AutoFollow` pada `src/main.rs`.

3. **Unit Test & Verifikasi:**
   - Tambahkan minimal 1 test (`tokio::test`) di `src/server.rs` memakai `TcpListener::bind("127.0.0.1:0")` lokal untuk memverifikasi `push_status_once` mengirim `POST /api/ingest`, header `Authorization: Bearer ...`, dan JSON `"machine_id"`.
   - Jalankan `cargo test` dan `cargo build --release` sampai pass tanpa error.
   - Jangan mengubah logika follow/checkpoint/proxy di luar fitur pusher ini.
```

---

## Cara Menjalankan di Laptop 2 Setelah Selesai

```powershell
$env:MONITOR_URL = "https://pr-social-monitor.muhdaryadnan499.workers.dev"
$env:MONITOR_TOKEN = "<token-dari-wrangler-secret>"
$env:MACHINE_ID = "laptop-2"
$env:MACHINE_LABEL = "Laptop 2"

cargo run --release -- batch-follow --workers-per-batch 3 --batches 4 --tasks 25 --active-batches "1,2,3,4"
```
