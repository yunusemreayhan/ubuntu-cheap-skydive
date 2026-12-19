mod agent;
mod input;
mod locate;
mod paths;
mod shot;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};

use agent::{AgentConfig, AgentState, LineKind, ToolEvent};
use eframe::egui;
use serde::{Deserialize, Serialize};

fn load_api_key() -> String {
    if let Ok(k) = std::env::var("EVREN_LLM_API_KEY") {
        if !k.trim().is_empty() {
            return k.trim().to_string();
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let p = Path::new(&home).join(".config/evren/keys.env");
        if let Ok(s) = std::fs::read_to_string(p) {
            for line in s.lines() {
                if let Some(v) = line.strip_prefix("EVREN_LLM_API_KEY=") {
                    return v.trim().trim_matches('"').trim_matches('\'').to_string();
                }
            }
        }
    }
    String::new()
}

fn provider_key_names(provider: &str) -> &'static [&'static str] {
    match provider {
        "openai" => &["OPENAI_API_KEY"],
        "anthropic" => &["ANTHROPIC_API_KEY"],
        "gemini" => &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
        "openrouter" => &["OPENROUTER_API_KEY"],
        "azure" => &["AZURE_OPENAI_API_KEY"],
        "opencode-go" => &["OPENCODE_GO_API_KEY", "opencode_api_key", "OPENCODE_API_KEY"],
        "ollama" | "lmstudio" => &[],
        "custom" => &["CHEAP_SKYDIVE_CUSTOM_API_KEY", "EVREN_LLM_API_KEY"],
        _ => &["EVREN_LLM_API_KEY"],
    }
}

/// Parse simple KEY=VALUE / export KEY=VALUE lines (no shell evaluation;
/// values with $(, backticks or ${ are skipped). Used for keys.env and the
/// ~/.bashrc.user fallback (desktop-launched GUI never sources bashrc).
fn read_key_from_file(path: &Path, names: &[&str]) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
        let Some((k, v)) = line.split_once('=') else { continue };
        if !names.contains(&k.trim()) {
            continue;
        }
        let mut v = v.trim();
        if !(v.starts_with('"') || v.starts_with('\'')) {
            if let Some(i) = v.find(" #") {
                v = v[..i].trim_end();
            }
        }
        let v = v.trim_matches(|c| c == '"' || c == '\'').trim();
        if v.is_empty() || v.contains("$(") || v.contains('`') || v.contains("${") {
            continue;
        }
        return Some(v.to_string());
    }
    None
}

fn resolve_key_with_source(provider: &str) -> (String, String) {
    let names = provider_key_names(provider);
    for n in names {
        if let Ok(v) = std::env::var(n) {
            let v = v.trim();
            if !v.is_empty() {
                return (v.to_string(), "env".into());
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        if let Some(v) = read_key_from_file(&home.join(".config/evren/keys.env"), names) {
            return (v, "keys.env".into());
        }
        if let Some(v) = read_key_from_file(&home.join(".bashrc.user"), names) {
            return (v, ".bashrc.user".into());
        }
        if let Some(v) = read_key_from_file(&home.join(".bashrc"), names) {
            return (v, ".bashrc".into());
        }
        if provider == "opencode-go" {
            let p = home.join(".local/share/opencode/auth.json");
            if let Ok(t) = std::fs::read_to_string(p) {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&t) {
                    if let Some(k) = v.get("opencode-go").and_then(|o| o.get("key")).and_then(|k| k.as_str()) {
                        let k = k.trim();
                        if !k.is_empty() {
                            return (k.to_string(), "opencode auth.json".into());
                        }
                    }
                }
            }
        }
    }
    if matches!(provider, "evren" | "kiro" | "custom" | "") {
        let k = load_api_key();
        if !k.is_empty() {
            return (k, "env/keys.env".into());
        }
    }
    (String::new(), "missing".into())
}

fn load_api_key_for(provider: &str) -> String {
    resolve_key_with_source(provider).0
}

/// Normalize a pasted key: trim, strip `export NAME=` / `NAME=` / `Bearer ` prefixes and quotes.
fn normalize_key_input(raw: &str, provider: &str) -> String {
    let mut t = raw.trim().to_string();
    if let Some(rest) = t.strip_prefix("export ") {
        t = rest.trim().to_string();
    }
    if let Some(rest) = t.strip_prefix("Bearer ") {
        t = rest.trim().to_string();
    }
    if let Some((k, v)) = t.split_once('=') {
        let k = k.trim();
        if provider_key_names(provider).contains(&k) { t = v.trim().to_string(); }
    }
    let t = t.trim_matches(|c| c == '"' || c == '\'').trim().to_string();
    t.split_whitespace().next().unwrap_or("").to_string()
}

/// Upsert (or delete, when value is None) one KEY=VALUE line in keys.env,
/// preserving other lines/comments; atomic temp+rename, chmod 0600.
fn write_key_to_file(path: &Path, name: &str, value: Option<&str>) {
    let existing = std::fs::read_to_string(path).unwrap_or_default();
    let mut lines: Vec<String> = existing
        .lines()
        .filter(|l| {
            let t = l.trim().strip_prefix("export ").unwrap_or(l.trim());
            !t.starts_with(&format!("{name}="))
        })
        .map(|l| l.to_string())
        .collect();
    if let Some(v) = value {
        lines.push(format!("{name}={v}"));
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let content = if lines.is_empty() { String::new() } else { lines.join("\n") + "\n" };
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, &content).is_ok() {
        let _ = std::fs::rename(&tmp, path);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
    }
}

fn keys_env_path() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    home.join(".config/evren/keys.env")
}

/// (base_url, auth_style, api_key, tts_base_url, tts_api_key, tts_auth_style, kiro_brain)
fn resolve_endpoints(settings: &Settings, api_key: &str) -> (String, String, String, String, String, String, bool) {
    const EVREN_BASE: &str = "https://evren-llmapi.ssyz.org.tr/v1";
    if settings.provider == "kiro" {
        let ek = load_api_key_for("evren");
        return (EVREN_BASE.into(), "x-api-key".into(), ek.clone(), EVREN_BASE.into(), ek, "x-api-key".into(), true);
    }
    let auth = settings.effective_auth();
    let (tts_base, tts_key, tts_auth) = if settings.preset_supports_tts()
        && settings.tts_models().iter().any(|m| m == &settings.tts_model)
    {
        (settings.base_url.clone(), api_key.to_string(), auth.clone())
    } else {
        (EVREN_BASE.into(), load_api_key_for("evren"), "x-api-key".into())
    };
    (settings.base_url.clone(), auth, api_key.to_string(), tts_base, tts_key, tts_auth, false)
}

// ---------------------------------------------------------------- settings

#[derive(Clone, Deserialize, Serialize)]
struct ModelInfo {
    id: String,
    tools: bool,
    vision: bool,
    audio: bool,
    tts: bool,
    thinking: bool,
    /// Provider metadata (OpenCode Go): model trains on request data —
    /// blocked unless workspace privacy allows training endpoints.
    #[serde(default)]
    training: bool,
    #[serde(default)]
    limited_regions: bool,
}

/// (id, label, base_url, auth_style, supports_tts)
const PROVIDER_PRESETS: &[(&str, &str, &str, &str, bool)] = &[
    ("evren", "EVREN", "https://evren-llmapi.ssyz.org.tr/v1", "x-api-key", true),
    ("openai", "OpenAI", "https://api.openai.com/v1", "bearer", true),
    ("anthropic", "Anthropic", "https://api.anthropic.com/v1", "anthropic", false),
    ("gemini", "Google Gemini", "https://generativelanguage.googleapis.com/v1beta/openai", "bearer", false),
    ("opencode-go", "OpenCode Go", "https://opencode.ai/inference/go/openai/v1", "opencode-go", false),
    ("openrouter", "OpenRouter", "https://openrouter.ai/api/v1", "bearer", false),
    ("ollama", "Ollama (local)", "http://localhost:11434/v1", "bearer", false),
    ("lmstudio", "LM Studio (local)", "http://localhost:1234/v1", "bearer", false),
    ("azure", "Azure OpenAI", "https://YOUR-RESOURCE.openai.azure.com/openai/v1", "api-key", true),
    ("kiro", "Kiro CLI (local, brain only)", "", "kiro", false),
    ("custom", "Custom URL", "", "x-api-key", true),
];

fn preset(id: &str) -> Option<(&'static str, &'static str, &'static str, &'static str, bool)> {
    PROVIDER_PRESETS.iter().find(|p| p.0 == id).copied()
}

#[derive(Deserialize, Serialize)]
struct Settings {
    base_url: String,
    brain_model: String,
    eye_model: String,
    asr_model: String,
    #[serde(default)]
    provider: String,
    #[serde(default)]
    auth_style: String,
    #[serde(default = "default_tts_model")]
    tts_model: String,
    switch_side: u32,
    max_side: u32,
    overlap: f32,
    upscale: u32,
    #[serde(default)]
    group_month: bool,
    #[serde(default)]
    group_week: bool,
    #[serde(default)]
    group_weekday: bool,
    #[serde(default = "default_true")]
    group_day: bool,
    #[serde(skip)]
    models: Vec<ModelInfo>,
    #[serde(skip)]
    models_error: String,
    #[serde(skip)]
    models_rx: Option<std::sync::mpsc::Receiver<Result<Vec<ModelInfo>, String>>>,
    #[serde(skip)]
    models_loading: bool,
    #[serde(skip)]
    last_fetch_base: String,
}

fn default_tts_model() -> String {
    "voxcpm2".to_string()
}

fn default_true() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            base_url: "https://evren-llmapi.ssyz.org.tr/v1".into(),
            brain_model: "qwen3.8-flash-next".into(),
            eye_model: "qwen3-vl-30b".into(),
            asr_model: "qwen3-asr-1.7b".into(),
            provider: "evren".into(),
            auth_style: "x-api-key".into(),
            tts_model: "voxcpm2".into(),
            switch_side: 250,
            max_side: 100,
            overlap: 0.25,
            upscale: 1024,
            group_month: false,
            group_week: false,
            group_weekday: false,
            group_day: true,
            models: Vec::new(),
            models_error: String::new(),
            models_rx: None,
            models_loading: false,
            last_fetch_base: String::new(),
        }
    }
}

fn fix_selection(current: &mut String, list: &[String], default: &str) {
    if list.is_empty() {
        return;
    }
    if current.is_empty() || !list.iter().any(|m| m == current) {
        *current = if list.iter().any(|m| m == default) { default.to_string() } else { list[0].clone() };
    }
}

