# Modal.com Cloud Deployment (Worker Baru Terisolasi)

Folder ini khusus untuk menjalankan bot di cloud **Modal.com** dengan worker baru (misalnya **Worker #9**), tanpa menyentuh profil Worker 1 s/d 8 yang sudah ada di laptop Anda.

---

### Langkah Singkat:

#### 1. Buka Chrome & Login Akun Baru di Laptop
Jalankan skrip ini untuk membuka jendela Chrome dengan profil Worker #9:
```powershell
.\start-modal-worker.ps1 -Id 9
```
* Login ke akun Instagram dan PR.Social baru Anda.
* Setelah login selesai, tutup jendela Chrome tersebut.

#### 2. Unggah Profil Baru ke Modal Cloud
Pastikan Anda sudah login ke Modal (`pip install modal` lalu `modal setup`). Kemudian jalankan:
```powershell
python upload_profiles.py --worker-id 9
```
*Profil Worker #9 Anda akan disimpan secara permanen di Modal.com Volume.*

#### 3. Jalankan Bot di Modal Cloud!
```powershell
modal run modal_app.py --worker-id 9 --tasks 50
```
Bot akan berjalan di cloud Modal (dengan virtual monitor 1600x900) dan mengeksekusi task follow tanpa membebani laptop Anda.

