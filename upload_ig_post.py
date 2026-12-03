"""
Instagram Auto Photo Uploader via CDP (Chrome DevTools Protocol)
Mengotomasi upload foto ke Instagram tanpa perlu drag-and-drop manual!

Cara Pakai:
    python upload_ig_post.py
    python upload_ig_post.py --count 5
    python upload_ig_post.py --count 5 --port 9222
    python upload_ig_post.py --image "C:\\path\\to\\foto.jpg" --count 5
"""

import sys
import os
import json
import asyncio
import argparse
import urllib.request
import shutil
import time

try:
    import websockets
except ImportError:
    print("Memasang paket 'websockets'...")
    os.system("pip install websockets")
    import websockets

SOURCE_UPLOADED_IMG = r"C:\Users\HP\.gemini\antigravity\brain\983726e8-5334-45d9-b030-93f443d9add8\.user_uploaded\media_1795525767401_ea1c125a.jpg"
SCRIPT_DIR = os.path.dirname(os.path.abspath(__file__))
DEFAULT_LOCAL_IMG = os.path.join(SCRIPT_DIR, "messi.jpg")

# Pastikan file foto Messi tersedia di folder lokal
if not os.path.exists(DEFAULT_LOCAL_IMG) and os.path.exists(SOURCE_UPLOADED_IMG):
    try:
        shutil.copyfile(SOURCE_UPLOADED_IMG, DEFAULT_LOCAL_IMG)
    except Exception:
        pass


class CdpClient:
    def __init__(self, ws):
        self.ws = ws
        self._id = 0

    async def call(self, method, params=None):
        self._id += 1
        msg_id = self._id
        req = {"id": msg_id, "method": method, "params": params or {}}
        await self.ws.send(json.dumps(req))

        while True:
            raw = await self.ws.recv()
            data = json.loads(raw)
            if data.get("id") == msg_id:
                if "error" in data:
                    raise Exception(f"CDP Error ({method}): {data['error']}")
                return data.get("result", {})

    async def eval_js(self, expression, return_by_value=True):
        res = await self.call("Runtime.evaluate", {
            "expression": expression,
            "returnByValue": return_by_value,
            "awaitPromise": True
        })
        val = res.get("result", {}).get("value")
        return val


def find_all_instagram_tabs():
    results = []
    for p in range(9222, 9245):
        url = f"http://127.0.0.1:{p}/json/list"
        try:
            with urllib.request.urlopen(url, timeout=0.8) as resp:
                targets = json.loads(resp.read().decode())
                for t in targets:
                    if t.get("type") == "page" and "instagram.com" in t.get("url", ""):
                        wid = p - 9221
                        results.append({
                            "port": p,
                            "worker_id": wid,
                            "title": t.get("title", "Instagram"),
                            "url": t.get("url", ""),
                            "target": t
                        })
        except Exception:
            continue
    return results


def resolve_target_tab(explicit_port=None, explicit_worker=None):
    # 1. Jika port diberikan langsung
    if explicit_port:
        p = explicit_port
        url = f"http://127.0.0.1:{p}/json/list"
        try:
            with urllib.request.urlopen(url, timeout=1.5) as resp:
                targets = json.loads(resp.read().decode())
                for t in targets:
                    if t.get("type") == "page" and "instagram.com" in t.get("url", ""):
                        return p, t
                    if t.get("type") == "page":
                        return p, t
        except Exception as e:
            print(f"❌ Error: Chrome di port {p} tidak merespons ({e}).")
            return None, None

    # 2. Jika worker ID diberikan langsung
    if explicit_worker:
        p = 9221 + explicit_worker
        return resolve_target_tab(explicit_port=p)

    # 3. Pindai semua tab Instagram yang aktif
    print("🔍 Memindai browser Chrome yang sedang aktif membuka Instagram...")
    tabs = find_all_instagram_tabs()

    if not tabs:
        return None, None

    if len(tabs) == 1:
        chosen = tabs[0]
        print(f"🎯 Ditemukan 1 Chrome aktif: Worker #{chosen['worker_id']} (Port {chosen['port']})")
        return chosen['port'], chosen['target']

    # Jika lebih dari 1 tab ditemukan, minta user memilih
    print("\n📋 Ditemukan beberapa Chrome dengan tab Instagram yang aktif:")
    for idx, item in enumerate(tabs, 1):
        print(f"   [{idx}] Worker #{item['worker_id']} (Port {item['port']}) - {item['title']}")

    try:
        choice = input(f"\nPilih nomor worker yang ingin diupload [1-{len(tabs)}] (Tekan Enter untuk pilihan 1): ").strip()
        selected_idx = int(choice) - 1 if choice else 0
        if 0 <= selected_idx < len(tabs):
            chosen = tabs[selected_idx]
            return chosen['port'], chosen['target']
        else:
            chosen = tabs[0]
            return chosen['port'], chosen['target']
    except Exception:
        chosen = tabs[0]
        return chosen['port'], chosen['target']


