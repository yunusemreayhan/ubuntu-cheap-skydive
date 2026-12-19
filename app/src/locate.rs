//! Hybrid visual grounding: binary half-splits while large, overlapping 2x2 cells when small.
//! Port of proto/hybrid.py (10/10 on the frozen 1920x1080 test set).

use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine;
use image::RgbImage;
use serde_json::{json, Value};

/// Global usage counters for the eyes (vision) model calls (read by the agent to attribute tokens).
pub static EYES_TOK_IN: AtomicU64 = AtomicU64::new(0);
pub static EYES_TOK_OUT: AtomicU64 = AtomicU64::new(0);
pub static EYES_CREDITS_MICRO: AtomicU64 = AtomicU64::new(0);

fn count_usage(v: &Value) {
    let u = &v["usage"];
    EYES_TOK_IN.fetch_add(u["prompt_tokens"].as_u64().unwrap_or(0), Ordering::Relaxed);
    EYES_TOK_OUT.fetch_add(u["completion_tokens"].as_u64().unwrap_or(0), Ordering::Relaxed);
    let cr = u["evren"]["credits_charged_cr"].as_str().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
    EYES_CREDITS_MICRO.fetch_add((cr * 1e6).round() as u64, Ordering::Relaxed);
}

/// Current (tokens_in, tokens_out, credits) spent by the eyes model so far.
pub fn eyes_totals() -> (u64, u64, f64) {
    (
        EYES_TOK_IN.load(Ordering::Relaxed),
        EYES_TOK_OUT.load(Ordering::Relaxed),
        EYES_CREDITS_MICRO.load(Ordering::Relaxed) as f64 / 1e6,
    )
}

/// Stable per-process session id for the OpenCode Go gateway
/// (`x-opencode-session` is required for routing + prompt caching).
fn opencode_session_id() -> &'static str {
    use std::sync::OnceLock;
    static SID: OnceLock<String> = OnceLock::new();
    SID.get_or_init(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("cheap-skydive-{:x}-{:x}", nanos, std::process::id())
    })
}

pub fn auth_header_name(style: &str) -> &'static str {
    match style {
        "bearer" | "opencode-go" => "Authorization",
        "api-key" => "api-key",
        _ => "X-API-Key",
    }
}

pub fn auth_header_value(style: &str, key: &str) -> String {
    match style {
        "bearer" | "opencode-go" => format!("Bearer {}", if key.is_empty() { "ollama" } else { key }),
        _ => key.to_string(),
    }
}

pub fn apply_auth(req: ureq::Request, style: &str, key: &str) -> ureq::Request {
    match style {
        "opencode-go" => req
            .set("Authorization", &format!("Bearer {key}"))
            .set("x-opencode-session", opencode_session_id())
            .set("User-Agent", "cheap-skydive/0.2"),
        "bearer" => req.set("Authorization", &format!("Bearer {}", if key.is_empty() { "ollama" } else { key })),
        "anthropic" => req
            .set("x-api-key", key)
            .set("Authorization", &format!("Bearer {key}"))
            .set("anthropic-version", "2023-06-01"),
        "api-key" => req.set("api-key", key),
        "kiro" => req,
        _ => req.set("X-API-Key", key),
    }
}

#[derive(Clone, Debug)]
pub struct TraceEntry {
    pub phase: String,
    pub region: (u32, u32, u32, u32),
    pub answer: Option<u32>,
    pub text: String,
    pub latency: f64,
}

#[derive(Clone, Debug)]
pub struct LocateResult {
    pub point: (u32, u32),
    pub trace: Vec<TraceEntry>,
    pub calls: u32,
    pub target: String,
}

pub struct LocateConfig {
    pub api_key: String,
    pub base_url: String,
    /// "x-api-key" (EVREN) | "bearer" (OpenAI/OpenRouter/Gemini/local) |
    /// "api-key" (Azure) | "anthropic" | "kiro" (no HTTP auth)
    pub auth_style: String,
    pub model: String,
    pub upscale: u32,
    pub switch_side: u32,
    pub max_side_stop: u32,
    pub overlap: f32,
    pub max_steps: u32,
}