fn fetch_models_blocking(base_url: &str, auth_style: &str, api_key: &str) -> Result<Vec<ModelInfo>, String> {
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(5))
        .timeout(std::time::Duration::from_secs(15))
        .build();
    let req = locate::apply_auth(agent.get(&url), auth_style, api_key);
    let resp = match req.call() {
        Ok(r) => r,
        Err(ureq::Error::Status(code, resp)) => {
            let body = resp.into_string().unwrap_or_default();
            let snippet: String = body.chars().take(200).collect();
            return Err(match code {
                401 | 403 if body.contains("api_key_expired") => "API key expired — create a new API key in the OpenCode Console (or the provider's console) and paste it in the API key field above with Save key. Signing in again does not renew an OpenCode Go key.".into(),
                401 | 403 => format!("Auth rejected (HTTP {code}) — check the API key. {snippet}"),
                404 => format!("HTTP 404 at {url} — check base URL (needs /v1 or equivalent)."),
                _ => format!("HTTP {code}: {snippet}"),
            });
        }
        Err(ureq::Error::Transport(t)) => {
            return Err(format!("Connection failed: {t} — is the provider reachable? (local providers: is the server running?)"));
        }
    };
    let v: serde_json::Value = resp.into_json().map_err(|e| format!("Invalid JSON from /models: {e}"))?;
    let mut out = Vec::new();
    for m in v["data"].as_array().cloned().unwrap_or_default() {
        let id = m["id"].as_str().unwrap_or("").to_string();
        if id.is_empty() || id == "auto" {
            continue;
        }
        let caps = &m["capabilities"];
        // EVREN: capabilities.tools = bool, modalities = ["text","image",...]
        // OpenCode Go/Zen: capabilities.tools.supported = bool, modalities = {input:[...], output:[...]}, type = chat|transcription|speech|...
        let cap_flag = |key: &str| -> bool {
            let v = &caps[key];
            v.as_bool().unwrap_or_else(|| v["supported"].as_bool().unwrap_or(false))
        };
        let mods: Vec<String> = match &m["modalities"] {
            serde_json::Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect(),
            serde_json::Value::Object(o) => o.get("input").and_then(|x| x.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect()).unwrap_or_default(),
            _ => Vec::new(),
        };
        let mtype = m["type"].as_str().unwrap_or("");
        let id_lower = id.to_lowercase();
        let legacy_tts = id_lower.contains("tts") || id_lower.contains("vox") || id_lower.contains("speech")
            || (mods.iter().any(|x| x == "audio") && !id_lower.contains("asr") && !id_lower.contains("whisper") && !id_lower.contains("transcribe"));
        let tts = if mtype.is_empty() { legacy_tts } else { mtype == "speech" };
        let audio = if mtype == "transcription" {
            true
        } else if !mtype.is_empty() {
            false
        } else {
            mods.iter().any(|x| x == "audio") && !tts
        };
        let go = &m["go"];
        out.push(ModelInfo {
            id,
            tools: cap_flag("tools"),
            vision: cap_flag("vision") || mods.iter().any(|x| x.starts_with("image")),
            audio,
            tts,
            thinking: cap_flag("thinking") || cap_flag("reasoning"),
            training: go["training"].as_bool().unwrap_or(false),
            limited_regions: go["limited_regions"].as_bool().unwrap_or(false),
        });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

impl Settings {
    fn load(api_key: &str) -> Self {
        let mut candidates = vec![paths::settings_path()];
        candidates.extend(paths::legacy_settings_paths());
        let mut found: Option<Settings> = None;
        for c in &candidates {
            if let Ok(t) = std::fs::read_to_string(c) {
                if let Ok(v) = serde_json::from_str(&t) {
                    found = Some(v);
                    break;
                }
            }
        }
        let mut s: Settings = found.unwrap_or_default();
        if s.provider.is_empty() {
            s.provider = if s.base_url.contains("evren-llmapi") { "evren".into() } else { "custom".into() };
        }
        if s.tts_model.is_empty() {
            s.tts_model = "voxcpm2".into();
        }
        s.repair_after_load();
        if !api_key.is_empty() {
            s.fetch_models(api_key);
        }
        s
    }
    fn save(&self) {
        let path = paths::settings_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = serde_json::to_string_pretty(self).map(|t| std::fs::write(&path, t));
    }
    fn fetch_models(&mut self, _api_key: &str) {
        self.request_models();
    }

    pub fn request_models(&mut self) {
        self.models_rx = None;
        self.models_loading = false;
        self.models.clear();
        self.models_error.clear();
        if self.provider == "kiro" {
            self.models = vec![ModelInfo { id: "kiro-agent".into(), tools: true, vision: false, audio: false, tts: false, thinking: true, training: false, limited_regions: false }];
            self.revalidate_selections();
            return;
        }
        let api_key = load_api_key_for(&self.provider);
        let local = matches!(self.provider.as_str(), "ollama" | "lmstudio");
        if api_key.is_empty() && !local {
            let names = provider_key_names(&self.provider).join(" or ");
            let label = preset(&self.provider).map(|p| p.1).unwrap_or(self.provider.as_str());
            self.models_error = format!("No API key configured for {label}. Paste it in the API key field above and press Save key (or set {names} in ~/.config/evren/keys.env), then press Reload models.");
            self.revalidate_selections();
            return;
        }
        let base = self.base_url.trim().trim_end_matches('/').to_string();
        if base.is_empty() || base.contains("YOUR-RESOURCE") {
            self.models_error = "Set the provider base URL first (replace YOUR-RESOURCE for Azure).".into();
            return;
        }
        let auth = self.effective_auth();
        let key = if api_key.is_empty() { "local".to_string() } else { api_key };
        self.last_fetch_base = base.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.models_rx = Some(rx);
        self.models_loading = true;
        std::thread::spawn(move || {
            let _ = tx.send(fetch_models_blocking(&base, &auth, &key));
        });
    }

    pub fn poll_models(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.models_rx.take() else { return };
        match rx.try_recv() {
            Ok(result) => {
                self.models_loading = false;
                match result {
                    Ok(list) if list.is_empty() => {
                        self.models_error = "Provider returned an empty model list.".into();
                    }
                    Ok(list) => {
                        self.models = list;
                        self.models_error.clear();
                    }
                    Err(e) => {
                        self.models_error = e;
                    }
                }
                self.revalidate_selections();
                ctx.request_repaint();
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.models_rx = Some(rx);
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.models_loading = false;
                self.models_error = "Model fetch worker died unexpectedly.".into();
            }
        }
    }

    pub fn revalidate_selections(&mut self) {
        if self.provider == "kiro" {
            if self.brain_model.is_empty() {
                self.brain_model = "kiro-agent".into();
            }
            return;
        }
        if self.brain_model == "kiro-agent" {
            self.brain_model.clear();
        }
        let brain = self.brain_models();
        let eye = self.vision_models();
        let asr = self.asr_models();
        let tts = self.tts_models();
        fix_selection(&mut self.brain_model, &brain, "qwen3.8-flash-next");
        fix_selection(&mut self.eye_model, &eye, "qwen3-vl-30b");
        fix_selection(&mut self.asr_model, &asr, "qwen3-asr-1.7b");
        fix_selection(&mut self.tts_model, &tts, "voxcpm2");
    }

    pub fn repair_after_load(&mut self) {
        if preset(&self.provider).is_none() {
            self.provider = "custom".into();
        }
        if self.provider != "kiro" && self.brain_model == "kiro-agent" {
            self.brain_model.clear();
        }
        if self.provider == "kiro" && self.brain_model.is_empty() {
            self.brain_model = "kiro-agent".into();
        }
        let (preset_base, preset_auth) = preset(&self.provider).map(|p| (p.2, p.3)).unwrap_or(("", "x-api-key"));
        match self.provider.as_str() {
            "custom" | "kiro" => {}
            "azure" => {
                if self.base_url.trim().is_empty() {
                    self.base_url = preset_base.to_string();
                }
            }
            _ => {
                let stale = PROVIDER_PRESETS.iter().any(|o| o.0 != self.provider && !o.2.is_empty() && self.base_url == o.2);
                if self.base_url.trim().is_empty() || stale {
                    self.base_url = preset_base.to_string();
                }
            }
        }
        let valid_auth = matches!(self.auth_style.as_str(), "x-api-key" | "bearer" | "anthropic" | "api-key" | "kiro" | "opencode-go");
        if self.provider == "custom" {
            if !valid_auth {
                self.auth_style = "x-api-key".into();
            }
        } else if self.auth_style != preset_auth {
            self.auth_style = preset_auth.to_string();
        }
        if self.brain_model.is_empty() && self.provider != "kiro" {
            self.brain_model = "qwen3.8-flash-next".into();
        }
        if self.eye_model.is_empty() {
            self.eye_model = "qwen3-vl-30b".into();
        }
        if self.asr_model.is_empty() {
            self.asr_model = "qwen3-asr-1.7b".into();
        }
        if self.tts_model.is_empty() {
            self.tts_model = "voxcpm2".into();
        }
    }

    fn effective_auth(&self) -> String {
        if self.provider == "custom" {
            if self.auth_style.is_empty() { "x-api-key".into() } else { self.auth_style.clone() }
        } else {
            PROVIDER_PRESETS.iter().find(|p| p.0 == self.provider).map(|p| p.3.to_string()).unwrap_or_else(|| "x-api-key".into())
        }
    }
    fn preset_supports_tts(&self) -> bool {
        PROVIDER_PRESETS.iter().find(|p| p.0 == self.provider).map(|p| p.4).unwrap_or(true)
    }
    fn brain_models(&self) -> Vec<String> {
        let flagged: Vec<String> = self.models.iter().filter(|m| m.tools).map(|m| m.id.clone()).collect();
        if !flagged.is_empty() {
            return flagged;
        }
        // providers without capability metadata: assume chat models support tools
        if matches!(self.provider.as_str(), "openai" | "anthropic" | "gemini" | "openrouter" | "ollama" | "lmstudio" | "azure") {
            self.models.iter().map(|m| m.id.clone()).collect()
        } else {
            flagged
        }
    }
    fn tts_models(&self) -> Vec<String> {
        self.models.iter().filter(|m| m.tts).map(|m| m.id.clone()).collect()
    }
    fn vision_models(&self) -> Vec<String> {
        let flagged: Vec<String> = self.models.iter().filter(|m| m.vision && m.tools).map(|m| m.id.clone()).collect();
        if !flagged.is_empty() {
            return flagged;
        }
        // id-pattern heuristic for providers without capability metadata
        let pats = ["gpt-4o", "gpt-5", "claude", "gemini", "llava", "qwen", "pixtral", "gemma", "vision", "internvl"];
        let heur: Vec<String> = self.models.iter()
            .filter(|m| pats.iter().any(|p| m.id.to_lowercase().contains(p)))
            .map(|m| m.id.clone()).collect();
        if !heur.is_empty() {
            return heur;
        }
        flagged
    }
    fn model_training(&self, id: &str) -> bool {
        self.models.iter().any(|m| m.id == id && m.training)
    }
    fn model_limited_regions(&self, id: &str) -> bool {
        self.models.iter().any(|m| m.id == id && m.limited_regions)
    }
    fn asr_models(&self) -> Vec<String> {
        let flagged: Vec<String> = self.models.iter().filter(|m| m.audio).map(|m| m.id.clone()).collect();
        if !flagged.is_empty() {
            return flagged;
        }
        let pats = ["whisper", "transcribe", "asr"];
        self.models.iter().filter(|m| pats.iter().any(|p| m.id.to_lowercase().contains(p))).map(|m| m.id.clone()).collect()
    }
}

// ---------------------------------------------------------------- cli modes

fn cli_locate(args: &[String]) -> i32 {
    if args.len() < 4 {
        eprintln!("usage: cheap-skydive locate-image <image> <target>");
        return 2;
    }
    let settings = Settings::load("");
    let api_key = load_api_key_for(&settings.provider);
    let (base_url, auth_style, cfg_key, _, _, _, _) = resolve_endpoints(&settings, &api_key);
    let cfg = locate::LocateConfig { api_key: cfg_key, base_url, auth_style, ..Default::default() };
    let img = match image::open(&args[2]) {
        Ok(im) => im.to_rgb8(),
        Err(e) => {
            eprintln!("cannot open {}: {e}", args[2]);
            return 2;
        }
    };
    let t0 = std::time::Instant::now();
    let mut progress = |line: &str| println!("    {line}");
    match locate::locate(&img, &args[3], &cfg, &mut progress) {
        Ok(r) => {
            println!("POINT ({}, {}) calls={} time={:.2}s", r.point.0, r.point.1, r.calls, t0.elapsed().as_secs_f64());
            0
        }
        Err(e) => {
            eprintln!("locate failed: {e}");
            1
        }
    }
}

const VERSION_HELP: &str = concat!(
    "Cheap Skydive ", env!("CARGO_PKG_VERSION"), " — a cheap desktop agent for Ubuntu/GNOME\n",
    "\n",
    "Usage:\n",
    "  cheap-skydive                  Open the GUI\n",
    "  cheap-skydive run [options] <goal...>     Non-interactive: run one goal, print the answer\n",
    "  cheap-skydive agent <goal...>             Alias of `run`\n",
    "  cheap-skydive locate-image <image> <target>   Locate a UI element in a screenshot file\n",
    "  cheap-skydive sessions list [--json]      List recorded runs (GUI + CLI history)\n",
    "  cheap-skydive sessions show <prefix>      Show one recorded run by started-timestamp prefix\n",
    "  cheap-skydive sessions delete <prefix>    Delete recorded run(s) matching the prefix\n",
    "  cheap-skydive models [provider] [--json]  List a provider's live models with capability flags\n",
    "  cheap-skydive set-key <provider> <key>    Save a provider API key to ~/.config/evren/keys.env\n",
    "  cheap-skydive clear-key <provider>        Remove a provider API key from keys.env\n",
    "  cheap-skydive --help | --version\n",
    "\n",
    "Run options:\n",
    "  --json             Machine-readable result on stdout (progress goes to stderr)\n",
    "  --quiet, -q        Print only the final answer\n",
    "  --brain <model>    Override the conversation (brain) model from settings\n",
    "  --eye <model>      Override the vision (eyes) model from settings\n",
    "  --max-steps <n>    Override the maximum brain steps\n",
    "  -                  Read the goal from stdin instead of argv\n",
    "\n",
    "Exit codes for `run`: 0 = goal done, 1 = blocked/failed, 2 = usage error, 3 = agent error\n",
    "\n",
    "Environment: EVREN_LLM_API_KEY (or ~/.config/evren/keys.env); XDG_CONFIG_HOME,\n",
    "XDG_DATA_HOME, XDG_CACHE_HOME control where settings/sessions/shots live.\n",
);

fn final_answer(s: &AgentState) -> (String, bool) {
    // (answer text, blocked?)
    for l in s.lines.iter().rev() {
        if l.kind == LineKind::Done {
            return (l.text.strip_prefix("DONE: ").unwrap_or(&l.text).to_string(), false);
        }
        if l.kind == LineKind::Blocked {
            return (l.text.strip_prefix("BLOCKED: ").unwrap_or(&l.text).to_string(), true);
        }
    }
    (String::new(), false)
}

/// `cheap-skydive models [provider] [--json]` — fetch and print a provider's
/// live model catalog with capability flags (brain/vision/asr/tts/thinking).
fn cli_models(args: &[String]) -> i32 {
    let json_out = args.iter().skip(2).any(|a| a == "--json");
    let mut provider: Option<String> = None;
    for a in args.iter().skip(2) {
        if !a.starts_with('-') {
            provider = Some(a.clone());
            break;
        }
    }
    let loaded = Settings::load("");
    let provider = provider.unwrap_or_else(|| if loaded.provider.is_empty() { "evren".into() } else { loaded.provider.clone() });
    let Some((id, label, base, auth, _)) = preset(&provider).map(|p| (p.0, p.1, p.2, p.3, p.4)) else {
        eprintln!("unknown provider {provider:?}");
        return 2;
    };
    let base = if id == "custom" || id == "azure" || id == "kiro" { loaded.base_url.clone() } else { base.to_string() };
    let auth = if id == "custom" { loaded.effective_auth() } else { auth.to_string() };
    if base.is_empty() || base.contains("YOUR-RESOURCE") {
        eprintln!("provider {label}: no base URL configured");
        return 2;
    }
    let key = load_api_key_for(&provider);
    if key.is_empty() && !matches!(provider.as_str(), "ollama" | "lmstudio") {
        eprintln!("no API key configured for {label} — paste one in Settings or run `cheap-skydive set-key {provider} <key>`");
        return 1;
    }
    let key = if key.is_empty() { "local".to_string() } else { key };
    match fetch_models_blocking(&base, &auth, &key) {
        Ok(list) => {
            if json_out {
                let arr: Vec<serde_json::Value> = list.iter().map(|m| serde_json::json!({
                    "id": m.id, "tools": m.tools, "vision": m.vision, "audio": m.audio, "tts": m.tts, "thinking": m.thinking,
                    "training": m.training, "limited_regions": m.limited_regions
                })).collect();
                println!("{}", serde_json::to_string_pretty(&arr).unwrap_or_default());
            } else {
                println!("{} ({} models from {})", label, list.len(), base);
                for m in &list {
                    let mut flags = Vec::new();
                    if m.tools { flags.push("tools"); }
                    if m.vision { flags.push("vision"); }
                    if m.audio { flags.push("asr"); }
                    if m.tts { flags.push("tts"); }
                    if m.thinking { flags.push("thinking"); }
                    if m.training { flags.push("trains-on-data!"); }
                    if m.limited_regions { flags.push("limited-regions"); }
                    println!("{:<34} {}", m.id, flags.join(","));
                }
            }
            0
        }
        Err(e) => { eprintln!("{e}"); 1 }
    }
}

fn cli_run(args: &[String]) -> i32 {
    use std::io::Read as _;
    let mut json_out = false;
    let mut quiet = false;
    let mut brain: Option<String> = None;
    let mut eye: Option<String> = None;
    let mut max_steps: Option<u32> = None;
    let mut goal_parts: Vec<String> = Vec::new();
    let mut i = 2usize;
    while i < args.len() {
        let a = &args[i];
        match a.as_str() {
            "--json" => json_out = true,
            "--quiet" | "-q" => quiet = true,
            "--help" | "-h" | "help" => {
                print!("{VERSION_HELP}");
                return 0;
            }
            "--brain" => {
                if i + 1 >= args.len() { eprintln!("--brain needs a model name"); return 2; }
                brain = Some(args[i + 1].clone()); i += 1;
            }
            "--eye" => {
                if i + 1 >= args.len() { eprintln!("--eye needs a model name"); return 2; }
                eye = Some(args[i + 1].clone()); i += 1;
            }
            "--max-steps" => {
                if i + 1 >= args.len() { eprintln!("--max-steps needs a number"); return 2; }
                match args[i + 1].parse::<u32>() {
                    Ok(n) => max_steps = Some(n),
                    Err(_) => { eprintln!("--max-steps: bad number {:?}", args[i + 1]); return 2; }
                }
                i += 1;
            }
            "-" => {
                let mut buf = String::new();
                let _ = std::io::stdin().read_to_string(&mut buf);
                goal_parts.push(buf.trim().to_string());
            }
            other if other.starts_with("--brain=") => brain = Some(other.trim_start_matches("--brain=").to_string()),
            other if other.starts_with("--eye=") => eye = Some(other.trim_start_matches("--eye=").to_string()),
            other if other.starts_with("--max-steps=") => {
                match other.trim_start_matches("--max-steps=").parse::<u32>() {
                    Ok(n) => max_steps = Some(n),
                    Err(_) => { eprintln!("--max-steps: bad number in {other:?}"); return 2; }
                }
            }
            other if other.starts_with('-') => {
                eprintln!("unknown option {other:?} (try --help)");
                return 2;
            }
            other => goal_parts.push(other.to_string()),
        }
        i += 1;
    }
    let goal = goal_parts.join(" ");
    if goal.trim().is_empty() {
        eprintln!("usage: cheap-skydive run [--json] [--quiet] [--brain M] [--eye M] [--max-steps N] \"<goal>\"");
        return 2;
    }
    paths::ensure_dirs();
    let mut settings = Settings::load("");
    let api_key = load_api_key_for(&settings.provider);
    let (base_url, auth_style, cfg_key, tts_base_url, tts_api_key, tts_auth_style, kiro_brain) =
        resolve_endpoints(&settings, &api_key);
    let mut cfg = AgentConfig {
        api_key: cfg_key,
        base_url,
        auth_style,
        tts_model: settings.tts_model.clone(),
        tts_base_url,
        tts_api_key,
        tts_auth_style,
        kiro_brain,
        brain_model: brain.unwrap_or_else(|| settings.brain_model.clone()),
        eye_model: eye.unwrap_or_else(|| settings.eye_model.clone()),
        switch_side: settings.switch_side,
        max_side: settings.max_side,
        overlap: settings.overlap,
        upscale: settings.upscale,
        source: "cli".into(),
        ..Default::default()
    };
    if let Some(n) = max_steps {
        cfg.max_steps = n;
    }
    let goal_for_state = goal.clone();
    let state = Arc::new(Mutex::new(AgentState::default()));
    let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let h = agent::spawn_agent(goal, cfg, state.clone(), repaint);
    let mut printed = 0usize;
    loop {
        let (lines, finished) = {
            let s = state.lock().unwrap();
            let lines: Vec<agent::AgentLine> = s.lines[printed.min(s.lines.len())..].to_vec();
            (lines, h.is_finished())
        };
        for l in &lines {
            if json_out {
                eprintln!("{}", l.text);
            } else if !quiet {
                println!("{}", l.text);
            }
            printed += 1;
        }
        if finished {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let _ = h.join();
    let s = state.lock().unwrap();
    let (answer, blocked) = final_answer(&s);
    let done_ok = s.lines.iter().any(|l| l.kind == LineKind::Done);
    let session_file = paths::sessions_dir().join(agent::session_file_name(&s));
    if json_out {
        let tools: Vec<serde_json::Value> = s.tools.iter().map(|t| serde_json::json!({
            "id": t.id, "name": t.name, "ok": t.ok, "duration_secs": t.duration,
            "tokens_in": t.tokens_in, "tokens_out": t.tokens_out, "credits": t.credits,
        })).collect();
        println!("{}", serde_json::json!({
            "goal": goal_for_state,
            "status": s.status,
            "done": done_ok,
            "blocked": blocked,
            "answer": answer,
            "started": s.started,
            "source": "cli",
            "elapsed_secs": s.elapsed_secs,
            "tools_secs": s.tools.iter().map(|t| t.duration).sum::<f64>(),
            "brain_secs": s.brain_secs,
            "tokens_in": s.prompt_tokens,
            "tokens_out": s.completion_tokens,
            "credits": s.credits,
            "brain_model": s.brain_model,
            "eye_model": s.eye_model,
            "session_file": session_file.display().to_string(),
            "tools": tools,
        }));
    } else if quiet {
        if !answer.is_empty() {
            println!("{answer}");
        } else {
            println!("{} (tokens {}+{}, {:.4} CR)", s.status, s.prompt_tokens, s.completion_tokens, s.credits);
        }
    } else {
        println!("-- final: {} (tokens {}+{}, {:.4} CR, took {:.1}s = tools {:.1}s + brain {:.1}s)", s.status, s.prompt_tokens, s.completion_tokens, s.credits, s.elapsed_secs, s.tools.iter().map(|t| t.duration).sum::<f64>(), s.brain_secs);
        for t in &s.tools {
            println!("TOOL #{} {} {}({}) -> {:.1}s ok={} eyes={} tokens={}+{}", t.id, t.agent, t.name, t.args, t.duration, t.ok, t.eyes.len(), t.tokens_in, t.tokens_out);
        }
        println!("-- session saved: {}", session_file.display());
    }
    if done_ok {
        0
    } else if blocked {
        1
    } else {
        3
    }
}

fn cli_sessions(args: &[String]) -> i32 {
    let sub = args.get(2).map(|x| x.as_str()).unwrap_or("");
    paths::ensure_dirs();
    let disk = agent::load_sessions();
    match sub {
        "list" => {
            let json_out = args.iter().any(|a| a == "--json");
            if json_out {
                let items: Vec<serde_json::Value> = disk.iter().map(|(p, st)| {
                    let (ans, blocked) = final_answer(st);
                    serde_json::json!({
                        "started": st.started, "goal": st.goal, "status": st.status,
                        "source": if st.source.is_empty() { "gui" } else { &st.source },
                        "done": st.lines.iter().any(|l| l.kind == LineKind::Done),
                        "blocked": blocked, "answer": ans,
                        "tokens_in": st.prompt_tokens, "tokens_out": st.completion_tokens,
                        "credits": st.credits, "elapsed_secs": st.elapsed_secs,
                        "file": p.display().to_string(),
                    })
                }).collect();
                println!("{}", serde_json::Value::Array(items));
            } else if disk.is_empty() {
                println!("(no recorded sessions)");
            } else {
                for (p, st) in &disk {
                    let src = if st.source.is_empty() { "gui" } else { &st.source };
                    println!("{}  [{src}]  {}  {}", st.started, st.status, st.short_goal());
                    println!("    {}", p.display());
                }
            }
            0
        }
        "show" => {
            let Some(prefix) = args.get(3) else { eprintln!("usage: cheap-skydive sessions show <started-prefix>"); return 2 };
            match disk.iter().find(|(_, st)| st.started.starts_with(prefix.as_str())) {
                Some((p, st)) => {
                    println!("-- {} ({})", p.display(), if st.source.is_empty() { "gui" } else { &st.source });
                    for l in &st.lines {
                        println!("{}", l.text);
                    }
                    println!("-- final: {} (tokens {}+{}, {:.4} CR, took {:.1}s)", st.status, st.prompt_tokens, st.completion_tokens, st.credits, st.elapsed_secs);
                    0
                }
                None => { eprintln!("no session matching {prefix:?}"); 1 }
            }
        }
        "delete" => {
            let Some(prefix) = args.get(3) else { eprintln!("usage: cheap-skydive sessions delete <started-prefix>"); return 2 };
            let mut n = 0;
            for dir in paths::sessions_dirs() {
                let Ok(rd) = std::fs::read_dir(&dir) else { continue };
                for e in rd.flatten() {
                    let name = e.file_name().to_string_lossy().to_string();
                    if name.starts_with(prefix.as_str()) && std::fs::remove_file(e.path()).is_ok() {
                        n += 1;
                        println!("deleted {}", e.path().display());
                    }
                }
            }
            if n == 0 { eprintln!("no session matching {prefix:?}"); 1 } else { 0 }
        }
        _ => {
            eprintln!("usage: cheap-skydive sessions list [--json] | show <prefix> | delete <prefix>");
            2
        }
    }
}

// ---------------------------------------------------------------- app

struct Conversation {
    state: Arc<Mutex<AgentState>>,
    /// Session JSON this conversation was loaded from / will reload from (None = unsaved draft).
    session_path: Option<PathBuf>,
}

struct App {
    conversations: Vec<Conversation>,
    selected: usize,
    settings: Settings,
    settings_open: bool,
    input: String,
    api_key: String,
    icon_tex: Option<egui::TextureHandle>,
    trash_tex: Option<egui::TextureHandle>,
    pending_delete: Option<(usize, std::time::Instant)>,
    delete_all_armed: bool,
    delete_all_at: std::time::Instant,
    last_refresh: std::time::Instant,
    key_input: String,
    key_reveal: bool,
    key_clear_armed: bool,
    key_clear_at: Option<std::time::Instant>,
    // dictation
    recorder: Option<std::process::Child>,
    rec_path: PathBuf,
    asr_rx: Option<Receiver<Result<String, String>>>,
    asr_busy: bool,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        paths::ensure_dirs();
        let mut settings = Settings::load("");
        let api_key = load_api_key_for(&settings.provider);
        settings.request_models();
        settings.save();
        // App emblem shown in the top bar (same PNG the desktop icon is built from).
        let icon_tex = image::load_from_memory(include_bytes!("../assets/cheap-skydive-256.png")).ok().map(|im| {
            let rgb = im.to_rgb8();
            let (w, h) = rgb.dimensions();
            let mut rgba = Vec::with_capacity((w as usize) * (h as usize) * 4);
            for px in rgb.pixels() {
                rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
            let cimg = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
            cc.egui_ctx.load_texture("app-icon", cimg, egui::TextureOptions::LINEAR)
        });
        // Rubbish-bin icon for the conversation delete buttons (rendered from app/assets/trash.svg).
        let trash_tex = image::load_from_memory(include_bytes!("../assets/trash-96.png")).ok().map(|im| {
            let rgb = im.to_rgba8();
            let (w, h) = rgb.dimensions();
            let cimg = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgb.into_raw());
            cc.egui_ctx.load_texture("trash-icon", cimg, egui::TextureOptions::LINEAR)
        });
        let mut conversations: Vec<Conversation> = agent::load_sessions()
            .into_iter()
            .map(|(p, st)| Conversation { state: Arc::new(Mutex::new(st)), session_path: Some(p) })
            .collect();
        if conversations.is_empty() {
            conversations.push(Conversation { state: Arc::new(Mutex::new(AgentState::default())), session_path: None });
        }
        Self {
            conversations,
            selected: 0,
            settings,
            settings_open: false,
            input: String::new(),
            api_key,
            icon_tex,
            trash_tex,
            pending_delete: None,
            delete_all_armed: false,
            delete_all_at: std::time::Instant::now(),
            last_refresh: std::time::Instant::now(),
            key_input: String::new(),
            key_reveal: false,
            key_clear_armed: false,
            key_clear_at: None,
            recorder: None,
            rec_path: std::env::temp_dir().join("cheap-skydive-dictation.wav"),
            asr_rx: None,
            asr_busy: false,
        }
    }

    fn selected_state(&self) -> Arc<Mutex<AgentState>> {
        self.conversations[self.selected].state.clone()
    }

    fn send_prompt(&mut self, ctx: &egui::Context) {
        let text = self.input.trim().to_string();
        if text.is_empty() {
            return;
        }
        if self.selected_state().lock().unwrap().running {
            return;
        }
        // Continue the selected thread when it already has content
        // (multi-turn conversation); an empty/new chat starts fresh.
        // Use "+ New" for a fresh topic.
        let (continuing, continue_context) = {
            let st = self.selected_state();
            let s = st.lock().unwrap();
            if s.goal.is_empty() && s.lines.is_empty() {
                (false, String::new())
            } else {
                let mut ctx = String::new();
                for l in &s.lines {
                    match l.kind {
                        LineKind::Goal => {
                            ctx.push_str("User: ");
                            ctx.push_str(l.text.strip_prefix("GOAL: ").unwrap_or(&l.text));
                            ctx.push('\n');
                        }
                        LineKind::Done => {
                            ctx.push_str("Assistant: ");
                            ctx.push_str(l.text.strip_prefix("DONE: ").unwrap_or(&l.text));
                            ctx.push('\n');
                        }
                        LineKind::Blocked => {
                            ctx.push_str("Assistant (blocked report): ");
                            ctx.push_str(l.text.strip_prefix("BLOCKED: ").unwrap_or(&l.text));
                            ctx.push('\n');
                        }
                        _ => {}
                    }
                }
                let total = ctx.chars().count();
                let ctx = if total > 6000 { ctx.chars().skip(total - 6000).collect() } else { ctx };
                (true, ctx)
            }
        };
        self.input.clear();
        let state = self.selected_state();
        let (base_url, auth_style, cfg_key, tts_base_url, tts_api_key, tts_auth_style, kiro_brain) =
            resolve_endpoints(&self.settings, &self.api_key);
        let cfg = AgentConfig {
            api_key: cfg_key,
            base_url,
            auth_style,
            tts_model: self.settings.tts_model.clone(),
            tts_base_url,
            tts_api_key,
            tts_auth_style,
            kiro_brain,
            brain_model: self.settings.brain_model.clone(),
            eye_model: self.settings.eye_model.clone(),
            switch_side: self.settings.switch_side,
            max_side: self.settings.max_side,
            overlap: self.settings.overlap,
            upscale: self.settings.upscale,
            source: "gui".into(),
            append_to_existing: continuing,
            continue_context,
            focus_on_done: {
                let ctx = ctx.clone();
                Some(Arc::new(move || {
                    // Un-minimize (works on Wayland), then focus/raise; also
                    // flash the dock icon in case Wayland focus-stealing
                    // prevention refuses the focus itself.
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                        egui::UserAttentionType::Informational,
                    ));
                }))
            },
            ..Default::default()
        };
        let repaint: Arc<dyn Fn() + Send + Sync> = {
            let ctx = ctx.clone();
            Arc::new(move || ctx.request_repaint())
        };
        agent::spawn_agent(text, cfg, state, repaint);
    }

    fn toggle_mic(&mut self, ctx: &egui::Context) {
        if self.recorder.is_some() {
            // stop recording
            if let Some(mut child) = self.recorder.take() {
                let pid = child.id();
                let _ = std::process::Command::new("kill").arg("-INT").arg(pid.to_string()).status();
                let _ = child.wait();
            }
            // transcribe in background
            let path = self.rec_path.clone();
            let (base, api_key, auth_style, model) = if self.settings.asr_models().is_empty() && self.settings.provider != "evren" {
                // Provider has no ASR models (e.g. OpenCode Go): keep dictation on EVREN.
                ("https://evren-llmapi.ssyz.org.tr/v1".to_string(), load_api_key_for("evren"), "x-api-key".to_string(), "qwen3-asr-1.7b".to_string())
            } else {
                (self.settings.base_url.clone(), self.api_key.clone(), self.settings.effective_auth(), self.settings.asr_model.clone())
            };
            let (tx, rx) = mpsc::channel();
            self.asr_rx = Some(rx);
            self.asr_busy = true;
            std::thread::spawn(move || {
                let res = transcribe(&base, &api_key, &auth_style, &model, &path);
                let _ = tx.send(res);
            });
        } else {
            // start recording 16 kHz mono wav
            let child = std::process::Command::new("arecord")
                .args(["-q", "-f", "S16_LE", "-r", "16000", "-c", "1", "-t", "wav"])
                .arg(&self.rec_path)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
            match child {
                Ok(c) => {
                    self.recorder = Some(c);
                }
                Err(e) => {
                    self.settings.models_error = format!("cannot start arecord: {e}");
                }
            }
        }
        ctx.request_repaint();
    }

    fn poll_asr(&mut self) {
        if let Some(rx) = &self.asr_rx {
            if let Ok(res) = rx.try_recv() {
                self.asr_busy = false;
                match res {
                    Ok(text) => {
                        if !self.input.is_empty() {
                            self.input.push(' ');
                        }
                        self.input.push_str(text.trim());
                    }
                    Err(e) => self.settings.models_error = format!("dictation failed: {e}"),
                }
                self.asr_rx = None;
            }
        }
    }

    fn group_dims(&self) -> Vec<GroupDim> {
        // Fixed nesting order: Month > Week > Weekday > Day.
        let mut dims = Vec::new();
        if self.settings.group_month { dims.push(GroupDim::Month); }
        if self.settings.group_week { dims.push(GroupDim::Week); }
        if self.settings.group_weekday { dims.push(GroupDim::Weekday); }
        if self.settings.group_day { dims.push(GroupDim::Day); }
        dims
    }

    fn remove_session_files(started: &str) {
        if started.is_empty() {
            return;
        }
        for dir in paths::sessions_dirs() {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if name.starts_with(started) {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }

    fn delete_conversation(&mut self, i: usize) {
        if i >= self.conversations.len() {
            return;
        }
        let started = self.conversations[i].state.lock().unwrap().started.clone();
        Self::remove_session_files(&started);
        self.conversations.remove(i);
        self.pending_delete = None;
        if self.conversations.is_empty() {
            self.conversations.push(Conversation { state: Arc::new(Mutex::new(AgentState::default())), session_path: None });
        }
        if self.selected >= self.conversations.len() {
            self.selected = self.conversations.len() - 1;
        } else if i < self.selected {
            self.selected -= 1;
        }
    }

    fn delete_all(&mut self) {
        for c in self.conversations.iter() {
            let started = c.state.lock().unwrap().started.clone();
            Self::remove_session_files(&started);
        }
        self.conversations.retain(|c| c.state.lock().unwrap().running);
        self.delete_all_armed = false;
        self.pending_delete = None;
        if self.conversations.is_empty() {
            self.conversations.push(Conversation { state: Arc::new(Mutex::new(AgentState::default())), session_path: None });
        }
        self.selected = self.conversations.len() - 1;
    }

    /// Merge sessions found on disk (e.g. finished by a `cheap-skydive run`
    /// CLI call while the GUI is open) into the list; drop ones deleted on disk.
    fn reload_sessions(&mut self) {
        let sel_key = self.conversations.get(self.selected).map(|c| {
            let st = c.state.lock().unwrap();
            (st.started.clone(), st.goal.clone())
        });
        for (path, st) in agent::load_sessions() {
            let key = (st.started.clone(), st.goal.clone());
            let pos = self.conversations.iter().position(|c| {
                if c.session_path.as_ref() == Some(&path) {
                    return true;
                }
                let cur = c.state.lock().unwrap();
                !cur.started.is_empty() && (cur.started.clone(), cur.goal.clone()) == key
            });
            match pos {
                Some(i) => {
                    if self.conversations[i].session_path.is_none() {
                        self.conversations[i].session_path = Some(path.clone());
                    }
                    let mut cur = self.conversations[i].state.lock().unwrap();
                    if !cur.running {
                        *cur = st;
                    }
                }
                None => {
                    self.conversations.push(Conversation { state: Arc::new(Mutex::new(st)), session_path: Some(path) });
                }
            }
        }
        self.conversations.retain(|c| {
            let st = c.state.lock().unwrap();
            st.running || c.session_path.as_ref().map(|p| p.exists()).unwrap_or(true)
        });
        if self.conversations.is_empty() {
            self.conversations.push(Conversation { state: Arc::new(Mutex::new(AgentState::default())), session_path: None });
        }
        if let Some(k) = sel_key {
            if let Some(pos) = self.conversations.iter().position(|c| {
                let st = c.state.lock().unwrap();
                (st.started.clone(), st.goal.clone()) == k
            }) {
                self.selected = pos;
            }
        }
        if self.selected >= self.conversations.len() {
            self.selected = self.conversations.len() - 1;
        }
    }

    fn render_conv_row(&mut self, ui: &mut egui::Ui, m: &ConvMeta, del: &mut Option<usize>) {
        let selected = self.selected == m.idx;
        let armed = self.pending_delete.map(|(i, _)| i) == Some(m.idx);
        ui.horizontal(|ui| {
            let btn_w = 34.0f32;
            let text_w = (ui.available_width() - btn_w - 8.0).max(70.0);
            let mut clicked = false;
            let resp = ui.allocate_ui_with_layout(
                egui::vec2(text_w, 0.0),
                egui::Layout::left_to_right(egui::Align::TOP),
                |ui| {
                    ui.set_max_width(text_w);
                    let label = format!("{}\n{} · {}", m.title, m.sub, m.date_line);
                    let r = ui.add(egui::SelectableLabel::new(selected, egui::RichText::new(label).size(12.5)));
                    if r.clicked() {
                        clicked = true;
                    }
                    let r = r.on_hover_text(format!("{}\nstarted: {}", m.title, if m.started.is_empty() { "(draft)" } else { &m.started }));
                    r
                },
            ).inner;
            if clicked {
                self.selected = m.idx;
                self.pending_delete = None;
            }
            // Right-click -> Delete (immediate, the explicit menu is the confirmation).
            let row_text = format!("{}\n{} · {}", m.title, m.sub, m.date_line);
            resp.context_menu(|ui| {
                if ui.button("Copy").clicked() {
                    copy_text_to_clipboard(ui.ctx(), &row_text);
                    ui.close_menu();
                }
                if ui.button("Delete this conversation").clicked() {
                    *del = Some(m.idx);
                    ui.close_menu();
                }
            });
            if !m.running {
                // Trash-can SVG icon (embedded PNG); while armed show a red "?"
                // confirm button instead. Plain "x" is the fallback if the
                // icon texture failed to load (default font has no ✕ glyph).
                let r = if armed {
                    let btn = egui::Button::new(egui::RichText::new("?").color(egui::Color32::from_rgb(255, 90, 90)).strong().size(14.0))
                        .min_size(egui::vec2(30.0, 28.0));
                    ui.add(btn).on_hover_text("Click again to delete this conversation")
                } else if let Some(tex) = &self.trash_tex {
                    ui.add(
                        egui::ImageButton::new(egui::Image::new((tex.id(), egui::vec2(17.0, 17.0))))
                            .tint(egui::Color32::WHITE),
                    )
                    .on_hover_text("Delete this conversation")
                } else {
                    let btn = egui::Button::new(egui::RichText::new("x").color(egui::Color32::from_rgb(235, 150, 150)).strong().size(14.0))
                        .min_size(egui::vec2(30.0, 28.0));
                    ui.add(btn).on_hover_text("Delete this conversation")
                };
                if r.clicked() {
                    if armed {
                        *del = Some(m.idx);
                    } else {
                        self.pending_delete = Some((m.idx, std::time::Instant::now()));
                    }
                }
            }
        });
        ui.add_space(2.0);
    }

    fn render_conv_list(&mut self, ui: &mut egui::Ui, items: &[ConvMeta], del: &mut Option<usize>) {
        for m in items {
            self.render_conv_row(ui, m, del);
            if del.is_some() {
                break;
            }
        }
    }

    /// Recursive collapsible grouping: one nesting level per enabled dimension.
    fn render_grouped(&mut self, ui: &mut egui::Ui, items: Vec<ConvMeta>, dims: &[GroupDim], prefix: &str, del: &mut Option<usize>) {
        if dims.is_empty() || items.is_empty() {
            self.render_conv_list(ui, &items, del);
            return;
        }
        let dim = dims[0];
        let mut groups: Vec<(String, String, Vec<ConvMeta>)> = Vec::new();
        for m in &items {
            let Some(d) = &m.date else { continue };
            let (key, label) = group_key(dim, d);
            match groups.iter_mut().find(|g| g.0 == key) {
                Some(g) => g.2.push(m.clone()),
                None => groups.push((key, label, vec![m.clone()])),
            }
        }
        if dim == GroupDim::Weekday {
            groups.sort_by(|a, b| {
                let ka: usize = a.0.parse().unwrap_or(9);
                let kb: usize = b.0.parse().unwrap_or(9);
                ka.cmp(&kb)
            });
        }
        // Best practice: an intermediate level that does not split this set
        // (a single group) carries no information — skip it entirely (no
        // header, no extra indent). E.g. Weekday "Saturday" holding only the
        // day "Sat 19 Dec", or a month/week containing a single day.
        // BUT if no header has been shown yet in this branch (prefix empty),
        // the deepest enabled level always renders its header — otherwise
        // with all chats on one day every toggle would look like a no-op.
        // Symmetrically, a single-group leaf under an already-shown header
        // (Saturday) renders rows directly instead of a duplicate day header.
        if groups.len() == 1 && dims.len() > 1 {
            self.render_grouped(ui, items, &dims[1..], prefix, del);
            return;
        }
        if groups.len() == 1 && dims.len() == 1 && !prefix.is_empty() {
            self.render_conv_list(ui, &items, del);
            return;
        }
        for (key, label, gitems) in groups {
            if del.is_some() {
                break;
            }
            let new_prefix = format!("{prefix}/{key}");
            let count = gitems.len();
            egui::CollapsingHeader::new(format!("{} ({})", label, count))
                .id_salt(("hist-grp", new_prefix.clone()))
                .default_open(prefix.is_empty())
                .show(ui, |ui| {
                    self.render_grouped(ui, gitems, &dims[1..], &new_prefix, del);
                });
        }
    }

    fn render_history(&mut self, ui: &mut egui::Ui) {
        if let Some((_, at)) = self.pending_delete {
            if at.elapsed() > std::time::Duration::from_secs(4) {
                self.pending_delete = None;
            }
        }
        if self.delete_all_armed && self.delete_all_at.elapsed() > std::time::Duration::from_secs(5) {
            self.delete_all_armed = false;
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.strong("History");
            if ui.small_button("+ New").clicked() {
                self.conversations.push(Conversation { state: Arc::new(Mutex::new(AgentState::default())), session_path: None });
                self.selected = self.conversations.len() - 1;
                self.pending_delete = None;
            }
            if ui.small_button("↻").on_hover_text("Reload history from disk (also picks up CLI runs)").clicked() {
                self.reload_sessions();
                self.last_refresh = std::time::Instant::now();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let armed = self.delete_all_armed;
                let txt = if armed { "Sure?" } else { "Delete all" };
                let col = if armed { egui::Color32::from_rgb(255, 90, 90) } else { egui::Color32::from_gray(190) };
                if ui.add(egui::Button::new(egui::RichText::new(txt).color(col).size(11.5))).on_hover_text("Delete all recorded conversations").clicked() {
                    if armed {
                        self.delete_all();
                    } else {
                        self.delete_all_armed = true;
                        self.delete_all_at = std::time::Instant::now();
                    }
                }
            });
        });
        egui::CollapsingHeader::new("Group by")
            .id_salt("group-by")
            .default_open(true)
            .show(ui, |ui| {
                let mut changed = false;
                changed |= ui.checkbox(&mut self.settings.group_month, "Month").changed();
                changed |= ui.checkbox(&mut self.settings.group_week, "Week").changed();
                changed |= ui.checkbox(&mut self.settings.group_weekday, "Weekday").changed();
                changed |= ui.checkbox(&mut self.settings.group_day, "Day").changed();
                if changed {
                    self.settings.save();
                }
                ui.small("Checked dimensions nest in this order: Month › Week › Weekday › Day. A single-group level is skipped when a header already shows above it; the deepest level always shows. None checked = flat list.");
            });
        ui.separator();

        // Snapshot of list metadata (cloning strings keeps borrows simple while rendering).
        let mut metas: Vec<ConvMeta> = self.conversations.iter().enumerate().map(|(i, c)| {
            let st = c.state.lock().unwrap();
            let mut title = if st.goal.trim().is_empty() { "(empty chat)".to_string() } else { st.short_goal() };
            if st.source == "cli" {
                title.push_str("  [CLI]");
            }
            let sub = if st.running { format!("working… step {}", st.step) } else { st.status.clone() };
            let date = conv_date(&st);
            let date_line = match &date {
                Some(d) => format!(
                    "{} {} {} {:02}:{:02}",
                    WEEKDAY_SHORT[d.weekday_mon as usize], d.day, MONTH_SHORT[(d.month.max(1) - 1) as usize], d.hour, d.minute
                ),
                None => String::new(),
            };
            ConvMeta { idx: i, title, sub, running: st.running, started: st.started.clone(), date, date_line }
        }).collect();
        metas.sort_by(|a, b| match (a.started.is_empty(), b.started.is_empty()) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => b.started.cmp(&a.started).then(a.idx.cmp(&b.idx)),
        });

        let dims = self.group_dims();
        let mut del: Option<usize> = None;
        egui::ScrollArea::vertical().id_salt("conv-list").auto_shrink([false, false]).show(ui, |ui| {
            let (undated, dated): (Vec<ConvMeta>, Vec<ConvMeta>) = metas.into_iter().partition(|m| m.date.is_none());
            if !undated.is_empty() {
                self.render_conv_list(ui, &undated, &mut del);
            }
            self.render_grouped(ui, dated, &dims, "", &mut del);
        });
        if let Some(i) = del {
            self.delete_conversation(i);
        }
    }
}

