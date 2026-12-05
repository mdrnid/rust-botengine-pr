"""
Modal.com Deployment Script untuk PR.Social Automation Engine
Menjalankan Engine Batch-Follow Asli (100% sama dengan flow & logic project local)
di lingkungan cloud container Modal.com.

Cara Pakai:
    modal run --detach modal_app.py --workers-list "20,21,22,23" --tasks 20 --cycles 0
"""

import modal
import os
import time
import subprocess
import signal

app = modal.App("pr-social-bot")

# Volume persisten di Modal.com untuk menyimpan cookies dan session
profile_volume = modal.Volume.from_name("pr-social-modal-profiles", create_if_missing=True)

# Image Linux Debian dengan Chromium, Xvfb, Rust, dan dependencies
image = (
    modal.Image.debian_slim(python_version="3.11")
    .apt_install(
        "chromium",
        "chromium-driver",
        "xvfb",
        "procps",
        "curl",
        "build-essential",
        "pkg-config",
        "libssl-dev",
    )
    .run_commands(
        "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y",
    )
    .add_local_dir(
        "..",
        remote_path="/root/engine",
        ignore=lambda p: any(x in str(p) for x in ["target", "logs", ".git", ".browser-automation-profile", "modal_deploy"]),
        copy=True,
    )
    .run_commands(
        "export PATH=\"/root/.cargo/bin:$HOME/.cargo/bin:$PATH\" && cd /root/engine && cargo build --release"
    )
)

@app.function(
    image=image,
    volumes={"/root/persistent_profiles": profile_volume},
    timeout=86400,  # Maksimal 24 jam per run
    cpu=2.0,
    memory=4096,    # 4GB RAM (Sangat lega & stabil)
)
def run_cloud_service(
    workers_list_str: str = "20,21,22,23",
    tasks: int = 20,
    cycles: int = 0,
):
    print("================================================================================")
    print("       PR.SOCIAL ENGINE - MODAL.COM CLOUD CLUSTER                               ")
    print("================================================================================")

    def detach_child():
        # Lepaskan child process ke Process Group & Session baru (kebal dari sinyal terminal lokal)
        os.setsid()
        signal.signal(signal.SIGINT, signal.SIG_IGN)
        signal.signal(signal.SIGHUP, signal.SIG_IGN)

    # 1. Jalankan Xvfb Virtual Desktop
    print("[Modal Cloud] Menyalakan Xvfb Virtual Desktop (:99)...")
    xvfb_proc = subprocess.Popen(
        ["Xvfb", ":99", "-screen", "0", "1600x900x24", "-ac"],
        preexec_fn=detach_child,
    )
    os.environ["DISPLAY"] = ":99"
    time.sleep(2)

    # 2. Jalankan Engine Rust Batch-Follow Asli (100% sama dengan flow & logic project local)
    binary_path = "/root/engine/target/release/rust-browser-click-engine"
    
    worker_ids = [w.strip() for w in workers_list_str.split(",") if w.strip()]
    num_batches = len(worker_ids)

    cmd = [
        binary_path,
        "batch-follow",
        "--base-port", "9222",
        "--batches", str(num_batches),
        "--active-batches", workers_list_str,
        "--workers-per-batch", "1",
        "--tasks", str(tasks),
    ]
    if cycles > 0:
        cmd.extend(["--cycles", str(cycles)])

    print(f"[Modal Cloud] Menjalankan Engine Rust: {' '.join(cmd)}")
    print(f"- Batch Aktif         : {workers_list_str}")
    print(f"- Target per Worker   : {tasks} task")
    print(f"- Siklus Rotasi       : {'Looping Nonstop (Tanpa Henti)' if cycles <= 0 else f'{cycles} siklus'}")
    print("================================================================================\n")

    proc = None
    try:
        proc = subprocess.Popen(
            cmd,
            cwd="/root/engine",
            preexec_fn=detach_child,
        )
        
        # Perlindungan anti-disconnect: Jangan biarkan interupsi client lokal mematikan engine Rust
        while proc.poll() is None:
            try:
                proc.wait(timeout=10)
            except BaseException as e:
                print(f"[Modal Cloud] Terdeteksi interupsi client ({type(e).__name__}). Mengabaikan dan melindungi proses Rust agar tetap berjalan nonstop...")
                time.sleep(2)

    finally:
        # Jika Rust masih berjalan, tahan container tetap hidup!
        if proc and proc.poll() is None:
            print("[Modal Cloud] Terminal lokal terputus, namun engine Rust tetap dijaga berjalan di cloud...")
            while proc.poll() is None:
                try:
                    proc.wait(timeout=15)
                except BaseException:
                    time.sleep(5)

        if xvfb_proc and (proc is None or proc.poll() is not None):
            xvfb_proc.terminate()
        profile_volume.commit()
        print("[Modal Cloud] Volume storage telah disinkronkan. Selesai.")

@app.local_entrypoint()
def main(
    worker_id: int = 0,
    workers_list: str = "",
    tasks: int = 20,
    cycles: int = 0,
    cooldown: int = 45,
    fast: bool = True,
):
    if worker_id > 0 and not workers_list:
        workers_list = str(worker_id)
    elif not workers_list:
        workers_list = "20,21,22,23"

    print(f"================================================================================")
    print(f"🚀 Meluncurkan PR.Social Engine di Modal Cloud Cluster")
    print(f"- Daftar Worker : [{workers_list}]")
    print(f"- Target per W  : {tasks} task")
    print(f"- Siklus Rotasi : {'Looping Nonstop (Tanpa Henti)' if cycles <= 0 else f'{cycles} siklus'}")
    print(f"================================================================================\n")
    
    run_cloud_service.remote(
        workers_list_str=workers_list,
        tasks=tasks,
        cycles=cycles,
    )
