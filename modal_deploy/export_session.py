"""
Ekstraktor Cookies & LocalStorage via CDP dari Chrome Laptop ke JSON polos.
Jalankan di laptop saat Chrome Worker #20 menyala:
    python export_session.py --port 9239 --worker-id 20
"""

import json
import urllib.request
import asyncio
import os
import sys

# Coba import websockets, jika belum ada gunakan urllib fallback / beri petunjuk
try:
    import websockets
except ImportError:
    print("Memasang dependensi 'websockets'...")
    os.system("pip install websockets")
    import websockets

async def extract(port=9239, worker_id=20):
    url = f"http://127.0.0.1:{port}/json/list"
    print(f"Menghubungkan ke Chrome di port {port}...")
    try:
        with urllib.request.urlopen(url, timeout=3) as resp:
            targets = json.loads(resp.read().decode())
    except Exception as e:
        print(f"❌ Error: Chrome di port {port} tidak merespons ({e}).")
        print(f"Pastikan Chrome Worker #{worker_id} sedang menyala via '.\\start-modal-worker.ps1 -Id {worker_id} -Port {port}'")
        return

    # Cari target tab PR.Social
    target = next((t for t in targets if t.get("type") == "page" and "pr.social" in t.get("url", "")), None)
    if not target:
        target = next((t for t in targets if t.get("type") == "page"), None)

    if not target:
        print("❌ Error: Tidak ada tab halaman yang terbuka di Chrome.")
        return

    ws_url = target["webSocketDebuggerUrl"]
    print(f"Terhubung ke tab: {target.get('title')} ({target.get('url')})")

    async with websockets.connect(ws_url) as ws:
        # 1. Ambil semua cookies (PR.Social & Instagram)
        await ws.send(json.dumps({"id": 1, "method": "Network.enable"}))
        await ws.recv()
        await ws.send(json.dumps({"id": 2, "method": "Network.getAllCookies"}))
        res = json.loads(await ws.recv())
        all_cookies = res.get("result", {}).get("cookies", [])

        # Filter cookies yang relevan
        relevant_cookies = [
            c for c in all_cookies
            if any(dom in c.get("domain", "") for dom in ["pr.social", "instagram.com"])
        ]

        # 2. Ambil token localStorage dari PR.Social
        await ws.send(json.dumps({
            "id": 3,
            "method": "Runtime.evaluate",
            "params": {"expression": "JSON.stringify(window.localStorage)"}
        }))
        res_ls = json.loads(await ws.recv())
        ls_value = res_ls.get("result", {}).get("result", {}).get("value", "{}")

        # Bersihkan format cookie untuk setCookies
        formatted_cookies = []
        for c in relevant_cookies:
            cookie_item = {
                "name": c["name"],
                "value": c["value"],
                "domain": c["domain"],
                "path": c.get("path", "/"),
                "secure": c.get("secure", False),
                "httpOnly": c.get("httpOnly", False),
            }
            if "sameSite" in c:
                cookie_item["sameSite"] = c["sameSite"]
            if "expires" in c and c["expires"] > 0:
                cookie_item["expires"] = c["expires"]
            formatted_cookies.append(cookie_item)

        session_data = {
            "worker_id": worker_id,
            "cookies": formatted_cookies,
            "local_storage": json.loads(ls_value or "{}")
        }

        output_file = f"session_worker_{worker_id}.json"
        with open(output_file, "w") as f:
            json.dump(session_data, f, indent=2)

        print(f"✅ SUKSES! {len(formatted_cookies)} cookies & data login tersimpan ke: {output_file}")
        print("Mengunggah berkas session cookies otomatis ke Modal Cloud...")
        os.system(f'modal volume put pr-social-modal-profiles "{output_file}" "{output_file}"')
        print(f"Selesai! Sekarang jalankan: modal run modal_app.py --worker-id {worker_id}")

if __name__ == "__main__":
    worker_id = 20
    port = 0
    if len(sys.argv) > 1:
        for i, arg in enumerate(sys.argv):
            if arg == "--port" and i + 1 < len(sys.argv):
                port = int(sys.argv[i + 1])
            elif arg == "--worker-id" and i + 1 < len(sys.argv):
                worker_id = int(sys.argv[i + 1])

    if port == 0:
        port = 9221 + worker_id

    asyncio.run(extract(port, worker_id))
