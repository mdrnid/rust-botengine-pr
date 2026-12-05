"""
Script untuk mengunggah profil worker baru (misal Worker #9) ke Modal.com
HANYA mengunggah worker yang Anda tentukan, tidak menyentuh Worker 1 s/d 8 yang sudah ada.

Penggunaan:
    python upload_profiles.py --worker-id 9
"""

import os
import sys
import argparse
import modal

app = modal.App("pr-social-sync")
volume = modal.Volume.from_name("pr-social-modal-profiles", create_if_missing=True)

@app.function(volumes={"/root/persistent_profiles": volume})
def check_volume():
    target = "/root/persistent_profiles"
    if os.path.exists(target):
        items = os.listdir(target)
        print(f"[Modal Cloud Storage] Daftar profil tersimpan di cloud: {items}")
    else:
        print("[Modal Cloud Storage] Volume masih kosong.")

@app.local_entrypoint()
def main(worker_id: int = 9):
    home = os.environ.get("USERPROFILE") or os.environ.get("HOME") or "."
    profile_folder = f".browser-automation-profile-{worker_id}"
    local_path = os.path.join(home, profile_folder)

    print("================================================================================")
    print(f"      MODAL CLUSTER - UPLOAD PROFIL BARU (WORKER #{worker_id})                  ")
    print("================================================================================")
    print(f"Mencari profil: {local_path}")

    if not os.path.exists(local_path):
        print(f"\n[PERINGATAN] Folder profil '{profile_folder}' belum ada di laptop Anda!")
        print(f"Langkah yang harus dilakukan:")
        print(f"1. Jalankan skrip di PowerShell:  .\\start-modal-worker.ps1 -Id {worker_id}")
        print(f"2. Jendela Chrome akan terbuka. Silakan login ke akun Instagram & PR.Social baru.")
        print(f"3. Tutup Chrome, lalu jalankan kembali skrip upload ini:  python upload_profiles.py --worker-id {worker_id}")
        return

    remote_name = f"profile-worker-{worker_id}"
    print(f"\n[OK] Profil ditemukan! Mengunggah ke Modal.com Volume sebagai '{remote_name}'...")
    cmd = f'modal volume put pr-social-modal-profiles "{local_path}" "{remote_name}"'
    os.system(cmd)

    session_file = f"session_worker_{worker_id}.json"
    if os.path.exists(session_file):
        print(f"[OK] Berkas cookies JSON ditemukan! Mengunggah {session_file} ke Modal Volume...")
        os.system(f'modal volume put pr-social-modal-profiles "{session_file}" "{session_file}"')

    print("\nMemeriksa status penyimpanan di Modal Cloud...")
    check_volume.remote()
    print(f"\nSelesai! Worker #{worker_id} siap dijalankan di Modal:")
    print(f"    modal run modal_app.py --worker-id {worker_id}")

