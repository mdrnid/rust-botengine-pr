const KIND_LABELS = {
  checkpoint: "Checkpoint",
  suspended: "Suspended",
  restricted: "Try Again Later",
  login_required: "Login Required",
  not_found: "Not Found",
};

export function classifyAlertKind(alertType) {
  const lower = String(alertType || "").toLowerCase();
  if (lower.includes("suspend") || lower.includes("disabled")) {
    return "suspended";
  }
  if (lower.includes("try again later") || lower.includes("restrict")) {
    return "restricted";
  }
  if (lower.includes("login")) {
    return "login_required";
  }
  if (lower.includes("not found") || lower.includes("not_found")) {
    return "not_found";
  }
  return "checkpoint";
}

export function readNtfyConfig(env = {}, defaultClickUrl = "") {
  const topic = String(env.NTFY_TOPIC || "").trim();
  const baseUrl = String(env.NTFY_URL || "https://ntfy.sh")
    .trim()
    .replace(/\/+$/, "");
  const token = String(env.NTFY_TOKEN || "").trim();
  const rawTypes = String(env.NTFY_NOTIFY_TYPES || "checkpoint")
    .split(",")
    .map((s) => s.trim().toLowerCase())
    .filter(Boolean);
  const notifyTypes = new Set(rawTypes.length ? rawTypes : ["checkpoint"]);
  const clickUrl = String(env.MONITOR_PUBLIC_URL || defaultClickUrl || "").trim();

  return {
    enabled: Boolean(topic),
    topic,
    baseUrl,
    token,
    notifyTypes,
    clickUrl,
  };
}

export function extractWorkerIssues(machineId, status) {
  const byKey = new Map();
  const alerts = Array.isArray(status?.active_alerts) ? status.active_alerts : [];

  for (const a of alerts) {
    if (!a || a.resolved) continue;
    const workerId = Number(a.worker_id || 0);
    if (!workerId) continue;
    const kind = classifyAlertKind(a.alert_type);
    const key = `${machineId}:w:${workerId}:${kind}`;
    byKey.set(key, {
      key,
      kind,
      workerId,
      batchId: Number(a.batch_id || 0),
      igUsername: String(a.ig_username || "").trim(),
      alertType: String(a.alert_type || KIND_LABELS[kind] || kind).trim(),
      message: String(a.message || "").trim(),
      timestamp: String(a.timestamp || "").trim(),
    });
  }

  const workers = Array.isArray(status?.workers) ? status.workers : [];
  for (const w of workers) {
    if (!w || w.disabled) continue;
    const st = String(w.status || "").trim().toLowerCase();
    if (!KIND_LABELS[st]) continue;
    const workerId = Number(w.id || 0);
    if (!workerId) continue;
    const key = `${machineId}:w:${workerId}:${st}`;
    if (byKey.has(key)) continue;
    byKey.set(key, {
      key,
      kind: st,
      workerId,
      batchId: Number(w.batch_id || 0),
      igUsername: String(w.ig_username || "").trim(),
      alertType: KIND_LABELS[st],
      message: w.last_task_url ? `Last URL: ${w.last_task_url}` : "",
      timestamp: String(status?.server_time || w.last_active || "").trim(),
    });
  }

  return Array.from(byKey.values());
}

export function diffAlertKeys(previousKeys, activeIssues, notifyTypes) {
  const prev = previousKeys instanceof Set ? previousKeys : new Set(previousKeys || []);
  const matching = activeIssues.filter(
    (issue) => notifyTypes.has("all") || notifyTypes.has(issue.kind)
  );
  const toNotify = matching.filter((issue) => !prev.has(issue.key));
  const nextActiveKeys = matching.map((issue) => issue.key);
  return { toNotify, nextActiveKeys };
}

function sanitizeHeaderValue(value) {
  return String(value || "")
    .replace(/[\r\n]+/g, " ")
    .replace(/[^\x20-\x7E]/g, "")
    .trim();
}

export function buildNtfyEndpoint(cfg) {
  if (/^https?:\/\//i.test(cfg.topic)) {
    return cfg.topic;
  }
  return `${cfg.baseUrl}/${encodeURIComponent(cfg.topic)}`;
}

export function formatNtfyMessage(cfg, machineId, machineLabel, issue) {
  const kindLabel = KIND_LABELS[issue.kind] || issue.kind;
  const label = machineLabel || machineId;
  const userPart = issue.igUsername ? ` (@${issue.igUsername})` : "";
  const batchPart = issue.batchId ? `Batch #${issue.batchId} - ` : "";
  const title = sanitizeHeaderValue(`[${label}] ${kindLabel} Worker #${issue.workerId}`);

  const lines = [
    `Laptop: ${label} (${machineId})`,
    `${batchPart}Worker #${issue.workerId}${userPart}`,
    `Status: ${issue.alertType || kindLabel}`,
  ];
  if (issue.message) {
    lines.push(`Detail: ${issue.message}`);
  }
  if (issue.timestamp) {
    lines.push(`Waktu: ${issue.timestamp}`);
  }

  const headers = {
    "Content-Type": "text/plain; charset=utf-8",
    Title: title,
    Priority: issue.kind === "suspended" ? "urgent" : "high",
    Tags: issue.kind === "suspended" ? "octagonal_sign" : "warning",
  };
  if (cfg.token) {
    headers.Authorization = `Bearer ${cfg.token}`;
  }
  if (cfg.clickUrl) {
    const safeClick = sanitizeHeaderValue(cfg.clickUrl);
    if (safeClick) {
      headers.Click = safeClick;
    }
  }

  return {
    endpoint: buildNtfyEndpoint(cfg),
    headers,
    body: lines.join("\n"),
  };
}

export async function sendNtfyNotifications(cfg, machineId, machineLabel, issues, fetchImpl = fetch) {
  if (!cfg?.enabled || !issues?.length) {
    return [];
  }

  const tasks = issues.map(async (issue) => {
    const msg = formatNtfyMessage(cfg, machineId, machineLabel, issue);
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), 4000);
    try {
      const resp = await fetchImpl(msg.endpoint, {
        method: "POST",
        headers: msg.headers,
        body: msg.body,
        signal: controller.signal,
      });
      if (!resp.ok) {
        const text = await resp.text().catch(() => "");
        console.error(`[ntfy] HTTP ${resp.status} for ${issue.key}: ${text}`);
        return { key: issue.key, ok: false, status: resp.status, error: text || `HTTP ${resp.status}` };
      }
      return { key: issue.key, ok: true, status: resp.status, error: null };
    } catch (err) {
      const errMsg = err?.message || String(err);
      console.error(`[ntfy] push failed for ${issue.key}:`, errMsg);
      return { key: issue.key, ok: false, status: 0, error: errMsg };
    } finally {
      clearTimeout(timer);
    }
  });

  return Promise.allSettled(tasks);
}
