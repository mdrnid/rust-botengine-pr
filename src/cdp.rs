use anyhow::{bail, Context, Result};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex as StdMutex, OnceLock,
    },
    time::Duration,
};
use tokio::{
    net::TcpStream,
    sync::{oneshot, Mutex},
};
use tokio_tungstenite::{
    connect_async,
    tungstenite::Message,
    MaybeTlsStream, WebSocketStream,
};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DomainBucket {
    Instagram,
    PrSocial,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResourceBucket {
    Media,
    Image,
    Other,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrafficSummary {
    pub total_bytes: u64,
    pub ig_bytes: u64,
    pub pr_bytes: u64,
    pub media_bytes: u64,
    pub image_bytes: u64,
    pub other_bytes: u64,
}

#[derive(Debug, Clone, Default)]
pub struct TrafficSnapshot {
    pub summary: TrafficSummary,
    pub by_worker: HashMap<usize, u64>,
}

struct GlobalTraffic {
    total_bytes: AtomicU64,
    ig_bytes: AtomicU64,
    pr_bytes: AtomicU64,
    media_bytes: AtomicU64,
    image_bytes: AtomicU64,
    other_bytes: AtomicU64,
    by_worker: StdMutex<HashMap<usize, u64>>,
}

static TRAFFIC: OnceLock<GlobalTraffic> = OnceLock::new();

fn global_traffic() -> &'static GlobalTraffic {
    TRAFFIC.get_or_init(|| GlobalTraffic {
        total_bytes: AtomicU64::new(0),
        ig_bytes: AtomicU64::new(0),
        pr_bytes: AtomicU64::new(0),
        media_bytes: AtomicU64::new(0),
        image_bytes: AtomicU64::new(0),
        other_bytes: AtomicU64::new(0),
        by_worker: StdMutex::new(HashMap::new()),
    })
}

fn classify_network_response(url: &str, resource_type: &str) -> (DomainBucket, ResourceBucket) {
    let lower_url = url.to_ascii_lowercase();
    let domain = if lower_url.contains("instagram.com")
        || lower_url.contains("cdninstagram.com")
        || lower_url.contains("fbcdn.net")
    {
        DomainBucket::Instagram
    } else if lower_url.contains("pr.social") {
        DomainBucket::PrSocial
    } else {
        DomainBucket::Other
    };

    let resource = if resource_type.eq_ignore_ascii_case("Media")
        || lower_url.contains(".mp4")
        || lower_url.contains(".m4s")
        || lower_url.contains(".webm")
    {
        ResourceBucket::Media
    } else if resource_type.eq_ignore_ascii_case("Image") {
        ResourceBucket::Image
    } else {
        ResourceBucket::Other
    };

    (domain, resource)
}

fn record_traffic_bytes(worker_id: usize, domain: DomainBucket, resource: ResourceBucket, bytes: u64) {
    if bytes == 0 {
        return;
    }
    let t = global_traffic();
    t.total_bytes.fetch_add(bytes, Ordering::Relaxed);
    match domain {
        DomainBucket::Instagram => {
            t.ig_bytes.fetch_add(bytes, Ordering::Relaxed);
        }
        DomainBucket::PrSocial => {
            t.pr_bytes.fetch_add(bytes, Ordering::Relaxed);
        }
        DomainBucket::Other => {}
    }
    match resource {
        ResourceBucket::Media => {
            t.media_bytes.fetch_add(bytes, Ordering::Relaxed);
        }
        ResourceBucket::Image => {
            t.image_bytes.fetch_add(bytes, Ordering::Relaxed);
        }
        ResourceBucket::Other => {
            t.other_bytes.fetch_add(bytes, Ordering::Relaxed);
        }
    }
    if worker_id > 0 {
        if let Ok(mut map) = t.by_worker.lock() {
            *map.entry(worker_id).or_insert(0) += bytes;
        }
    }
}

pub fn traffic_snapshot() -> TrafficSnapshot {
    let t = global_traffic();
    let by_worker = t
        .by_worker
        .lock()
        .map(|m| m.clone())
        .unwrap_or_default();
    TrafficSnapshot {
        summary: TrafficSummary {
            total_bytes: t.total_bytes.load(Ordering::Relaxed),
            ig_bytes: t.ig_bytes.load(Ordering::Relaxed),
            pr_bytes: t.pr_bytes.load(Ordering::Relaxed),
            media_bytes: t.media_bytes.load(Ordering::Relaxed),
            image_bytes: t.image_bytes.load(Ordering::Relaxed),
            other_bytes: t.other_bytes.load(Ordering::Relaxed),
        },
        by_worker,
    }
}

pub fn worker_traffic_bytes(worker_id: usize) -> u64 {
    global_traffic()
        .by_worker
        .lock()
        .ok()
        .and_then(|m| m.get(&worker_id).copied())
        .unwrap_or(0)
}

pub fn format_bytes(bytes: u64) -> String {
    if bytes >= 1_073_741_824 {
        format!("{:.2} GB", bytes as f64 / 1_073_741_824.0)
    } else if bytes >= 1_048_576 {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
    } else if bytes >= 1024 {
        format!("{} KB", bytes / 1024)
    } else {
        format!("{bytes} B")
    }
}

#[derive(Clone)]
pub struct CdpClient {
    writer: Arc<Mutex<futures_util::stream::SplitSink<Ws, Message>>>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>,
    next_id: Arc<AtomicU64>,
    worker_id: Arc<AtomicUsize>,
}

impl CdpClient {
    pub async fn connect(ws_url: &str) -> Result<Self> {
        let (socket, _) = connect_async(ws_url).await.context("CDP WebSocket connection failed")?;
        let (writer, mut reader) = socket.split();

        let client = Self {
            writer: Arc::new(Mutex::new(writer)),
            pending: Arc::new(Mutex::new(HashMap::new())),
            next_id: Arc::new(AtomicU64::new(1)),
            worker_id: Arc::new(AtomicUsize::new(0)),
        };

        let pending = Arc::clone(&client.pending);
        let worker_id = Arc::clone(&client.worker_id);
        tokio::spawn(async move {
            let mut req_meta: HashMap<String, (bool, DomainBucket, ResourceBucket)> = HashMap::new();
            while let Some(message) = reader.next().await {
                let Ok(message) = message else { break };
                let Message::Text(text) = message else { continue };
                let Ok(value) = serde_json::from_str::<Value>(&text) else { continue };

                if let Some(id) = value.get("id").and_then(Value::as_u64) {
                    if let Some(tx) = pending.lock().await.remove(&id) {
                        let result = if let Some(error) = value.get("error") {
                            Err(error.to_string())
                        } else {
                            Ok(value.get("result").cloned().unwrap_or_else(|| json!({})))
                        };
                        let _ = tx.send(result);
                    }
                    continue;
                }

                let Some(method) = value.get("method").and_then(Value::as_str) else {
                    continue;
                };
                let Some(params) = value.get("params") else {
                    continue;
                };
                match method {
                    "Network.responseReceived" => {
                        let Some(req_id) = params.get("requestId").and_then(Value::as_str) else {
                            continue;
                        };
                        let resp = params.get("response");
                        let from_cache = resp
                            .and_then(|r| r.get("fromDiskCache").and_then(Value::as_bool))
                            .unwrap_or(false)
                            || resp
                                .and_then(|r| r.get("fromMemoryCache").and_then(Value::as_bool))
                                .unwrap_or(false);
                        let url = resp
                            .and_then(|r| r.get("url").and_then(Value::as_str))
                            .unwrap_or_default();
                        let rtype = params
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or("Other");
                        let (domain, resource) = classify_network_response(url, rtype);
                        if req_meta.len() > 512 {
                            req_meta.clear();
                        }
                        req_meta.insert(req_id.to_string(), (from_cache, domain, resource));
                    }
                    "Network.loadingFinished" => {
                        let Some(req_id) = params.get("requestId").and_then(Value::as_str) else {
                            continue;
                        };
                        let meta = req_meta.remove(req_id);
                        let bytes = params
                            .get("encodedDataLength")
                            .and_then(Value::as_f64)
                            .filter(|&v| v > 0.0)
                            .map(|v| v.round() as u64)
                            .unwrap_or(0);
                        if bytes > 0 {
                            let (from_cache, domain, resource) =
                                meta.unwrap_or((false, DomainBucket::Other, ResourceBucket::Other));
                            if !from_cache {
                                record_traffic_bytes(
                                    worker_id.load(Ordering::Relaxed),
                                    domain,
                                    resource,
                                    bytes,
                                );
                            }
                        }
                    }
                    "Network.loadingFailed" => {
                        if let Some(req_id) = params.get("requestId").and_then(Value::as_str) {
                            req_meta.remove(req_id);
                        }
                    }
                    _ => {}
                }
            }

            let mut pending = pending.lock().await;
            for (_, tx) in pending.drain() {
                let _ = tx.send(Err("CDP WebSocket closed".to_string()));
            }
        });

        Ok(client)
    }

    pub fn set_worker_id(&self, wid: usize) {
        self.worker_id.store(wid, Ordering::Relaxed);
    }

    pub async fn command(&self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);

        let payload = json!({ "id": id, "method": method, "params": params });
        if let Err(error) = self.writer.lock().await.send(Message::Text(payload.to_string().into())).await {
            self.pending.lock().await.remove(&id);
            return Err(error).context("Could not send CDP command");
        }

        let response = tokio::time::timeout(Duration::from_secs(25), rx)
            .await.context("CDP command timed out")?
            .context("CDP response channel closed")?;

        match response {
            Ok(value) => Ok(value),
            Err(error) => bail!("CDP {method} error: {error}"),
        }
    }

    pub async fn evaluate(&self, expression: &str) -> Result<Value> {
        let response = self.command(
            "Runtime.evaluate",
            json!({
                "expression": expression,
                "returnByValue": true,
                "awaitPromise": true
            }),
        ).await?;

        if let Some(exception) = response.get("exceptionDetails") {
            bail!("JavaScript exception: {exception}");
        }

        let remote = response.get("result").cloned().unwrap_or_else(|| json!({}));
        Ok(remote.get("value").cloned().unwrap_or(remote))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_network_response_separates_domains_and_media_types() {
        assert_eq!(
            classify_network_response("https://scontent.cdninstagram.com/v/t50/video.mp4", "XHR"),
            (DomainBucket::Instagram, ResourceBucket::Media)
        );
        assert_eq!(
            classify_network_response("https://scontent-sin6-1.cdninstagram.com/pic.jpg", "Image"),
            (DomainBucket::Instagram, ResourceBucket::Image)
        );
        assert_eq!(
            classify_network_response("https://www.pr.social/tasks", "Document"),
            (DomainBucket::PrSocial, ResourceBucket::Other)
        );
    }

    #[test]
    fn format_bytes_formats_kb_mb_and_gb() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2 KB");
        assert_eq!(format_bytes(15 * 1_048_576), "15.0 MB");
        assert_eq!(format_bytes(2 * 1_073_741_824), "2.00 GB");
    }
}
