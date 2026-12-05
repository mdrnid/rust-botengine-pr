import { DurableObject } from "cloudflare:workers";
import { DASHBOARD_HTML, formatMachinesResponse } from "./dashboard.mjs";
import {
  diffAlertKeys,
  extractWorkerIssues,
  readNtfyConfig,
  sendNtfyNotifications,
} from "./ntfy.mjs";

const CORS_HEADERS = {
  "Access-Control-Allow-Origin": "*",
  "Access-Control-Allow-Headers": "Content-Type, Authorization",
  "Access-Control-Allow-Methods": "GET, POST, OPTIONS",
};

function jsonResponse(data, status = 200) {
  return new Response(JSON.stringify(data), {
    status,
    headers: {
      "Content-Type": "application/json; charset=utf-8",
      "Cache-Control": "no-cache",
      ...CORS_HEADERS,
    },
  });
}

// SQLite-backed Durable Object is supported on Cloudflare Workers Free without a credit card.
export class MonitorHub extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    this.ctx.storage.sql.exec(`
      CREATE TABLE IF NOT EXISTS machines (
        machine_id TEXT PRIMARY KEY,
        machine_label TEXT NOT NULL,
        pushed_at_unix INTEGER NOT NULL,
        last_seen_unix INTEGER NOT NULL,
        status_json TEXT NOT NULL
      )
    `);
    this.ctx.storage.sql.exec(`
      CREATE TABLE IF NOT EXISTS notified_alerts (
        alert_key TEXT PRIMARY KEY,
        machine_id TEXT NOT NULL,
        notified_at_unix INTEGER NOT NULL
      )
    `);
  }

  async syncAndNotifyAlerts(machineId, label, status, nowUnix, originUrl) {
    const ntfyCfg = readNtfyConfig(this.env, originUrl);
    if (!ntfyCfg.enabled) {
      return { enabled: false, sent: 0, failed: 0 };
    }

    const prevRows = this.ctx.storage.sql
      .exec("SELECT alert_key FROM notified_alerts WHERE machine_id = ?1", machineId)
      .toArray();
    const prevKeys = new Set(prevRows.map((r) => r.alert_key));
    const issues = extractWorkerIssues(machineId, status);
    const { toNotify, nextActiveKeys } = diffAlertKeys(prevKeys, issues, ntfyCfg.notifyTypes);
    const nextSet = new Set(nextActiveKeys);

    for (const oldKey of prevKeys) {
      if (!nextSet.has(oldKey)) {
        this.ctx.storage.sql.exec("DELETE FROM notified_alerts WHERE alert_key = ?1", oldKey);
      }
    }
    for (const issue of toNotify) {
      this.ctx.storage.sql.exec(
        `INSERT INTO notified_alerts (alert_key, machine_id, notified_at_unix)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(alert_key) DO UPDATE SET notified_at_unix = excluded.notified_at_unix`,
        issue.key,
        machineId,
        nowUnix
      );
    }

    if (toNotify.length === 0) {
      return { enabled: true, sent: 0, failed: 0 };
    }

    const results = await sendNtfyNotifications(ntfyCfg, machineId, label, toNotify);
    let sent = 0;
    let failed = 0;
    results.forEach((res, idx) => {
      const val = res.status === "fulfilled" ? res.value : null;
      if (val?.ok) {
        sent += 1;
      } else {
        failed += 1;
        if (toNotify[idx]) {
          this.ctx.storage.sql.exec(
            "DELETE FROM notified_alerts WHERE alert_key = ?1",
            toNotify[idx].key
          );
        }
      }
    });
    return { enabled: true, sent, failed };
  }

  async fetch(request) {
    const url = new URL(request.url);
    const nowUnix = Math.floor(Date.now() / 1000);

    if (request.method === "POST" && url.pathname === "/api/ingest") {
      try {
        const body = await request.json();
        const machineId = typeof body?.machine_id === "string" ? body.machine_id.trim() : "";
        if (!machineId || !body?.status || typeof body.status !== "object") {
          return jsonResponse({ ok: false, error: "machine_id and status object are required" }, 400);
        }

        const label =
          typeof body.machine_label === "string" && body.machine_label.trim()
            ? body.machine_label.trim()
            : machineId;

        this.ctx.storage.sql.exec(
          `INSERT INTO machines (machine_id, machine_label, pushed_at_unix, last_seen_unix, status_json)
           VALUES (?1, ?2, ?3, ?4, ?5)
           ON CONFLICT(machine_id) DO UPDATE SET
             machine_label = excluded.machine_label,
             pushed_at_unix = excluded.pushed_at_unix,
             last_seen_unix = excluded.last_seen_unix,
             status_json = excluded.status_json`,
          machineId,
          label,
          Number(body.pushed_at_unix || nowUnix),
          nowUnix,
          JSON.stringify(body.status)
        );
        const ntfy = await this.syncAndNotifyAlerts(
          machineId,
          label,
          body.status,
          nowUnix,
          url.origin
        );
        return jsonResponse({ ok: true, machine_id: machineId, ntfy });
      } catch (err) {
        return jsonResponse({ ok: false, error: err?.message || "Invalid JSON" }, 400);
      }
    }

    if (request.method === "GET" && url.pathname === "/api/status") {
      const staleAfterSecs = Math.max(5, Number(this.env.STALE_AFTER_SECS || 25));
      const rows = this.ctx.storage.sql
        .exec(
          "SELECT machine_id, machine_label, pushed_at_unix, last_seen_unix, status_json FROM machines"
        )
        .toArray();
      const entries = rows.map((r) => ({
        machine_id: r.machine_id,
        machine_label: r.machine_label,
        pushed_at_unix: r.pushed_at_unix,
        last_seen_unix: r.last_seen_unix,
        status: JSON.parse(r.status_json),
      }));
      return jsonResponse(formatMachinesResponse(entries, staleAfterSecs, nowUnix));
    }

    return new Response("Not Found", { status: 404 });
  }
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url);

    if (request.method === "OPTIONS") {
      return new Response(null, { status: 204, headers: CORS_HEADERS });
    }

    if (request.method === "GET" && url.pathname === "/health") {
      const ntfyCfg = readNtfyConfig(env, url.origin);
      return jsonResponse({
        ok: true,
        ntfy_enabled: ntfyCfg.enabled,
        ntfy_url: ntfyCfg.baseUrl,
        notify_types: Array.from(ntfyCfg.notifyTypes),
      });
    }

    if (request.method === "GET" && (url.pathname === "/" || url.pathname === "/index.html")) {
      return new Response(DASHBOARD_HTML, {
        status: 200,
        headers: {
          "Content-Type": "text/html; charset=utf-8",
          "Cache-Control": "no-cache",
        },
      });
    }

    if (url.pathname === "/api/ingest" || url.pathname === "/api/test-ntfy") {
      const token = (env.MONITOR_TOKEN || "").trim();
      if (token && (request.headers.get("authorization") || "") !== `Bearer ${token}`) {
        return jsonResponse({ ok: false, error: "Unauthorized" }, 401);
      }
    }

    if (request.method === "POST" && url.pathname === "/api/test-ntfy") {
      const ntfyCfg = readNtfyConfig(env, url.origin);
      if (!ntfyCfg.enabled) {
        return jsonResponse(
          { ok: false, error: "NTFY_TOPIC secret is not configured on Worker" },
          400
        );
      }
      const results = await sendNtfyNotifications(ntfyCfg, "test-worker", "Cloud Monitor Test", [
        {
          key: "test:w:1:checkpoint",
          kind: "checkpoint",
          workerId: 1,
          batchId: 1,
          igUsername: "test_account",
          alertType: "Test Notification",
          message: "Notifikasi ntfy dari Cloudflare Worker berhasil terhubung.",
          timestamp: new Date().toISOString(),
        },
      ]);
      const first = results[0]?.status === "fulfilled" ? results[0].value : null;
      return jsonResponse({
        ok: Boolean(first?.ok),
        status: first?.status ?? 0,
        error: first?.error ?? null,
      }, first?.ok ? 200 : 502);
    }

    if (url.pathname === "/api/ingest" || url.pathname === "/api/status") {
      const id = env.MONITOR_HUB.idFromName("global");
      return env.MONITOR_HUB.get(id).fetch(request);
    }

    return new Response("Not Found", { status: 404 });
  },
};