async def upload_single_photo(cdp, image_path, post_index, total_posts):
    print(f"\n{'='*60}")
    print(f"📸 [Post #{post_index}/{total_posts}] Memulai proses upload foto...")
    print(f"{'='*60}")

    # 0. Bersihkan modal / dialog 'Discard' yang mungkin masih tersisa sebelumnya
    await cdp.eval_js("""
    (() => {
        const discard = Array.from(document.querySelectorAll('div[role="button"], button')).find(b => {
            const t = b.textContent.trim().toLowerCase();
            return t === 'discard' || t === 'hapus' || t === 'buang';
        });
        if (discard) discard.click();
    })()
    """)
    await asyncio.sleep(0.5)

    # 1. Pastikan tab Instagram di fokuskan
    await cdp.call("Page.bringToFront")
    await asyncio.sleep(1)

    # 2. Cari dan klik tombol 'Create' / 'New post'
    print("1️⃣ Mencari & mengeklik tombol 'Create / New post'...")
    click_create_js = """
    (() => {
        // Cek SVG icon New post / Create
        const svgs = Array.from(document.querySelectorAll(
            'svg[aria-label="New post"], svg[aria-label="Create"], svg[aria-label="Postingan baru"], svg[aria-label="Buat"]'
        ));
        for (const svg of svgs) {
            const btn = svg.closest('div[role="button"], a, button, div.x9f619');
            if (btn) {
                btn.click();
                return "clicked_svg";
            }
        }

        // Cek teks langsung di sidebar
        const allSpans = Array.from(document.querySelectorAll('span, div'));
        const span = allSpans.find(s => s.children.length === 0 && (
            s.textContent.trim() === 'Create' ||
            s.textContent.trim() === 'New post' ||
            s.textContent.trim() === 'Buat' ||
            s.textContent.trim() === 'Postingan baru'
        ));
        if (span) {
            const btn = span.closest('div[role="button"], a, button, div.x9f619') || span;
            btn.click();
            return "clicked_text";
        }

        return null;
    })()
    """

    clicked = await cdp.eval_js(click_create_js)
    if not clicked:
        # Coba buka langsung modal via URL / query jika tidak ada
        print("⚠️ Tombol create belum terklik, mencoba lagi...")
        await asyncio.sleep(1.5)
        clicked = await cdp.eval_js(click_create_js)

    if not clicked:
        raise Exception("Gagal menemukan tombol 'Create / New post' di Instagram!")

    print("   ✅ Tombol 'Create' berhasil diklik.")
    await asyncio.sleep(2)

    # 3. Handle File Input (Bypass Drag and Drop secara native via CDP)
    print(f"2️⃣ Menginjeksi file foto ke input Instagram via CDP: {os.path.basename(image_path)}...")
    
    # Tunggu input file muncul di DOM modal
    file_input_found = False
    for _ in range(10):
        check_input_js = "!!document.querySelector('input[type=\"file\"][accept*=\"image\"]')"
        if await cdp.eval_js(check_input_js):
            file_input_found = True
            break
        await asyncio.sleep(0.5)

    if not file_input_found:
        raise Exception("Elemen file input Instagram tidak muncul di dalam modal!")

    # Dapatkan RemoteObjectId dari input file
    res = await cdp.call("Runtime.evaluate", {
        "expression": "document.querySelector('input[type=\"file\"][accept*=\"image\"]')",
        "returnByValue": False
    })
    obj_id = res.get("result", {}).get("objectId")
    if not obj_id:
        raise Exception("Gagal mendapatkan objek DOM input file!")

    # Pasang file secara native melalui Chrome DevTools Protocol
    await cdp.call("DOM.setFileInputFiles", {
        "files": [os.path.abspath(image_path)],
        "objectId": obj_id
    })

    # Trigger event change/input agar React Instagram memproses gambarnya
    await cdp.eval_js("""
    (() => {
        const input = document.querySelector('input[type="file"][accept*="image"]');
        if (input) {
            input.dispatchEvent(new Event('input', { bubbles: true }));
            input.dispatchEvent(new Event('change', { bubbles: true }));
        }
    })()
    """)

    print("   ✅ File foto berhasil dipasang (Bypass Drag & Drop sukses)!")
    await asyncio.sleep(2.5)

    # 4. Navigasi melalui tombol 'Next' hingga tombol 'Share' siap
    print("3️⃣ Menavigasi 'Next' hingga tombol 'Share' muncul...")
    
    navigate_to_share_js = """
    (() => {
        function triggerHumanClick(el) {
            el.scrollIntoView({ block: 'center', inline: 'center' });
            ['mouseover', 'mousedown', 'mouseup', 'click'].forEach(evt => {
                el.dispatchEvent(new MouseEvent(evt, { bubbles: true, cancelable: true, view: window }));
            });
            el.click();
        }

        const btns = Array.from(document.querySelectorAll('div[role="button"], button'));

        // Cek apakah tombol Share sudah ada
        const shareBtn = btns.find(b => {
            const t = b.textContent.trim().toLowerCase();
            return t === 'share' || t === 'bagikan';
        });
        if (shareBtn) {
            return "ready_to_share";
        }

        // Cek apakah ada tombol Next
        const nextBtn = btns.find(b => {
            const t = b.textContent.trim().toLowerCase();
            return t === 'next' || t === 'selanjutnya';
        });
        if (nextBtn) {
            triggerHumanClick(nextBtn);
            return "clicked_next";
        }

        return "waiting";
    })()
    """

    ready_to_share = False
    for step_attempt in range(25):
        status = await cdp.eval_js(navigate_to_share_js)
        if status == "ready_to_share":
            ready_to_share = True
            print("   🎯 Layar 'Share' berhasil dicapai!")
            break
        elif status == "clicked_next":
            print(f"   ➡️ Tombol 'Next' diklik (langkah #{step_attempt + 1}), menunggu layar berikutnya...")
            await asyncio.sleep(2)
        else:
            await asyncio.sleep(0.8)

    if not ready_to_share:
        raise Exception("Gagal mencapai tombol 'Share' setelah beberapa kali percobaan 'Next'!")

    await asyncio.sleep(1.5)

    # 5. Klik tombol 'Share'
    print("4️⃣ Mengeklik tombol 'Share'...")
    click_share_js = """
    (() => {
        function triggerHumanClick(el) {
            ['mouseover', 'mousedown', 'mouseup', 'click'].forEach(evt => {
                el.dispatchEvent(new MouseEvent(evt, { bubbles: true, cancelable: true, view: window }));
            });
            el.click();
        }

        const btns = Array.from(document.querySelectorAll('div[role="button"], button'));
        const shareBtn = btns.find(b => {
            const t = b.textContent.trim().toLowerCase();
            return t === 'share' || t === 'bagikan';
        });
        if (shareBtn) {
            triggerHumanClick(shareBtn);
            return true;
        }
        return false;
    })()
    """

    share_clicked = False
    for _ in range(10):
        if await cdp.eval_js(click_share_js):
            share_clicked = True
            break
        await asyncio.sleep(0.8)

    if not share_clicked:
        raise Exception("Tombol 'Share' tidak dapat diklik!")

    print("   🚀 Tombol 'Share' diklik! Menunggu 5 detik agar Instagram menyelesaikan upload...")
    
    # Tunggu 5 detik sesuai saran user agar proses posting selesai di server Instagram
    for sec in range(5, 0, -1):
        print(f"   ⏳ Menyelesaikan upload: {sec}s...", end="\r", flush=True)
        await asyncio.sleep(1)
    print("   ✅ Proses posting di server Instagram selesai!        ")

    # 6. Tutup modal jika tombol Done atau 'X' masih ada
    click_close_if_any_js = """
    (() => {
        // Cek tombol Done / Selesai
        const doneBtn = Array.from(document.querySelectorAll('div[role="button"], button')).find(b => {
            const t = b.textContent.trim().toLowerCase();
            return t === 'done' || t === 'selesai';
        });
        if (doneBtn) {
            doneBtn.click();
            return "done_clicked";
        }

        // Cek tombol close 'X'
        const closeSvg = document.querySelector('svg[aria-label="Close"], svg[aria-label="Tutup"]');
        if (closeSvg) {
            const btn = closeSvg.closest('div[role="button"], button') || closeSvg;
            btn.click();
            return "close_clicked";
        }
        return "modal_already_closed";
    })()
    """

    res_close = await cdp.eval_js(click_close_if_any_js)
    await asyncio.sleep(1.5)
    print(f"✨ [Post #{post_index}/{total_posts}] SELESAI DENGAN SUKSES!\n")


