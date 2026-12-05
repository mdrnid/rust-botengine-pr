import test from "node:test";
import assert from "node:assert/strict";
import {
  buildNtfyEndpoint,
  diffAlertKeys,
  extractWorkerIssues,
  formatNtfyMessage,
  readNtfyConfig,
  sendNtfyNotifications,
} from "./ntfy.mjs";

test("extractWorkerIssues merges active_alerts and checkpoint worker status without duplicates", () => {
  const status = {
    server_time: "11:45:00",
    active_alerts: [
      {
        id: "alert_2_100",
        worker_id: 2,
        batch_id: 1,
        ig_username: "akun_dua",
        alert_type: "Instagram Checkpoint",
        message: "Challenge required",
        timestamp: "2026-12-05 11:44:50",
        resolved: false,
      },
      {
        id: "alert_5_101",
        worker_id: 5,
        batch_id: 2,
        ig_username: "akun_lima",
        alert_type: "Account Suspended",
        message: "Suspended",
        timestamp: "2026-12-05 11:44:51",
        resolved: false,
      },
    ],
    workers: [
      { id: 2, batch_id: 1, ig_username: "akun_dua", status: "checkpoint" },
      { id: 3, batch_id: 1, ig_username: "akun_tiga", status: "checkpoint", last_task_url: "https://instagram.com/x" },
    ],
  };

  const issues = extractWorkerIssues("laptop-2", status);
  assert.equal(issues.length, 3);
  assert.deepEqual(
    issues.map((i) => i.key).sort(),
    ["laptop-2:w:2:checkpoint", "laptop-2:w:3:checkpoint", "laptop-2:w:5:suspended"]
  );
});

test("diffAlertKeys filters by notifyTypes, deduplicates active keys, and re-arms after resolve", () => {
  const cfg = readNtfyConfig({ NTFY_TOPIC: "secret-topic" }, "https://example.workers.dev");
  assert.equal(cfg.enabled, true);

  const issues = [
    { key: "laptop-2:w:2:checkpoint", kind: "checkpoint", workerId: 2 },
    { key: "laptop-2:w:5:suspended", kind: "suspended", workerId: 5 },
  ];

  const first = diffAlertKeys(new Set(), issues, cfg.notifyTypes);
  assert.equal(first.toNotify.length, 1);
  assert.equal(first.toNotify[0].key, "laptop-2:w:2:checkpoint");
  assert.deepEqual(first.nextActiveKeys, ["laptop-2:w:2:checkpoint"]);

  const second = diffAlertKeys(new Set(first.nextActiveKeys), issues, cfg.notifyTypes);
  assert.equal(second.toNotify.length, 0);

  const resolved = diffAlertKeys(new Set(first.nextActiveKeys), [], cfg.notifyTypes);
  assert.deepEqual(resolved.nextActiveKeys, []);

  const recurred = diffAlertKeys(new Set(resolved.nextActiveKeys), issues, cfg.notifyTypes);
  assert.equal(recurred.toNotify.length, 1);
});

test("formatNtfyMessage and sendNtfyNotifications post expected headers and body", async () => {
  const cfg = readNtfyConfig(
    {
      NTFY_TOPIC: "my-secret-topic",
      NTFY_TOKEN: "tk_123",
    },
    "https://pr-social-monitor.example.workers.dev"
  );
  assert.equal(buildNtfyEndpoint(cfg), "https://ntfy.sh/my-secret-topic");

  const calls = [];
  const fakeFetch = async (url, init) => {
    calls.push({ url, init });
    return { ok: true, status: 200, text: async () => "ok" };
  };

  const issue = {
    key: "laptop-2:w:3:checkpoint",
    kind: "checkpoint",
    workerId: 3,
    batchId: 1,
    igUsername: "ig_test",
    alertType: "Instagram Checkpoint",
    message: "https://www.instagram.com/challenge/",
    timestamp: "2026-12-05 11:45:00",
  };

  const formatted = formatNtfyMessage(cfg, "laptop-2", "Laptop 2", issue);
  assert.equal(formatted.headers.Title, "[Laptop 2] Checkpoint Worker #3");
  assert.equal(formatted.headers.Authorization, "Bearer tk_123");
  assert.equal(formatted.headers.Click, "https://pr-social-monitor.example.workers.dev");

  const results = await sendNtfyNotifications(cfg, "laptop-2", "Laptop 2", [issue], fakeFetch);
  assert.equal(results.length, 1);
  assert.equal(results[0].value.ok, true);
  assert.equal(calls.length, 1);
  assert.equal(calls[0].url, "https://ntfy.sh/my-secret-topic");
  assert.match(calls[0].init.body, /Worker #3 \(@ig_test\)/);
});
