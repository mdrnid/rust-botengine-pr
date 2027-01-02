export function formatMachinesResponse(entries, staleAfterSecs, nowUnix) {
  const machines = entries
    .map((m) => {
      const secondsSinceSeen = Math.max(0, nowUnix - Number(m.last_seen_unix || 0));
      return {
        machine_id: m.machine_id,
        machine_label: m.machine_label || m.machine_id,
        pushed_at_unix: Number(m.pushed_at_unix || 0),
        last_seen_unix: Number(m.last_seen_unix || 0),
        seconds_since_seen: secondsSinceSeen,
        online: secondsSinceSeen <= staleAfterSecs,
        status: m.status,
      };
    })
    .sort((a, b) => a.machine_id.localeCompare(b.machine_id));

  return {
    server_time_unix: nowUnix,
    stale_after_secs: staleAfterSecs,
    machines,
  };
}

export const DASHBOARD_HTML = `<!DOCTYPE html>
<html lang="id">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>PR.Social Cloud Monitor</title>
  <style>
    :root { --bg: #090d16; --card: #111827; --border: #1f2937; --text: #f9fafb; --muted: #9ca3af; --primary: #38bdf8; --green: #10b981; --red: #ef4444; --yellow: #f59e0b; }
    * { box-sizing: border-box; margin: 0; padding: 0; }
    body { font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif; background: var(--bg); color: var(--text); padding: 16px; line-height: 1.45; }
    .container { max-width: 1120px; margin: 0 auto; }
    header { background: var(--card); border: 1px solid var(--border); border-radius: 14px; padding: 16px 20px; margin-bottom: 14px; display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: 10px; }
    h1 { font-size: 18px; font-weight: 800; }
    .sub { font-size: 12px; color: var(--muted); }
    .summary { display: grid; grid-template-columns: repeat(auto-fit, minmax(150px, 1fr)); gap: 10px; margin-bottom: 14px; }
    .stat { background: var(--card); border: 1px solid var(--border); border-radius: 12px; padding: 12px 14px; }
    .stat .k { font-size: 11px; text-transform: uppercase; color: var(--muted); }
    .stat .v { font-size: 22px; font-weight: 800; margin-top: 4px; }
    .tabs { display: flex; flex-wrap: wrap; gap: 8px; margin-bottom: 14px; }
    .tab { background: var(--card); border: 1px solid var(--border); color: var(--text); padding: 7px 12px; border-radius: 999px; font-size: 13px; cursor: pointer; display: inline-flex; align-items: center; gap: 6px; }
    .tab.active { border-color: var(--primary); color: var(--primary); font-weight: 700; }
    .dot { width: 8px; height: 8px; border-radius: 50%; display: inline-block; background: var(--muted); }
    .dot.on { background: var(--green); }
    .dot.off { background: var(--red); }
    .panel { background: var(--card); border: 1px solid var(--border); border-radius: 14px; padding: 16px; margin-bottom: 14px; }
    .panel-title { font-size: 15px; font-weight: 700; margin-bottom: 10px; display: flex; justify-content: space-between; align-items: center; }
    .alert-item { background: rgba(239,68,68,0.12); border: 1px solid rgba(239,68,68,0.35); border-radius: 10px; padding: 10px 12px; margin-bottom: 8px; font-size: 13px; }
    .workers { display: grid; grid-template-columns: repeat(auto-fill, minmax(260px, 1fr)); gap: 10px; }
    .worker { background: #0f172a; border: 1px solid var(--border); border-radius: 10px; padding: 12px; font-size: 13px; }
    .worker-top { display: flex; justify-content: space-between; align-items: center; margin-bottom: 6px; font-weight: 700; }
    .badge { font-size: 11px; padding: 2px 8px; border-radius: 999px; background: #1f2937; text-transform: uppercase; }
    .badge.online { color: var(--green); }
    .badge.checkpoint, .badge.suspended, .badge.restricted, .badge.login_required, .badge.not_found { color: var(--red); }
    .badge.safety_break { color: var(--yellow); }
    .meta { color: var(--muted); font-size: 12px; word-break: break-word; }
    .logs { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 12px; color: var(--muted); max-height: 220px; overflow-y: auto; }
    .log-row { padding: 4px 0; border-bottom: 1px solid rgba(255,255,255,0.05); }
  </style>
</head>
<body>
  <div class="container">
    <header>
      <div>
        <h1>PR.Social Cloud Monitor</h1>
        <div class="sub" id="lastUpdate">Menghubungkan ke relay...</div>
      </div>
      <div class="sub" id="serverMeta"></div>
    </header>

    <section class="summary">
      <div class="stat"><div class="k">Laptop Online</div><div class="v" id="sLaptops">-</div></div>
      <div class="stat"><div class="k">Worker Online</div><div class="v" id="sWorkers">-</div></div>
      <div class="stat"><div class="k">Alert Aktif</div><div class="v" id="sAlerts">-</div></div>
      <div class="stat"><div class="k">Total Task</div><div class="v" id="sTasks">-</div></div>
    </section>

    <div class="tabs" id="machineTabs"></div>
    <div id="alertsWrap"></div>
    <div id="machinesWrap"></div>
  </div>
  <script>
    let selectedMachine = "all";
    function esc(v) {
      return String(v ?? "").replace(/&/g,"&amp;").replace(/</g,"&lt;").replace(/>/g,"&gt;").replace(/"/g,"&quot;");
    }

    async function refresh() {
      try {
        const res = await fetch("/api/status");
        const data = await res.json();
        const machines = data.machines || [];
        document.getElementById("lastUpdate").textContent =
          "Update terakhir: " + new Date().toLocaleTimeString() + " | Timeout offline: " + data.stale_after_secs + "s";

        let onlineLaptops = 0, onlineWorkers = 0, totalAlerts = 0, totalTasks = 0;
        for (const m of machines) {
          if (m.online) onlineLaptops++;
          const st = m.status || {};
          for (const w of st.workers || []) {
            if (m.online && w.online) onlineWorkers++;
            totalTasks += Number(w.tasks_completed || 0);
          }
          totalAlerts += (st.active_alerts || []).length;
        }
        document.getElementById("sLaptops").textContent = onlineLaptops + " / " + machines.length;
        document.getElementById("sWorkers").textContent = onlineWorkers;
        document.getElementById("sAlerts").textContent = totalAlerts;
        document.getElementById("sTasks").textContent = totalTasks;

        const tabs = ['<button class="tab ' + (selectedMachine === "all" ? "active" : "") + '" onclick="pickMachine(\\'all\\')">Semua (' + machines.length + ')</button>'];
        for (const m of machines) {
          tabs.push('<button class="tab ' + (selectedMachine === m.machine_id ? "active" : "") + '" onclick="pickMachine(\\'' + esc(m.machine_id) + '\\')"><span class="dot ' + (m.online ? "on" : "off") + '"></span>' + esc(m.machine_label) + '</button>');
        }
        document.getElementById("machineTabs").innerHTML = tabs.join("");

        const visible = selectedMachine === "all" ? machines : machines.filter(m => m.machine_id === selectedMachine);

        const alertsHtml = [];
        for (const m of visible) {
          for (const a of (m.status?.active_alerts || [])) {
            alertsHtml.push(
              '<div class="alert-item"><strong>[' + esc(m.machine_label) + '] Batch #' + esc(a.batch_id) + ' Worker #' + esc(a.worker_id) + ' (@' + esc(a.ig_username) + ')</strong> - ' + esc(a.alert_type) + ': ' + esc(a.message) + ' <span class="meta">(' + esc(a.timestamp) + ')</span></div>'
            );
          }
        }
        document.getElementById("alertsWrap").innerHTML = alertsHtml.length
          ? '<div class="panel"><div class="panel-title">Verification Alerts</div>' + alertsHtml.join("") + '</div>'
          : "";

        if (!visible.length) {
          document.getElementById("machinesWrap").innerHTML = '<div class="panel"><div class="meta">Belum ada laptop mengirim data. Jalankan engine dengan MONITOR_URL ke server ini.</div></div>';
          return;
        }

        document.getElementById("machinesWrap").innerHTML = visible.map(m => {
          const st = m.status || {};
          const workers = (st.workers || []).map(w => {
            const label = w.replaced_from ? ("W#" + w.id + " (slot " + w.replaced_from + ")") : ("W#" + w.id);
            const stClass = !m.online ? "offline" : w.status;
            return '<div class="worker">' +
              '<div class="worker-top"><span>' + esc(label) + ' · Batch #' + esc(w.batch_id) + '</span><span class="badge ' + esc(stClass) + '">' + esc(w.status) + '</span></div>' +
              '<div>@' + esc(w.ig_username) + ' · Port ' + esc(w.port) + '</div>' +
              '<div class="meta">PR: ' + (w.pr_ready ? "OK" : "-") + ' | IG: ' + (w.ig_ready ? "OK" : "-") + ' | Task: ' + esc(w.tasks_completed) + '</div>' +
              '<div class="meta">Aktif: ' + esc(w.last_active) + ' | Last: ' + esc(w.last_task_status) + ' (' + esc(w.last_task_dur_ms) + 'ms)</div>' +
              '<div class="meta">' + esc(w.last_task_url) + '</div>' +
            '</div>';
          }).join("");

          const logs = (st.recent_logs || []).slice(0, 8).map(l =>
            '<div class="log-row">[' + esc(l.timestamp || "-") + '] W#' + esc(l.worker_id ?? "-") + ' ' + esc(l.status || "-") + ' ' + esc(l.instagram_url || "") + '</div>'
          ).join("");

          return '<div class="panel">' +
            '<div class="panel-title"><span><span class="dot ' + (m.online ? "on" : "off") + '"></span> ' + esc(m.machine_label) + ' <span class="meta">(' + esc(m.machine_id) + ' · ' + (m.online ? "ONLINE" : "OFFLINE " + m.seconds_since_seen + "s lalu") + ')</span></span><span class="meta">LAN: ' + esc(st.wifi_url || "-") + '</span></div>' +
            '<div class="workers">' + (workers || '<div class="meta">Belum ada data worker</div>') + '</div>' +
            (logs ? '<div class="logs" style="margin-top:10px">' + logs + '</div>' : '') +
          '</div>';
        }).join("");
      } catch (err) {
        document.getElementById("lastUpdate").textContent = "Gagal mengambil /api/status: " + err.message;
      }
    }

    window.pickMachine = function(id) {
      selectedMachine = id;
      refresh();
    };
    refresh();
    setInterval(refresh, 4000);
  </script>
</body>
</html>`;