fn transcribe(base_url: &str, api_key: &str, auth_style: &str, model: &str, wav: &Path) -> Result<String, String> {
    let bytes = std::fs::read(wav).map_err(|e| format!("cannot read wav: {e}"))?;
    if bytes.len() < 200 {
        return Err("recording empty".into());
    }
    let boundary = "----cheapskydiveboundary7e2a";
    let mut body: Vec<u8> = Vec::new();
    body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{model}\r\n").as_bytes());
    body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n").as_bytes());
    body.extend_from_slice(&bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let url = format!("{}/audio/transcriptions", base_url.trim_end_matches('/'));
    let resp = ureq::post(&url)
        .set(locate::auth_header_name(auth_style), &locate::auth_header_value(auth_style, api_key))
        .set("Content-Type", &format!("multipart/form-data; boundary={boundary}"))
        .timeout(std::time::Duration::from_secs(120))
        .send_bytes(&body)
        .map_err(|e| match e {
            ureq::Error::Status(code, r) => format!("ASR HTTP {code}: {}", r.into_string().unwrap_or_default().chars().take(200).collect::<String>()),
            e => format!("ASR request failed: {e}"),
        })?;
    let v: serde_json::Value = resp.into_json().map_err(|e| format!("ASR bad JSON: {e}"))?;
    Ok(v["text"].as_str().unwrap_or("").to_string())
}

// ---------------------------------------------------------------- ui helpers

fn line_color(kind: LineKind) -> egui::Color32 {
    match kind {
        LineKind::Goal => egui::Color32::from_rgb(240, 210, 80),
        LineKind::Brain => egui::Color32::from_rgb(160, 180, 255),
        LineKind::ToolCall => egui::Color32::from_rgb(120, 220, 240),
        LineKind::ToolResult => egui::Color32::from_rgb(180, 200, 180),
        LineKind::Eyes => egui::Color32::from_rgb(150, 160, 190),
        LineKind::Error => egui::Color32::from_rgb(240, 90, 90),
        LineKind::Done => egui::Color32::from_rgb(120, 230, 140),
        LineKind::Blocked => egui::Color32::from_rgb(255, 160, 80),
    }
}

fn pretty_args(args: &str) -> String {
    serde_json::from_str::<serde_json::Value>(args)
        .map(|v| serde_json::to_string_pretty(&v).unwrap_or_else(|_| args.to_string()))
        .unwrap_or_else(|_| args.to_string())
}

fn fmt_dur(secs: f64) -> String {
    if secs < 60.0 {
        format!("{secs:.1}s")
    } else {
        format!("{}m {:02}s", (secs / 60.0).floor() as u64, (secs % 60.0).round() as u64)
    }
}

// ---------------------------------------------------------------- history grouping

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum GroupDim {
    Month,
    Week,
    Weekday,
    Day,
}

#[derive(Clone, Debug)]
struct ConvDate {
    year: i64,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    weekday_mon: u32, // 0 = Monday .. 6 = Sunday
    iso_year: i64,
    iso_week: u32,
    monday: (i64, u32, u32),
    sunday: (i64, u32, u32),
}

const MONTH_NAMES: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const MONTH_SHORT: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const WEEKDAY_NAMES: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const WEEKDAY_SHORT: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    // Howard Hinnant's days_from_civil (inverse of agent::epoch_to_utc)
    let y_adj = if m <= 2 { y - 1 } else { y };
    let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe = (y_adj - era * 400) as i64;
    let mp = if m > 2 { (m - 3) as i64 } else { (m + 9) as i64 };
    let doy = (153 * mp + 2) / 5 + (d as i64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { (mp + 3) as u32 } else { (mp - 9) as u32 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn local_offset_secs() -> i64 {
    use std::sync::OnceLock;
    static OFF: OnceLock<i64> = OnceLock::new();
    *OFF.get_or_init(|| {
        let Ok(out) = std::process::Command::new("date").arg("+%z").output() else { return 0 };
        let t = String::from_utf8_lossy(&out.stdout);
        let t = t.trim();
        let (sign, digits) = if let Some(r) = t.strip_prefix('-') {
            (-1i64, r)
        } else {
            (1i64, t.strip_prefix('+').unwrap_or(t))
        };
        let hh: i64 = digits.get(0..2).and_then(|x| x.parse().ok()).unwrap_or(0);
        let mm: i64 = digits.get(2..4).and_then(|x| x.parse().ok()).unwrap_or(0);
        sign * (hh * 3600 + mm * 60)
    })
}

fn conv_date(s: &AgentState) -> Option<ConvDate> {
    let epoch: i64 = if s.started_epoch > 0 {
        s.started_epoch as i64
    } else {
        // Parse the legacy "YYYYMMDD_HHMMSS" (UTC) stamp.
        let t = &s.started;
        if t.len() < 15 {
            return None;
        }
        let y: i64 = t.get(0..4)?.parse().ok()?;
        let mo: u32 = t.get(4..6)?.parse().ok()?;
        let d: u32 = t.get(6..8)?.parse().ok()?;
        let h: i64 = t.get(9..11)?.parse().ok()?;
        let mi: i64 = t.get(11..13)?.parse().ok()?;
        let se: i64 = t.get(13..15)?.parse().ok()?;
        days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + se
    };
    let local = epoch + local_offset_secs();
    let days = local.div_euclid(86400);
    let tod = local.rem_euclid(86400);
    let (year, month, day) = civil_from_days(days);
    let weekday_mon = ((days + 3).rem_euclid(7)) as u32; // 1970-01-01 was Thursday (=3)
    let monday_days = days - weekday_mon as i64;
    let thursday_days = monday_days + 3;
    let (iso_year, _, _) = civil_from_days(thursday_days);
    let jan1 = days_from_civil(iso_year, 1, 1);
    let jan1_wd = ((jan1 + 3).rem_euclid(7)) as i64;
    let first_thursday = jan1 + (3 - jan1_wd).rem_euclid(7);
    let iso_week = ((thursday_days - first_thursday) / 7 + 1) as u32;
    Some(ConvDate {
        year,
        month,
        day,
        hour: (tod / 3600) as u32,
        minute: ((tod % 3600) / 60) as u32,
        weekday_mon,
        iso_year,
        iso_week,
        monday: civil_from_days(monday_days),
        sunday: civil_from_days(monday_days + 6),
    })
}

fn group_key(dim: GroupDim, d: &ConvDate) -> (String, String) {
    match dim {
        GroupDim::Month => (
            format!("{:04}-{:02}", d.year, d.month),
            format!("{} {}", MONTH_NAMES[(d.month.max(1) - 1) as usize], d.year),
        ),
        GroupDim::Week => {
            let (my, mm, md) = d.monday;
            let (sy, sm, sd) = d.sunday;
            (
                format!("{}-W{:02}", d.iso_year, d.iso_week),
                format!(
                    "{} · Week {} ({} {} – {})",
                    d.iso_year, d.iso_week, md, MONTH_SHORT[(mm.max(1) - 1) as usize],
                    if sy == my { format!("{sd} {}", MONTH_SHORT[(sm.max(1) - 1) as usize]) } else { format!("{sd} {} {}", MONTH_SHORT[(sm.max(1) - 1) as usize], sy) }
                ),
            )
        }
        GroupDim::Weekday => (
            format!("{}", d.weekday_mon),
            WEEKDAY_NAMES[d.weekday_mon as usize].to_string(),
        ),
        GroupDim::Day => (
            format!("{:04}-{:02}-{:02}", d.year, d.month, d.day),
            format!("{} {} {} {}", WEEKDAY_SHORT[d.weekday_mon as usize], d.day, MONTH_SHORT[(d.month.max(1) - 1) as usize], d.year),
        ),
    }
}

#[derive(Clone)]
struct ConvMeta {
    idx: usize,
    title: String,
    sub: String,
    running: bool,
    started: String,
    date: Option<ConvDate>,
    date_line: String,
}

/// Copy text to the system clipboard: egui's built-in copy plus an external
/// wl-copy (Wayland) / xclip (X11) fallback so it also works when the egui
/// clipboard feature is not compiled in. Best-effort, never panics.
fn copy_text_to_clipboard(ctx: &egui::Context, text: &str) {
    ctx.copy_text(text.to_string());
    use std::io::Write as _;
    for (prog, args) in [
        ("wl-copy", &[][..]),
        ("xclip", &["-selection", "clipboard"][..]),
    ] {
        let mut cmd = std::process::Command::new(prog);
        cmd.args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        if prog == "wl-copy" && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            // GUI may be launched under X11 (env -u WAYLAND_DISPLAY); wl-copy
            // still needs a Wayland display to reach the compositor clipboard.
            cmd.env("WAYLAND_DISPLAY", "wayland-0");
        }
        if let Ok(mut child) = cmd.spawn() {
            if let Some(mut si) = child.stdin.take() {
                let _ = si.write_all(text.as_bytes());
            }
            // wl-copy forks into the background once stdin reaches EOF, so
            // waiting is short; only stop trying tools on real success.
            if let Ok(status) = child.wait() {
                if status.success() {
                    return;
                }
            }
        }
    }
}

fn paste_from_clipboard() -> Option<String> {
    for (prog, args) in [
        ("wl-paste", &["--no-newline"][..]),
        ("xclip", &["-selection", "clipboard", "-o"][..]),
    ] {
        if let Ok(out) = std::process::Command::new(prog).args(args).output() {
            let t = String::from_utf8_lossy(&out.stdout).to_string();
            if !t.is_empty() {
                return Some(t);
            }
        }
    }
    None
}

/// Right-click menu with "Copy" for a piece of text (conversation bubbles etc.).
fn add_copy_menu(resp: &egui::Response, text: &str) {
    let owned = text.to_string();
    resp.context_menu(move |ui| {
        if ui.button("Copy").clicked() {
            copy_text_to_clipboard(ui.ctx(), &owned);
            ui.close_menu();
        }
    });
}

/// Brain/planner seconds for display: the structured counter on new
/// sessions; for older ones, fall back to summing the `brain (12.3s):`
/// latencies embedded in log lines (planner/untimed calls are lost there).
fn display_brain_secs(s: &AgentState) -> f64 {
    if s.brain_secs > 0.0 {
        return s.brain_secs;
    }
    let mut sum = 0.0;
    for l in &s.lines {
        if l.kind == LineKind::Brain {
            if let Some(rest) = l.text.strip_prefix("brain (") {
                if let Some(end) = rest.find(')') {
                    if let Ok(v) = rest[..end].parse::<f64>() {
                        sum += v;
                    }
                }
            }
        }
    }
    sum
}

fn bubble(ui: &mut egui::Ui, text: &str, fill: egui::Color32, text_color: egui::Color32, right: bool) {
    let max_w = (ui.available_width() * 0.72).max(200.0);
    let mut label_resp: Option<egui::Response> = None;
    if right {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
            egui::Frame::none().fill(fill).rounding(10.0).inner_margin(10.0).show(ui, |ui| {
                ui.set_max_width(max_w);
                let r = ui.add(egui::Label::new(egui::RichText::new(text).color(text_color).size(13.5)).wrap().selectable(true));
                label_resp = Some(r);
            });
        });
    } else {
        egui::Frame::none().fill(fill).rounding(10.0).inner_margin(10.0).show(ui, |ui| {
            ui.set_max_width(max_w);
            let r = ui.add(egui::Label::new(egui::RichText::new(text).color(text_color).size(13.5)).wrap().selectable(true));
            label_resp = Some(r);
        });
    }
    if let Some(r) = &label_resp {
        add_copy_menu(r, text);
    }
    if right {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
            if ui.small_button("Copy").clicked() {
                copy_text_to_clipboard(ui.ctx(), text);
            }
        });
    } else if ui.small_button("Copy").clicked() {
        copy_text_to_clipboard(ui.ctx(), text);
    }
    ui.add_space(4.0);
}