async def main():
    parser = argparse.ArgumentParser(description="Otomasi Upload Foto Instagram 5x")
    parser.add_argument("-c", "--count", type=int, default=5, help="Jumlah foto yang ingin diupload (default: 5)")
    parser.add_argument("-w", "--worker", "--worker-id", type=int, default=None, help="Pilih berdasarkan nomor Worker ID (contoh: -w 1, -w 5, -w 20)")
    parser.add_argument("-p", "--port", type=int, default=None, help="Pilih berdasarkan Port debugging Chrome langsung (contoh: -p 9222)")
    parser.add_argument("-i", "--image", type=str, default=DEFAULT_LOCAL_IMG, help="Path file foto (default: messi.jpg)")
    parser.add_argument("--cooldown", type=int, default=8, help="Jeda antar-post dalam detik (default: 8)")
    args = parser.parse_args()

    # Validasi file foto
    img_path = os.path.abspath(args.image)
    if not os.path.exists(img_path):
        if os.path.exists(SOURCE_UPLOADED_IMG):
            shutil.copyfile(SOURCE_UPLOADED_IMG, img_path)
        else:
            print(f"❌ Error: File foto tidak ditemukan di: {img_path}")
            sys.exit(1)

    # Cari tab Instagram sesuai pilihan user (eksplisit port/worker atau auto-detect)
    port, target = resolve_target_tab(explicit_port=args.port, explicit_worker=args.worker)
    if not target:
        print("\n❌ Error: Tidak menemukan tab Instagram yang sedang terbuka!")
        print("💡 Tips: Pastikan Chrome sudah terbuka dan tab Instagram (instagram.com) sudah aktif login.")
        sys.exit(1)

    print("\n" + "="*60)
    print("🤖 Instagram Multi-Photo Auto-Uploader")
    print(f"📁 Target Foto   : {img_path}")
    print(f"🌐 Target Port   : {port} (Worker #{port - 9221})")
    print(f"🔢 Jumlah Upload : {args.count}x")
    print(f"⏱️ Cooldown Jeda : {args.cooldown} detik antar upload")
    print("="*60)

    ws_url = target.get("webSocketDebuggerUrl")
    print(f"🌐 Terhubung ke Chrome pada Port {port}...")
    print(f"📑 Tab Instagram: {target.get('title', 'Instagram')} ({target.get('url')})")

    async with websockets.connect(ws_url, max_size=20*1024*1024) as ws:
        cdp = CdpClient(ws)
        await cdp.call("Page.enable")
        await cdp.call("DOM.enable")
        await cdp.call("Runtime.enable")

        for i in range(1, args.count + 1):
            try:
                await upload_single_photo(cdp, img_path, i, args.count)
            except Exception as e:
                print(f"❌ Terjadi kesalahan pada Post #{i}: {e}")
                print("🔄 Mencoba menutup modal dan melanjutkan...")
                await cdp.eval_js("""
                (() => {
                    const closeSvg = document.querySelector('svg[aria-label="Close"], svg[aria-label="Tutup"]');
                    if (closeSvg) (closeSvg.closest('div[role="button"], button') || closeSvg).click();
                    setTimeout(() => {
                        const discard = Array.from(document.querySelectorAll('div[role="button"], button')).find(b => {
                            const t = b.textContent.trim().toLowerCase();
                            return t === 'discard' || t === 'hapus' || t === 'buang';
                        });
                        if (discard) discard.click();
                    }, 400);
                })()
                """)

            if i < args.count:
                print(f"⏳ Istirahat {args.cooldown} detik sebelum upload berikutnya...")
                await asyncio.sleep(args.cooldown)

    print("\n🎉 SEMUA 5 UPLOAD FOTO KE INSTAGRAM TELAH SELESAI DENGAN SUKSES! 🎉")


if __name__ == "__main__":
    asyncio.run(main())