impl Default for LocateConfig {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            base_url: "https://evren-llmapi.ssyz.org.tr/v1".into(),
            auth_style: "x-api-key".into(),
            model: "qwen3-vl-30b".into(),
            upscale: 1024,
            switch_side: 250,
            max_side_stop: 100,
            overlap: 0.25,
            max_steps: 20,
        }
    }
}

pub type Progress<'a> = &'a mut dyn FnMut(&str);

fn data_url(im: &RgbImage) -> String {
    let mut buf = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 82);
    enc.encode_image(im).ok();
    format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(&buf))
}

/// Resize so the longer side is `long_side` (upscale small crops; never downscale).
pub fn fit(im: &RgbImage, long_side: u32) -> RgbImage {
    let (w, h) = im.dimensions();
    let m = w.max(h);
    if long_side == 0 || m >= long_side {
        return im.clone();
    }
    let s = long_side as f32 / m as f32;
    let nw = ((w as f32 * s).round() as u32).max(1);
    let nh = ((h as f32 * s).round() as u32).max(1);
    image::imageops::resize(im, nw, nh, image::imageops::FilterType::Lanczos3)
}

fn crop(im: &RgbImage, r: (u32, u32, u32, u32)) -> RgbImage {
    let w = r.2.saturating_sub(r.0).max(1);
    let h = r.3.saturating_sub(r.1).max(1);
    image::imageops::crop_imm(im, r.0, r.1, w, h).to_image()
}

fn parse_digit(text: &str, max: u32) -> Option<u32> {
    for ch in text.trim().chars() {
        if let Some(d) = ch.to_digit(10) {
            if d >= 1 && d <= max {
                return Some(d);
            }
            return None;
        }
    }
    None
}

/// One chat/completions call with N images + a text prompt. Returns (reply, latency_s).
pub fn ask(cfg: &LocateConfig, prompt: &str, images: &[RgbImage]) -> Result<(String, f64), String> {
    let mut content: Vec<Value> = Vec::new();
    for im in images {
        content.push(json!({
            "type": "image_url",
            "image_url": { "url": data_url(im) }
        }));
    }
    content.push(json!({ "type": "text", "text": prompt }));
    let body = json!({
        "model": cfg.model,
        "max_tokens": 8,
        "temperature": 0.0,
        "messages": [{ "role": "user", "content": content }]
    });
    let url = format!("{}/chat/completions", cfg.base_url);
    let t0 = std::time::Instant::now();
    let resp = apply_auth(ureq::post(&url).set("Content-Type", "application/json"), &cfg.auth_style, &cfg.api_key)
        .timeout(std::time::Duration::from_secs(120))
        .send_json(body)
        .map_err(|e| match e {
            ureq::Error::Status(code, r) => {
                let body = r.into_string().unwrap_or_default();
                format!("gateway HTTP {code}: {}", body.chars().take(300).collect::<String>())
            }
            e => format!("gateway request failed: {e}"),
        })?;
    let dt = t0.elapsed().as_secs_f64();
    let v: Value = resp.into_json().map_err(|e| format!("bad gateway JSON: {e}"))?;
    count_usage(&v);
    let text = v["choices"][0]["message"]["content"].as_str().unwrap_or("").trim().to_string();
    Ok((text, dt))
}

fn split2(region: (u32, u32, u32, u32), vertical: bool, overlap: f32) -> Vec<(u32, u32, u32, u32)> {
    let (x0, y0, x1, y1) = region;
    if vertical {
        let w = (x1 - x0) as f32;
        let xm = (x0 as f32 + w / 2.0).round() as u32;
        let ov = (overlap * w / 2.0).round() as u32;
        vec![
            (x0, y0, (x1).min(xm + ov), y1),
            (xm.max(x0).saturating_sub(ov), y0, x1, y1),
        ]
    } else {
        let h = (y1 - y0) as f32;
        let ym = (y0 as f32 + h / 2.0).round() as u32;
        let ov = (overlap * h / 2.0).round() as u32;
        vec![
            (x0, y0, x1, (y1).min(ym + ov)),
            (x0, ym.max(y0).saturating_sub(ov), x1, y1),
        ]
    }
}

