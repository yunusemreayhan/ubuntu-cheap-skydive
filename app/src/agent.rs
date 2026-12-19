//! Generic desktop agent: a tool-calling "brain" model (default qwen3.8-flash-next) drives primitive tools
//! (screenshot+describe, locate, click, type, key, launch, wait, scroll, done).
//! Vision work is done by a small VLM "eyes" model (qwen3-vl-30b) via the suite of tools.
//! This module is the Rust port of the kiro/skydive-freeform experiment.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::input;
use crate::locate::{self, LocateConfig};

// Sub-agent (research worker) usage counters; folded into the parent tool's
// token/credit totals by the main loop (its HTTP time counts inside the tool duration).
static RESEARCH_TOK_IN: AtomicU64 = AtomicU64::new(0);
static RESEARCH_TOK_OUT: AtomicU64 = AtomicU64::new(0);
static RESEARCH_CREDITS_MICRO: AtomicU64 = AtomicU64::new(0);

fn research_count_usage(u: &Value) {
    RESEARCH_TOK_IN.fetch_add(u["prompt_tokens"].as_u64().unwrap_or(0), Ordering::Relaxed);
    RESEARCH_TOK_OUT.fetch_add(u["completion_tokens"].as_u64().unwrap_or(0), Ordering::Relaxed);
    let cr = usage_credits(u);
    RESEARCH_CREDITS_MICRO.fetch_add((cr * 1e6).round() as u64, Ordering::Relaxed);
}

fn research_totals() -> (u64, u64, f64) {
    (
        RESEARCH_TOK_IN.load(Ordering::Relaxed),
        RESEARCH_TOK_OUT.load(Ordering::Relaxed),
        RESEARCH_CREDITS_MICRO.load(Ordering::Relaxed) as f64 / 1e6,
    )
}
use crate::paths;
use crate::shot;

#[derive(Clone)]
pub struct AgentConfig {
    pub api_key: String,
    pub base_url: String,
    pub brain_model: String,
    pub eye_model: String,
    pub switch_side: u32,
    pub max_side: u32,
    pub overlap: f32,
    pub upscale: u32,
    pub shots_dir: PathBuf,
    pub max_steps: u32,
    /// "gui" or "cli" — recorded in the session so history can badge CLI runs.
    pub source: String,
    /// GUI mode: minimize our own window while the agent runs (keeps it out
    /// of screenshots) — egui ViewportCommand, works on Wayland where
    /// xdotool cannot see our native window.
    pub minimize_on_start: Option<Arc<dyn Fn() + Send + Sync>>,
    /// GUI mode: called when the run finishes — un-minimize + focus our
    /// window so the user sees the result immediately.
    pub focus_on_done: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Continue the existing conversation state (append a turn instead of
    /// resetting lines/tools/tokens). Used by the GUI thread view.
    pub append_to_existing: bool,
    /// Previous turns rendered as text, fed to planner + brain as context.
    pub continue_context: String,
    pub auth_style: String,
    pub tts_model: String,
    /// TTS endpoint override (empty = use main provider). Lets speaking stay
    /// on EVREN voxcpm2 when the main provider has no TTS.
    pub tts_base_url: String,
    pub tts_api_key: String,
    pub tts_auth_style: String,
    /// Route brain chat() calls through the local kiro-cli subprocess
    /// (text-only, no tool calls) instead of HTTP.
    pub kiro_brain: bool,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            base_url: "https://evren-llmapi.ssyz.org.tr/v1".into(),
            brain_model: "qwen3.8-flash-next".into(),
            eye_model: "qwen3-vl-30b".into(),
            switch_side: 250,
            max_side: 100,
            overlap: 0.25,
            upscale: 1024,
            shots_dir: paths::shots_dir(),
            max_steps: 50,
            source: "gui".into(),
            minimize_on_start: None,
            focus_on_done: None,
            append_to_existing: false,
            continue_context: String::new(),
            auth_style: "x-api-key".into(),
            tts_model: "voxcpm2".into(),
            tts_base_url: String::new(),
            tts_api_key: String::new(),
            tts_auth_style: String::new(),
            kiro_brain: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LineKind {
    Goal,
    Brain,
    ToolCall,
    ToolResult,
    Eyes,
    Error,
    Done,
    Blocked,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct AgentLine {
    pub kind: LineKind,
    pub text: String,
}

/// One tool invocation by the brain (with what the eyes model did for it).
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct ToolEvent {
    pub id: u32,
    pub step: u32,
    #[serde(default)]
    pub turn: u32,
    pub name: String,
    pub args: String,
    pub agent: String,
    pub eyes: Vec<String>,
    pub screenshot: Option<PathBuf>,
    pub result: String,
    pub duration: f64,
    pub ok: bool,
    pub in_progress: bool,
    pub done: bool,
    #[serde(default)]
    pub tokens_in: u64,
    #[serde(default)]
    pub tokens_out: u64,
    #[serde(default)]
    pub credits: f64,
}

/// Per-turn record inside a (possibly multi-turn) conversation.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct TurnRecord {
    pub goal: String,
    pub started: String,
    #[serde(default)]
    pub elapsed_secs: f64,
    #[serde(default)]
    pub prompt_tokens: u64,
    #[serde(default)]
    pub completion_tokens: u64,
    #[serde(default)]
    pub credits: f64,
    #[serde(default)]
    pub brain_secs: f64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct AgentState {
    pub running: bool,
    #[serde(skip)]
    pub stop: bool,
    pub goal: String,
    pub lines: Vec<AgentLine>,
    pub tools: Vec<ToolEvent>,
    pub status: String,
    pub step: u32,
    pub latest_screenshot: Option<PathBuf>,
    pub latest_point: Option<(u32, u32)>,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    #[serde(default)]
    pub credits: f64,
    #[serde(default)]
    pub elapsed_secs: f64,
    /// Wall time spent in planner + brain HTTP calls (structured accounting
    /// so tools_secs + brain_secs ~= elapsed_secs). 0 = old session.
    #[serde(default)]
    pub brain_secs: f64,
    /// Current turn number (1-based) when continuing a conversation.
    #[serde(default)]
    pub turn: u32,
    /// Per-turn stats/goals for multi-turn rendering (appended on continuation).
    #[serde(default)]
    pub turns: Vec<TurnRecord>,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub started_epoch: u64,
    pub started: String,
    pub brain_model: String,
    pub eye_model: String,
}

impl AgentState {
    fn push(&mut self, kind: LineKind, text: impl Into<String>) {
        let text = text.into();
        if kind == LineKind::Eyes {
            if let Some(t) = self.tools.last_mut() {
                if t.in_progress {
                    t.eyes.push(text.clone());
                }
            }
        }
        self.lines.push(AgentLine { kind, text });
        if self.lines.len() > 2000 {
            let drop = self.lines.len() - 2000;
            self.lines.drain(0..drop);
        }
    }

    pub fn short_goal(&self) -> String {
        let g = self.goal.trim().replace('\n', " ");
        if g.chars().count() > 48 {
            format!("{}…", g.chars().take(48).collect::<String>())
        } else {
            g
        }
    }
}

/// Strip HTML to readable text: drop script/style, tags -> spaces/newlines, decode basic entities.
fn html_to_text(html: &str) -> String {
    // Drop navigation/boilerplate blocks first (menu bars, headers, footers,
    // sidebars, TOC divs) so article content is not buried behind nav junk.
    let html = strip_skip_blocks(html);
    let mut t = String::with_capacity(html.len());
    let bytes = html.as_bytes();
    let lower = html.to_ascii_lowercase();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let mut skipped = false;
            for tag in ["script", "style", "noscript", "svg"] {
                let open = format!("<{tag}");
                if lower[i..].starts_with(&open) {
                    if let Some(rel) = lower[i..].find(&format!("</{tag}>")) {
                        i += rel + tag.len() + 3;
                    } else { i = bytes.len(); }
                    skipped = true;
                    break;
                }
            }
            if skipped { continue; }
            match lower[i..].find('>') {
                Some(rel) => { t.push(' '); i += rel + 1; }
                None => break,
            }
        } else {
            let ch_len = utf8_len(bytes[i]);
            let end = (i + ch_len).min(bytes.len());
            t.push_str(&html[i..end]);
            i = end;
        }
    }
    let out = t
        .replace("&nbsp;", " ").replace("&amp;", "&").replace("&lt;", "<")
        .replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&apos;", "'");
    // numeric entities &#123; / &#x1F600;
    let mut res = String::with_capacity(out.len());
    let mut chars = out.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' {
            let mut ent = String::new();
            let mut got = false;
            for c2 in chars.by_ref() {
                if c2 == ';' { got = true; break; }
                ent.push(c2);
                if ent.len() > 10 { break; }
            }
            if got {
                let decoded = if let Some(hex) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X")) {
                    u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                } else if let Some(dec) = ent.strip_prefix('#') {
                    dec.parse::<u32>().ok().and_then(char::from_u32)
                } else { None };
                match decoded {
                    Some(d) => { res.push(d); continue; }
                    None => { res.push('&'); res.push_str(&ent); res.push(';'); continue; }
                }
            } else { res.push('&'); res.push_str(&ent); }
        } else { res.push(c); }
    }
    res.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

/// Remove whole `<script>`, `<style>`, `<nav>`, `<header>`, `<footer>`,
/// `<aside>`, `<svg>` blocks and `<div id="toc">` tables of contents.
fn strip_skip_blocks(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            if let Some(gt_rel) = lower[i..].find('>') {
                let tag_end = i + gt_rel + 1;
                let raw_tag = lower[i + 1..tag_end - 1].trim();
                let closing = raw_tag.starts_with('/');
                let name: String = raw_tag.trim_start_matches('/').chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>();
                let skip_name = matches!(name.as_str(), "script" | "style" | "noscript" | "svg" | "nav" | "header" | "footer" | "aside");
                let toc_div = name == "div" && (raw_tag.contains("id=\"toc\"") || raw_tag.contains("id='toc'") || raw_tag.contains("role=\"navigation\""));
                let self_closing = raw_tag.ends_with('/');
                if !closing && !name.is_empty() && (skip_name || toc_div) && !self_closing {
                    let open_pat = format!("<{name}");
                    let close_pat = format!("</{name}>");
                    let mut depth = 1usize;
                    let mut j = tag_end;
                    while depth > 0 && j < lower.len() {
                        let nxt_open = lower[j..].find(&open_pat).map(|x| j + x);
                        let nxt_close = lower[j..].find(&close_pat).map(|x| j + x);
                        match (nxt_open, nxt_close) {
                            (Some(o), Some(cl)) if o < cl => {
                                let after = o + open_pat.len();
                                let boundary = after < lower.len() && matches!(lower.as_bytes()[after], b' ' | b'>' | b'/' | b'\t' | b'\n' | b'\r');
                                if boundary {
                                    if let Some(g) = lower[o..].find('>') {
                                        let gt = o + g;
                                        let selfc = lower[o..gt].trim_end().ends_with('/');
                                        if !selfc { depth += 1; }
                                        j = gt + 1;
                                    } else { j = lower.len(); }
                                } else { j = after; }
                            }
                            (_, Some(cl)) => { depth -= 1; j = cl + close_pat.len(); }
                            _ => { j = lower.len(); }
                        }
                    }
                    i = j;
                    continue;
                }
            }
        }
        let next = lower[i..].find('<').map(|x| i + x).unwrap_or(html.len());
        if next == i {
            out.push('<');
            i += 1;
        } else {
            out.push_str(&html[i..next]);
            i = next;
        }
    }
    out
}

fn utf8_len(b: u8) -> usize {
    if b < 0x80 { 1 } else if b >> 5 == 0b110 { 2 } else if b >> 4 == 0b1110 { 3 } else if b >> 3 == 0b11110 { 4 } else { 1 }
}

