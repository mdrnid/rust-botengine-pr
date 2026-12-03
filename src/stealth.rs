use crate::cdp::CdpClient;
use crate::machine_profile::{build_machine_identity, MachineIdentity};
use anyhow::Result;
use serde_json::json;

fn build_stealth_js(machine: &MachineIdentity) -> String {
    let langs_json = match machine.locale.as_deref() {
        Some(loc) if !loc.eq_ignore_ascii_case("en") && !loc.eq_ignore_ascii_case("en-us") => {
            let short = loc.split('-').next().unwrap_or(loc);
            let mut list = vec![loc.to_string()];
            if short != loc {
                list.push(short.to_string());
            }
            list.push("en-US".to_string());
            list.push("en".to_string());
            serde_json::to_string(&list).unwrap_or_else(|_| "['en-US','en']".into())
        }
        _ => "['en-US', 'en']".to_string(),
    };
    let vendor_json = serde_json::to_string(machine.webgl_vendor).unwrap_or_else(|_| "\"Google Inc. (NVIDIA)\"".into());
    let renderer_json = serde_json::to_string(machine.webgl_renderer).unwrap_or_else(|_| "\"ANGLE (NVIDIA)\"".into());
    let avail_h = machine.screen_height.saturating_sub(40);

    format!(
        r#"
(() => {{
    const MACHINE_CORES = {cores};
    const MACHINE_MEM = {mem};
    const MACHINE_SW = {sw};
    const MACHINE_SH = {sh};
    const MACHINE_AVAIL_H = {avail_h};
    const MACHINE_LANGS = {langs_json};
    const MACHINE_VENDOR = {vendor_json};
    const MACHINE_RENDERER = {renderer_json};
    const NOISE_SEED = {seed};

    // 1. Hide navigator.webdriver (primary CDP detection signal)
    Object.defineProperty(navigator, 'webdriver', {{
        get: () => false,
        configurable: true,
    }});

    // 2. Fix navigator.plugins (headless/CDP Chrome has 0 plugins)
    Object.defineProperty(navigator, 'plugins', {{
        get: () => {{
            const p = {{
                length: 5,
                item: (i) => ({{ name: 'Plugin ' + i }}),
                namedItem: () => null,
                refresh: () => {{}},
                [Symbol.iterator]: function*() {{
                    for (let i = 0; i < 5; i++) yield {{ name: 'Plugin ' + i }};
                }},
            }};
            return p;
        }},
        configurable: true,
    }});

    // 3. Fix navigator.mimeTypes
    Object.defineProperty(navigator, 'mimeTypes', {{
        get: () => ({{
            length: 4,
            item: (i) => ({{ type: 'application/pdf' }}),
            namedItem: () => null,
            [Symbol.iterator]: function*() {{
                for (let i = 0; i < 4; i++) yield {{ type: 'application/pdf' }};
            }},
        }}),
        configurable: true,
    }});

    // 4. Per-machine navigator hardware & languages
    Object.defineProperty(navigator, 'languages', {{
        get: () => MACHINE_LANGS,
        configurable: true,
    }});
    try {{
        Object.defineProperty(navigator, 'language', {{
            get: () => MACHINE_LANGS[0] || 'en-US',
            configurable: true,
        }});
    }} catch (_) {{}}
    try {{
        Object.defineProperty(navigator, 'hardwareConcurrency', {{
            get: () => MACHINE_CORES,
            configurable: true,
        }});
    }} catch (_) {{}}
    try {{
        Object.defineProperty(navigator, 'deviceMemory', {{
            get: () => MACHINE_MEM,
            configurable: true,
        }});
    }} catch (_) {{}}

    // 5. Per-machine screen dimensions
    try {{
        Object.defineProperty(screen, 'width', {{ get: () => MACHINE_SW, configurable: true }});
        Object.defineProperty(screen, 'height', {{ get: () => MACHINE_SH, configurable: true }});
        Object.defineProperty(screen, 'availWidth', {{ get: () => MACHINE_SW, configurable: true }});
        Object.defineProperty(screen, 'availHeight', {{ get: () => MACHINE_AVAIL_H, configurable: true }});
        Object.defineProperty(screen, 'colorDepth', {{ get: () => 24, configurable: true }});
        Object.defineProperty(screen, 'pixelDepth', {{ get: () => 24, configurable: true }});
    }} catch (_) {{}}

    // 6. Ensure chrome.runtime exists (undefined = CDP artifact)
    if (!window.chrome) window.chrome = {{}};
    if (!window.chrome.runtime) {{
        window.chrome.runtime = {{
            connect: function() {{}},
            sendMessage: function() {{}},
            onMessage: {{ addListener: function() {{}} }},
        }};
    }}

    // 7. Patch Permissions API (CDP breaks notifications query)
    const patchedFns = new Set();
    try {{
        const origQuery = window.Permissions && Permissions.prototype.query;
        if (origQuery) {{
            const q = function(parameters) {{
                if (parameters.name === 'notifications') {{
                    return Promise.resolve({{ state: Notification.permission }});
                }}
                return origQuery.call(this, parameters);
            }};
            Permissions.prototype.query = q;
            patchedFns.add(q);
        }}
    }} catch (_) {{}}

    // 8. Fix window.outerWidth/outerHeight (0 in some CDP modes)
    if (window.outerWidth === 0) {{
        Object.defineProperty(window, 'outerWidth', {{ get: () => window.innerWidth }});
    }}
    if (window.outerHeight === 0) {{
        Object.defineProperty(window, 'outerHeight', {{ get: () => window.innerHeight + 85 }});
    }}

    // 9. Remove CDP-specific error stack traces
    const origToString = Error.prototype.toString;
    const errToString = function() {{
        const s = origToString.call(this);
        return s.replace(/chrome-devtools:\/\/|devtools:\/\//g, '');
    }};
    Error.prototype.toString = errToString;
    patchedFns.add(errToString);

    // 10. Fix navigator.connection (missing in some CDP setups)
    if (!navigator.connection) {{
        Object.defineProperty(navigator, 'connection', {{
            get: () => ({{
                effectiveType: '4g',
                rtt: 50,
                downlink: 10,
                saveData: false,
            }}),
            configurable: true,
        }});
    }}

    // 11. Per-machine WebGL Vendor/Renderer spoofing
    try {{
        const patchWebGL = (Proto) => {{
            if (!Proto || !Proto.prototype || !Proto.prototype.getParameter) return;
            const origGetParam = Proto.prototype.getParameter;
            const wrapped = function(param) {{
                if (param === 37445) return MACHINE_VENDOR;
                if (param === 37446) return MACHINE_RENDERER;
                return origGetParam.apply(this, arguments);
            }};
            Proto.prototype.getParameter = wrapped;
            patchedFns.add(wrapped);
        }};
        patchWebGL(window.WebGLRenderingContext);
        patchWebGL(window.WebGL2RenderingContext);
    }} catch (_) {{}}

    // 12. Deterministic per-machine Canvas & AudioContext micro-noise
    try {{
        const origGetImageData = CanvasRenderingContext2D.prototype.getImageData;
        const wrappedGetImageData = function(sx, sy, sw, sh) {{
            const img = origGetImageData.apply(this, arguments);
            if (img && img.data && img.data.length >= 4) {{
                img.data[0] = (img.data[0] ^ (NOISE_SEED & 1)) & 255;
            }}
            return img;
        }};
        CanvasRenderingContext2D.prototype.getImageData = wrappedGetImageData;
        patchedFns.add(wrappedGetImageData);

        const origToDataURL = HTMLCanvasElement.prototype.toDataURL;
        const wrappedToDataURL = function() {{
            try {{
                if (this.width > 0 && this.height > 0 && this.width <= 512 && this.height <= 512) {{
                    const ctx = this.getContext('2d');
                    if (ctx) {{
                        const px = origGetImageData.call(ctx, 0, 0, 1, 1);
                        if (px && px.data && px.data[3] > 0) {{
                            px.data[0] = (px.data[0] ^ (NOISE_SEED & 1)) & 255;
                            ctx.putImageData(px, 0, 0);
                        }}
                    }}
                }}
            }} catch (_) {{}}
            return origToDataURL.apply(this, arguments);
        }};
        HTMLCanvasElement.prototype.toDataURL = wrappedToDataURL;
        patchedFns.add(wrappedToDataURL);
    }} catch (_) {{}}

    try {{
        if (window.AudioBuffer && AudioBuffer.prototype.getChannelData) {{
            const origGetChannelData = AudioBuffer.prototype.getChannelData;
            const wrappedAudio = function() {{
                const data = origGetChannelData.apply(this, arguments);
                if (data && data.length > 0 && !data.__prPatched) {{
                    data[0] = data[0] + (NOISE_SEED * 1e-7);
                    Object.defineProperty(data, '__prPatched', {{ value: true }});
                }}
                return data;
            }};
            AudioBuffer.prototype.getChannelData = wrappedAudio;
            patchedFns.add(wrappedAudio);
        }}
    }} catch (_) {{}}

    // Keep visibilityState active so occluded/background worker tabs behave like active tabs.
    try {{
        Object.defineProperty(document, 'hidden', {{ get: () => false, configurable: true }});
        Object.defineProperty(document, 'visibilityState', {{ get: () => 'visible', configurable: true }});
    }} catch (_) {{}}

    // 13. Prevent toString detection of patched functions
    const nativeToString = Function.prototype.toString;
    const handler = {{
        apply: function(target, thisArg, args) {{
            if (patchedFns.has(thisArg)) {{
                return 'function ' + (thisArg.name || '') + '() {{ [native code] }}';
            }}
            return nativeToString.apply(thisArg, args);
        }},
    }};
    Function.prototype.toString = new Proxy(nativeToString, handler);
    patchedFns.add(Function.prototype.toString);
}})();
"#,
        cores = machine.cores,
        mem = machine.memory_gb,
        sw = machine.screen_width,
        sh = machine.screen_height,
        avail_h = avail_h,
        langs_json = langs_json,
        vendor_json = vendor_json,
        renderer_json = renderer_json,
        seed = machine.noise_seed,
    )
}

/// Inject anti-detection scripts with default machine profile.
pub async fn inject_stealth(cdp: &CdpClient) -> Result<()> {
    let default_machine = build_machine_identity(1, None, None);
    inject_stealth_with_machine(cdp, &default_machine).await
}

/// Inject anti-detection scripts and CDP emulation overrides for a specific machine identity.
pub async fn inject_stealth_with_machine(cdp: &CdpClient, machine: &MachineIdentity) -> Result<()> {
    let accept_lang = machine
        .locale
        .as_deref()
        .map(|l| format!("{l},en-US;q=0.9,en;q=0.8"))
        .unwrap_or_else(|| "en-US,en;q=0.9".to_string());

    let _ = cdp
        .command(
            "Emulation.setUserAgentOverride",
            json!({
                "userAgent": machine.user_agent,
                "acceptLanguage": accept_lang,
                "platform": "Win32"
            }),
        )
        .await;

    if let Some(ref tz) = machine.timezone {
        let _ = cdp
            .command("Emulation.setTimezoneOverride", json!({ "timezoneId": tz }))
            .await;
    }
    if let Some(ref loc) = machine.locale {
        let _ = cdp
            .command("Emulation.setLocaleOverride", json!({ "locale": loc }))
            .await;
    }

    let js = build_stealth_js(machine);
    cdp.command(
        "Page.addScriptToEvaluateOnNewDocument",
        json!({ "source": js }),
    )
    .await?;

    // Patch the already-loaded page too (best-effort)
    let _ = cdp.evaluate(&js).await;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stealth_js_varies_per_machine_identity() {
        let m1 = build_machine_identity(1, Some("Asia/Jakarta".into()), Some("id-ID".into()));
        let m2 = build_machine_identity(2, Some("Asia/Singapore".into()), Some("en-US".into()));
        let js1 = build_stealth_js(&m1);
        let js2 = build_stealth_js(&m2);

        assert_ne!(js1, js2);
        assert!(js1.contains(m1.webgl_renderer));
        assert!(js2.contains(m2.webgl_renderer));
        assert!(js1.contains("id-ID"));
    }
}

