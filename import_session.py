"""
Import cookies & localStorage PR.Social dari file JSON hasil ekstrak ke Chrome Worker via CDP.

Contoh pemakaian di laptop baru:
    python import_session.py --file data/session_worker_5.json --worker 20
    python import_session.py --file data/session_worker_6.json --worker 21
"""

import argparse
import asyncio
import json
import sys
import urllib.request

try:
    import websockets
except ImportError:
    print("Error: paket 'websockets' belum terpasang. Jalankan: pip install websockets")
    sys.exit(1)


async def call_cdp(ws, req_id, method, params=None):
    await ws.send(json.dumps({"id": req_id, "method": method, "params": params or {}}))
    while True:
        msg = json.loads(await ws.recv())
        if msg.get("id") == req_id:
            if "error" in msg:
                raise RuntimeError(f"CDP error ({method}): {msg['error']}")
            return msg.get("result", {})


async def import_session(json_path, worker_id, port):
    with open(json_path, "r", encoding="utf-8") as f:
        data = json.load(f)

    cookies = data.get("cookies", [])
    pr_ls = data.get("pr_local_storage", data.get("local_storage", {}))

    try:
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/json/list", timeout=3) as r:
            targets = json.loads(r.read().decode())
    except Exception as exc:
        print(f"Error: Chrome Worker #{worker_id} (port {port}) tidak merespons ({exc}).")
        print("Buka Chrome worker tersebut dulu lewat gui.ps1.")
        sys.exit(1)

    target = next((t for t in targets if t.get("type") == "page" and "pr.social" in t.get("url", "")), None)
    if not target:
        target = next((t for t in targets if t.get("type") == "page"), None)
    if not target:
        print("Error: Tidak ada tab halaman terbuka di Chrome.")
        sys.exit(1)

    async with websockets.connect(target["webSocketDebuggerUrl"], max_size=20 * 1024 * 1024) as ws:
        req_id = 1
        await call_cdp(ws, req_id, "Network.enable")
        req_id += 1
        await call_cdp(ws, req_id, "Page.enable")
        req_id += 1

        if "pr.social" not in target.get("url", ""):
            await call_cdp(ws, req_id, "Page.navigate", {"url": "https://www.pr.social/"})
            req_id += 1
            await asyncio.sleep(2.0)

        for c in cookies:
            cookie_params = {
                "name": c["name"],
                "value": c["value"],
                "domain": c["domain"],
                "path": c.get("path", "/"),
                "secure": c.get("secure", False),
                "httpOnly": c.get("httpOnly", False),
            }
            if "sameSite" in c:
                cookie_params["sameSite"] = c["sameSite"]
            if "expires" in c and c["expires"] > 0:
                cookie_params["expires"] = c["expires"]
            await call_cdp(ws, req_id, "Network.setCookie", cookie_params)
            req_id += 1

        if pr_ls:
            ls_json = json.dumps(pr_ls)
            expr = f"""
            (() => {{
                const data = {ls_json};
                for (const [k, v] of Object.entries(data)) {{
                    window.localStorage.setItem(k, v);
                }}
                return Object.keys(data).length;
            }})()
            """
            await call_cdp(ws, req_id, "Runtime.evaluate", {"expression": expr})
            req_id += 1

        await call_cdp(ws, req_id, "Page.reload", {"ignoreCache": True})

    print(f"SUKSES: {len(cookies)} cookies & {len(pr_ls)} localStorage keys di-inject ke Worker #{worker_id} (port {port}).")


def main():
    parser = argparse.ArgumentParser(description="Import session cookies PR.Social ke Chrome worker via CDP")
    parser.add_argument("-f", "--file", required=True, help="Path file JSON hasil ekstrak")
    parser.add_argument("-w", "--worker", type=int, required=True, help="Target Worker ID di laptop baru (misal: 20)")
    parser.add_argument("-p", "--port", type=int, default=0, help="Port CDP opsional (default: 9221 + worker)")
    args = parser.parse_args()

    port = args.port or (9221 + args.worker)
    asyncio.run(import_session(args.file, args.worker, port))


if __name__ == "__main__":
    main()
