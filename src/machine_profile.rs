use anyhow::{bail, Context, Result};
use base64::Engine;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const DEFAULT_PROXY_CONFIG_PATH: &str = "logs/batch_proxies.json";

static PROXY_CONFIG_PATH: OnceLock<Mutex<PathBuf>> = OnceLock::new();
static PROXY_BRIDGES: OnceLock<tokio::sync::Mutex<HashMap<String, u16>>> = OnceLock::new();

pub fn set_proxy_config_path(path: impl Into<PathBuf>) {
    let lock = PROXY_CONFIG_PATH.get_or_init(|| Mutex::new(PathBuf::from(DEFAULT_PROXY_CONFIG_PATH)));
    if let Ok(mut guard) = lock.lock() {
        *guard = path.into();
    }
}

pub fn get_proxy_config_path() -> PathBuf {
    let lock = PROXY_CONFIG_PATH.get_or_init(|| Mutex::new(PathBuf::from(DEFAULT_PROXY_CONFIG_PATH)));
    lock.lock()
        .map(|g| g.clone())
        .unwrap_or_else(|_| PathBuf::from(DEFAULT_PROXY_CONFIG_PATH))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ProxyEntry {
    Simple(String),
    Detailed {
        #[serde(default)]
        proxy: Option<String>,
        #[serde(default)]
        timezone: Option<String>,
        #[serde(default)]
        locale: Option<String>,
        #[serde(default)]
        machine_group: Option<usize>,
    },
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct BatchProxyConfig {
    #[serde(default)]
    pub default: Option<ProxyEntry>,
    #[serde(default)]
    pub batches: HashMap<String, ProxyEntry>,
    #[serde(default)]
    pub workers: HashMap<String, ProxyEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxySpec {
    pub raw: String,
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl ProxySpec {
    pub fn has_auth(&self) -> bool {
        self.username.is_some()
    }

    pub fn masked_display(&self) -> String {
        if self.has_auth() {
            format!("{}://***@{}:{}", self.scheme, self.host, self.port)
        } else {
            format!("{}://{}:{}", self.scheme, self.host, self.port)
        }
    }
}

#[derive(Debug, Clone)]
pub struct MachineIdentity {
    pub machine_id: usize,
    pub user_agent: &'static str,
    pub cores: usize,
    pub memory_gb: usize,
    pub screen_width: usize,
    pub screen_height: usize,
    pub webgl_vendor: &'static str,
    pub webgl_renderer: &'static str,
    pub noise_seed: u8,
    pub timezone: Option<String>,
    pub locale: Option<String>,
}

#[derive(Debug, Clone)]
pub struct WorkerEnvironment {
    pub machine: MachineIdentity,
    pub proxy: Option<ProxySpec>,
}

struct MachinePreset {
    user_agent: &'static str,
    cores: usize,
    memory_gb: usize,
    screen_width: usize,
    screen_height: usize,
    webgl_vendor: &'static str,
    webgl_renderer: &'static str,
}

const MACHINE_PRESETS: &[MachinePreset] = &[
    MachinePreset {
        user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        cores: 8,
        memory_gb: 16,
        screen_width: 1920,
        screen_height: 1080,
        webgl_vendor: "Google Inc. (NVIDIA)",
        webgl_renderer: "ANGLE (NVIDIA, NVIDIA GeForce RTX 3060 (0x00002504) Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
    MachinePreset {
        user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36",
        cores: 4,
        memory_gb: 8,
        screen_width: 1366,
        screen_height: 768,
        webgl_vendor: "Google Inc. (Intel)",
        webgl_renderer: "ANGLE (Intel, Intel(R) UHD Graphics 630 (0x00003E92) Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
    MachinePreset {
        user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/132.0.0.0 Safari/537.36",
        cores: 12,
        memory_gb: 16,
        screen_width: 2560,
        screen_height: 1440,
        webgl_vendor: "Google Inc. (NVIDIA)",
        webgl_renderer: "ANGLE (NVIDIA, NVIDIA GeForce GTX 1650 (0x00001F82) Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
    MachinePreset {
        user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/129.0.0.0 Safari/537.36",
        cores: 6,
        memory_gb: 8,
        screen_width: 1536,
        screen_height: 864,
        webgl_vendor: "Google Inc. (AMD)",
        webgl_renderer: "ANGLE (AMD, AMD Radeon(TM) Graphics (0x00001638) Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
    MachinePreset {
        user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        cores: 16,
        memory_gb: 16,
        screen_width: 1920,
        screen_height: 1080,
        webgl_vendor: "Google Inc. (NVIDIA)",
        webgl_renderer: "ANGLE (NVIDIA, NVIDIA GeForce RTX 4060 (0x00002882) Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
    MachinePreset {
        user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36",
        cores: 8,
        memory_gb: 8,
        screen_width: 1600,
        screen_height: 900,
        webgl_vendor: "Google Inc. (Intel)",
        webgl_renderer: "ANGLE (Intel, Intel(R) Iris(R) Xe Graphics (0x00009A49) Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
    MachinePreset {
        user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36",
        cores: 6,
        memory_gb: 16,
        screen_width: 1440,
        screen_height: 900,
        webgl_vendor: "Google Inc. (AMD)",
        webgl_renderer: "ANGLE (AMD, Radeon RX 580 Series (0x000067DF) Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
    MachinePreset {
        user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/132.0.0.0 Safari/537.36",
        cores: 12,
        memory_gb: 8,
        screen_width: 1920,
        screen_height: 1080,
        webgl_vendor: "Google Inc. (Intel)",
        webgl_renderer: "ANGLE (Intel, Intel(R) UHD Graphics 770 (0x00004680) Direct3D11 vs_5_0 ps_5_0, D3D11)",
    },
];

pub fn build_machine_identity(
    machine_id: usize,
    timezone: Option<String>,
    locale: Option<String>,
) -> MachineIdentity {
    let idx = machine_id.saturating_sub(1) % MACHINE_PRESETS.len();
    let p = &MACHINE_PRESETS[idx];
    let seed = ((machine_id.wrapping_mul(37) % 120) + 3) as u8;
    MachineIdentity {
        machine_id,
        user_agent: p.user_agent,
        cores: p.cores,
        memory_gb: p.memory_gb,
        screen_width: p.screen_width,
        screen_height: p.screen_height,
        webgl_vendor: p.webgl_vendor,
        webgl_renderer: p.webgl_renderer,
        noise_seed: seed,
        timezone,
        locale,
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

pub fn parse_proxy_spec(raw: &str) -> Result<Option<ProxySpec>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("direct") || trimmed.eq_ignore_ascii_case("none") {
        return Ok(None);
    }

    let (scheme, rest) = if let Some((s, r)) = trimmed.split_once("://") {
        (s.to_ascii_lowercase(), r)
    } else {
        ("http".to_string(), trimmed)
    };

    if !matches!(scheme.as_str(), "http" | "https" | "socks5") {
        bail!("Skema proxy tidak didukung: '{scheme}' (gunakan http, https, atau socks5)");
    }

    let authority = rest.trim_end_matches('/');
    let (auth_part, host_port) = match authority.rsplit_once('@') {
        Some((a, hp)) => (Some(a), hp),
        None => (None, authority),
    };

    let (username, password) = if let Some(auth) = auth_part {
        let (u, p) = auth.split_once(':').unwrap_or((auth, ""));
        (Some(percent_decode(u)), Some(percent_decode(p)))
    } else {
        (None, None)
    };

    let (host, port_str) = host_port
        .rsplit_once(':')
        .with_context(|| format!("Proxy harus menyertakan port (contoh host:port): '{trimmed}'"))?;
    let host = host.trim_matches(|c| c == '[' || c == ']').trim().to_string();
    let port: u16 = port_str
        .trim()
        .parse()
        .with_context(|| format!("Port proxy tidak valid: '{port_str}'"))?;

    if host.is_empty() {
        bail!("Host proxy kosong: '{trimmed}'");
    }

    Ok(Some(ProxySpec {
        raw: trimmed.to_string(),
        scheme,
        host,
        port,
        username,
        password,
    }))
}

pub fn load_proxy_config_from(path: &Path) -> BatchProxyConfig {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return BatchProxyConfig::default();
    };
    serde_json::from_str::<BatchProxyConfig>(&raw).unwrap_or_default()
}

pub fn resolve_worker_environment_with_config(
    cfg: &BatchProxyConfig,
    worker_id: usize,
    batch_id: usize,
) -> Result<WorkerEnvironment> {
    let worker_key = worker_id.to_string();
    let batch_key = batch_id.to_string();

    let mut proxy_raw: Option<String> = None;
    let mut timezone: Option<String> = None;
    let mut locale: Option<String> = None;
    let mut machine_group: Option<usize> = None;

    let mut apply_entry = |entry: &ProxyEntry| match entry {
        ProxyEntry::Simple(s) => {
            proxy_raw = Some(s.clone());
        }
        ProxyEntry::Detailed {
            proxy,
            timezone: tz,
            locale: loc,
            machine_group: mg,
        } => {
            if let Some(p) = proxy {
                proxy_raw = Some(p.clone());
            }
            if let Some(t) = tz {
                timezone = Some(t.clone());
            }
            if let Some(l) = loc {
                locale = Some(l.clone());
            }
            if let Some(g) = mg {
                machine_group = Some(*g);
            }
        }
    };

    if let Some(def) = &cfg.default {
        apply_entry(def);
    }
    if let Some(b_entry) = cfg.batches.get(&batch_key) {
        apply_entry(b_entry);
    }
    if let Some(w_entry) = cfg.workers.get(&worker_key) {
        apply_entry(w_entry);
    }

    let proxy = match proxy_raw {
        Some(ref r) => parse_proxy_spec(r)?,
        None => None,
    };

    let machine_id = machine_group.unwrap_or(batch_id).max(1);
    let machine = build_machine_identity(machine_id, timezone, locale);
    Ok(WorkerEnvironment { machine, proxy })
}

pub fn resolve_worker_environment(worker_id: usize, batch_id: usize) -> Result<WorkerEnvironment> {
    let path = get_proxy_config_path();
    let cfg = load_proxy_config_from(&path);
    resolve_worker_environment_with_config(&cfg, worker_id, batch_id)
}

/// Returns a Chrome-compatible `--proxy-server=...` value.
/// For authenticated `http://user:pass@host:port` or `socks5://user:pass@host:port`,
/// spawns a persistent local HTTP forwarder on `127.0.0.1` so Chrome never pops an auth dialog.
pub async fn prepare_chrome_proxy_server(spec: &ProxySpec) -> Result<String> {
    if !spec.has_auth() {
        return Ok(format!("{}://{}:{}", spec.scheme, spec.host, spec.port));
    }

    let map = PROXY_BRIDGES.get_or_init(|| tokio::sync::Mutex::new(HashMap::new()));
    let mut guard = map.lock().await;
    if let Some(&local_port) = guard.get(&spec.raw) {
        return Ok(format!("http://127.0.0.1:{local_port}"));
    }

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .context("Gagal membuka port lokal untuk bridge proxy")?;
    let local_port = listener.local_addr()?.port();
    let spec_clone = spec.clone();

    tokio::spawn(async move {
        loop {
            let Ok((client, _)) = listener.accept().await else {
                break;
            };
            let upstream = spec_clone.clone();
            tokio::spawn(async move {
                let _ = handle_proxy_connection(client, upstream).await;
            });
        }
    });

    guard.insert(spec.raw.clone(), local_port);
    Ok(format!("http://127.0.0.1:{local_port}"))
}

async fn read_http_header(stream: &mut TcpStream) -> Result<(Vec<u8>, Vec<u8>)> {
    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 1024];
    loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            bail!("Koneksi client proxy ditutup sebelum header lengkap");
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let split_at = pos + 4;
            let rest = buf.split_off(split_at);
            return Ok((buf, rest));
        }
        if buf.len() > 65536 {
            bail!("Header HTTP proxy terlalu besar");
        }
    }
}

async fn handle_proxy_connection(mut client: TcpStream, upstream: ProxySpec) -> Result<()> {
    let (header_bytes, leftover) = read_http_header(&mut client).await?;
    let header_str = String::from_utf8_lossy(&header_bytes);

    if upstream.scheme == "socks5" {
        return relay_http_connect_to_socks5(client, &header_str, &leftover, &upstream).await;
    }

    let creds = format!(
        "{}:{}",
        upstream.username.as_deref().unwrap_or(""),
        upstream.password.as_deref().unwrap_or("")
    );
    let encoded = base64::engine::general_purpose::STANDARD.encode(creds.as_bytes());

    let mut lines = header_str.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut out = format!("{request_line}\r\n");
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("proxy-authorization:") || lower.starts_with("proxy-connection:") {
            continue;
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    out.push_str(&format!("Proxy-Authorization: Basic {encoded}\r\n"));
    out.push_str("Proxy-Connection: keep-alive\r\n\r\n");

    let addr = format!("{}:{}", upstream.host, upstream.port);
    let mut up = TcpStream::connect(&addr)
        .await
        .with_context(|| format!("Gagal konek ke upstream proxy {addr}"))?;
    up.write_all(out.as_bytes()).await?;
    if !leftover.is_empty() {
        up.write_all(&leftover).await?;
    }

    let _ = tokio::io::copy_bidirectional(&mut client, &mut up).await;
    Ok(())
}

async fn relay_http_connect_to_socks5(
    mut client: TcpStream,
    header_str: &str,
    leftover: &[u8],
    upstream: &ProxySpec,
) -> Result<()> {
    let first_line = header_str.lines().next().unwrap_or_default();
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or_default();

    if !method.eq_ignore_ascii_case("CONNECT") {
        let _ = client
            .write_all(b"HTTP/1.1 405 Method Not Allowed\r\nConnection: close\r\n\r\n")
            .await;
        bail!("SOCKS5 bridge hanya mendukung HTTPS CONNECT");
    }

    let (target_host, target_port_str) = target
        .rsplit_once(':')
        .context("Target CONNECT tidak menyertakan port")?;
    let target_port: u16 = target_port_str.parse().unwrap_or(443);

    let addr = format!("{}:{}", upstream.host, upstream.port);
    let mut up = TcpStream::connect(&addr)
        .await
        .with_context(|| format!("Gagal konek ke SOCKS5 proxy {addr}"))?;

    if upstream.has_auth() {
        up.write_all(&[0x05, 0x02, 0x00, 0x02]).await?;
    } else {
        up.write_all(&[0x05, 0x01, 0x00]).await?;
    }

    let mut greeting_reply = [0u8; 2];
    up.read_exact(&mut greeting_reply).await?;
    if greeting_reply[0] != 0x05 {
        bail!("Respon SOCKS5 tidak valid");
    }

    if greeting_reply[1] == 0x02 {
        let u = upstream.username.as_deref().unwrap_or("").as_bytes();
        let p = upstream.password.as_deref().unwrap_or("").as_bytes();
        if u.len() > 255 || p.len() > 255 {
            bail!("Username/password SOCKS5 terlalu panjang");
        }
        let mut auth_req = Vec::with_capacity(3 + u.len() + p.len());
        auth_req.push(0x01);
        auth_req.push(u.len() as u8);
        auth_req.extend_from_slice(u);
        auth_req.push(p.len() as u8);
        auth_req.extend_from_slice(p);
        up.write_all(&auth_req).await?;

        let mut auth_rep = [0u8; 2];
        up.read_exact(&mut auth_rep).await?;
        if auth_rep[1] != 0x00 {
            let _ = client
                .write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nConnection: close\r\n\r\n")
                .await;
            bail!("Autentikasi SOCKS5 gagal");
        }
    } else if greeting_reply[1] != 0x00 {
        bail!("Metode autentikasi SOCKS5 ditolak");
    }

    let host_bytes = target_host.as_bytes();
    if host_bytes.len() > 255 {
        bail!("Nama host terlalu panjang untuk SOCKS5");
    }
    let mut req = Vec::with_capacity(7 + host_bytes.len());
    req.extend_from_slice(&[0x05, 0x01, 0x00, 0x03, host_bytes.len() as u8]);
    req.extend_from_slice(host_bytes);
    req.extend_from_slice(&target_port.to_be_bytes());
    up.write_all(&req).await?;

    let mut head = [0u8; 4];
    up.read_exact(&mut head).await?;
    if head[1] != 0x00 {
        let _ = client
            .write_all(b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n")
            .await;
        bail!("SOCKS5 CONNECT gagal dengan kode {}", head[1]);
    }
    match head[3] {
        0x01 => {
            let mut skip = [0u8; 6];
            up.read_exact(&mut skip).await?;
        }
        0x03 => {
            let mut len = [0u8; 1];
            up.read_exact(&mut len).await?;
            let mut skip = vec![0u8; len[0] as usize + 2];
            up.read_exact(&mut skip).await?;
        }
        0x04 => {
            let mut skip = [0u8; 18];
            up.read_exact(&mut skip).await?;
        }
        _ => {}
    }

    client
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await?;
    if !leftover.is_empty() {
        up.write_all(leftover).await?;
    }
    let _ = tokio::io::copy_bidirectional(&mut client, &mut up).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_proxy_spec_handles_direct_and_auth() {
        assert_eq!(parse_proxy_spec("direct").unwrap(), None);
        assert_eq!(parse_proxy_spec("").unwrap(), None);

        let no_auth = parse_proxy_spec("socks5://127.0.0.1:10808").unwrap().unwrap();
        assert_eq!(no_auth.scheme, "socks5");
        assert_eq!(no_auth.host, "127.0.0.1");
        assert_eq!(no_auth.port, 10808);
        assert!(!no_auth.has_auth());
        assert_eq!(no_auth.masked_display(), "socks5://127.0.0.1:10808");

        let with_auth = parse_proxy_spec("http://myuser:p%40ss@10.20.30.40:8080")
            .unwrap()
            .unwrap();
        assert_eq!(with_auth.scheme, "http");
        assert_eq!(with_auth.username.as_deref(), Some("myuser"));
        assert_eq!(with_auth.password.as_deref(), Some("p@ss"));
        assert_eq!(with_auth.masked_display(), "http://***@10.20.30.40:8080");
    }

    #[test]
    fn resolve_worker_environment_prefers_worker_over_batch_and_separates_machines() {
        let mut cfg = BatchProxyConfig::default();
        cfg.batches.insert(
            "1".into(),
            ProxyEntry::Detailed {
                proxy: Some("http://u1:p1@1.1.1.1:8000".into()),
                timezone: Some("Asia/Jakarta".into()),
                locale: Some("id-ID".into()),
                machine_group: Some(1),
            },
        );
        cfg.batches.insert(
            "5".into(),
            ProxyEntry::Detailed {
                proxy: Some("socks5://2.2.2.2:1080".into()),
                timezone: Some("Asia/Singapore".into()),
                locale: Some("en-US".into()),
                machine_group: Some(2),
            },
        );
        cfg.workers
            .insert("10".into(), ProxyEntry::Simple("http://9.9.9.9:3128".into()));

        let env_b1 = resolve_worker_environment_with_config(&cfg, 1, 1).unwrap();
        let env_b5_w9 = resolve_worker_environment_with_config(&cfg, 9, 5).unwrap();
        let env_b5_w10 = resolve_worker_environment_with_config(&cfg, 10, 5).unwrap();

        assert_eq!(env_b1.machine.machine_id, 1);
        assert_eq!(env_b5_w9.machine.machine_id, 2);
        assert_ne!(env_b1.machine.webgl_renderer, env_b5_w9.machine.webgl_renderer);
        assert_ne!(env_b1.machine.noise_seed, env_b5_w9.machine.noise_seed);
        assert_eq!(env_b1.machine.timezone.as_deref(), Some("Asia/Jakarta"));
        assert_eq!(env_b5_w9.proxy.as_ref().unwrap().host, "2.2.2.2");
        assert_eq!(env_b5_w10.proxy.as_ref().unwrap().host, "9.9.9.9");
    }
}