/// Fetch a URL and return extracted text; with a query, return passages
/// around occurrences of its meaningful terms (token match, not exact phrase).
fn fetch_url_text(url: &str, query: &str) -> String {
    let resp = match ureq::get(url)
        .set("User-Agent", "Mozilla/5.0 (X11; Ubuntu; Linux x86_64) CheapSkydive/0.2")
        .timeout(std::time::Duration::from_secs(30))
        .call()
    {
        Ok(r) => r,
        Err(ureq::Error::Status(code, r)) => {
            let body: String = r.into_string().unwrap_or_default();
            return format!("ERROR: fetch_url {url} -> HTTP {code}: {}", body.chars().take(300).collect::<String>());
        }
        Err(e) => return format!("ERROR: fetch_url {url} failed: {e}"),
    };
    let ctype = resp.header("content-type").unwrap_or("").to_string();
    let body: String = resp.into_string().unwrap_or_default();
    let text = if ctype.contains("html") || body.trim_start().starts_with('<') {
        html_to_text(&body)
    } else { body };
    let text: String = text.lines().filter(|l| !l.trim().is_empty()).collect::<Vec<_>>().join("\n");
    if query.trim().is_empty() {
        let head: String = text.chars().take(10000).collect();
        return format!("URL: {url}\n{head}");
    }
    let lower = text.to_ascii_lowercase();
    let stop: &[&str] = &["the","and","for","with","from","this","that","what","all","are","you","your","was","were","have","has","its","not","but","can","use","using","about","into","out","over","more","some","then","than","there","their","they","will","would","should","could","which","when","where","who","why","how","list","find","search","give","tell","one","two"];
    let mut terms: Vec<String> = Vec::new();
    for tok in query.to_ascii_lowercase().split(|c: char| !c.is_ascii_alphanumeric()) {
        if tok.len() >= 3 && !stop.contains(&tok) && !terms.iter().any(|t| t == tok) {
            terms.push(tok.to_string());
        }
    }
    let mut matches: Vec<(usize, usize)> = Vec::new(); // (byte pos, term index)
    for (ti, term) in terms.iter().enumerate() {
        let mut pos = 0usize;
        let mut cnt = 0usize;
        while cnt < 20 {
            match lower[pos..].find(term.as_str()) {
                Some(rel) => {
                    let m = pos + rel;
                    matches.push((m, ti));
                    pos = m + term.len();
                    cnt += 1;
                }
                None => break,
            }
        }
    }
    matches.sort_by_key(|&(p, _)| p);
    let mut windows_out: Vec<(usize, usize, usize)> = Vec::new(); // (score, start, end)
    let mut idx = 0usize;
    while idx < matches.len() {
        let first = matches[idx].0;
        let mut last = first;
        let mut hit_terms = vec![false; terms.len()];
        hit_terms[matches[idx].1] = true;
        idx += 1;
        while idx < matches.len() && matches[idx].0.saturating_sub(last) < 1200 {
            last = matches[idx].0;
            hit_terms[matches[idx].1] = true;
            idx += 1;
        }
        let score = hit_terms.iter().filter(|b| **b).count();
        let start = text[..first].char_indices().rev().nth(299).map(|(i, _)| i).unwrap_or(0);
        let end = text[last..].char_indices().nth(600).map(|(i, _)| last + i).unwrap_or(text.len());
        windows_out.push((score, start, end));
    }
    if windows_out.is_empty() {
        let head: String = text.chars().take(3000).collect();
        return format!("URL: {url}\n(query terms {:?} not found; first 3000 chars:)\n{head}", terms);
    }
    windows_out.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut chosen: Vec<(usize, usize)> = Vec::new();
    for (_, start, end) in windows_out {
        if chosen.len() >= 6 { break; }
        if chosen.iter().any(|&(s, e)| start < e && end > s) { continue; }
        chosen.push((start, end));
    }
    chosen.sort_by_key(|&(s, _)| s);
    let mut parts: Vec<String> = Vec::new();
    for (start, end) in &chosen {
        parts.push(text[*start..*end].to_string());
    }
    let joined = parts.join("\n---\n");
    let capped: String = joined.chars().take(9000).collect();
    format!("URL: {url}\n(query {:?} terms {:?}, {} passage(s))\n{capped}", query, terms, chosen.len())
}


fn trunc_chars(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { s.chars().take(n).collect() }
}

