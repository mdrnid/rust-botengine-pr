import http from "node:http";
import { pathToFileURL } from "node:url";
import { DASHBOARD_HTML, formatMachinesResponse } from "./dashboard.mjs";
import {
  diffAlertKeys,
  extractWorkerIssues,
  readNtfyConfig,
  sendNtfyNotifications,
} from "./ntfy.mjs";

const PORT = Number(process.env.PORT || 8888);
const MONITOR_TOKEN = (process.env.MONITOR_TOKEN || "").trim();
const STALE_AFTER_SECS = Math.max(5, Number(process.env.STALE_AFTER_SECS || 25));
const MAX_BODY_BYTES = 1024 * 1024;

const machines = new Map();
const notifiedAlertsByMachine = new Map();

function syncAndNotifyNodeAlerts(machineId, label, status) {
  const ntfyCfg = readNtfyConfig(process.env);
  if (!ntfyCfg.enabled) {
    return;
  }

  const prevKeys = notifiedAlertsByMachine.get(machineId) || new Set();
  const issues = extractWorkerIssues(machineId, status);
  const { toNotify, nextActiveKeys } = diffAlertKeys(prevKeys, issues, ntfyCfg.notifyTypes);
  const nextSet = new Set(nextActiveKeys);
  notifiedAlertsByMachine.set(machineId, nextSet);

  if (toNotify.length > 0) {
    void sendNtfyNotifications(ntfyCfg, machineId, label, toNotify).then((results) => {
      const current = notifiedAlertsByMachine.get(machineId);
      if (!current) return;
      results.forEach((res, idx) => {
        const ok = res.status === "fulfilled" && res.value?.ok === true;
        if (!ok && toNotify[idx]) {
          current.delete(toNotify[idx].key);
        }
      });
    });
  }
}

function nowUnix() {
  return Math.floor(Date.now() / 1000);
}

function sendJson(res, statusCode, payload) {
  const body = JSON.stringify(payload);
  res.writeHead(statusCode, {
    "Content-Type": "application/json; charset=utf-8",
    "Cache-Control": "no-cache",
    "Access-Control-Allow-Origin": "*",
    "Content-Length": Buffer.byteLength(body),
  });
  res.end(body);
}

function readJsonBody(req) {
  return new Promise((resolve, reject) => {
    let total = 0;
    const chunks = [];
    req.on("data", (chunk) => {
      total += chunk.length;
      if (total > MAX_BODY_BYTES) {
        reject(new Error("Payload exceeds 1 MB limit"));
        req.destroy();
        return;
      }
      chunks.push(chunk);
    });
    req.on("end", () => {
      try {
        resolve(JSON.parse(Buffer.concat(chunks).toString("utf8")));
      } catch (err) {
        reject(err);
      }
    });
    req.on("error", reject);
  });
}

export function createRelayServer() {
  return http.createServer(async (req, res) => {
    const urlPath = (req.url || "/").split("?")[0];

    if (req.method === "OPTIONS") {
      res.writeHead(204, {
        "Access-Control-Allow-Origin": "*",
        "Access-Control-Allow-Headers": "Content-Type, Authorization",
        "Access-Control-Allow-Methods": "GET, POST, OPTIONS",
      });
      res.end();
      return;
    }

    if (req.method === "GET" && urlPath === "/health") {
      sendJson(res, 200, { ok: true, machines: machines.size });
      return;
    }

    if (req.method === "GET" && urlPath === "/api/status") {
      sendJson(
        res,
        200,
        formatMachinesResponse(Array.from(machines.values()), STALE_AFTER_SECS, nowUnix())
      );
      return;
    }

    if (req.method === "POST" && urlPath === "/api/ingest") {
      if (MONITOR_TOKEN && (req.headers.authorization || "") !== `Bearer ${MONITOR_TOKEN}`) {
        sendJson(res, 401, { ok: false, error: "Unauthorized" });
        return;
      }

      try {
        const body = await readJsonBody(req);
        const machineId = typeof body?.machine_id === "string" ? body.machine_id.trim() : "";
        if (!machineId || !body?.status || typeof body.status !== "object") {
          sendJson(res, 400, { ok: false, error: "machine_id and status object are required" });
          return;
        }

        const label =
          typeof body.machine_label === "string" && body.machine_label.trim()
            ? body.machine_label.trim()
            : machineId;

        machines.set(machineId, {
          machine_id: machineId,
          machine_label: label,
          pushed_at_unix: Number(body.pushed_at_unix || nowUnix()),
          last_seen_unix: nowUnix(),
          status: body.status,
        });
        syncAndNotifyNodeAlerts(machineId, label, body.status);

        sendJson(res, 200, { ok: true, machine_id: machineId });
      } catch (err) {
        sendJson(res, 400, { ok: false, error: err?.message || "Invalid JSON" });
      }
      return;
    }

    if (req.method === "GET" && (urlPath === "/" || urlPath === "/index.html")) {
      res.writeHead(200, {
        "Content-Type": "text/html; charset=utf-8",
        "Cache-Control": "no-cache",
        "Content-Length": Buffer.byteLength(DASHBOARD_HTML),
      });
      res.end(DASHBOARD_HTML);
      return;
    }

    res.writeHead(404, { "Content-Type": "text/plain; charset=utf-8" });
    res.end("Not Found");
  });
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  createRelayServer().listen(PORT, "0.0.0.0", () => {
    console.log("PR.Social Web Relay listening on 0.0.0.0:" + PORT);
  });
}
