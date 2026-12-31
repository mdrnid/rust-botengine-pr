"""
Instagram Photo Uploader via Chrome DevTools Protocol (CDP).

Usage:
    python upload_ig_post.py
    python upload_ig_post.py --worker 1 --image "messi.jpg" --count 3 --caption "Hello"
    python upload_ig_post.py --port 9222 --image "C:\\path\\to\\photo.jpg" --count 1
"""

import argparse
import asyncio
import json
import os
import shutil
import sys
import urllib.request

try:
    import websockets
except ImportError:
    print("Error: paket 'websockets' belum terpasang. Jalankan: pip install websockets")
    sys.exit(1)

SCRIPT_DIR = os.path.dirname(os.path.abspath(__file__))
DEFAULT_LOCAL_IMG = os.path.join(SCRIPT_DIR, "messi.jpg")


class CdpClient:
    def __init__(self, ws):
        self.ws = ws
        self._id = 0

    async def call(self, method, params=None):
        self._id += 1
        msg_id = self._id
        await self.ws.send(json.dumps({"id": msg_id, "method": method, "params": params or {}}))

        while True:
            raw = await self.ws.recv()
            data = json.loads(raw)
            if data.get("id") == msg_id:
                if "error" in data:
                    raise RuntimeError(f"CDP Error ({method}): {data['error']}")
                return data.get("result", {})

    async def eval_js(self, expression, return_by_value=True):
        res = await self.call(
            "Runtime.evaluate",
            {
                "expression": expression,
                "returnByValue": return_by_value,
                "awaitPromise": True,
            },
        )
        if "exceptionDetails" in res:
            raise RuntimeError(f"JS Error: {res['exceptionDetails']}")
        if return_by_value:
            return res.get("result", {}).get("value")
        return res.get("result", {})

    async def click_point(self, x, y):
        # React modal controls on Instagram often ignore synthetic JS .click() calls.
        await self.call("Input.dispatchMouseEvent", {"type": "mouseMoved", "x": x, "y": y})
        await asyncio.sleep(0.05)
        await self.call(
            "Input.dispatchMouseEvent",
            {"type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1},
        )
        await asyncio.sleep(0.04)
        await self.call(
            "Input.dispatchMouseEvent",
            {"type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 1},
        )


def find_all_instagram_tabs():
    results = []
    for port in range(9222, 9245):
        url = f"http://127.0.0.1:{port}/json/list"
        try:
            with urllib.request.urlopen(url, timeout=0.8) as resp:
                targets = json.loads(resp.read().decode())
                for target in targets:
                    if target.get("type") == "page" and "instagram.com" in target.get("url", ""):
                        results.append(
                            {
                                "port": port,
                                "worker_id": port - 9221,
                                "title": target.get("title", "Instagram"),
                                "url": target.get("url", ""),
                                "target": target,
                            }
                        )
        except Exception:
            continue
    return results


def resolve_target_tab(explicit_port=None, explicit_worker=None):
    if explicit_port or explicit_worker:
        port = explicit_port or (9221 + explicit_worker)
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/json/list", timeout=1.5) as resp:
                targets = json.loads(resp.read().decode())
                ig = [t for t in targets if t.get("type") == "page" and "instagram.com" in t.get("url", "")]
                if ig:
                    return port, ig[0]
                pages = [t for t in targets if t.get("type") == "page"]
                if pages:
                    return port, pages[0]
        except Exception as exc:
            print(f"Error: Chrome di port {port} tidak merespons ({exc}).")
            return None, None
        return None, None

    print("Memindai browser Chrome yang membuka Instagram...")
    tabs = find_all_instagram_tabs()
    if not tabs:
        return None, None
    if len(tabs) == 1:
        chosen = tabs[0]
        print(f"Terdeteksi Worker #{chosen['worker_id']} (Port {chosen['port']})")
        return chosen["port"], chosen["target"]

    print("\nDitemukan beberapa Chrome Instagram aktif:")
    for idx, item in enumerate(tabs, 1):
        print(f"  [{idx}] Worker #{item['worker_id']} (Port {item['port']}) - {item['url']}")
    try:
        choice = input(f"\nPilih nomor [1-{len(tabs)}] (Enter = 1): ").strip()
        selected_idx = int(choice) - 1 if choice else 0
        chosen = tabs[selected_idx] if 0 <= selected_idx < len(tabs) else tabs[0]
        return chosen["port"], chosen["target"]
    except Exception:
        return tabs[0]["port"], tabs[0]["target"]


FIND_CREATE_RECT_JS = """
(() => {
    const visible = (el) => {
        if (!el) return null;
        const st = window.getComputedStyle(el);
        if (st.display === 'none' || st.visibility === 'hidden' || st.opacity === '0') return null;
        const r = el.getBoundingClientRect();
        return (r.width > 4 && r.height > 4) ? r : null;
    };
    const clickableSel = 'a, [role="button"], [role="link"], [role="menuitem"], button, [tabindex="0"]';
    const inSidebar = (el, r) => Boolean(el.closest('nav, [role="navigation"]')) || r.left < 340;

    // 1. Direct sidebar 'Post' item (under the non-clickable 'Create new' label in newer IG UI)
    for (const el of document.querySelectorAll('a, [role="button"], [role="link"], [role="menuitem"], button, [tabindex="0"], span, svg[aria-label]')) {
        let label = '';
        if (el.tagName && el.tagName.toLowerCase() === 'svg') {
            label = (el.getAttribute('aria-label') || '').trim().toLowerCase();
        } else {
            if (el.children.length > 0 && !el.matches(clickableSel)) continue;
            label = (el.innerText || el.textContent || '').trim().toLowerCase();
        }
        if (label !== 'post' && label !== 'postingan') continue;
        const btn = el.closest(clickableSel);
        if (!btn) continue;
        const r = visible(btn);
        if (r && inSidebar(btn, r)) {
            return { x: r.left + r.width / 2, y: r.top + r.height / 2, via: 'sidebar-post', direct: true };
        }
    }

    // 2. Classic 'Create' / 'New post' icon button
    const svgs = document.querySelectorAll(
        'svg[aria-label="New post"], svg[aria-label="Create"], svg[aria-label="Postingan baru"], svg[aria-label="Buat"]'
    );
    for (const svg of svgs) {
        const target = svg.closest(clickableSel) || svg;
        const r = visible(target);
        if (r) return { x: r.left + r.width / 2, y: r.top + r.height / 2, via: 'svg', direct: false };
    }

    // 3. Classic 'Create' / 'New post' clickable text item (ignores plain 'Create new' heading)
    const labels = new Set(['create', 'new post', 'buat', 'postingan baru']);
    for (const el of document.querySelectorAll('a, [role="button"], [role="link"], button, [tabindex="0"], span')) {
        if (el.children.length > 0 && el.tagName === 'SPAN') continue;
        const t = (el.textContent || '').trim().toLowerCase();
        if (!labels.has(t)) continue;
        const btn = el.closest(clickableSel);
        if (!btn) continue;
        const r = visible(btn);
        if (r) return { x: r.left + r.width / 2, y: r.top + r.height / 2, via: 'text', direct: false };
    }
    return null;
})()
"""

FIND_SUBMENU_POST_JS = """
(() => {
    const labels = new Set(['post', 'postingan']);
    for (const el of document.querySelectorAll('a, div[role="menuitem"], div[role="button"], button, span')) {
        const t = (el.textContent || '').trim().toLowerCase();
        if (!labels.has(t)) continue;
        const btn = el.closest('a, div[role="menuitem"], div[role="button"], button') || el;
        // Skip anything inside the nav sidebar itself so we only click the popped menu item.
        if (btn.closest('nav')) continue;
        const r = btn.getBoundingClientRect();
        if (r.width > 10 && r.height > 10) {
            return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
        }
    }
    return null;
})()
"""

INSPECT_DIALOG_JS = """
(() => {
    const visible = (el) => {
        if (!el) return false;
        const st = window.getComputedStyle(el);
        if (st.display === 'none' || st.visibility === 'hidden' || st.opacity === '0') return false;
        const r = el.getBoundingClientRect();
        return r.width > 20 && r.height > 20;
    };

    const dialogs = Array.from(document.querySelectorAll('[role="dialog"]')).filter(visible);
    const dialog = dialogs[dialogs.length - 1];
    if (!dialog) return { hasDialog: false };

    const text = (dialog.innerText || '').trim();
    const lowerText = text.toLowerCase();
    const hasFileInput = !!dialog.querySelector('input[type="file"]');

    const buttons = [];
    for (const el of dialog.querySelectorAll('div[role="button"], button')) {
        if (el.getAttribute('aria-disabled') === 'true' || el.disabled) continue;
        const r = el.getBoundingClientRect();
        if (r.width < 10 || r.height < 10) continue;
        buttons.push({
            text: (el.innerText || el.textContent || '').trim().toLowerCase(),
            x: r.left + r.width / 2,
            y: r.top + r.height / 2
        });
    }

    const captionBox = dialog.querySelector('[contenteditable="true"][role="textbox"], textarea');
    let captionRect = null;
    if (captionBox) {
        const cr = captionBox.getBoundingClientRect();
        if (cr.width > 20 && cr.height > 15) {
            captionRect = { x: cr.left + cr.width / 2, y: cr.top + cr.height / 2 };
        }
    }

    return {
        hasDialog: true,
        hasFileInput,
        buttons,
        captionRect,
        lowerText: lowerText.slice(0, 600)
    };
})()
"""

DISCARD_AND_CLOSE_JS = """
(() => {
    const pick = (words) => Array.from(document.querySelectorAll('[role="dialog"] div[role="button"], [role="dialog"] button')).find(b => {
        const t = (b.innerText || b.textContent || '').trim().toLowerCase();
        const r = b.getBoundingClientRect();
        return r.width > 0 && r.height > 0 && words.includes(t);
    });
    const discard = pick(['discard', 'hapus', 'buang']);
    if (discard) { discard.click(); return 'discard'; }
    const closeSvg = document.querySelector('svg[aria-label="Close"], svg[aria-label="Tutup"]');
    if (closeSvg) {
        const btn = closeSvg.closest('div[role="button"], button') || closeSvg;
        const r = btn.getBoundingClientRect();
        if (r.width > 0 && r.height > 0) { btn.click(); return 'close'; }
    }
    return 'none';
})()
"""


async def close_open_modal(cdp):
    for _ in range(3):
        res = await cdp.eval_js(DISCARD_AND_CLOSE_JS)
        if res == "none":
            break
        await asyncio.sleep(0.5)


async def upload_single_photo(cdp, image_path, caption, post_index, total_posts):
    print(f"\n[Post #{post_index}/{total_posts}] Memulai upload: {os.path.basename(image_path)}")

    await cdp.call("Page.bringToFront")
    await asyncio.sleep(0.6)
    await close_open_modal(cdp)

    create_pt = None
    for _ in range(40):
        create_pt = await cdp.eval_js(FIND_CREATE_RECT_JS)
        if create_pt:
            break
        await asyncio.sleep(0.5)

    if not create_pt:
        url = await cdp.eval_js("location.href")
        raise RuntimeError(
            f"Tombol 'Create / Post' tidak terlihat di halaman ({url}) setelah menunggu loading. Pastikan sidebar Instagram terlihat dan sudah login."
        )

    print(f"1. Klik tombol Create/Post ({create_pt['via']}) via CDP...")
    await cdp.click_point(create_pt["x"], create_pt["y"])
    await asyncio.sleep(1.0)

    # Classic Create often opens a Create -> Post dropdown before rendering the upload dialog.
    if not create_pt.get("direct"):
        state = await cdp.eval_js(INSPECT_DIALOG_JS)
        if not (state and state.get("hasFileInput")):
            post_pt = await cdp.eval_js(FIND_SUBMENU_POST_JS)
            if post_pt:
                print("   Klik submenu 'Post'...")
                await cdp.click_point(post_pt["x"], post_pt["y"])
                await asyncio.sleep(1.2)

    file_input_ready = False
    for _ in range(15):
        state = await cdp.eval_js(INSPECT_DIALOG_JS)
        if state and state.get("hasFileInput"):
            file_input_ready = True
            break
        await asyncio.sleep(0.4)

    if not file_input_ready:
        raise RuntimeError("Dialog upload Instagram ([role='dialog'] input[type='file']) tidak muncul.")

    print("2. Menginjeksi file foto via DOM.setFileInputFiles...")
    remote = await cdp.eval_js(
        "(() => { const d = Array.from(document.querySelectorAll('[role=\"dialog\"]')).pop(); return d ? d.querySelector('input[type=\"file\"]') : null; })()",
        return_by_value=False,
    )
    obj_id = remote.get("objectId")
    if not obj_id:
        raise RuntimeError("Gagal mengambil objectId input[type='file'] di dalam modal.")

    await cdp.call("DOM.setFileInputFiles", {"files": [os.path.abspath(image_path)], "objectId": obj_id})
    await cdp.eval_js(
        """
        (() => {
            const d = Array.from(document.querySelectorAll('[role="dialog"]')).pop();
            const inp = d && d.querySelector('input[type="file"]');
            if (inp) {
                inp.dispatchEvent(new Event('input', { bubbles: true }));
                inp.dispatchEvent(new Event('change', { bubbles: true }));
            }
        })()
        """
    )
    await asyncio.sleep(1.8)

    print("3. Menavigasi Next -> Share di dalam dialog...")
    share_pt = None
    for step in range(25):
        state = await cdp.eval_js(INSPECT_DIALOG_JS)
        if not state or not state.get("hasDialog"):
            raise RuntimeError("Dialog upload tertutup tiba-tiba sebelum Share.")

        btns = state.get("buttons", [])
        share_match = next((b for b in btns if b["text"] in ("share", "bagikan")), None)
        if share_match:
            share_pt = share_match
            break

        next_match = next((b for b in btns if b["text"] in ("next", "selanjutnya")), None)
        if next_match:
            print(f"   Klik Next (#{step + 1})...")
            await cdp.click_point(next_match["x"], next_match["y"])
            await asyncio.sleep(1.5)
            continue

        await asyncio.sleep(0.6)

    if not share_pt:
        raise RuntimeError("Tombol 'Share / Bagikan' di dialog upload tidak ditemukan.")

    if caption:
        state = await cdp.eval_js(INSPECT_DIALOG_JS)
        cap_rect = state.get("captionRect") if state else None
        if cap_rect:
            print("   Mengisi caption...")
            await cdp.click_point(cap_rect["x"], cap_rect["y"])
            await asyncio.sleep(0.25)
            await cdp.call("Input.insertText", {"text": caption})
            await asyncio.sleep(0.4)

    print("4. Klik tombol Share via CDP...")
    await cdp.click_point(share_pt["x"], share_pt["y"])

    print("5. Menunggu konfirmasi dari Instagram...")
    confirmed = False
    for _ in range(40):
        state = await cdp.eval_js(INSPECT_DIALOG_JS)
        if not state or not state.get("hasDialog"):
            # Modal closed automatically after upload finished.
            confirmed = True
            break
        txt = state.get("lowerText", "")
        if any(
            phrase in txt
            for phrase in (
                "your post has been shared",
                "post shared",
                "postingan anda telah dibagikan",
                "postingan dibagikan",
            )
        ):
            confirmed = True
            break
        if any(err in txt for err in ("try again", "coba lagi", "something went wrong", "terjadi kesalahan")):
            raise RuntimeError(f"Instagram menampilkan error saat posting: {txt[:180]}")
        await asyncio.sleep(0.6)

    if not confirmed:
        raise RuntimeError("Timeout menunggu konfirmasi 'Your post has been shared' dari Instagram.")

    await close_open_modal(cdp)
    print(f"[Post #{post_index}/{total_posts}] SUKSES ter-post.")


async def main():
    parser = argparse.ArgumentParser(description="Upload foto Instagram via Chrome DevTools Protocol")
    parser.add_argument("-c", "--count", type=int, default=1, help="Jumlah post berulang (default: 1)")
    parser.add_argument("-w", "--worker", "--worker-id", type=int, default=None, help="Worker ID (misal: 1 -> port 9222)")
    parser.add_argument("-p", "--port", type=int, default=None, help="Port debugging Chrome (misal: 9222)")
    parser.add_argument("-i", "--image", type=str, default=DEFAULT_LOCAL_IMG, help="Path file gambar")
    parser.add_argument("--caption", type=str, default="", help="Teks caption opsional")
    parser.add_argument("--cooldown", type=int, default=8, help="Jeda antar post dalam detik (default: 8)")
    args = parser.parse_args()

    img_path = os.path.abspath(args.image)
    if not os.path.exists(img_path):
        print(f"Error: File foto tidak ditemukan: {img_path}")
        sys.exit(1)

    port, target = resolve_target_tab(explicit_port=args.port, explicit_worker=args.worker)
    if not target:
        print("Error: Tidak menemukan tab Chrome Instagram yang terbuka.")
        sys.exit(1)

    print(f"Terhubung ke Port {port} (Worker #{port - 9221}) -> {target.get('url')}")
    print(f"Foto: {img_path} | Count: {args.count}")

    async with websockets.connect(target["webSocketDebuggerUrl"], max_size=20 * 1024 * 1024) as ws:
        cdp = CdpClient(ws)
        await cdp.call("Page.enable")
        await cdp.call("DOM.enable")
        await cdp.call("Runtime.enable")

        for i in range(1, args.count + 1):
            try:
                await upload_single_photo(cdp, img_path, args.caption, i, args.count)
            except Exception as exc:
                print(f"[Post #{i}] GAGAL: {exc}")
                await close_open_modal(cdp)
                sys.exit(1)

            if i < args.count:
                print(f"Istirahat {args.cooldown} detik sebelum upload berikutnya...")
                await asyncio.sleep(args.cooldown)


if __name__ == "__main__":
    asyncio.run(main())