fn split_cells(region: (u32, u32, u32, u32), overlap: f32) -> Vec<(u32, u32, u32, u32)> {
    let (x0, y0, x1, y1) = region;
    let cw = (x1 - x0) as f32 / 2.0;
    let ch = (y1 - y0) as f32 / 2.0;
    let ovx = overlap * cw;
    let ovy = overlap * ch;
    let mut out = Vec::with_capacity(4);
    for r in 0..2 {
        for c in 0..2 {
            let cx0 = (x0 as f32 + c as f32 * cw - ovx).round().max(x0 as f32) as u32;
            let cx1 = (x0 as f32 + (c as f32 + 1.0) * cw + ovx).round().min(x1 as f32) as u32;
            let cy0 = (y0 as f32 + r as f32 * ch - ovy).round().max(y0 as f32) as u32;
            let cy1 = (y0 as f32 + (r as f32 + 1.0) * ch + ovy).round().min(y1 as f32) as u32;
            out.push((cx0, cy0, cx1, cy1));
        }
    }
    out
}

fn binary_prompt(target: &str, vertical: bool, region: (u32, u32, u32, u32), size: (u32, u32)) -> String {
    let name = if vertical { "LEFT half" } else { "TOP half" };
    let name2 = if vertical { "RIGHT half" } else { "BOTTOM half" };
    format!(
        "You get 2 images: IMAGE 1 = {name}, IMAGE 2 = {name2} of the search area ({}x{} px of a {}x{} desktop screenshot).\n\
         TARGET: {target}\n\
         Which IMAGE number contains the target element? Only one image can be right. Reply with ONLY the single digit (1 or 2).",
        region.2 - region.0, region.3 - region.1, size.0, size.1
    )
}

fn cells_prompt(target: &str, n: usize, cell_w: u32, cell_h: u32) -> String {
    let names: Vec<String> = (0..n)
        .map(|i| format!("IMAGE {}=row {} col {}", i + 1, i / 2 + 1, i % 2 + 1))
        .collect();
    format!(
        "You get {n} images. Each one is a crop of ONE cell of a 2x2 grid cut out of a desktop screenshot \
         ({cell_w}x{cell_h} px per cell on screen, zero-based row/column).\n{},.\n\
         TARGET: {target}\n\
         Which IMAGE number shows the target element? Only one image can be right. \
         If the element is split across two images, pick the image that contains most of it. \
         Reply with ONLY the single number (e.g. 2).",
        names.join(", ")
    )
}