fn render_tool_details(ui: &mut egui::Ui, t: &ToolEvent) {
    ui.horizontal(|ui| {
        if ui.small_button("Copy result").clicked() {
            copy_text_to_clipboard(ui.ctx(), &t.result);
        }
        if ui.small_button("Copy args").clicked() {
            copy_text_to_clipboard(ui.ctx(), &pretty_args(&t.args));
        }
    });
    egui::Grid::new(format!("tool-grid-{}", t.id)).num_columns(2).show(ui, |ui| {
        ui.strong("Used by");
        let r = ui.label(&t.agent);
        add_copy_menu(&r, &t.agent);
        ui.end_row();
        ui.strong("Args");
        let pargs = pretty_args(&t.args);
        let r = ui.monospace(pargs.clone());
        add_copy_menu(&r, &pargs);
        ui.end_row();
        ui.strong("Duration");
        let dur_txt = format!("{:.2}s {}", t.duration, if t.in_progress { "(running)" } else { "" });
        let r = ui.label(&dur_txt);
        add_copy_menu(&r, &dur_txt);
        ui.end_row();
        ui.strong("Tokens");
        let tok_txt = format!(
            "{} in / {} out · {:.4} CR (eyes part{})",
            t.tokens_in, t.tokens_out, t.credits,
            if t.tokens_in == 0 && t.tokens_out == 0 { " n/a" } else { "" }
        );
        let r = ui.label(&tok_txt);
        add_copy_menu(&r, &tok_txt);
        ui.end_row();
    });
    if !t.eyes.is_empty() {
        ui.add_space(2.0);
        ui.strong(format!("Eyes model steps ({} lines):", t.eyes.len()));
        egui::ScrollArea::vertical().id_salt(format!("eyes-{}", t.id)).max_height(90.0).show(ui, |ui| {
            for line in &t.eyes {
                let r = ui.monospace(egui::RichText::new(line).color(egui::Color32::from_rgb(160, 170, 200)).size(11.5));
                add_copy_menu(&r, line);
            }
        });
    }
    if let Some(shot) = &t.screenshot {
        ui.add_space(2.0);
        ui.strong("Screenshot sent to VLM:");
        if let Some(tex) = ui.ctx().skydive_texture(shot) {
            let sz = tex.size_vec2();
            let scale: f32 = (260.0 / sz.x).min(170.0 / sz.y);
            ui.image(egui::load::SizedTexture::new(tex.id(), egui::vec2(sz.x * scale, sz.y * scale)));
        } else {
            ui.monospace(format!("cannot load {}", shot.display()));
        }
    }
    ui.add_space(2.0);
    ui.strong("Result:");
    let result = if t.result.chars().count() > 1200 { format!("{}…", t.result.chars().take(1200).collect::<String>()) } else { t.result.clone() };
    let r = ui.add(egui::Label::new(egui::RichText::new(result).monospace().size(11.5)).wrap().selectable(true));
    add_copy_menu(&r, &t.result);
}

