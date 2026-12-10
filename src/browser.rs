use crate::cdp::CdpClient;
use anyhow::{Context, Result};
use serde_json::Value;
use std::time::Duration;

pub const IG_VIDEO_BLOCK_PATTERNS: &[&str] = &["*.mp4*", "*.m4s*", "*.m4v*", "*.webm*"];

pub struct Browser {
    pub cdp: CdpClient,
}

impl Browser {
    pub async fn fetch_targets(endpoint: &str) -> Result<(String, Vec<Value>)> {
        let base = endpoint.trim_end_matches('/');
        let candidates = [
            base.to_string(),
            base.replace("127.0.0.1", "[::1]"),
            base.replace("127.0.0.1", "localhost"),
            base.replace("[::1]", "127.0.0.1"),
        ];

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()?;

        for c_base in candidates {
            let url = format!("{c_base}/json/list");
            if let Ok(res) = client.get(&url).send().await {
                if let Ok(targets) = res.json::<Vec<Value>>().await {
                    return Ok((c_base, targets));
                }
            }
        }

        anyhow::bail!("Cannot reach debugging endpoint at {endpoint} (tried 127.0.0.1 and [::1]). Start Chrome/Brave with remote debugging enabled.");
    }

    pub async fn connect(endpoint: &str, target_filter: Option<&str>) -> Result<Self> {
        let (_base, targets) = Self::fetch_targets(endpoint).await?;

        let target = targets.iter().find(|target| {
            target.get("type").and_then(Value::as_str) == Some("page")
                && target_filter.map_or(true, |filter| {
                    target.get("url").and_then(Value::as_str).unwrap_or_default().contains(filter)
                })
        }).context("No matching browser tab found. Open a tab or change --target.")?;

        let ws = target.get("webSocketDebuggerUrl")
            .and_then(Value::as_str)
            .context("Target has no WebSocket debugger URL")?;

        let cdp = CdpClient::connect(ws).await?;
        cdp.command("Page.enable", serde_json::json!({})).await?;
        cdp.command("Runtime.enable", serde_json::json!({})).await?;
        let _ = cdp.command("Network.enable", serde_json::json!({})).await;
        Ok(Self { cdp })
    }

    pub async fn connect_for_worker(endpoint: &str, target_filter: Option<&str>, worker_id: usize) -> Result<Self> {
        let browser = Self::connect(endpoint, target_filter).await?;
        browser.cdp.set_worker_id(worker_id);
        Ok(browser)
    }

    pub async fn block_video_urls(&self) -> Result<()> {
        self.cdp
            .command(
                "Network.setBlockedURLs",
                serde_json::json!({ "urls": IG_VIDEO_BLOCK_PATTERNS }),
            )
            .await?;
        Ok(())
    }

    pub async fn evaluate(&self, expression: &str) -> Result<Value> {
        self.cdp.evaluate(expression).await
    }

    pub async fn navigate(&self, url: &str) -> Result<()> {
        self.cdp.command("Page.navigate", serde_json::json!({ "url": url })).await?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let state = self.evaluate("document.readyState").await?;
            if matches!(state.as_str(), Some("interactive" | "complete")) {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                anyhow::bail!("Navigation timed out");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    pub async fn screenshot(&self, path: &str) -> Result<()> {
        let response = self.cdp.command(
            "Page.captureScreenshot",
            serde_json::json!({ "format": "png", "captureBeyondViewport": false }),
        ).await?;
        let encoded = response.get("data").and_then(Value::as_str)
            .context("Screenshot response has no data")?;
        let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, encoded)?;
        tokio::fs::write(path, bytes).await?;
        Ok(())
    }

    pub async fn bring_to_front(&self) -> Result<()> {
        self.cdp.command("Page.bringToFront", serde_json::json!({})).await?;
        Ok(())
    }

    pub async fn reload(&self) -> Result<()> {
        let _ = self.cdp.command("Page.reload", serde_json::json!({})).await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        tokio::time::sleep(Duration::from_millis(500)).await;
        loop {
            if let Ok(state) = self.evaluate("document.readyState").await {
                if matches!(state.as_str(), Some("interactive" | "complete")) {
                    return Ok(());
                }
            }
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        Ok(())
    }

    pub async fn ensure_tab(endpoint: &str, target_filter: &str, default_url: &str) -> Result<Self> {
        Self::ensure_tab_for_worker(endpoint, target_filter, default_url, 0).await
    }

    pub async fn ensure_tab_for_worker(
        endpoint: &str,
        target_filter: &str,
        default_url: &str,
        worker_id: usize,
    ) -> Result<Self> {
        if let Ok(browser) = Self::connect_for_worker(endpoint, Some(target_filter), worker_id).await {
            return Ok(browser);
        }

        let (base, _) = Self::fetch_targets(endpoint).await?;
        let new_tab_url = format!("{}/json/new?{}", base.trim_end_matches('/'), default_url);
        let _ = reqwest::Client::new().put(&new_tab_url).send().await;

        // Beri waktu browser memuat URL (polling retry hingga 10 detik)
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(600)).await;
            if let Ok(browser) = Self::connect_for_worker(endpoint, Some(target_filter), worker_id).await {
                return Ok(browser);
            }
        }

        Self::connect_for_worker(endpoint, Some(target_filter), worker_id).await
    }
}

#[cfg(test)]
mod tests {
    use super::IG_VIDEO_BLOCK_PATTERNS;

    #[test]
    fn ig_video_block_patterns_cover_common_streaming_containers() {
        assert!(IG_VIDEO_BLOCK_PATTERNS.contains(&"*.mp4*"));
        assert!(IG_VIDEO_BLOCK_PATTERNS.contains(&"*.m4s*"));
        assert!(IG_VIDEO_BLOCK_PATTERNS.contains(&"*.webm*"));
    }
}