/// Locate `target` in `img`. `progress` receives human-readable trace lines.
pub fn locate(
    img: &RgbImage,
    target: &str,
    cfg: &LocateConfig,
    progress: &mut dyn FnMut(&str),
) -> Result<LocateResult, String> {
    let (w, h) = img.dimensions();
    let mut region = (0u32, 0u32, w, h);
    let mut trace = Vec::new();
    let mut calls = 0u32;
    let mut phase = "binary";

    for _step in 0..cfg.max_steps {
        let rw = region.2 - region.0;
        let rh = region.3 - region.1;
        if rw.max(rh) <= cfg.max_side_stop {
            break;
        }
        if phase == "binary" && rw.max(rh) > cfg.switch_side {
            let vertical = rw >= rh;
            let cells = split2(region, vertical, 0.0);
            let imgs: Vec<RgbImage> = cells.iter().map(|c| fit(&crop(img, *c), cfg.upscale)).collect();
            let prompt = binary_prompt(target, vertical, region, (w, h));
            let (mut text, lat) = ask(cfg, &prompt, &imgs)?;
            calls += 1;
            let mut ans = parse_digit(&text, 2);
            if ans.is_none() {
                let (t2, _l2) = ask(cfg, &format!("{prompt}\nReply with ONLY the digit 1 or 2."), &imgs)?;
                calls += 1;
                text = t2;
                ans = parse_digit(&text, 2);
            }
            trace.push(TraceEntry {
                phase: format!("binary-{}", if vertical { "v" } else { "h" }),
                region,
                answer: ans,
                text: text.clone(),
                latency: lat,
            });
            progress(&format!(
                "binary {} region x={}..{} y={}..{} -> {:?} ({} {:.2}s)",
                if vertical { "V" } else { "H" },
                region.0, region.2, region.1, region.3, ans, text, lat
            ));
            let Some(a) = ans else {
                return Err(format!("model gave no valid binary answer: {text:?}"));
            };
            region = cells[(a - 1) as usize];
            continue;
        }
        // fine phase: 2x2 overlapping cells, each cell its own image
        phase = "cells";
        let cells = split_cells(region, cfg.overlap);
        let imgs: Vec<RgbImage> = cells.iter().map(|c| fit(&crop(img, *c), cfg.upscale)).collect();
        let cw = (region.2 - region.0) / 2;
        let ch = (region.3 - region.1) / 2;
        let prompt = cells_prompt(target, 4, cw, ch);
        let (mut text, lat) = ask(cfg, &prompt, &imgs)?;
        calls += 1;
        let mut ans = parse_digit(&text, 4);
        if ans.is_none() {
            let (t2, _l2) = ask(cfg, &format!("{prompt}\nReply with ONLY the digit 1-4."), &imgs)?;
            calls += 1;
            text = t2;
            ans = parse_digit(&text, 4);
        }
        trace.push(TraceEntry {
            phase: "cells".into(),
            region,
            answer: ans,
            text: text.clone(),
            latency: lat,
        });
        progress(&format!(
            "cells region x={}..{} y={}..{} -> {:?} ({} {:.2}s)",
            region.0, region.2, region.1, region.3, ans, text, lat
        ));
        let Some(a) = ans else {
            return Err(format!("model gave no valid cell answer: {text:?}"));
        };
        region = cells[(a - 1) as usize];
    }
    let pt = ((region.0 + region.2) / 2, (region.1 + region.3) / 2);
    Ok(LocateResult { point: pt, trace, calls, target: target.to_string() })
}

/// Free-text vision call (used for screen descriptions). max_tokens > 8.
pub fn describe(cfg: &LocateConfig, prompt: &str, im: &RgbImage, max_tokens: u32, max_width: u32) -> Result<(String, f64), String> {
    let im = if max_width > 0 && im.width() > max_width { fit(im, max_width) } else { im.clone() };
    let content = json!([
        { "type": "image_url", "image_url": { "url": data_url(&im) } },
        { "type": "text", "text": prompt }
    ]);
    let body = json!({
        "model": cfg.model,
        "max_tokens": max_tokens,
        "temperature": 0.0,
        "messages": [{ "role": "user", "content": content }]
    });
    let url = format!("{}/chat/completions", cfg.base_url);
    let t0 = std::time::Instant::now();
    let resp = apply_auth(ureq::post(&url).set("Content-Type", "application/json"), &cfg.auth_style, &cfg.api_key)
        .timeout(std::time::Duration::from_secs(120))
        .send_json(body)
        .map_err(|e| match e {
            ureq::Error::Status(code, r) => format!("gateway HTTP {code}: {}", r.into_string().unwrap_or_default().chars().take(300).collect::<String>()),
            e => format!("gateway request failed: {e}"),
        })?;
    let dt = t0.elapsed().as_secs_f64();
    let v: Value = resp.into_json().map_err(|e| format!("bad gateway JSON: {e}"))?;
    count_usage(&v);
    let text = v["choices"][0]["message"]["content"].as_str().unwrap_or("").trim().to_string();
    Ok((text, dt))
}