fn hex_val(b: u8) -> Option<u8> {
    match b { b'0'..=b'9' => Some(b - b'0'), b'a'..=b'f' => Some(b - b'a' + 10), b'A'..=b'F' => Some(b - b'A' + 10), _ => None }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex_val(b[i + 1]), hex_val(b[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        } else if b[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn extract_attr(tag: &str, name: &str) -> Option<String> {
    let low = tag.to_ascii_lowercase();
    let pos = low.find(name)?;
    let after = &tag[pos + name.len()..];
    let q = after.chars().next()?;
    if q != '"' && q != '\'' { return None; }
    let rest = &after[1..];
    let end = rest.find(q)?;
    Some(rest[..end].to_string())
}

/// DuckDuckGo Lite HTML search; returns formatted rows or empty on bot challenge.
fn ddg_lite_search(query: &str) -> String {
    let url = format!("https://lite.duckduckgo.com/lite/?q={}", urlencode(query));
    let html = match ureq::get(&url)
        .set("User-Agent", "Mozilla/5.0 (X11; Ubuntu; Linux x86_64) CheapSkydive/0.2")
        .timeout(std::time::Duration::from_secs(15))
        .call()
    {
        Ok(r) => r.into_string().unwrap_or_default(),
        Err(_) => return String::new(),
    };
    let low = html.to_ascii_lowercase();
    let mut out = String::new();
    let mut idx = 0usize;
    let mut n = 0usize;
    while n < 6 && idx < low.len() {
        let rel = match low[idx..].find("class='result-link'").map(|x| (x, 20usize)).or_else(|| low[idx..].find("class=\"result-link\"").map(|x| (x, 20usize))) {
            Some(v) => v,
            None => break,
        };
        let cls_pos = idx + rel.0;
        let Some(a_start) = low[..cls_pos].rfind("<a ") else { idx = cls_pos + 10; continue };
        let Some(gt_rel) = low[cls_pos..].find('>') else { break };
        let tag_end = cls_pos + gt_rel;
        let tag = &html[a_start..=tag_end];
        let Some(close_rel) = low[tag_end..].find("</a>") else { break };
        let close = tag_end + close_rel;
        let title = html_to_text(&html[tag_end + 1..close]);
        let href = extract_attr(tag, "href").unwrap_or_default();
        let u = if let Some(p) = href.find("uddg=") {
            let rest = &href[p + 5..];
            let end = rest.find('&').unwrap_or(rest.len());
            percent_decode(&rest[..end])
        } else if href.starts_with("//") {
            format!("https:{href}")
        } else {
            href.clone()
        };
        let mut snippet = String::new();
        if let Some(sr) = low[close..].find("result-snippet") {
            let sp = close + sr;
            if let Some(gt) = low[sp..].find('>') {
                let s_start = sp + gt + 1;
                if let Some(end) = low[s_start..].find("</td>") {
                    snippet = html_to_text(&html[s_start..s_start + end]);
                }
            }
        }
        if !u.trim().is_empty() && !title.trim().is_empty() {
            n += 1;
            out.push_str(&format!("{}. {}\n   URL: {}\n   {}\n", n, trunc_chars(title.trim(), 140), u.trim(), trunc_chars(snippet.trim(), 220)));
        }
        idx = close + 4;
    }
    out
}

/// Wikipedia search API fallback (reliable when DDG challenges the client).
fn wikipedia_search(query: &str) -> String {
    let stop: &[&str] = &["the","and","for","with","from","this","that","what","all","are","you","your","was","were","have","has","its","not","but","can","use","using","about","into","out","over","more","some","then","than","there","their","they","will","would","should","could","which","when","where","who","why","how","list","find","search","give","tell","one","two","site","http","https","www","com","org","net","edu","gov","contents","content","page","pages"];
    let mut terms: Vec<String> = Vec::new();
    for raw in query.split_whitespace() {
        let low = raw.to_ascii_lowercase();
        if low.contains("://") || low.contains(".com") || low.contains(".org") || low.contains(".net") || low.starts_with("site:") || low.starts_with("filetype:") {
            continue;
        }
        let cleaned: String = raw.chars().map(|c| if c.is_alphabetic() || c == '-' || c == '_' { c } else { ' ' }).collect();
        for part in cleaned.split(['-', '_', ' ']) {
            let p = part.trim();
            if p.chars().count() >= 3 && !stop.contains(&p.to_ascii_lowercase().as_str()) && !terms.iter().any(|t| t.eq_ignore_ascii_case(p)) {
                terms.push(p.to_string());
            }
        }
    }
    let mut variants: Vec<String> = Vec::new();
    for n in [6usize, 3, 2, 1] {
        if terms.is_empty() { break; }
        let v = terms.iter().take(n.min(terms.len())).cloned().collect::<Vec<_>>().join(" ");
        if !v.is_empty() && !variants.contains(&v) { variants.push(v); }
    }
    if variants.is_empty() { variants.push(query.to_string()); }
    let mut out = String::new();
    for qv in variants {
        let url = format!("https://en.wikipedia.org/w/api.php?action=query&list=search&srsearch={}&format=json&srlimit=5", urlencode(&qv));
        let resp = match ureq::get(&url)
            .set("User-Agent", "Mozilla/5.0 (X11; Ubuntu; Linux x86_64) CheapSkydive/0.2")
            .timeout(std::time::Duration::from_secs(15))
            .call()
        {
            Ok(r) => r,
            Err(_) => continue,
        };
        let v: Value = resp.into_json().unwrap_or(Value::Null);
        if let Some(arr) = v["query"]["search"].as_array() {
            for (i, item) in arr.iter().take(5).enumerate() {
                let title = item["title"].as_str().unwrap_or("").trim();
                if title.is_empty() { continue; }
                let u = format!("https://en.wikipedia.org/wiki/{}", urlencode(&title.replace(' ', "_")));
                let snippet = html_to_text(item["snippet"].as_str().unwrap_or(""));
                out.push_str(&format!("{}. {}\n   URL: {}\n   {}\n", i + 1, title, u, trunc_chars(snippet.trim(), 220)));
            }
        }
        if !out.is_empty() { break; }
    }
    out
}

/// DuckDuckGo Instant Answer API (Abstract + RelatedTopics), limited but keyless.
fn ddg_instant_search(query: &str) -> String {
    let url = format!("https://api.duckduckgo.com/?q={}&format=json&no_html=1", urlencode(query));
    let resp = match ureq::get(&url)
        .set("User-Agent", "Mozilla/5.0 (X11; Ubuntu; Linux x86_64) CheapSkydive/0.2")
        .timeout(std::time::Duration::from_secs(15))
        .call()
    {
        Ok(r) => r,
        Err(_) => return String::new(),
    };
    let v: Value = resp.into_json().unwrap_or(Value::Null);
    let mut out = String::new();
    let mut n = 0usize;
    let abs = v["AbstractText"].as_str().unwrap_or("").trim();
    let abs_url = v["AbstractURL"].as_str().unwrap_or("").trim();
    if !abs.is_empty() && !abs_url.is_empty() {
        n += 1;
        out.push_str(&format!("{}. {}\n   URL: {}\n   {}\n", n, trunc_chars(v["Heading"].as_str().unwrap_or("Result"), 100), abs_url, trunc_chars(abs, 220)));
    }
    if let Some(topics) = v["RelatedTopics"].as_array() {
        for t in topics {
            if n >= 5 { break; }
            let text = t["Text"].as_str().unwrap_or("");
            let u = t["FirstURL"].as_str().unwrap_or("");
            if !text.is_empty() && !u.is_empty() {
                n += 1;
                out.push_str(&format!("{}. {}\n   URL: {}\n   {}\n", n, trunc_chars(text, 100), u, trunc_chars(text, 220)));
            }
        }
    }
    out
}

fn search_web_text(query: &str) -> String {
    let primary = ddg_lite_search(query);
    if !primary.is_empty() {
        return format!("SEARCH RESULTS for {query:?}:\n{primary}");
    }
    let mut out = String::new();
    let wiki = wikipedia_search(query);
    if !wiki.is_empty() {
        out.push_str("If you need general web pages beyond Wikipedia, fetch a suitable site directly or search simpler keywords.\nWIKIPEDIA SEARCH RESULTS:\n");
        out.push_str(&wiki);
    }
    let instant = ddg_instant_search(query);
    if !instant.is_empty() {
        if !out.is_empty() { out.push('\n'); }
        out.push_str("DUCKDUCKGO INSTANT ANSWERS:\n");
        out.push_str(&instant);
    }
    if out.is_empty() {
        return format!("ERROR: search_web: no results from DuckDuckGo/Wikipedia for {query:?} (endpoint blocked or no matches)");
    }
    format!("SEARCH RESULTS for {query:?} (DuckDuckGo HTML was bot-challenged; fallback sources):\n{out}")
}

struct ResearchBudget {
    max_depth: u32,
    max_agents: u32,
    agents_used: u32,
    max_net_calls: u32,
    net_calls: u32,
    deadline: Instant,
    sources: Vec<String>,
    reports: Vec<String>,
}

fn research_tools_schema() -> Value {
    json!([
        {"type": "function", "function": {"name": "search_web", "description": "Web search (DuckDuckGo): returns top results with title, URL and snippet. Use it to discover authoritative URLs, then fetch_url them.", "parameters": {"type": "object", "properties": {"query": {"type": "string", "description": "Search query"}}, "required": ["query"]}}},
        {"type": "function", "function": {"name": "fetch_url", "description": "Fetch a public web page directly and return readable text. Pass 'query' (1-3 keywords, token-matched) to return only relevant passages; without query returns the first ~10000 chars.", "parameters": {"type": "object", "properties": {"url": {"type": "string"}, "query": {"type": "string"}}, "required": ["url"]}}},
        {"type": "function", "function": {"name": "branch", "description": "Spawn a fresh recursive research sub-agent in its own context window for an independent sub-question. Returns its concise answer. Use for parallel/branching investigation when a question splits into separate topics.", "parameters": {"type": "object", "properties": {"question": {"type": "string", "description": "Self-contained sub-question"}}, "required": ["question"]}}},
        {"type": "function", "function": {"name": "finish", "description": "Finish this research branch and return a concise, evidence-backed answer (<=1400 chars) with key facts and source URLs.", "parameters": {"type": "object", "properties": {"answer": {"type": "string", "description": "Final concise answer for the parent/caller"}}, "required": ["answer"]}}}
    ])
}

fn research_event_start(state: &Arc<Mutex<AgentState>>, step_n: u32, depth: u32, name: &str, args: &str, brain_model: &str) -> u32 {
    let mut s = state.lock().unwrap();
    let id = s.tools.len() as u32 + 1;
    let cur_turn = s.turn;
    s.status = format!("research(depth {depth}): {name}");
    s.tools.push(ToolEvent {
        id,
        step: step_n,
        turn: cur_turn,
        name: format!("research.{name}"),
        args: args.to_string(),
        agent: format!("research(depth {depth}) → brain({brain_model})"),
        in_progress: true,
        ..Default::default()
    });
    id
}

fn research_event_finish(state: &Arc<Mutex<AgentState>>, id: u32, result: &str, duration: f64, ok: bool) {
    let mut s = state.lock().unwrap();
    if let Some(t) = s.tools.iter_mut().find(|t| t.id == id) {
        t.result = trunc_chars(result, 4000);
        t.duration = duration;
        t.ok = ok;
        t.in_progress = false;
        t.done = true;
    }
}

/// Recursive autonomous research worker: isolated context per agent; branches
/// spawn child workers with fresh context. Returns only a concise final answer.
fn run_research_agent(
    question: &str,
    depth: u32,
    budget: &mut ResearchBudget,
    cfg: &AgentConfig,
    state: &Arc<Mutex<AgentState>>,
    repaint: &Arc<dyn Fn() + Send + Sync>,
    step_n: u32,
) -> (String, bool) {
    if depth > budget.max_depth {
        return (format!("ERROR: branch depth limit reached (max {}); do not branch further — investigate directly or finish.", budget.max_depth), false);
    }
    let max_steps = if depth == 0 { 8 } else { 5 };
    let mut agent_net_calls: u32 = 0;
    const AGENT_NET_MAX: u32 = 5;
    let system = format!(
        "You are an autonomous recursive research sub-agent working on the public web for a desktop assistant. Your context window is isolated; only your final answer is returned to the caller.\n\
Tools: search_web(query), fetch_url(url, query?), branch(question), finish(answer).\n\
Method:\n\
- Broad or ambiguous questions: decompose them. Use branch(question) to hand an independent sub-question to a fresh sub-agent with its own context when that genuinely helps (current depth {}/{}, agents used {}/{}).\n\
- Use search_web to discover authoritative sources, then fetch_url with 1-3 targeted keywords (token matching, not exact phrase). Fetch different sections of a long page with different queries when needed. Avoid fetching the same URL redundantly.\n\
- Keep track of findings, contradictions and gaps; never fabricate. Prefer primary/authoritative pages.\n\
- Be efficient: at most ~6 tool calls per agent. When you have enough evidence, call finish(answer=...) with a concise answer (<=1400 chars) covering ALL parts of the question, including notable items that might be easy to miss, plus source URLs.\n\
- Never reply with text only: always emit a tool call (search_web, fetch_url, branch or finish).",
        depth, budget.max_depth, budget.agents_used, budget.max_agents
    );
    let tools = research_tools_schema();
    let mut messages: Vec<Value> = vec![
        json!({"role": "system", "content": system}),
        json!({"role": "user", "content": format!("Research question: {question}\nInvestigate autonomously and finish with finish(answer=...).")}),
    ];
    let mut final_answer: Option<String> = None;
    let mut no_tool = 0u32;
    let mut last_content = String::new();
    for _ in 0..max_steps {
        if state.lock().unwrap().stop {
            return ("Research stopped by user before finishing.".into(), false);
        }
        if Instant::now() > budget.deadline {
            return ("Research timed out before finishing (time budget exhausted).".into(), false);
        }
        let (resp, _dt) = match chat(cfg, &mut messages, &tools, "auto") {
            Ok(r) => r,
            Err(e) => return (format!("ERROR: research sub-agent LLM call failed: {e}"), false),
        };
        if let Some(u) = resp.get("usage") {
            research_count_usage(u);
        }
        if Instant::now() > budget.deadline {
            let msg = &resp["choices"][0]["message"];
            let c = msg.get("content").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            return (if c.is_empty() { "Research timed out before finishing (time budget exhausted).".into() } else { c }, false);
        }
        let msg = &resp["choices"][0]["message"];
        let content = msg.get("content").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        if !content.is_empty() {
            last_content = content.clone();
        }
        let calls = msg.get("tool_calls").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        if calls.is_empty() {
            no_tool += 1;
            if no_tool >= 3 { break; }
            messages.push(json!({"role": "assistant", "content": content}));
            messages.push(json!({"role": "user", "content": "Call a tool now: search_web, fetch_url, branch or finish(answer=...). Do not reply with text only."}));
            continue;
        }
        no_tool = 0;
        messages.push(json!({
            "role": "assistant",
            "content": if content.is_empty() { Value::Null } else { json!(content) },
            "tool_calls": calls
        }));
        for tc in calls.iter() {
            if state.lock().unwrap().stop {
                return ("Research stopped by user before finishing.".into(), false);
            }
            let call_id = tc["id"].as_str().unwrap_or("").to_string();
            let tname = tc["function"]["name"].as_str().unwrap_or("");
            let targs_s = tc["function"]["arguments"].as_str().unwrap_or("{}");
            let targs: Value = serde_json::from_str(targs_s).unwrap_or_else(|_| json!({}));
            let ev_t0 = Instant::now();
            let ev_id = research_event_start(state, step_n, depth, tname, targs_s, &cfg.brain_model);
            repaint();
            let result_text: String = match tname {
                "finish" => {
                    let mut ans = targs["answer"].as_str().unwrap_or("").trim().to_string();
                    if ans.is_empty() { ans = last_content.clone(); }
                    if !ans.is_empty() { final_answer = Some(ans.clone()); }
                    format!("finished: {}", trunc_chars(&ans, 300))
                }
                "search_web" => {
                    let q = targs["query"].as_str().unwrap_or("").trim().to_string();
                    if q.is_empty() {
                        "ERROR: search_web: missing query".into()
                    } else if agent_net_calls >= AGENT_NET_MAX {
                        "ERROR: this agent's web-call limit reached (5) — finish with what you have, or use branch for a fresh sub-agent.".into()
                    } else if budget.net_calls >= budget.max_net_calls {
                        "ERROR: research web-call budget exhausted — finish with what you have.".into()
                    } else if Instant::now() > budget.deadline {
                        "ERROR: research time budget exhausted — finish now.".into()
                    } else {
                        agent_net_calls += 1;
                        budget.net_calls += 1;
                        trunc_chars(&search_web_text(&q), 4500)
                    }
                }
                "fetch_url" => {
                    let u = targs["url"].as_str().unwrap_or("").trim().to_string();
                    let q = targs["query"].as_str().unwrap_or("");
                    if u.is_empty() {
                        "ERROR: fetch_url: missing url".into()
                    } else if agent_net_calls >= AGENT_NET_MAX {
                        "ERROR: this agent's web-call limit reached (5) — finish with what you have, or use branch for a fresh sub-agent.".into()
                    } else if budget.net_calls >= budget.max_net_calls {
                        "ERROR: research web-call budget exhausted — finish with what you have.".into()
                    } else if Instant::now() > budget.deadline {
                        "ERROR: research time budget exhausted — finish now.".into()
                    } else {
                        agent_net_calls += 1;
                        budget.net_calls += 1;
                        let r = fetch_url_text(&u, q);
                        if !r.starts_with("ERROR") && !budget.sources.iter().any(|s| s == &u) {
                            budget.sources.push(u.clone());
                        }
                        trunc_chars(&r, 9000)
                    }
                }
                "branch" => {
                    let q = targs["question"].as_str().unwrap_or("").trim().to_string();
                    if q.is_empty() {
                        "ERROR: branch: missing question".into()
                    } else if depth >= budget.max_depth {
                        "ERROR: branch depth limit reached — investigate this sub-question yourself or finish.".into()
                    } else if budget.agents_used >= budget.max_agents {
                        "ERROR: research branch budget exhausted — do not spawn more sub-agents; finish or investigate directly.".into()
                    } else if Instant::now() > budget.deadline {
                        "ERROR: research time budget exhausted — finish now.".into()
                    } else {
                        budget.agents_used += 1;
                        let (child, child_finished) = run_research_agent(&q, depth + 1, budget, cfg, state, repaint, step_n);
                        if !child.trim().is_empty() {
                            budget.reports.push(format!("Sub-question (depth {}): {q}\n{}: {}", depth + 1, if child_finished { "Answer" } else { "Partial" }, trunc_chars(&child, 2200)));
                        }
                        trunc_chars(&format!("Sub-agent (depth {}) investigated {q:?} and answered:\n{child}", depth + 1), 4500)
                    }
                }
                other => format!("ERROR: unknown research tool {other}; available: search_web, fetch_url, branch, finish"),
            };
            let dur = ev_t0.elapsed().as_secs_f64();
            let ok = !result_text.starts_with("ERROR");
            research_event_finish(state, ev_id, &result_text, dur, ok);
            messages.push(json!({"role": "tool", "tool_call_id": call_id, "content": cap_for_brain(&result_text)}));
            if tname == "finish" { break; }
        }
        if final_answer.is_some() { break; }
    }
    match final_answer {
        Some(a) => (a, true),
        None => {
            let fallback = if last_content.trim().is_empty() { "(no answer produced)" } else { last_content.trim() };
            (format!("Research did not call finish; partial result: {}", trunc_chars(fallback, 1500)), false)
        }
    }
}

/// One-shot synthesis over collected branch findings when the root worker did
/// not call finish before its budget/step limit ran out.
fn research_synthesize(question: &str, partial: &str, budget: &ResearchBudget, cfg: &AgentConfig) -> String {
    if budget.reports.is_empty() && partial.trim().is_empty() {
        return String::new();
    }
    let tools = json!([
        {"type": "function", "function": {"name": "finish", "description": "Return the final answer", "parameters": {"type": "object", "properties": {"answer": {"type": "string"}}, "required": ["answer"]}}}
    ]);
    let mut findings = String::new();
    for (i, r) in budget.reports.iter().take(8).enumerate() {
        findings.push_str(&format!("--- finding {} ---\n{}\n", i + 1, trunc_chars(r, 2400)));
    }
    if !partial.trim().is_empty() {
        findings.push_str(&format!("--- root worker partial/text ---\n{}\n", trunc_chars(partial, 1600)));
    }
    if !budget.sources.is_empty() {
        findings.push_str("Sources consulted:\n");
        for u in budget.sources.iter().take(10) { findings.push_str(&format!("- {u}\n")); }
    }
    let system = "You are the synthesis step of a recursive research team. Write a concise final answer (<1800 chars) to the research question by merging the findings below. Include EVERY named item/section relevant to the question that appears in any finding (do not drop items), note gaps/conflicts honestly, and cite source URLs where useful. Do not invent facts; if the findings are insufficient, say so. Use the finish tool with your answer.";
    let user = format!("Research question: {question}\n\nCollected findings:\n{findings}");
    let mut messages: Vec<Value> = vec![
        json!({"role": "system", "content": system}),
        json!({"role": "user", "content": user}),
    ];
    if let Ok((resp, _)) = chat(cfg, &mut messages, &tools, "auto") {
        if let Some(u) = resp.get("usage") { research_count_usage(u); }
        let msg = &resp["choices"][0]["message"];
        if let Some(tcs) = msg["tool_calls"].as_array() {
            for tc in tcs {
                if tc["function"]["name"].as_str() == Some("finish") {
                    if let Ok(args) = serde_json::from_str::<Value>(tc["function"]["arguments"].as_str().unwrap_or("{}")) {
                        if let Some(a) = args["answer"].as_str() {
                            if !a.trim().is_empty() { return a.trim().to_string(); }
                        }
                    }
                }
            }
        }
        if let Some(c) = msg["content"].as_str() {
            if !c.trim().is_empty() { return c.trim().to_string(); }
        }
    }
    String::new()
}

fn research_run(
    question: &str,
    depth_limit: u32,
    cfg: &AgentConfig,
    state: &Arc<Mutex<AgentState>>,
    repaint: &Arc<dyn Fn() + Send + Sync>,
    step_n: u32,
) -> String {
    let mut budget = ResearchBudget {
        max_depth: depth_limit.clamp(1, 3),
        max_agents: 4,
        agents_used: 1,
        max_net_calls: 16,
        net_calls: 0,
        deadline: Instant::now() + Duration::from_secs(140),
        sources: Vec::new(),
        reports: Vec::new(),
    };
    let (raw_answer, finished) = run_research_agent(question, 0, &mut budget, cfg, state, repaint, step_n);
    let answer = if finished {
        raw_answer
    } else {
        let syn = research_synthesize(question, &raw_answer, &budget, cfg);
        if syn.trim().is_empty() {
            format!("{} (root did not finish; findings: {})", raw_answer, budget.reports.join(" | ").chars().take(2000).collect::<String>())
        } else {
            format!("{syn}\n\n(root worker did not call finish; synthesized from collected branch findings)")
        }
    };
    let mut out = format!(
        "RESEARCH REPORT ({} agent(s), {} web call(s), {} source(s)):\n{}\n",
        budget.agents_used, budget.net_calls, budget.sources.len(), answer
    );
    if !budget.sources.is_empty() {
        out.push_str("\nSources consulted:\n");
        for u in budget.sources.iter().take(10) {
            out.push_str(&format!("- {u}\n"));
        }
    }
    trunc_chars(&out, 6000)
}

fn cap_for_brain(text: &str) -> String {
    if text.chars().count() <= 12000 { return text.to_string(); }
    let head: String = text.chars().take(9000).collect();
    let tail: String = text.chars().rev().take(2000).collect::<String>().chars().rev().collect();
    format!("{head}\n...[middle truncated for context; full result visible/copyable in the GUI record]...\n{tail}")
}

fn tool_schemas() -> Value {
    json!([
        {"type": "function", "function": {"name": "see", "description": "Take a screenshot and have the vision model look at it. Without 'what': a short description of what is on screen (windows, focus, dialogs, fields). With 'what': OCR-style extraction of the relevant visible text (titles, list items, article text).", "parameters": {"type": "object", "properties": {"what": {"type": "string", "description": "Optional: what text/content to focus on"}}, "required": []}}},
        {"type": "function", "function": {"name": "click", "description": "Click a UI element. Pass 'target' as a visual description (e.g. 'the Type a message box at the bottom of the Teams chat') and the controller will screenshot, locate it (eyes model recursive zoom) and click it for you — no coordinates needed in your context. Alternatively pass explicit pixel x,y.", "parameters": {"type": "object", "properties": {"target": {"type": "string", "description": "Visual description of the element to click"}, "x": {"type": "integer"}, "y": {"type": "integer"}, "button": {"type": "integer", "description": "1=left, 2=right, 3=middle (default 1)"}}, "required": []}}},
        {"type": "function", "function": {"name": "type", "description": "Type the given text at the current keyboard focus.", "parameters": {"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}}},
        {"type": "function", "function": {"name": "press", "description": "Press a keyboard key or combo: e.g. 'super', 'Return', 'Escape', 'Tab', 'ctrl+l', 'ctrl+a', 'alt+Tab'.", "parameters": {"type": "object", "properties": {"key": {"type": "string"}}, "required": ["key"]}}},
        {"type": "function", "function": {"name": "open", "description": "Open an app by name ('teams', 'edge', 'firefox', 'terminal') or a URL (https://...). Reuses and focuses an existing window of that app when present.", "parameters": {"type": "object", "properties": {"target": {"type": "string", "description": "App name or URL"}}, "required": ["target"]}}},
        {"type": "function", "function": {"name": "scroll", "description": "Scroll the mouse wheel. ticks > 0 scrolls down, < 0 up. Pass 'target' (visual description of a pane/element) to scroll over it, or x,y pixel coordinates; if omitted it scrolls at the current mouse position.", "parameters": {"type": "object", "properties": {"ticks": {"type": "integer"}, "target": {"type": "string"}, "x": {"type": "integer"}, "y": {"type": "integer"}}, "required": ["ticks"]}}},
        {"type": "function", "function": {"name": "wait", "description": "Wait the given number of seconds (for loading).", "parameters": {"type": "object", "properties": {"seconds": {"type": "number"}}, "required": ["seconds"]}}},
        {"type": "function", "function": {"name": "windows", "description": "List all open desktop windows (class, title, geometry, which is active). Instant OS call, no vision model.", "parameters": {"type": "object", "properties": {}, "required": []}}},
        {"type": "function", "function": {"name": "focus", "description": "Bring an existing window to the front by matching part of its title or class.", "parameters": {"type": "object", "properties": {"query": {"type": "string"}}, "required": ["query"]}}},
        {"type": "function", "function": {"name": "ui_state", "description": "Dump the OS accessibility tree (AT-SPI): applications, windows and NAMED elements (buttons, links, entries, headings, page text incl. browser content) with screen extents @x,y WxH. Prefer this over see() for structured state. Optional 'app' substring filter (e.g. 'Edge', 'terminal'). Element centre = (x+W/2, y+H/2).", "parameters": {"type": "object", "properties": {"app": {"type": "string"}}, "required": []}}},
        {"type": "function", "function": {"name": "click_text", "description": "Click a UI element by its accessibility name (e.g. 'Press Me Button', 'Visit Example Link'): finds it in the AT-SPI tree and clicks via its native accessibility action, or returns its centre coordinates for click(x,y).", "parameters": {"type": "object", "properties": {"text": {"type": "string", "description": "Exact or partial element name"}}, "required": ["text"]}}},
        {"type": "function", "function": {"name": "speak", "description": "Speak a short message aloud to the user via text-to-speech (EVREN voxcpm2), with a desktop notification as fallback. Use when you need the user (e.g. to log in) and cannot proceed alone.", "parameters": {"type": "object", "properties": {"text": {"type": "string", "description": "Short message to speak (<=400 chars)"}}, "required": ["text"]}}},
        {"type": "function", "function": {"name": "read_page", "description": "Read the loaded browser page's DOM text directly (CDP via remote-debugging port, AT-SPI document fallback) — no VLM needed. Optional url_contains filter, direction: 'down' (default, feeds/pagination downwards) or 'up' (load older chat messages, e.g. Teams), scrolls: how many scroll-and-collect rounds (default 8). Returns NO_PAGE_CONTENT when the window was launched without accessibility/remote-debugging flags — then fall back to see().", "parameters": {"type": "object", "properties": {"url_contains": {"type": "string"}, "direction": {"type": "string", "description": "'down' or 'up'"}, "scrolls": {"type": "integer"}}, "required": []}}},
        {"type": "function", "function": {"name": "fetch_url", "description": "Fetch a public web page directly (no browser needed) and return its readable text — HTML stripped to text. Pass 'query' to get only the passages around that term (up to 6 windows), which is the efficient way to mine a long page; without a query you get the first ~10000 chars. Budget: max 6 calls per task (framework-enforced). PREFERRED for research/public pages; use read_page instead for logged-in or interactive pages.", "parameters": {"type": "object", "properties": {"url": {"type": "string", "description": "http(s) URL to fetch"}, "query": {"type": "string", "description": "Optional term; returns passages around matches"}}, "required": ["url"]}}},
        {"type": "function", "function": {"name": "research", "description": "Launch an autonomous recursive research sub-agent in its own isolated context window. It uses web search + fetch_url, can spawn recursive branches for independent sub-questions, tracks sources, and returns ONLY a concise report answer (plus sources) to you — intermediate steps never enter your context. PREFERRED for open-ended research/question goals over doing many sequential fetch_url calls. Budget: max 2 calls per task (framework-enforced).", "parameters": {"type": "object", "properties": {"question": {"type": "string", "description": "Self-contained research question/task"}, "depth": {"type": "integer", "description": "Max recursive branch depth (default 2, max 3)"}}, "required": ["question"]}}},
        {"type": "function", "function": {"name": "run_python", "description": "Run a short Python snippet with subprocess (python3 -c, 60s timeout, DISPLAY=:0 and YDOTOOL_SOCKET=/tmp/.ydotool_socket set) and return its stdout+stderr. LAST-RESORT fallback only (max 3 calls per task, framework-enforced): e.g. a Wayland-capable input workaround when xdotool cannot reach a window. Never use it to probe windows/processes (use windows()/ui_state()) or for web fetching/scraping (use fetch_url(url, query) for public pages, read_page for logged-in pages).", "parameters": {"type": "object", "properties": {"code": {"type": "string", "description": "Python source to execute"}}, "required": ["code"]}}},
        {"type": "function", "function": {"name": "done", "description": "Finish the task successfully and give the final answer to the user (what was done / the requested information). Call ONLY after you verified the result.", "parameters": {"type": "object", "properties": {"summary": {"type": "string"}}, "required": ["summary"]}}},
        {"type": "function", "function": {"name": "blocked", "description": "Stop and report that the task could not be completed. Use after ~2-3 failed attempts: say which tool/action did not work as intended, what you tried, any workaround you ran (e.g. a python script), and a note for debugging. Shown to the user as a failure report.", "parameters": {"type": "object", "properties": {"summary": {"type": "string", "description": "What failed, what was tried, workaround/next steps"}}, "required": ["summary"]}}}
    ])
}

fn system_prompt(cfg: &AgentConfig) -> String {
    format!(
        "You are a desktop automation agent controlling an Ubuntu (GNOME) desktop. You have NO eyes of your own: you act only through the tools below.\n\
Tools: see, click(target), type(text), press(key), open(app|url), scroll(ticks, target?), wait(seconds), windows(), focus(query), ui_state(app?), click_text(text), speak(text), read_page(...), fetch_url(url, query?), research(question, depth?), done(summary).\n\
Rules:\n\
- The FRAMEWORK ALREADY took an initial observation (AT-SPI ui_state tree + OS window list, plus a screenshot description only if the tree was insufficient) at the start: see it in the first user message — you do not need to call ui_state/see first if it is enough.\n\
- `click(target=...)` does everything itself (screenshot -> eyes locate -> click). Do NOT ask for coordinates or call locate separately; just describe the element visually.\n\
- Every screenshot includes the OS-level window list (class, title, geometry, [ACTIVE]).\n\
- open(...) and open_url reuse/focus an existing window of that app instead of opening duplicates. windows() / focus(query) exist for explicit control.\n\
- `ui_state(app?)` dumps the AT-SPI accessibility tree: named elements (buttons, links, entries, headings, browser page text) with screen extents @x,y WxH — prefer it over see() for structured inspection, and click exact centres (x+W/2, y+H/2) or use `click_text(name)` (native accessibility click, falls back to centre coordinates). Browsers launched by open() have renderer accessibility enabled, so page content is included.\n\
- Prefer EXISTING app/browser windows — they carry the user's logged-in sessions; open() reuses them and only launches a fresh browser when none is open. If ui_state shows a browser window with NO document/page content (accessibility off in that profile), fall back to see()/click(target) vision tools for that window.\n\
- LOGIN WALLS: if a task needs a login you don't have (sign-in page/form, no active session), do NOT invent or type credentials. Call speak(\"<service>: please log in so I can continue\"), then wait(20) and re-check via ui_state/see; repeat speak+wait at most 2 more times; if still blocked, finish with blocked(summary=\"Waiting for the user to log in to <service>\").\n\
- For browser page CONTENT prefer `read_page(url_contains?, direction?, scrolls?)`: reads actual DOM text via CDP (remote debugging on agent-launched Edge) with AT-SPI document fallback; direction='up' repeatedly scrolls the message container to load older messages (Teams-style pagination) and stitches batches. Use see() only when read_page reports NO_PAGE_CONTENT (window launched without flags) or for visual layout/canvas.\n\
- After each action that changes the screen (click, type, press, open, wait) verify with ui_state()/read_page()/windows() first (structured, no VLM); call see() only when the result is visual or structured state is unavailable.\n\
- The screen is 1920x1080.\n\
- Teams is a PWA: open('teams'), wait ~10 s, see. To message: click the 'Chat' icon in the left sidebar, click the 'New chat' compose icon at the top of the chat list, type the name in the focused To: field, wait 3 s, see, click the suggestion (first suggestion is usually the user himself when marked '(You)'), then click the 'Type a message' box, type the text, press('Return').\n\
- In Teams if the To: field warns the contact info does not look right: click it, press ctrl+a, press BackSpace, type the name again, wait 2 s, then click the first suggestion.\n\
- For web: open(url), wait 4-5 s, see/read, scroll + see for more. Use see(what='...') when you need actual page text to summarize.
- ACT, DON'T NARRATE: never reply with only a description of what you plan to do (e.g. preparing to research); emit the actual tool call in the same turn. If you already have enough information, call done(summary=...).
- RESEARCH / QUESTION goals (find out, list, summarize info): FIRST call `research(question)` — it launches an isolated recursive research sub-agent (own context windows + branches) that searches/fetches thoroughly and returns ONLY a concise evidenced report with sources, keeping your main context clean. Do NOT do many sequential fetch_url calls yourself. Use `fetch_url(url, query)` directly only for a single known URL; use read_page for pages already open / logged-in. Budget: max 2 research calls per task. When the research report arrives, answer the user's goal with done(summary=...) using it (note any interpretation/gaps).\n\
- VERIFICATION IS MANDATORY: after every action verify via ui_state()/read_page()/windows()/see() and confirm it actually happened (e.g. message appears in the chat, URL loaded, file/print visible). Never call done() without confirming the result in structured state or a screenshot.\n\
- If an action does not work (nothing changed / same error), do NOT loop forever: try at most 2-3 different approaches (rephrase target, focus window first, different tool). If a built-in tool is not working as intended (e.g. xdotool cannot type into a Wayland window), you may use run_python(code) as a LAST RESORT (max 3 calls per task, framework-enforced) and say so. Never use run_python to probe windows/processes (use windows()/ui_state()) or to fetch/scrape web pages (use fetch_url/read_page instead).\n\
- If you still cannot do it: call blocked(summary=...) with a clear report: which tool did not work as intended, what you tried (~attempts count), what workaround you ran (e.g. python script), and a hint for later debugging (e.g. 'needs a Wayland-capable input tool'). Do not call done for failure — use blocked.\n\
- A planning controller gave you a suggested plan at the start; follow it, adapt if reality differs. Be concise in your reasoning.\n\
- Finish with done(summary=...) containing the final answer for the user, or blocked(summary=...) if you failed.\n\
Brain model: {}. Vision model: {}. Max steps: {}.",
        cfg.brain_model, cfg.eye_model, cfg.max_steps
    )
}

/// Brain via local kiro-cli subprocess (non-interactive, no trusted tools).
/// Returns an OpenAI-shaped response with plain-text content and no tool
/// calls — the agent loop then treats it as a text reply, so desktop tools
/// are not driven in this mode (eyes/TTS/ASR still use the HTTP provider).
const CHEAPSKYDIVE_AGENT_JSON: &str = r##"{
  "name": "cheapskydive",
  "description": "Minimal text-only reasoning brain for the Cheap Skydive desktop agent. No tools, no file or shell access.",
  "prompt": "You are the text reasoning brain of a desktop automation assistant. You receive a flattened conversation transcript and reply with the assistant's next message only. Rules: be concise (1-4 sentences unless detail is requested); never call tools; never read, write, or execute anything; never emit tool-call markup, [tool] lines, action summaries, or planning preamble; if an image is referenced, rely only on its textual description in the transcript. Output plain text only.",
  "model": null,
  "tools": [],
  "allowedTools": [],
  "resources": [],
  "toolsSettings": {},
  "hooks": {},
  "useLegacyMcpJson": false
}"##;

/// Provision the lean cheapskydive kiro agent profile if missing (never overwrites).
fn ensure_kiro_agent() -> Result<std::path::PathBuf, String> {
    let home = std::env::var("HOME").map_err(|_| "HOME not set".to_string())?;
    let dir = std::path::PathBuf::from(home).join(".kiro/agents");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("cheapskydive.json");
    if !path.exists() {
        std::fs::write(&path, CHEAPSKYDIVE_AGENT_JSON).map_err(|e| e.to_string())?;
    }
    Ok(path)
}

/// Resolve the kiro-cli binary (desktop-launched GUI may have a minimal PATH).
fn kiro_cli_bin() -> std::path::PathBuf {
    if let Ok(p) = std::env::var("KIRO_CLI_PATH") {
        if !p.is_empty() {
            return p.into();
        }
    }
    if let Ok(path) = std::env::var("PATH") {
        for dir in path.split(':') {
            let c = std::path::Path::new(dir).join("kiro-cli");
            if c.is_file() {
                return c;
            }
        }
    }
    let home = std::env::var("HOME").unwrap_or_default();
    for c in [format!("{home}/.local/bin/kiro-cli"), "/usr/local/bin/kiro-cli".to_string()] {
        let p = std::path::PathBuf::from(c);
        if p.is_file() {
            return p;
        }
    }
    "kiro-cli".into()
}

fn clamp_prompt(p: &str) -> String {
    const MAX: usize = 24_000;
    if p.len() <= MAX {
        return p.to_string();
    }
    let mut start = p.len() - MAX;
    while !p.is_char_boundary(start) {
        start += 1;
    }
    format!("[earlier transcript truncated]\n{}", &p[start..])
}

fn clean_kiro_output(raw: &str) -> String {
    let mut clean = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for cc in chars.by_ref() {
                    if cc.is_ascii_alphabetic() || cc == '~' {
                        break;
                    }
                }
                continue;
            }
        }
        clean.push(c);
    }
    let mut lines: Vec<&str> = clean
        .lines()
        .filter(|l| {
            let t = l.trim_start();
            !(t.starts_with('[') || t.starts_with('⏺') || t.starts_with('●'))
        })
        .collect();
    let tail_start = lines.len().saturating_sub(6);
    if let Some(rel) = lines[tail_start..].iter().rposition(|l| {
        let t = l.trim();
        t == "Summary" || t.starts_with("Summary:")
    }) {
        lines.truncate(tail_start + rel);
    }
    lines.join("\n").trim().to_string()
}

/// Brain via local kiro-cli subprocess (non-interactive, lean cheapskydive
/// agent profile, no trusted tools). Returns plain-text content, no tool calls.
fn kiro_chat(cfg: &AgentConfig, messages: &[Value]) -> Result<(Value, f64), String> {
    let mut prompt = String::new();
    for m in messages {
        let role = m["role"].as_str().unwrap_or("user");
        let mut content = m["content"].as_str().unwrap_or("").to_string();
        if let Some(tcs) = m.get("tool_calls").and_then(|v| v.as_array()) {
            for tc in tcs {
                content.push_str(&format!("\n[called {}({})]", tc["function"]["name"].as_str().unwrap_or(""), tc["function"]["arguments"].as_str().unwrap_or("")));
            }
        }
        if !content.is_empty() {
            prompt.push_str(&format!("{role}: {content}\n\n"));
        }
    }
    prompt.push_str("Respond to the last message above concisely as plain text.");
    let prompt = clamp_prompt(&prompt);
    let bin = kiro_cli_bin();
    let bin_str = bin.to_string_lossy().into_owned();
    let agent_path = ensure_kiro_agent().unwrap_or_default();
    let brain_model = cfg.brain_model.clone();
    let run_once = |agent_arg: &str| -> Result<String, String> {
        let mut cmd = std::process::Command::new("timeout");
        cmd.args(["150", &bin_str, "chat", "--no-interactive", "--trust-tools=", "--agent", agent_arg]);
        if !brain_model.is_empty() && brain_model != "kiro-agent" {
            cmd.arg("--model").arg(&brain_model);
        }
        cmd.arg(&prompt).stdin(std::process::Stdio::null());
        let out = cmd.output().map_err(|e| format!("kiro-cli spawn failed: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).to_string();
            return Err(format!("kiro-cli exited {}: {}", out.status.code().unwrap_or(-1), err.chars().take(300).collect::<String>()));
        }
        Ok(clean_kiro_output(&String::from_utf8_lossy(&out.stdout)))
    };
    let t0 = std::time::Instant::now();
    let text = match run_once("cheapskydive") {
        Ok(t) => t,
        Err(e) => {
            let low = e.to_lowercase();
            if low.contains("agent") && low.contains("not") && !agent_path.as_os_str().is_empty() {
                run_once(&agent_path.display().to_string())?
            } else {
                return Err(e);
            }
        }
    };
    if text.is_empty() {
        return Err("kiro-cli returned no usable text".into());
    }
    Ok((json!({"choices": [{"message": {"content": text}}], "usage": {"prompt_tokens": 0, "completion_tokens": 0}}), t0.elapsed().as_secs_f64()))
}

fn http_error_from_response(code: u16, body: &str) -> String {
    let snippet: String = body.chars().take(400).collect::<String>().replace('\n', " ");
    let mut msg = format!("HTTP {code}: {snippet}");
    let low = body.to_ascii_lowercase();
    if low.contains("trains on request data") {
        msg.push_str(" → This model is blocked by workspace privacy settings: an owner/admin must enable \"Allow paid endpoints that train on request data\" in OpenCode Console → Settings → Privacy (or pick another model).");
    } else if low.contains("isn't included in opencode go") {
        msg.push_str(" → Pick a model included in OpenCode Go.");
    } else if low.contains("api_key_expired") {
        msg.push_str(" → API key expired; create a new key in the provider console and paste + Save key in Settings.");
    }
    msg
}

fn chat(cfg: &AgentConfig, messages: &mut Vec<Value>, tools: &Value, tool_choice: &str) -> Result<(Value, f64), String> {
    if cfg.kiro_brain {
        return kiro_chat(cfg, messages);
    }
    let body = json!({
        "model": cfg.brain_model,
        "max_tokens": 1600,
        "temperature": 0.0,
        "messages": messages,
        "tools": tools,
        "tool_choice": tool_choice
    });
    let url = format!("{}/chat/completions", cfg.base_url);
    let t0 = std::time::Instant::now();
    let resp = locate::apply_auth(ureq::post(&url).set("Content-Type", "application/json"), &cfg.auth_style, &cfg.api_key)
        .timeout(std::time::Duration::from_secs(180))
        .send_json(body)
        .map_err(|e| match e {
            ureq::Error::Status(code, r) => {
                let body = r.into_string().unwrap_or_default();
                format!("brain({}) {}", cfg.brain_model, http_error_from_response(code, &body))
            }
            e => format!("brain request failed: {e}"),
        })?;
    let dt = t0.elapsed().as_secs_f64();
    let v: Value = resp.into_json().map_err(|e| format!("bad brain JSON: {e}"))?;
    Ok((v, dt))
}

/// Speak `text` aloud via EVREN TTS (voxcpm2, OpenAI-style /audio/speech) and
/// play the WAV locally. Returns true only if synthesis AND playback worked.
fn speak_text(cfg: &AgentConfig, text: &str) -> bool {
    use std::io::Read as _;
    let (tts_base, tts_key, tts_style, tts_model) = if !cfg.tts_base_url.is_empty() {
        (cfg.tts_base_url.clone(), cfg.tts_api_key.clone(),
         if cfg.tts_auth_style.is_empty() { "x-api-key".to_string() } else { cfg.tts_auth_style.clone() },
         if cfg.tts_model.is_empty() { "voxcpm2".to_string() } else { cfg.tts_model.clone() })
    } else {
        (cfg.base_url.clone(), cfg.api_key.clone(), cfg.auth_style.clone(),
         if cfg.tts_model.is_empty() { "voxcpm2".to_string() } else { cfg.tts_model.clone() })
    };
    let url = format!("{}/audio/speech", tts_base.trim_end_matches('/'));
    let body = json!({"model": tts_model, "input": text, "voice": "default", "response_format": "wav"});
    let resp = locate::apply_auth(ureq::post(&url).set("Content-Type", "application/json"), &tts_style, &tts_key)
        .timeout(std::time::Duration::from_secs(60))
        .send_json(body);
    let mut resp = match resp { Ok(r) => r, Err(_) => return false };
    let mut bytes = Vec::new();
    if resp.into_reader().read_to_end(&mut bytes).is_err() || bytes.is_empty() { return false; }
    let path = std::env::temp_dir().join("cheap-skydive-speak.wav");
    if std::fs::write(&path, &bytes).is_err() { return false; }
    for player in ["pw-play", "paplay", "aplay"] {
        if let Ok(mut child) = std::process::Command::new(player).arg(&path)
            .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn()
        {
            if let Ok(st) = child.wait() {
                if st.success() { return true; }
            }
        }
    }
    false
}

/// Run the AT-SPI dump helper and return its (truncated) stdout text.
/// Is the default Microsoft Edge profile currently owned by a running process?
/// (Wayland-native Edge is invisible to wmctrl, and launching the same profile
/// again just attaches to that process, ignoring accessibility/debug flags.)
fn edge_default_profile_locked() -> bool {
    let home = match std::env::var_os("HOME") { Some(h) => PathBuf::from(h), None => return false };
    let lock = home.join(".config/microsoft-edge/SingletonLock");
    if let Ok(target) = std::fs::read_link(&lock) {
        if let Some(pid) = target.to_string_lossy().rsplit('-').next().and_then(|x| x.parse::<u32>().ok()) {
            return std::path::Path::new(&format!("/proc/{pid}")).exists();
        }
    }
    false
}

/// Does an open Edge window expose page content at all? "cdp" = remote
/// debugging port answers, "at-spi" = document web in accessibility tree,
/// "none" = window launched without accessibility/debug flags.
fn edge_content_probe() -> &'static str {
    if let Ok(resp) = ureq::get("http://127.0.0.1:9222/json/list").timeout(std::time::Duration::from_secs(2)).call() {
        if resp.status() == 200 {
            return "cdp";
        }
    }
    if run_atspi_dump("Microsoft Edge", 4000).contains("document web") {
        "at-spi"
    } else {
        "none"
    }
}

fn edge_probe_suffix() -> String {
    match edge_content_probe() {
        "cdp" => " [page content exposed via CDP]".into(),
        "at-spi" => " [page content exposed via AT-SPI]".into(),
        _ => " [page content NOT exposed (window launched without accessibility/debug flags) — use see()/click(target) vision tools for this window, or open the URL in the agent browser for DOM reading]".into(),
    }
}

fn run_atspi_dump(filter: &str, max_chars: usize) -> String {
    let helper = paths::atspi_helper_file();
    let mut cmd = std::process::Command::new("timeout");
    cmd.args(["30", "python3"]).arg(&helper).arg("dump");
    if !filter.is_empty() {
        cmd.arg(filter);
    }
    match cmd.output() {
        Ok(out) => {
            let mut txt = String::from_utf8_lossy(&out.stdout).to_string();
            if txt.trim().is_empty() {
                let err = String::from_utf8_lossy(&out.stderr).to_string();
                if !err.trim().is_empty() {
                    txt = format!("atspi helper failed: {}", err.trim().chars().take(300).collect::<String>());
                }
            }
            txt.chars().take(max_chars).collect()
        }
        Err(e) => format!("atspi helper failed to run: {e}"),
    }
}

fn usage_credits(u: &Value) -> f64 {
    if let Some(cr) = u["evren"]["credits_charged_cr"].as_str().and_then(|x| x.parse::<f64>().ok()) {
        return cr;
    }
    // OpenCode Go/Zen: report USD cost (list_cost) as cost units.
    u["opencode"]["list_cost"].as_f64().or_else(|| u["cost"].as_f64()).unwrap_or(0.0)
}

fn log(state: &Arc<Mutex<AgentState>>, repaint: &Arc<dyn Fn() + Send + Sync>, kind: LineKind, text: impl Into<String>) {
    if let Ok(mut s) = state.lock() {
        s.push(kind, text);
    }
    repaint();
}

/// Take a screenshot for the agent, save it, update GUI state. Returns (image, path).
fn snap(cfg: &AgentConfig, state: &Arc<Mutex<AgentState>>, repaint: &Arc<dyn Fn() + Send + Sync>, n: u32) -> Result<(image::RgbImage, PathBuf), String> {
    let helper = shot::helper_path();
    let path = cfg.shots_dir.join(format!("agent_{n:02}.png"));
    let img = shot::screenshot(&helper, &path)?;
    {
        let mut s = state.lock().unwrap();
        s.latest_screenshot = Some(path.clone());
    }
    repaint();
    Ok((img, path))
}

fn exec_tool(
    name: &str,
    args: &Value,
    cfg: &AgentConfig,
    state: &Arc<Mutex<AgentState>>,
    repaint: &Arc<dyn Fn() + Send + Sync>,
    step_n: u32,
) -> Result<(String, bool), String> {
    let eye_cfg = LocateConfig {
        api_key: cfg.api_key.clone(),
        base_url: cfg.base_url.clone(),
        auth_style: cfg.auth_style.clone(),
        model: cfg.eye_model.clone(),
        upscale: cfg.upscale,
        switch_side: cfg.switch_side,
        max_side_stop: cfg.max_side,
        overlap: cfg.overlap,
        ..Default::default()
    };
    // --- normalize the high-level generic tools into the low-level implementations ---
    let mut an: Value = args.clone();
    let mut name_owned = name.to_string();
    match name {
        "see" => {
            let has_what = an.get("what").and_then(|v| v.as_str()).map(|x| !x.trim().is_empty()).unwrap_or(false);
            name_owned = if has_what { "read".into() } else { "screenshot".into() };
        }
        "type" => {
            name_owned = "type_text".into();
        }
        "press" => {
            if let Some(k) = an.get("key").cloned() {
                an["name"] = k;
            }
            name_owned = "key".into();
        }
        "open" => {
            let t = an.get("target").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            let looks_url = t.contains("://") || t.starts_with("www.") || (t.contains('.') && !t.contains(' ') && t.split('.').last().map(|s| s.len() <= 4).unwrap_or(false) && !["teams", "edge", "firefox", "terminal"].contains(&t.to_lowercase().as_str()));
            if looks_url {
                an = json!({"url": t, "new_tab": true});
                name_owned = "open_url".into();
            } else {
                an = json!({"name": t.to_lowercase()});
                name_owned = "open_app".into();
            }
        }
        "click" if an.get("target").and_then(|v| v.as_str()).map(|s| !s.trim().is_empty()).unwrap_or(false) => {
            name_owned = "click_target".into();
        }
        "scroll" if an.get("target").and_then(|v| v.as_str()).map(|s| !s.trim().is_empty()).unwrap_or(false) => {
            name_owned = "scroll_target".into();
        }
        "windows" => name_owned = "list_windows".into(),
        "focus" => name_owned = "focus_window".into(),
        _ => {}
    }
    let args = &an;
    let name: &str = &name_owned;
    let result = match name {
        "click_target" => {
            let target = args["target"].as_str().ok_or("click: missing target")?.to_string();
            let (img, _p) = snap(cfg, state, repaint, step_n)?;
            let mut trace_cb = |line: &str| log(state, repaint, LineKind::Eyes, format!("  {}", line));
            let res = locate::locate(&img, &target, &eye_cfg, &mut trace_cb)?;
            {
                let mut s = state.lock().unwrap();
                s.latest_point = Some(res.point);
            }
            repaint();
            let b = args["button"].as_u64().unwrap_or(1) as u8;
            input::click_at(res.point.0, res.point.1, b)?;
            log(state, repaint, LineKind::Eyes, format!("clicked '{}' at ({}, {}) in {} eyes calls", target, res.point.0, res.point.1, res.calls));
            (format!("clicked '{}' at ({}, {})", target, res.point.0, res.point.1), false)
        }
        "scroll_target" => {
            let target = args["target"].as_str().ok_or("scroll: missing target")?.to_string();
            let ticks = args["ticks"].as_i64().unwrap_or(3) as i32;
            let (img, _p) = snap(cfg, state, repaint, step_n)?;
            let mut trace_cb = |line: &str| log(state, repaint, LineKind::Eyes, format!("  {}", line));
            let res = locate::locate(&img, &target, &eye_cfg, &mut trace_cb)?;
            {
                let mut s = state.lock().unwrap();
                s.latest_point = Some(res.point);
            }
            repaint();
            input::move_mouse(res.point.0, res.point.1)?;
            input::scroll(ticks)?;
            log(state, repaint, LineKind::Eyes, format!("scrolled {} ticks over '{}' at ({}, {})", ticks, target, res.point.0, res.point.1));
            (format!("scrolled {ticks} ticks over '{target}' at ({}, {})", res.point.0, res.point.1), false)
        }
        "screenshot" => {
            let (img, _p) = snap(cfg, state, repaint, step_n)?;
            let (w, h) = img.dimensions();
            let (desc, dt) = locate::describe(
                &eye_cfg,
                &format!(
                    "This is a {w}x{h} desktop screenshot of Ubuntu GNOME. Describe concisely what is on screen for a blind operator: which application windows are visible (title/name), what is focused, any open dialog/dropdown and every item listed in it, any relevant fields/buttons/labels with rough positions (left sidebar, top bar, centre dialogs), and whether Microsoft Teams is open. Max ~130 words."
                ),
                &img,
                300,
                1024,
            )?;
            log(state, repaint, LineKind::Eyes, format!("eyes description ({:.1}s): {}", dt, desc));
            let wrep = input::window_report();
            (format!("SCREENSHOT {w}x{h}\n{wrep}\nVISION DESCRIPTION: {desc}"), false)
        }
        "locate" => {
            let target = args["target"].as_str().ok_or("locate: missing target")?.to_string();
            let (img, _p) = snap(cfg, state, repaint, step_n)?;
            let mut trace_cb = |line: &str| log(state, repaint, LineKind::Eyes, format!("  {}", line));
            let res = locate::locate(&img, &target, &eye_cfg, &mut trace_cb)?;
            {
                let mut s = state.lock().unwrap();
                s.latest_point = Some(res.point);
            }
            repaint();
            log(state, repaint, LineKind::Eyes, format!("eyes located '{}' at ({}, {}) in {} calls", target, res.point.0, res.point.1, res.calls));
            (format!("FOUND '{}' at pixel ({}, {}) on the {}x{} screen. Use click({}, {}).", target, res.point.0, res.point.1, img.width(), img.height(), res.point.0, res.point.1), false)
        }
        "click" => {
            let x = args["x"].as_u64().ok_or("click: missing x")? as u32;
            let y = args["y"].as_u64().ok_or("click: missing y")? as u32;
            let b = args["button"].as_u64().unwrap_or(1) as u8;
            input::click_at(x, y, b)?;
            {
                let mut s = state.lock().unwrap();
                s.latest_point = Some((x, y));
            }
            (format!("clicked at ({x},{y}) button {b}"), false)
        }
        "type_text" => {
            let text = args["text"].as_str().ok_or("type_text: missing text")?;
            input::type_text(text)?;
            (format!("typed {text:?}"), false)
        }
        "key" => {
            let k = args["name"].as_str().or_else(|| args["value"].as_str()).ok_or("key: missing name")?;
            input::key(k)?;
            (format!("pressed key {k}"), false)
        }
        "open_app" => {
            let n = args["name"].as_str().unwrap_or("").to_lowercase();
            // smart reuse: if a window of this app already exists, focus it instead of launching another
            let (match_keys, cmd) = match n.as_str() {
                "teams" | "microsoft teams" | "ms teams" => (
                    vec!["teams", "ompifgpmddkgmclendfeacglnodjjndh"],
                    "/opt/microsoft/msedge/microsoft-edge --user-data-dir=/home/ehnxnsm/.config/edge-auto-randevu --profile-directory=Default --app-id=ompifgpmddkgmclendfeacglnodjjndh '--app-url=https://teams.cloud.microsoft/?clientType=pwa' --ozone-platform=x11 --force-renderer-accessibility=full",
                ),
                "edge" | "browser" | "microsoft edge" => (
                    vec!["cheap-skydive-edge", "Microsoft Edge"],
                    "/opt/microsoft/msedge/microsoft-edge --ozone-platform=x11 --force-renderer-accessibility=full --remote-debugging-port=9222 --no-first-run --no-default-browser-check",
                ),
                "firefox" => (vec!["firefox"], "firefox"),
                "terminal" => (vec!["terminal", "xterm"], "xterm -fa Monospace -fs 12 -bg black -fg white -T Terminal"),
                _ => return Ok((format!("unknown app {n:?}; known: teams, edge, firefox, terminal"), false)),
            };
            for key in &match_keys {
                if let Some(w) = input::find_windows(key).into_iter().next() {
                    let _ = input::focus_window(&w.id);
                    let suffix = if matches!(n.as_str(), "edge" | "browser" | "microsoft edge") { edge_probe_suffix() } else { String::new() };
                    return Ok((format!("'{n}' is ALREADY OPEN — focused the existing window: class={} \"{}\" (id={}){suffix}", w.class, w.title, w.id), false));
                }
            }
            if matches!(n.as_str(), "edge" | "browser" | "microsoft edge") {
                let tree = run_atspi_dump("Microsoft Edge", 4000);
                if tree.contains("frame") {
                    let suffix = if tree.contains("document web") { "page content exposed via AT-SPI".to_string() } else { edge_probe_suffix() };
                    return Ok((format!("'{n}' is ALREADY OPEN (Wayland window invisible to wmctrl, seen via AT-SPI) — do not launch another instance; use ui_state/see to interact with the existing (likely logged-in) window [{suffix}]"), false));
                }
            }
            std::process::Command::new("bash")
                .arg("-lc")
                .arg(cmd)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map_err(|e| format!("cannot launch {n}: {e}"))?;
            // wait for a matching window to actually exist, then focus it
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            let mut found = None;
            while std::time::Instant::now() < deadline {
                for key in &match_keys {
                    if let Some(w) = input::find_windows(key).into_iter().next() {
                        found = Some(w);
                        break;
                    }
                }
                if found.is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            match found {
                Some(w) => {
                    let _ = input::focus_window(&w.id);
                    (format!("launched '{n}' and focused its window: class={} \"{}\" (id={})", w.class, w.title, w.id), false)
                }
                None => {
                    if run_atspi_dump("Microsoft Edge", 3000).contains("frame") {
                        (format!("launched '{n}' — its window exists but is Wayland-native (invisible to wmctrl/xdotool); use ui_state/see to interact with it"), false)
                    } else {
                        (format!("launched '{n}' but no window appeared after 20s (check list_windows)"), false)
                    }
                }
            }
        }
        "list_windows" => (input::window_report(), false),
        "focus_window" => {
            let q = args["query"].as_str().ok_or("focus_window: missing query")?;
            match input::find_windows(q).into_iter().next() {
                Some(w) => {
                    input::focus_window(&w.id)?;
                    (format!("focused window class={} \"{}\" (id={})", w.class, w.title, w.id), false)
                }
                None => (format!("no window matches {q:?}; open windows:\n{}", input::window_report()), false),
            }
        }
        "open_url" => {
            let url = args["url"].as_str().ok_or("open_url: missing url")?.to_string();
            let new_tab = args["new_tab"].as_bool().unwrap_or(true);
            let edge_win = input::find_windows("cheap-skydive-edge").into_iter().next();
            let mut unflagged_default_edge = false;
            if new_tab && edge_win.is_none() {
                // Prefer an existing (likely logged-in) Edge window: open a NEW TAB in it.
                let existing = input::list_windows().into_iter().find(|w| {
                    let cls = w.class.to_lowercase();
                    let ttl = w.title.to_lowercase();
                    (cls.contains("microsoft-edge") || cls.contains("msedge") || ttl.contains("microsoft edge"))
                        && !ttl.contains("teams")
                });
                if let Some(w) = existing {
                    let probe = edge_content_probe();
                    if probe != "none" {
                        let _ = input::focus_window(&w.id);
                        std::thread::sleep(Duration::from_millis(300));
                        input::key("ctrl+t")?;
                        std::thread::sleep(Duration::from_millis(400));
                        input::key("ctrl+l")?;
                        std::thread::sleep(Duration::from_millis(200));
                        input::type_text(&url)?;
                        input::key("Return")?;
                        std::thread::sleep(Duration::from_millis(800));
                        let via = if probe == "cdp" { "CDP" } else { "AT-SPI" };
                        return Ok((format!("opened URL {url} in a NEW TAB of the existing Microsoft Edge window ({} {:?}) — page content exposed via {via}; read it with read_page/ui_state", w.id, w.title), false));
                    }
                    // Existing window exposes NO page content (launched without
                    // accessibility/debug flags): fall through to the agent-profile
                    // flagged launch below for DOM reading. The logged-in window
                    // remains available via open('edge') + vision tools.
                } else if edge_default_profile_locked() || run_atspi_dump("Microsoft Edge", 4000).contains("frame") {
                    // An Edge is already running (Wayland-native / unflagged, likely on the
                    // default profile). Re-launching the default profile would just attach
                    // to it and ignore our accessibility/debug flags, so fall through to the
                    // dedicated agent-profile browser (CDP + AT-SPI document access).
                    unflagged_default_edge = true;
                } else {
                    // No Edge anywhere: launch the DEFAULT profile (keeps logins) with
                    // renderer accessibility + remote debugging enabled.
                    let cmd = format!("/opt/microsoft/msedge/microsoft-edge --ozone-platform=x11 --force-renderer-accessibility=full --remote-debugging-port=9222 --no-first-run --no-default-browser-check '{}'", url.replace('\'', "'\\''"));
                    std::process::Command::new("bash").arg("-lc").arg(&cmd)
                        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null())
                        .spawn().map_err(|e| format!("cannot open url: {e}"))?;
                    for _ in 0..40 {
                        if let Some(w) = input::find_windows("Microsoft Edge").into_iter().next() {
                            let _ = input::focus_window(&w.id);
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(400));
                    }
                    return Ok((format!("launched Microsoft Edge (default profile, accessibility+remote-debugging on) at {url}; window focused — page content should be exposed via ui_state"), false));
                }
            }
            if new_tab {
                let cmd = format!("/opt/microsoft/msedge/microsoft-edge --ozone-platform=x11 --force-renderer-accessibility=full --user-data-dir=/home/ehnxnsm/.config/cheap-skydive-edge --remote-debugging-port=9222 --no-first-run --no-default-browser-check '{}'", url.replace('\'', "'\\''"));
                std::process::Command::new("bash")
                    .arg("-lc")
                    .arg(&cmd)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .map_err(|e| format!("cannot open url: {e}"))?;
                // wait briefly for the window and focus the agent-profile Edge window
                for _ in 0..30 {
                    if let Some(w) = input::find_windows("cheap-skydive-edge").into_iter().next() {
                        let _ = input::focus_window(&w.id);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(400));
                }
                let status = match edge_win {
                    Some(w) => format!("reused the existing Edge window ({}) in a new tab", w.id),
                    None => "launched the agent's Edge window (new)".to_string(),
                };
                let note = if unflagged_default_edge {
                    " [existing default-profile Edge has no accessibility/debug exposure, so the URL was opened in the agent's separate Edge window where DOM/CDP reading works]"
                } else { "" };
                (format!("opened URL {url} in Microsoft Edge — {status}; window focused{note}"), false)
            } else {
                let w = edge_win.ok_or("no Edge window is open; call open_url with new_tab=true or open_app('edge') first")?;
                input::focus_window(&w.id)?;
                let active = input::active_window_id().unwrap_or_default();
                let active_class = input::list_windows().into_iter().find(|x| x.id.eq_ignore_ascii_case(&active)).map(|x| x.class.to_lowercase()).unwrap_or_default();
                if !active_class.contains("edge") {
                    return Ok((format!("NOT typed: focused window is not Edge (active class={active_class:?}); open_url aborted"), false));
                }
                input::key("ctrl+l")?;
                std::thread::sleep(Duration::from_millis(200));
                input::key("ctrl+a")?;
                input::type_text(&url)?;
                input::key("Return")?;
                (format!("navigated the existing Edge window ({}) to {url}", w.id), false)
            }
        }
        "read" => {
            let what = args["what"].as_str().unwrap_or("all visible text");
            let (img, _p) = snap(cfg, state, repaint, step_n)?;
            let (w, h) = img.dimensions();
            let (desc, dt) = locate::describe(
                &eye_cfg,
                &format!(
                    "This is a {w}x{h} desktop screenshot. Read the screen like an OCR/text extractor for a blind operator. Focus on: {what}. Transcribe the visible text content accurately (headlines, post titles, article snippets, numbers, buttons, URLs). Do not hallucinate; say if the screen is blank or loading. Up to 350 words."
                ),
                &img,
                700,
                1400,
            )?;
            log(state, repaint, LineKind::Eyes, format!("eyes read ({:.1}s): {}", dt, desc));
            (format!("SCREEN TEXT:\n{desc}"), false)
        }
        "wait" => {
            let secs = args["seconds"].as_f64().unwrap_or(1.0);
            let end = std::time::Instant::now() + Duration::from_secs_f64(secs.max(0.0));
            while std::time::Instant::now() < end {
                if state.lock().unwrap().stop {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            (format!("waited {secs:.1}s"), false)
        }
        "scroll" => {
            let ticks = args["ticks"].as_i64().unwrap_or(3) as i32;
            if let (Some(x), Some(y)) = (args["x"].as_u64(), args["y"].as_u64()) {
                input::move_mouse(x as u32, y as u32)?;
            }
            input::scroll(ticks)?;
            (format!("scrolled {ticks} ticks"), false)
        }
        "ui_state" | "click_text" => {
            let helper = paths::atspi_helper_file();
            let mut cmd = std::process::Command::new("timeout");
            cmd.args(["30", "python3"]).arg(&helper);
            if name == "ui_state" {
                cmd.arg("dump");
                let filter = args["app"].as_str().unwrap_or("");
                if !filter.is_empty() { cmd.arg(filter); }
            } else {
                let text = args["text"].as_str().ok_or("click_text: missing text")?;
                cmd.arg("click").arg(text);
            }
            let out = cmd.output().map_err(|e| format!("cannot run atspi helper: {e}"))?;
            let mut txt = String::from_utf8_lossy(&out.stdout).to_string();
            let err = String::from_utf8_lossy(&out.stderr).to_string();
            if txt.trim().is_empty() && !err.trim().is_empty() {
                txt = format!("atspi helper failed: {}", err.trim().chars().take(300).collect::<String>());
            }
            if txt.trim().is_empty() {
                txt = format!("(no AT-SPI output, exit code {})", out.status.code().unwrap_or(-1));
            }
            let txt: String = txt.chars().take(6000).collect();
            (txt, false)
        }
        "read_page" => {
            let helper = paths::page_helper_file();
            let url_contains = args["url_contains"].as_str().unwrap_or("");
            let direction = args["direction"].as_str().unwrap_or("down");
            let scrolls = args["scrolls"].as_u64().unwrap_or(8).min(30);
            let out = std::process::Command::new("timeout")
                .args(["120", "python3"]).arg(&helper)
                .arg(url_contains).arg(direction).arg(scrolls.to_string())
                .output().map_err(|e| format!("cannot run page_read helper: {e}"))?;
            let mut txt = String::from_utf8_lossy(&out.stdout).to_string();
            if txt.trim().is_empty() {
                txt = String::from_utf8_lossy(&out.stderr).to_string();
            }
            if txt.trim().is_empty() {
                txt = format!("(no page output, exit code {})", out.status.code().unwrap_or(-1));
            }
            let txt: String = txt.chars().take(12000).collect();
            (txt, false)
        }
        "speak" => {
            let text_full = args["text"].as_str().ok_or("speak: missing text")?;
            let text: String = text_full.trim().chars().take(400).collect();
            if speak_text(cfg, &text) {
                (format!("Spoke aloud via TTS: {text}"), false)
            } else {
                let _ = std::process::Command::new("notify-send").arg("Cheap Skydive").arg(&text).status();
                (format!("TTS unavailable; sent desktop notification instead: {text}"), false)
            }
        }
        "done" => {
            let summary = args["summary"].as_str().unwrap_or("done").to_string();
            (summary, true)
        }
        "blocked" => {
            let summary = args["summary"].as_str().unwrap_or("blocked").to_string();
            (summary, true)
        }
        "research" => {
            let question = args["question"].as_str().ok_or("research: missing question")?.to_string();
            let depth = args["depth"].as_u64().unwrap_or(2) as u32;
            (research_run(&question, depth, cfg, state, repaint, step_n), false)
        }
        "fetch_url" => {
            let url = args["url"].as_str().ok_or("fetch_url: missing url")?;
            let query = args["query"].as_str().unwrap_or("");
            (fetch_url_text(url, query), false)
        }
        "run_python" => {
            let code = args["code"].as_str().ok_or("run_python: missing code")?;
            let out = std::process::Command::new("timeout")
                .args(["60", "python3", "-c", code])
                .env("DISPLAY", std::env::var("DISPLAY").unwrap_or_else(|_| ":0".into()))
                .env("YDOTOOL_SOCKET", "/tmp/.ydotool_socket")
                .output()
                .map_err(|e| format!("cannot run python: {e}"))?;
            let mut txt = String::from_utf8_lossy(&out.stdout).to_string();
            let err = String::from_utf8_lossy(&out.stderr).to_string();
            if !err.trim().is_empty() {
                if !txt.is_empty() { txt.push('\n'); }
                txt.push_str("[stderr] ");
                txt.push_str(err.trim());
            }
            if txt.trim().is_empty() {
                txt = format!("(no output, exit code {})", out.status.code().unwrap_or(-1));
            }
            let txt: String = txt.chars().take(4000).collect();
            (txt, false)
        }
        other => (format!("unknown tool {other}"), false),
    };
    Ok(result)
}

/// Spawn the agent thread for the given goal.
pub fn spawn_agent(
    goal: String,
    cfg: AgentConfig,
    state: Arc<Mutex<AgentState>>,
    repaint: Arc<dyn Fn() + Send + Sync + 'static>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let run_t0 = std::time::Instant::now();
        let mut base_tokens = (0u64, 0u64, 0.0f64);
        let mut base_brain = 0.0f64;
        {
            let mut s = state.lock().unwrap();
            let appending = cfg.append_to_existing && !s.goal.is_empty();
            let now_secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let (ty, tmo, td, th, tmi, tse) = epoch_to_utc(now_secs);
            let turn_started = format!("{ty:04}{tmo:02}{td:02}_{th:02}{tmi:02}{tse:02}");
            if appending {
                // Continue this thread: keep goal/lines/tools/token totals and
                // the original started stamp (session file identity).
                base_tokens = (s.prompt_tokens, s.completion_tokens, s.credits);
                base_brain = s.brain_secs;
                if s.turns.is_empty() {
                    // Legacy session from before per-turn records: synthesize
                    // the first turn's record from the current totals so the
                    // records align 1:1 with the Goal-line segments.
                    let legacy = TurnRecord {
                        goal: s.goal.clone(),
                        started: s.started.clone(),
                        elapsed_secs: s.elapsed_secs,
                        prompt_tokens: base_tokens.0,
                        completion_tokens: base_tokens.1,
                        credits: base_tokens.2,
                        brain_secs: base_brain,
                    };
                    s.turns.push(legacy);
                }
                s.turn = s.turns.len() as u32 + 1;
            } else {
                s.goal = goal.clone();
                s.lines.clear();
                s.tools.clear();
                s.turns.clear();
                s.prompt_tokens = 0;
                s.completion_tokens = 0;
                s.credits = 0.0;
                s.elapsed_secs = 0.0;
                s.brain_secs = 0.0;
                s.turn = 1;
                s.started_epoch = now_secs;
                s.started = turn_started.clone();
            }
            s.running = true;
            s.stop = false;
            s.step = 0;
            s.latest_point = None;
            s.latest_screenshot = None;
            s.source = if cfg.source.is_empty() { "gui".into() } else { cfg.source.clone() };
            s.status = "starting agent...".into();
            s.brain_model = cfg.brain_model.clone();
            s.eye_model = cfg.eye_model.clone();
            s.turns.push(TurnRecord {
                goal: goal.clone(),
                started: turn_started,
                ..Default::default()
            });
        }
        repaint();
        let turn_line_start = state.lock().unwrap().lines.len();
        log(&state, &repaint, LineKind::Goal, format!("GOAL: {goal}"));
        if cfg.api_key.trim().is_empty() {
            log(&state, &repaint, LineKind::Error, "EVREN_LLM_API_KEY is missing");
            state.lock().unwrap().running = false;
            repaint();
            return;
        }
        // Keep our own window out of screenshots while the agent runs —
        // except in GUI mode, where the user watches progress live in the
        // window itself (focus_on_done raises it again when finished).
        if cfg.source != "gui" {
            let _ = input::minimize_app();
        }
        if let Some(f) = &cfg.minimize_on_start {
            f();
        }
        std::thread::sleep(Duration::from_millis(400));

        // Automatic initial observation BEFORE the brain asks anything:
        // AT-SPI ui_state tree first (free, exact names/coords, no VLM call);
        // the screenshot+eyes description is now only a FALLBACK when the
        // tree is insufficient (e.g. Blender/custom-rendered UIs with no
        // accessibility tree, browser profiles launched without the
        // accessibility flag, purely visual content).
        let mut init_obs = String::new();
        {
            let init_id = {
                let mut s = state.lock().unwrap();
                let id = s.tools.len() as u32 + 1;
                let cur_turn = s.turn;
                s.tools.push(ToolEvent {
                    id,
                    step: 0,
                    turn: cur_turn,
                    name: "auto_observe".into(),
                    args: "{}".into(),
                    agent: "framework".into(),
                    in_progress: true,
                    ..Default::default()
                });
                id
            };
            log(&state, &repaint, LineKind::ToolResult, "auto initial observation (AT-SPI ui_state first, screenshot describe only if needed)...");
            let t0 = std::time::Instant::now();
            let tree = run_atspi_dump("", 6000);
            let interesting = tree.lines().filter(|l| {
                ["push button", "toggle button", "link ", "entry", "heading", "document web", "menu item", "check menu item", "radio button", "combo box"]
                    .iter().any(|m| l.contains(m))
            }).count();
            let has_doc = tree.contains("document web");
            let sufficient = has_doc || interesting >= 15;
            let eyes_before = locate::eyes_totals();
            let mut shot: Option<PathBuf> = None;
            let mut agent_label = "framework → atspi".to_string();
            if sufficient {
                init_obs = format!("AT-SPI UI STATE (accessibility tree; no screenshot VLM call needed):\n{tree}");
                if !has_doc {
                    init_obs.push_str("\nNOTE: no browser document/page content exposed in this tree (accessibility off in that profile or a non-browser app) — use see()/click(target) vision tools when you need page/visual content.");
                }
                init_obs.push_str(&format!("\n\n{}", input::window_report()));
            } else {
                agent_label = format!("framework → eyes({})", cfg.eye_model);
                let partial: String = tree.chars().take(2000).collect();
                match exec_tool("screenshot", &json!({}), &cfg, &state, &repaint, 0) {
                    Ok((txt, _)) => init_obs = format!("AT-SPI UI STATE (partial):\n{partial}\n\nSCREENSHOT OBSERVATION:\n{txt}"),
                    Err(e) => init_obs = format!("AT-SPI UI STATE (partial):\n{partial}\n\ninitial screenshot failed: {e}"),
                }
                shot = state.lock().unwrap().latest_screenshot.clone();
            }
            let dur = t0.elapsed().as_secs_f64();
            let eyes_after = locate::eyes_totals();
            let (d_in, d_out, d_cr) = (eyes_after.0 - eyes_before.0, eyes_after.1 - eyes_before.1, eyes_after.2 - eyes_before.2);
            {
                let mut s = state.lock().unwrap();
                s.prompt_tokens += d_in;
                s.completion_tokens += d_out;
                s.credits += d_cr;
                if let Some(t) = s.tools.iter_mut().find(|t| t.id == init_id) {
                    t.agent = agent_label;
                    t.result = init_obs.clone();
                    t.duration = dur;
                    t.ok = sufficient || !init_obs.contains("initial screenshot failed");
                    t.in_progress = false;
                    t.done = true;
                    t.screenshot = shot;
                    t.tokens_in = d_in;
                    t.tokens_out = d_out;
                    t.credits = d_cr;
                }
            }
            log(&state, &repaint, LineKind::ToolResult, format!("<- initial observation ready ({:.1}s)", dur));
        }

        let prev_ctx = if cfg.continue_context.trim().is_empty() {
            String::new()
        } else {
            format!("\n\nPREVIOUS CONVERSATION IN THIS THREAD (context; the new goal may refer back to it):\n{}\n", cfg.continue_context.trim())
        };

        // Phase 0: the controller (a second brainstorm pass) writes a short plan for the executor.
        let mut plan = String::new();
        {
            if !cfg.kiro_brain {
            let plan_body = json!({
                "model": cfg.brain_model,
                "max_tokens": 400,
                "temperature": 0.0,
                "messages": [
                    {"role": "system", "content": "You are the planning controller of a desktop automation agent on Ubuntu GNOME. Do not call tools. Given a goal, write a short numbered plan (3-7 concrete steps) for an operator that can call: see(what?) (vision description / OCR text), click(target) (finds + clicks an element by visual description), type(text), press(key), open(app|url), scroll(ticks, target?), wait(seconds), windows(), focus(query), ui_state(app?), click_text(text), speak(text), read_page(...), done(summary). Mention the exact sequence of tools: e.g. open('https://news.ycombinator.com'), wait 5, see(what='top posts'), done(summary). Be concise, no explanation."},
                    {"role": "user", "content": format!("Goal: {goal}{prev_ctx}")}
                ]
            });
            let url = format!("{}/chat/completions", cfg.base_url);
            let plan_t0 = std::time::Instant::now();
            match locate::apply_auth(ureq::post(&url).set("Content-Type", "application/json"), &cfg.auth_style, &cfg.api_key)
                .timeout(std::time::Duration::from_secs(120))
                .send_json(plan_body)
            {
                Ok(resp) => {
                    if let Ok(v) = resp.into_json::<Value>() {
                        if let Some(u) = v.get("usage") {
                            let mut st = state.lock().unwrap();
                            st.prompt_tokens += u["prompt_tokens"].as_u64().unwrap_or(0);
                            st.completion_tokens += u["completion_tokens"].as_u64().unwrap_or(0);
                            st.credits += usage_credits(u);
                            st.brain_secs += plan_t0.elapsed().as_secs_f64();
                        }
                        plan = v["choices"][0]["message"]["content"].as_str().unwrap_or("").trim().to_string();
                    }
                }
                Err(ureq::Error::Status(code, resp)) => {
                    let body = resp.into_string().unwrap_or_default();
                    log(&state, &repaint, LineKind::Error, format!("planner error: {}", http_error_from_response(code, &body)));
                }
                Err(e) => {
                    log(&state, &repaint, LineKind::Error, format!("planner error: {e}"));
                }
            }
            }
        }
        if !plan.is_empty() {
            log(&state, &repaint, LineKind::Brain, format!("PLAN: {}", plan));
        }

        let tools = tool_schemas();
        let mut messages: Vec<Value> = vec![
            json!({"role": "system", "content": system_prompt(&cfg)}),
            json!({"role": "user", "content": format!("Goal: {goal}{prev_ctx}\n\nAUTOMATIC INITIAL OBSERVATION taken just now before your first step:\n{init_obs}\n\nController plan (you may adapt it if the screen shows something else):\n{}", plan)}),
        ];

        let mut run_python_calls: u32 = 0;
        let mut fetch_calls: u32 = 0;
        let mut research_calls: u32 = 0;
        let mut no_tool_streak: u32 = 0;
        let mut force_tool = false;
        for step_n in 0..cfg.max_steps {
            if state.lock().unwrap().stop {
                break;
            }
            {
                let mut s = state.lock().unwrap();
                s.step = step_n + 1;
                if s.stop { break; }
                s.status = format!("brain step {} of {}", step_n + 1, cfg.max_steps);
            }
            repaint();
            // OpenCode Go only accepts tool_choice=auto (rejects "required").
            let choice = if force_tool && cfg.auth_style != "opencode-go" { "required" } else { "auto" };
            force_tool = false;
            let (resp, dt) = match chat(&cfg, &mut messages, &tools, choice) {
                Ok(r) => r,
                Err(e) if choice == "required" => {
                    log(&state, &repaint, LineKind::Error, format!("brain rejected tool_choice=required ({e}); retrying auto"));
                    match chat(&cfg, &mut messages, &tools, "auto") {
                        Ok(r) => r,
                        Err(e2) => {
                            log(&state, &repaint, LineKind::Error, format!("brain error: {e2}"));
                            break;
                        }
                    }
                }
                Err(e) => {
                    log(&state, &repaint, LineKind::Error, format!("brain error: {e}"));
                    break;
                }
            };
            if let Some(u) = resp.get("usage") {
                let mut s = state.lock().unwrap();
                s.prompt_tokens += u["prompt_tokens"].as_u64().unwrap_or(0);
                s.completion_tokens += u["completion_tokens"].as_u64().unwrap_or(0);
                s.credits += usage_credits(u);
                s.brain_secs += dt;
            }
            let msg = &resp["choices"][0]["message"];
            let reasoning = msg.get("reasoning").or_else(|| msg.get("reasoning_content")).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            let content = msg.get("content").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            if !reasoning.is_empty() {
                log(&state, &repaint, LineKind::Brain, format!("brain ({}): {}", dt, reasoning));
            }
            if !content.is_empty() {
                log(&state, &repaint, LineKind::Brain, format!("brain: {}", content));
            }
            if state.lock().unwrap().stop {
                log(&state, &repaint, LineKind::Error, "stop requested — stopping");
                break;
            }
            let tool_calls = msg.get("tool_calls").and_then(|v| v.as_array()).cloned().unwrap_or_default();
            if tool_calls.is_empty() {
                no_tool_streak += 1;
                // Kiro backend is text-only by design: never stall-break it.
                if no_tool_streak >= 3 && !cfg.kiro_brain {
                    log(&state, &repaint, LineKind::Blocked, format!("BLOCKED: stalled — brain replied without a tool call 3 times in a row; last text: {}", content.chars().take(300).collect::<String>()));
                    break;
                }
                log(&state, &repaint, LineKind::Brain, "(no tool call; forcing a tool call)");
                messages.push(json!({"role": "assistant", "content": content}));
                let nudge = if no_tool_streak >= 2 {
                    "STOP narrating. You MUST call a tool now: done(summary=<final answer>) if you have enough information, blocked(summary=...) if you cannot proceed, otherwise the next research/tool action."
                } else {
                    "You replied with text only. Call the appropriate tool now (e.g. fetch_url, done, blocked) instead of describing what you will do."
                };
                messages.push(json!({"role": "user", "content": nudge}));
                force_tool = true;
                continue;
            }
            no_tool_streak = 0;
            // assistant message goes into the history as-is (content + tool_calls)
            messages.push(json!({
                "role": "assistant",
                "content": if content.is_empty() { Value::Null } else { json!(content) },
                "tool_calls": tool_calls
            }));
            let mut finished = false;
            for tc in tool_calls.iter() {
                if state.lock().unwrap().stop {
                    break;
                }
                let call_id = tc["id"].as_str().unwrap_or("").to_string();
                let name = tc["function"]["name"].as_str().unwrap_or("");
                let args_str = tc["function"]["arguments"].as_str().unwrap_or("{}");
                let args: Value = serde_json::from_str(args_str).unwrap_or_else(|_| json!({}));
                log(&state, &repaint, LineKind::ToolCall, format!("-> tool {}({})", name, args_str));
                let ev_id = {
                    let mut s = state.lock().unwrap();
                    s.status = format!("step {}: {}({})", step_n + 1, name, args_str);
                    let id = s.tools.len() as u32 + 1;
                    let cur_turn = s.turn;
                    let agent_label = match name {
                        "locate" => format!("brain({}) → eyes({})", cfg.brain_model, cfg.eye_model),
                        "screenshot" | "read" => format!("brain({}) → eyes({})", cfg.brain_model, cfg.eye_model),
                        _ => format!("brain({})", cfg.brain_model),
                    };
                    s.tools.push(ToolEvent {
                        id,
                        step: step_n + 1,
                        turn: cur_turn,
                        name: name.to_string(),
                        args: args_str.to_string(),
                        agent: agent_label,
                        in_progress: true,
                        ..Default::default()
                    });
                    id
                };
                repaint();
                let t_call = std::time::Instant::now();
                let eyes_before = locate::eyes_totals();
                let research_before = research_totals();
                let (result_text, is_done) = if name == "research" && research_calls >= 2 {
                    log(&state, &repaint, LineKind::Error, "   research budget exhausted (max 2 per task)");
                    ("ERROR: research budget exhausted for this task (max 2). Answer from the report(s) you already have and finish with done/blocked.".to_string(), false)
                } else if name == "fetch_url" && fetch_calls >= 6 {
                    log(&state, &repaint, LineKind::Error, "   fetch_url budget exhausted (max 6 per task)");
                    ("ERROR: fetch_url budget exhausted for this task (max 6). Synthesize an answer from what you already fetched and finish with done/blocked.".to_string(), false)
                } else if name == "run_python" && run_python_calls >= 3 {
                    log(&state, &repaint, LineKind::Error, "   run_python budget exhausted (max 3 per task)");
                    ("ERROR: run_python budget exhausted for this task (max 3). Use built-in tools (ui_state/read_page/see/windows) or finish with done/blocked.".to_string(), false)
                } else {
                    if name == "run_python" {
                        run_python_calls += 1;
                    }
                    if name == "fetch_url" {
                        fetch_calls += 1;
                    }
                    if name == "research" {
                        research_calls += 1;
                    }
                    match exec_tool(name, &args, &cfg, &state, &repaint, step_n + 1) {
                        Ok(r) => r,
                        Err(e) => {
                            log(&state, &repaint, LineKind::Error, format!("   tool error: {e}"));
                            (format!("ERROR: {e}"), false)
                        }
                    }
                };
                let dur = t_call.elapsed().as_secs_f64();
                let eyes_after = locate::eyes_totals();
                let research_after = research_totals();
                let (d_in, d_out, d_cr) = (
                    (eyes_after.0 - eyes_before.0) + (research_after.0 - research_before.0),
                    (eyes_after.1 - eyes_before.1) + (research_after.1 - research_before.1),
                    (eyes_after.2 - eyes_before.2) + (research_after.2 - research_before.2),
                );
                {
                    let mut s = state.lock().unwrap();
                    let shot = s.latest_screenshot.clone();
                    s.prompt_tokens += d_in;
                    s.completion_tokens += d_out;
                    s.credits += d_cr;
                    if let Some(t) = s.tools.iter_mut().find(|t| t.id == ev_id) {
                        t.result = result_text.clone();
                        t.duration = dur;
                        t.ok = !result_text.starts_with("ERROR") && !result_text.starts_with("unknown");
                        t.in_progress = false;
                        t.done = true;
                        t.tokens_in = d_in;
                        t.tokens_out = d_out;
                        t.credits = d_cr;
                        if matches!(name, "screenshot" | "locate" | "read" | "see" | "click" | "scroll" | "click_target" | "scroll_target") {
                            t.screenshot = shot;
                        }
                    }
                }
                log(&state, &repaint, LineKind::ToolResult, format!("<- {} ({:.1}s)", result_text, dur));
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": call_id,
                    "content": cap_for_brain(&result_text)
                }));
                if is_done {
                    if name == "blocked" {
                        log(&state, &repaint, LineKind::Blocked, format!("BLOCKED: {result_text}"));
                    } else {
                        log(&state, &repaint, LineKind::Done, format!("DONE: {result_text}"));
                    }
                    finished = true;
                }
            }
            if finished {
                break;
            }
        }
        let _ = input::restore_app();
        if let Some(f) = &cfg.focus_on_done {
            f();
            repaint();
        }
        {
            let mut s = state.lock().unwrap();
            s.running = false;
            s.stop = false;
            let tail = |kind: LineKind, lines: &[AgentLine]| lines.iter().skip(turn_line_start).any(|l| l.kind == kind);
            let has_blocked = tail(LineKind::Blocked, &s.lines);
            let has_done = tail(LineKind::Done, &s.lines);
            let has_err = tail(LineKind::Error, &s.lines);
            if !has_done && !has_blocked && has_err {
                s.push(LineKind::Blocked, "BLOCKED: this turn failed before completing — see the error(s) above (e.g. model/privacy/auth/gateway error).");
            }
            let tail_blocked = tail(LineKind::Blocked, &s.lines);
            let tail_done = tail(LineKind::Done, &s.lines);
            s.status = if tail_blocked { "blocked — see report".into() } else if tail_done { "goal done".into() } else { "stopped / max steps".into() };
            s.elapsed_secs = run_t0.elapsed().as_secs_f64();
            let (fin_elapsed, fin_pt, fin_ct, fin_cr, fin_brain) =
                (s.elapsed_secs, s.prompt_tokens, s.completion_tokens, s.credits, s.brain_secs);
            if let Some(tr) = s.turns.last_mut() {
                tr.elapsed_secs = fin_elapsed;
                tr.prompt_tokens = fin_pt.saturating_sub(base_tokens.0);
                tr.completion_tokens = fin_ct.saturating_sub(base_tokens.1);
                tr.credits = fin_cr - base_tokens.2;
                tr.brain_secs = fin_brain - base_brain;
            }
            let _ = save_session(&s);
        }
        repaint();
    })
}