trait CtxExt {
    fn skydive_texture(&self, path: &PathBuf) -> Option<egui::TextureHandle>;
}

impl CtxExt for egui::Context {
    fn skydive_texture(&self, path: &PathBuf) -> Option<egui::TextureHandle> {
        self.data_mut(|d| d.get_temp::<egui::TextureHandle>(egui::Id::new(("tex", path)))).or_else(|| {
            let im = image::open(path).ok()?;
            let rgb = im.to_rgb8();
            let (w, h) = rgb.dimensions();
            let mut rgba = Vec::with_capacity((w as usize) * (h as usize) * 4);
            for p in rgb.pixels() {
                rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
            }
            let cimg = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
            let handle = self.load_texture(format!("shot-{}", path.display()), cimg, egui::TextureOptions::LINEAR);
            self.data_mut(|d| d.insert_temp(egui::Id::new(("tex", path)), handle.clone()));
            Some(handle)
        })
    }
}

// ---------------------------------------------------------------- app update

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_asr();
        self.settings.poll_models(ctx);
        if self.last_refresh.elapsed() >= std::time::Duration::from_secs(2) {
            self.last_refresh = std::time::Instant::now();
            self.reload_sessions();
        }
        let snapshot = self.selected_state().lock().unwrap().clone();

        // ---------------- top bar ----------------
        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if let Some(tex) = &self.icon_tex {
                    ui.add(egui::Image::new((tex.id(), egui::vec2(26.0, 26.0))));
                }
                ui.heading("Cheap Skydive");
                ui.separator();
                ui.label(format!("{}", if snapshot.running { format!("working… step {} — {}", snapshot.step, snapshot.status) } else if snapshot.goal.is_empty() { "new chat".to_string() } else { snapshot.status.clone() }));
                ui.separator();
                ui.small(format!(
                    "this chat: {} in / {} out · {:.4} CR",
                    snapshot.prompt_tokens, snapshot.completion_tokens, snapshot.credits
                ));
                {
                    let mut tin = 0u64;
                    let mut tout = 0u64;
                    let mut tcr = 0.0;
                    for c in self.conversations.iter() {
                        let st = c.state.lock().unwrap();
                        tin += st.prompt_tokens;
                        tout += st.completion_tokens;
                        tcr += st.credits;
                    }
                    ui.separator();
                    ui.small(format!("session total: {} in / {} out · {:.4} CR", tin, tout, tcr));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(if self.settings_open { "Close settings" } else { "Settings" }).clicked() {
                        self.settings_open = !self.settings_open;
                    }
                    if snapshot.running {
                        if ui.button("Stop").clicked() {
                            for c in self.conversations.iter() {
                                let mut st = c.state.lock().unwrap();
                                if st.running {
                                    st.stop = true;
                                    st.status = "stopping…".into();
                                }
                            }
                        }
                    }
                });
            });
            ui.add_space(4.0);
        });

        // ---------------- left: history (groupable conversations) ----------------
        egui::SidePanel::left("conversations").resizable(true).default_width(260.0).show(ctx, |ui| {
            self.render_history(ui);
        });

        // ---------------- settings window ----------------
        if self.settings_open {
            let mut open = true;
            egui::Window::new("Settings").open(&mut open).resizable(true).default_width(520.0).show(ctx, |ui| {
                ui.strong("Provider");
                ui.horizontal(|ui| {
                    ui.label("Provider:");
                    let cur_label = PROVIDER_PRESETS.iter().find(|p| p.0 == self.settings.provider).map(|p| p.1).unwrap_or("Custom URL");
                    egui::ComboBox::from_id_salt("provider-preset").selected_text(cur_label).show_ui(ui, |ui| {
                        for (id, label, base, auth, _tts) in PROVIDER_PRESETS {
                            if ui.selectable_label(self.settings.provider == *id, *label).clicked() {
                                self.settings.provider = id.to_string();
                                if *id != "custom" && *id != "kiro" {
                                    self.settings.base_url = base.to_string();
                                }
                                if *id == "kiro" {
                                    self.settings.brain_model = "kiro-agent".to_string();
                                }
                                self.settings.auth_style = auth.to_string();
                                self.key_input.clear();
                                self.key_reveal = false;
                                self.key_clear_armed = false;
                                self.api_key = load_api_key_for(id);
                                self.settings.request_models();
                                self.settings.save();
                            }
                        }
                    });
                });
                if self.settings.provider == "custom" || self.settings.provider == "azure" {
                    ui.horizontal(|ui| {
                        ui.label("Base URL:");
                        let resp = ui.add(egui::TextEdit::singleline(&mut self.settings.base_url).desired_width(380.0));
                        if resp.lost_focus() {
                            self.api_key = load_api_key_for(&self.settings.provider);
                            self.settings.request_models();
                        }
                    });
                }
                if self.settings.provider == "custom" {
                    ui.horizontal(|ui| {
                        ui.label("Auth style:");
                        egui::ComboBox::from_id_salt("auth-style").selected_text(self.settings.auth_style.clone()).show_ui(ui, |ui| {
                            for a in ["x-api-key", "bearer", "api-key", "anthropic", "opencode-go"] {
                                if ui.selectable_label(self.settings.auth_style == a, a).clicked() {
                                    self.settings.auth_style = a.to_string();
                                    self.settings.request_models();
                                }
                            }
                        });
                    });
                }
                if self.settings.provider == "kiro" {
                    ui.small("Brain runs through the local kiro-cli binary (text mode, no tool calls); eyes/ASR/TTS use EVREN. Type a kiro model id in the brain field if desired.");
                }
                if self.settings.provider == "kiro" {
                    ui.small("API key: managed by kiro-cli login (not needed here).");
                } else if matches!(self.settings.provider.as_str(), "ollama" | "lmstudio") {
                    ui.small("API key: not needed for local providers.");
                } else {
                    let (resolved_key, source) = resolve_key_with_source(&self.settings.provider);
                    ui.horizontal(|ui| {
                        ui.label("API key:");
                        if resolved_key.is_empty() {
                            ui.colored_label(egui::Color32::from_rgb(240, 90, 90), "● MISSING");
                        } else {
                            let last4: String = resolved_key.chars().rev().take(4).collect::<String>().chars().rev().collect();
                            ui.colored_label(egui::Color32::from_rgb(120, 220, 120), format!("● {source} ·…{last4}"));
                        }
                        if ui.add_enabled(!self.settings.models_loading, egui::Button::new("Reload models")).clicked() {
                            self.settings.request_models();
                        }
                    });
                    ui.horizontal(|ui| {
                        let resp = ui.add(egui::TextEdit::singleline(&mut self.key_input).password(!self.key_reveal).hint_text("Paste API key (Ctrl+V), then Save key").desired_width(250.0));
                        let enter = resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if ui.button(if self.key_reveal { "Hide" } else { "Show" }).clicked() {
                            self.key_reveal = !self.key_reveal;
                        }
                        if ui.button("Paste").clicked() {
                            for (prog, pargs) in [("wl-paste", &["--no-newline"][..]), ("xclip", &["-selection", "clipboard", "-o"][..])] {
                                if let Ok(out) = std::process::Command::new(prog).args(pargs).output() {
                                    let t = String::from_utf8_lossy(&out.stdout).to_string();
                                    if !t.trim().is_empty() {
                                        self.key_input = t;
                                        self.key_reveal = true;
                                        break;
                                    }
                                }
                            }
                        }
                        if ui.button("Save key").clicked() || enter {
                            let value = normalize_key_input(&self.key_input, &self.settings.provider);
                            if !value.is_empty() {
                                let env_name = provider_key_names(&self.settings.provider).first().copied().unwrap_or("EVREN_LLM_API_KEY");
                                write_key_to_file(&keys_env_path(), env_name, Some(&value));
                                self.api_key = value;
                                self.key_input.clear();
                                self.key_reveal = false;
                                self.settings.request_models();
                            }
                        }
                        let clear_label = if self.key_clear_armed { "Confirm clear?" } else { "Clear" };
                        if ui.button(clear_label).clicked() {
                            if self.key_clear_armed {
                                let env_name = provider_key_names(&self.settings.provider).first().copied().unwrap_or("EVREN_LLM_API_KEY");
                                write_key_to_file(&keys_env_path(), env_name, None);
                                self.key_clear_armed = false;
                                self.api_key = load_api_key_for(&self.settings.provider);
                                self.settings.request_models();
                            } else {
                                self.key_clear_armed = true;
                                self.key_clear_at = Some(std::time::Instant::now());
                            }
                        }
                        if self.key_clear_armed {
                            if let Some(at) = self.key_clear_at {
                                if at.elapsed() > std::time::Duration::from_secs(3) {
                                    self.key_clear_armed = false;
                                }
                            }
                        }
                    });
                    ui.small("Saved keys go to ~/.config/evren/keys.env (owner-only, plaintext). Environment variables take precedence over the saved key.");
                }
                if self.settings.models_loading {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Fetching models…");
                    });
                }
                if !self.settings.models_error.is_empty() {
                    ui.colored_label(egui::Color32::from_rgb(240, 90, 90), &self.settings.models_error);
                }
                ui.separator();
                let brain = self.settings.brain_models();
                let vision = self.settings.vision_models();
                let asr = self.settings.asr_models();
                ui.horizontal(|ui| {
                    ui.label("Conversation (brain) model:");
                    ui.add(egui::TextEdit::singleline(&mut self.settings.brain_model).desired_width(240.0));
                    egui::ComboBox::from_id_salt("brain-model").selected_text("pick").show_ui(ui, |ui| {
                        for m in &brain {
                            if ui.selectable_label(&self.settings.brain_model == m, m).clicked() {
                                self.settings.brain_model = m.clone();
                            }
                        }
                    });
                if !self.settings.models.is_empty() && !self.settings.brain_model.is_empty() && !brain.contains(&self.settings.brain_model) { ui.colored_label(egui::Color32::from_rgb(230, 170, 60), format!("{} not in {} list — may not exist or lack this capability", self.settings.brain_model, self.settings.provider)); }
                });
                ui.horizontal(|ui| {
                    ui.label("Vision (VLM) model:");
                    ui.add(egui::TextEdit::singleline(&mut self.settings.eye_model).desired_width(240.0));
                    egui::ComboBox::from_id_salt("vision-model").selected_text("pick").show_ui(ui, |ui| {
                        for m in &vision {
                            if ui.selectable_label(&self.settings.eye_model == m, m).clicked() {
                                self.settings.eye_model = m.clone();
                            }
                        }
                    });
                if !self.settings.models.is_empty() && !self.settings.eye_model.is_empty() && !vision.contains(&self.settings.eye_model) { ui.colored_label(egui::Color32::from_rgb(230, 170, 60), format!("{} not in {} list — may not exist or lack this capability", self.settings.eye_model, self.settings.provider)); }
                });
                ui.horizontal(|ui| {
                    ui.label("Dictation (ASR) model:");
                    ui.add(egui::TextEdit::singleline(&mut self.settings.asr_model).desired_width(240.0));
                    egui::ComboBox::from_id_salt("asr-model").selected_text("pick").show_ui(ui, |ui| {
                        for m in &asr {
                            if ui.selectable_label(&self.settings.asr_model == m, m).clicked() {
                                self.settings.asr_model = m.clone();
                            }
                        }
                    });
                if !self.settings.models.is_empty() && !self.settings.asr_model.is_empty() && !asr.contains(&self.settings.asr_model) { ui.colored_label(egui::Color32::from_rgb(230, 170, 60), format!("{} not in {} list — may not exist or lack this capability", self.settings.asr_model, self.settings.provider)); }
                });
                {
                    let tts = self.settings.tts_models();
                    ui.horizontal(|ui| {
                        ui.label("Speaking (TTS) model:");
                        ui.add(egui::TextEdit::singleline(&mut self.settings.tts_model).desired_width(240.0));
                        egui::ComboBox::from_id_salt("tts-model").selected_text("pick").show_ui(ui, |ui| {
                            for m in &tts {
                                if ui.selectable_label(&self.settings.tts_model == m, m).clicked() {
                                    self.settings.tts_model = m.clone();
                                }
                            }
                        });
                    });
                    if !self.settings.models.is_empty() && !self.settings.tts_model.is_empty() && !tts.contains(&self.settings.tts_model) { ui.colored_label(egui::Color32::from_rgb(230, 170, 60), format!("{} not in {} list — may not exist or lack this capability", self.settings.tts_model, self.settings.provider)); }
                    if tts.is_empty() {
                        ui.small("No TTS models listed for this provider — speaking falls back to EVREN voxcpm2 if an EVREN key is available.");
                    }
                }
                {
                    let selected = [
                        ("brain", self.settings.brain_model.as_str()),
                        ("vision", self.settings.eye_model.as_str()),
                        ("dictation", self.settings.asr_model.as_str()),
                        ("speaking", self.settings.tts_model.as_str()),
                    ];
                    for (role, m) in selected {
                        if self.settings.model_training(m) {
                            ui.colored_label(egui::Color32::from_rgb(230, 150, 60), format!(
                                "⚠ {role} model '{m}' trains on request data — OpenCode Go blocks it until a workspace owner enables \"Allow paid endpoints that train on request data\" in Console → Settings → Privacy, or pick another model."
                            ));
                        }
                    }
                }
                ui.separator();
                ui.strong("Vision locator knobs");
                ui.horizontal(|ui| {
                    ui.label("binary until:");
                    ui.add(egui::DragValue::new(&mut self.settings.switch_side).range(50..=2000));
                    ui.label("stop at:");
                    ui.add(egui::DragValue::new(&mut self.settings.max_side).range(16..=400));
                    ui.label("overlap:");
                    ui.add(egui::DragValue::new(&mut self.settings.overlap).range(0.0..=0.5).speed(0.01));
                    ui.label("upscale:");
                    ui.add(egui::DragValue::new(&mut self.settings.upscale).range(0..=2048));
                });
                ui.separator();
                if ui.button("Save settings").clicked() {
                    self.settings.save();
                }
                ui.small("Models listed live from the gateway /models endpoint.");
            });
            if !open {
                self.settings_open = false;
            }
        }

        // ---------------- bottom: prompt bar ----------------
        egui::TopBottomPanel::bottom("promptbar").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let mic_label = if self.recorder.is_some() { "Stop & transcribe" } else if self.asr_busy { "transcribing…" } else { "Dictate" };
                if ui.add_enabled(!self.asr_busy, egui::Button::new(mic_label)).clicked() {
                    self.toggle_mic(ctx);
                }
                let edit = egui::TextEdit::multiline(&mut self.input)
                    .hint_text("Message…  e.g. open Teams and say hi to Yunus Ayhan  (Enter = send, Shift+Enter = new line)")
                    .desired_rows(2)
                    .desired_width(ui.available_width() - 185.0);
                let resp = ui.add(edit);
                add_copy_menu(&resp, &self.input.clone());
                if ui.small_button("Copy").clicked() {
                    copy_text_to_clipboard(ctx, &self.input.clone());
                }
                if ui.small_button("Paste").clicked() {
                    if let Some(t) = paste_from_clipboard() {
                        self.input.push_str(&t);
                    }
                    resp.request_focus();
                }
                let enter_send = resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
                if ui.add_enabled(!snapshot.running, egui::Button::new("Send")).clicked() || enter_send {
                    self.send_prompt(ctx);
                    resp.request_focus();
                }
            });
            ui.add_space(2.0);
            ui.small(format!("brain: {} · eyes: {} · dictation: {} · speaking: {}", self.settings.brain_model, self.settings.eye_model, self.settings.asr_model, self.settings.tts_model));
            ui.add_space(4.0);
        });

        // ---------------- center: chat thread ----------------
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().id_salt(("chat", self.selected)).stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
                if snapshot.goal.is_empty() && snapshot.lines.is_empty() {
                    ui.add_space(40.0);
                    ui.vertical_centered(|ui| {
                        ui.heading("What should I do?");
                        ui.label("Type a request below (or dictate it). While it works, the background steps are shown between your message and the answer.");
                    });
                }
                // --- conversation turns (continuation appends new turns) ---
                let mut segs: Vec<(String, Vec<usize>)> = Vec::new();
                for (idx, l) in snapshot.lines.iter().enumerate() {
                    if l.kind == LineKind::Goal {
                        segs.push((l.text.strip_prefix("GOAL: ").unwrap_or(&l.text).to_string(), vec![idx]));
                    } else if let Some(last) = segs.last_mut() {
                        last.1.push(idx);
                    } else {
                        segs.push((String::new(), vec![idx]));
                    }
                }
                if segs.is_empty() && !snapshot.goal.is_empty() {
                    segs.push((snapshot.goal.clone(), Vec::new()));
                }
                let nsegs = segs.len();
                for (seg_i, (seg_goal, seg_idx)) in segs.iter().enumerate() {
                    let seg_lines: Vec<&agent::AgentLine> = seg_idx.iter().map(|&i| &snapshot.lines[i]).collect();
                    let seg_tools: Vec<&ToolEvent> = snapshot.tools.iter().filter(|t| {
                        let tt = if t.turn == 0 { 0 } else { (t.turn - 1) as usize };
                        tt == seg_i
                    }).collect();
                    let seg_running = snapshot.running && seg_i + 1 == nsegs;
                    // Records normally align 1:1 with segments; for transitional
                    // sessions missing early records, align to the LAST segments.
                    let turn_offset = nsegs.saturating_sub(snapshot.turns.len());
                    let turn_rec = if seg_i >= turn_offset { snapshot.turns.get(seg_i - turn_offset) } else { None };
                    let (seg_tok_in, seg_tok_out, seg_cr) = if let Some(tr) = turn_rec {
                        (tr.prompt_tokens, tr.completion_tokens, tr.credits)
                    } else if nsegs == 1 {
                        (snapshot.prompt_tokens, snapshot.completion_tokens, snapshot.credits)
                    } else {
                        // Transitional session: residual totals not in any record.
                        let sum_in: u64 = snapshot.turns.iter().map(|tr| tr.prompt_tokens).sum();
                        let sum_out: u64 = snapshot.turns.iter().map(|tr| tr.completion_tokens).sum();
                        let sum_cr: f64 = snapshot.turns.iter().map(|tr| tr.credits).sum();
                        (snapshot.prompt_tokens.saturating_sub(sum_in), snapshot.completion_tokens.saturating_sub(sum_out), snapshot.credits - sum_cr)
                    };
                    let seg_elapsed = if let Some(tr) = turn_rec {
                        tr.elapsed_secs
                    } else if nsegs == 1 {
                        snapshot.elapsed_secs
                    } else {
                        0.0
                    };
                    let seg_brain = if let Some(tr) = turn_rec.filter(|tr| tr.brain_secs > 0.0) {
                        tr.brain_secs
                    } else if nsegs == 1 {
                        display_brain_secs(&snapshot)
                    } else {
                        let mut sum = 0.0;
                        for l in &seg_lines {
                            if l.kind == LineKind::Brain {
                                if let Some(rest) = l.text.strip_prefix("brain (") {
                                    if let Some(end) = rest.find(')') {
                                        if let Ok(v) = rest[..end].parse::<f64>() {
                                            sum += v;
                                        }
                                    }
                                }
                            }
                        }
                        sum
                    };
                    let sum_tools: f64 = seg_tools.iter().map(|t| t.duration).sum();

                    if !seg_goal.is_empty() {
                        ui.add_space(6.0);
                        bubble(ui, seg_goal, egui::Color32::from_rgb(37, 99, 235), egui::Color32::WHITE, true);
                    }
                    // --- activity (plan, thoughts, tools) for this turn ---
                    if !seg_lines.is_empty() || !seg_tools.is_empty() {
                        let thoughts: Vec<&str> = seg_lines.iter().filter(|l| l.kind == LineKind::Brain).map(|l| l.text.as_str()).collect();
                        let errors: Vec<&str> = seg_lines.iter().filter(|l| l.kind == LineKind::Error).map(|l| l.text.as_str()).collect();
                        let done_text: Vec<&str> = seg_lines.iter().filter(|l| l.kind == LineKind::Done).map(|l| l.text.as_str()).collect();
                        let took_txt = if seg_elapsed > 0.0 {
                            if seg_brain > 0.0 {
                                format!("{} (tools {:.1}s + brain {:.1}s)", fmt_dur(seg_elapsed), sum_tools, seg_brain)
                            } else {
                                fmt_dur(seg_elapsed)
                            }
                        } else {
                            "…".to_string()
                        };
                        let header = format!(
                            "⚙ Background actions — {} tools · {} thoughts · {} in / {} out tokens · {:.4} CR · took {}{}",
                            seg_tools.len(),
                            thoughts.len(),
                            seg_tok_in,
                            seg_tok_out,
                            seg_cr,
                            took_txt,
                            if seg_running { format!(" · working step {}", snapshot.step) } else if !done_text.is_empty() { " · finished".into() } else if snapshot.status.contains("blocked") && seg_i + 1 == nsegs { " · blocked".into() } else if seg_running { " · working".into() } else { " · stopped".into() }
                        );
                        let mut head = egui::CollapsingHeader::new(egui::RichText::new(header.clone()).size(12.5));
                        head = head.id_salt(("activity", self.selected, seg_i));
                        if seg_running {
                            head = head.open(Some(true));
                        }
                        let act_resp = head.show(ui, |ui| {
                            if seg_running {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label(&snapshot.status);
                                });
                            }
                            if !thoughts.is_empty() {
                                egui::CollapsingHeader::new(format!("Thoughts ({}) — not part of the conversation", thoughts.len()))
                                    .id_salt(("thoughts", self.selected, seg_i))
                                    .show(ui, |ui| {
                                        if ui.small_button("Copy all thoughts").clicked() {
                                            copy_text_to_clipboard(ui.ctx(), &thoughts.join("\n"));
                                        }
                                        for t in &thoughts {
                                            let r = ui.add(egui::Label::new(egui::RichText::new(*t).color(line_color(LineKind::Brain)).size(12.0)).wrap().selectable(true));
                                            add_copy_menu(&r, t);
                                        }
                                    });
                            }
                            ui.add_space(2.0);
                            for t in seg_tools.iter() {
                                // ASCII status tags: the default egui font lacks ⏳/✓/✗ glyphs.
                                let status = if t.in_progress { "running" } else if t.ok { "ok" } else { "failed" };
                                let short_args: String = if t.args.chars().count() > 70 { format!("{}…", t.args.chars().take(70).collect::<String>()) } else { t.args.clone() };
                                let hdr = format!(
                                    "#{} [{}] {}({}) · {} · {:.1}s{}",
                                    t.id, status, t.name, short_args, t.agent, t.duration,
                                    if t.eyes.is_empty() { String::new() } else { format!(" · {} eyes steps", t.eyes.len()) }
                                );
                                let tool_resp = egui::CollapsingHeader::new(egui::RichText::new(hdr.clone()).monospace().size(12.0))
                                    .id_salt(("tool", self.selected, seg_i, t.id))
                                    .show(ui, |ui| {
                                        render_tool_details(ui, *t);
                                    });
                                {
                                    let hdr_c = hdr.clone();
                                    let args_c = pretty_args(&t.args);
                                    let res_c = t.result.clone();
                                    tool_resp.header_response.context_menu(move |ui| {
                                        if ui.button("Copy").clicked() {
                                            copy_text_to_clipboard(ui.ctx(), &hdr_c);
                                            ui.close_menu();
                                        }
                                        if ui.button("Copy args").clicked() {
                                            copy_text_to_clipboard(ui.ctx(), &args_c);
                                            ui.close_menu();
                                        }
                                        if ui.button("Copy result").clicked() {
                                            copy_text_to_clipboard(ui.ctx(), &res_c);
                                            ui.close_menu();
                                        }
                                    });
                                }
                            }
                            for e in &errors {
                                let r = ui.colored_label(line_color(LineKind::Error), *e);
                                add_copy_menu(&r, e);
                            }
                        });
                        add_copy_menu(&act_resp.header_response, &header);
                    }
                    // --- final assistant answer bubble(s) for this turn ---
                    for l in seg_lines.iter().filter(|l| l.kind == LineKind::Done) {
                        let txt = l.text.strip_prefix("DONE: ").unwrap_or(&l.text);
                        bubble(ui, txt, egui::Color32::from_rgb(40, 44, 52), egui::Color32::from_gray(235), false);
                    }
                    for l in seg_lines.iter().filter(|l| l.kind == LineKind::Blocked) {
                        let txt = l.text.strip_prefix("BLOCKED: ").unwrap_or(&l.text);
                        let full = format!("Task could not be completed — report:\n{}", txt);
                        bubble(ui, &full, egui::Color32::from_rgb(90, 52, 24), egui::Color32::from_rgb(255, 210, 160), false);
                    }
                    if seg_elapsed > 0.0 {
                        if seg_brain > 0.0 {
                            let meta = format!(
                                "took {} · {} tools ({:.1}s) · brain {:.1}s · {} in / {} out tokens · {:.4} CR",
                                fmt_dur(seg_elapsed), seg_tools.len(), sum_tools, seg_brain, seg_tok_in, seg_tok_out, seg_cr
                            );
                            let r = ui.small(&meta);
                            add_copy_menu(&r, &meta);
                        } else {
                            let meta = format!(
                                "took {} · {} tools · {} in / {} out tokens · {:.4} CR",
                                fmt_dur(seg_elapsed), seg_tools.len(), seg_tok_in, seg_tok_out, seg_cr
                            );
                            let r = ui.small(&meta);
                            add_copy_menu(&r, &meta);
                        }
                        ui.add_space(4.0);
                    }
                }
                ui.add_space(8.0);
            });
        });
    }
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() > 1 {
        match args[1].as_str() {
            "--help" | "-h" | "help" => {
                print!("{VERSION_HELP}");
                std::process::exit(0);
            }
            "--version" | "-V" | "version" => {
                println!("Cheap Skydive {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "locate-image" => std::process::exit(cli_locate(&args)),
            "set-key" => {
                if args.len() < 4 {
                    eprintln!("usage: cheap-skydive set-key <provider> <key>");
                    std::process::exit(2);
                }
                let provider = args[2].clone();
                let value = normalize_key_input(&args[3..].join(" "), &provider);
                if value.is_empty() {
                    eprintln!("empty key");
                    std::process::exit(2);
                }
                let env_name = provider_key_names(&provider).first().copied().unwrap_or("EVREN_LLM_API_KEY");
                write_key_to_file(&keys_env_path(), env_name, Some(&value));
                println!("saved {env_name} to ~/.config/evren/keys.env");
                std::process::exit(0);
            }
            "clear-key" => {
                if args.len() < 3 {
                    eprintln!("usage: cheap-skydive clear-key <provider>");
                    std::process::exit(2);
                }
                let provider = args[2].clone();
                let env_name = provider_key_names(&provider).first().copied().unwrap_or("EVREN_LLM_API_KEY");
                write_key_to_file(&keys_env_path(), env_name, None);
                println!("cleared {env_name} from ~/.config/evren/keys.env");
                std::process::exit(0);
            }
            "models" => std::process::exit(cli_models(&args)),
            "run" | "agent" => std::process::exit(cli_run(&args)),
            "sessions" => std::process::exit(cli_sessions(&args)),
            other if other.starts_with('-') => {
                eprintln!("unknown option {other:?} (try --help)");
                std::process::exit(2);
            }
            other => {
                eprintln!("unknown command {other:?} — did you mean: cheap-skydive run \"{other} ...\"? (try --help)");
                std::process::exit(2);
            }
        }
    }
    paths::ensure_dirs();
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1320.0, 900.0])
        .with_app_id("com.github.yunusemreayhan.cheap-skydive")
        .with_title("Cheap Skydive");
    if let Ok(im) = image::load_from_memory(include_bytes!("../assets/cheap-skydive-256.png")) {
        let rgba = im.to_rgba8();
        let (w, h) = rgba.dimensions();
        viewport = viewport.with_icon(egui::IconData { rgba: rgba.into_raw(), width: w, height: h });
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native("Cheap Skydive", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