fn epoch_to_utc(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    // civil-from-days (Howard Hinnant)
    let days = (secs / 86400) as i64;
    let rem = (secs % 86400) as u32;
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as i64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d, rem / 3600, (rem % 3600) / 60, rem % 60)
}

pub fn sessions_dir() -> PathBuf {
    paths::sessions_dir()
}

/// File name used for a saved session (`<started>_<goal-slug>.json`).
pub fn session_file_name(s: &AgentState) -> String {
    let stamp = if s.started.is_empty() { "session".to_string() } else { s.started.clone() };
    let slug: String = s.short_goal().chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect();
    format!("{stamp}_{slug}.json")
}

fn save_session(s: &AgentState) -> std::io::Result<()> {
    let dir = sessions_dir();
    std::fs::create_dir_all(&dir)?;
    let json = serde_json::to_string_pretty(s).unwrap_or_default();
    std::fs::write(dir.join(session_file_name(s)), json)
}

/// Load sessions from the XDG data dir plus legacy repo-relative dirs,
/// de-duplicated by (started, goal); newest first.
pub fn load_sessions() -> Vec<(PathBuf, AgentState)> {
    let mut out: Vec<(PathBuf, AgentState)> = Vec::new();
    let mut seen: Vec<(String, String)> = Vec::new();
    for dir in paths::sessions_dirs() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().map(|x| x == "json").unwrap_or(false)).collect();
        files.sort();
        for p in files {
            let Ok(txt) = std::fs::read_to_string(&p) else { continue };
            let Ok(st) = serde_json::from_str::<AgentState>(&txt) else { continue };
            let key = (st.started.clone(), st.goal.clone());
            if !st.started.is_empty() && seen.contains(&key) {
                continue;
            }
            seen.push(key);
            out.push((p, st));
        }
    }
    out.sort_by(|a, b| b.1.started.cmp(&a.1.started));
    out
}
