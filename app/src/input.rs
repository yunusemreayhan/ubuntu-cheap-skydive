//! Mouse/keyboard injection through xdotool (X11).
//!
//! Note: on this GNOME/Wayland laptop `ydotool` keyboard typing works, but its virtual
//! mouse motion/click is not picked up by the X server (xdotool getmouselocation does not
//! move), while `xdotool` mouse works reliably for X11 windows. So everything goes through
//! xdotool with DISPLAY set (default :0).

use std::process::Command;

fn display() -> String {
    std::env::var("SKYDIVE_DISPLAY").unwrap_or_else(|_| ":0".to_string())
}

fn run(args: &[&str]) -> Result<String, String> {
    let out = Command::new("xdotool")
        .args(args)
        .env("DISPLAY", display())
        .output()
        .map_err(|e| format!("cannot run xdotool {args:?}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "xdotool {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

pub fn move_mouse(x: u32, y: u32) -> Result<(), String> {
    run(&["mousemove", &x.to_string(), &y.to_string()]).map(|_| ())
}

pub fn click(button: u8) -> Result<(), String> {
    run(&["click", &button.to_string()]).map(|_| ())
}

pub fn click_at(x: u32, y: u32, button: u8) -> Result<(), String> {
    move_mouse(x, y)?;
    std::thread::sleep(std::time::Duration::from_millis(80));
    click(button)
}

/// Send a key combo such as "super", "Return", "ctrl+c".
pub fn key(combo: &str) -> Result<(), String> {
    let lower = combo.to_ascii_lowercase();
    let mapped: String = match lower.as_str() {
        "enter" | "return" => "Return".into(),
        "esc" | "escape" => "Escape".into(),
        "tab" => "Tab".into(),
        "super" | "win" | "meta" => "super".into(),
        "space" => "space".into(),
        _ => combo.to_string(),
    };
    run(&["key", &mapped]).map(|_| ())
}

pub fn type_text(text: &str) -> Result<(), String> {
    run(&["type", "--delay", "60", "--", text]).map(|_| ())
}

pub fn scroll(ticks: i32) -> Result<(), String> {
    let btn = if ticks < 0 { "5" } else { "4" };
    for _ in 0..ticks.abs() {
        run(&["click", btn])?;
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
    Ok(())
}

fn app_windows() -> Vec<String> {
    // NOTE: include minimized windows — searching only visible ones can never
    // find our own window again after we minimized it. (On native Wayland
    // neither wmctrl nor xdotool can see our window at all; the GUI uses
    // egui ViewportCommand::Minimized/Focus for that case, this is the
    // X11/XWayland fallback.)
    let mut ids: Vec<String> = list_windows()
        .into_iter()
        .filter(|w| {
            w.title.trim() == "Cheap Skydive"
                || w.class.eq_ignore_ascii_case("cheap-skydive.cheap-skydive")
                || w.class.eq_ignore_ascii_case("cheap-skydive")
        })
        .map(|w| w.id)
        .collect();
    if ids.is_empty() {
        let out = Command::new("xdotool")
            .args(["search", "--name", "^Cheap Skydive$"])
            .env("DISPLAY", display())
            .output();
        if let Ok(o) = out {
            ids = String::from_utf8_lossy(&o.stdout).lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
        }
    }
    ids
}

pub fn minimize_app() -> Result<(), String> {
    for w in app_windows() {
        let _ = Command::new("xdotool").args(["windowminimize", &w]).env("DISPLAY", display()).status();
    }
    Ok(())
}

pub fn restore_app() -> Result<(), String> {
    for w in app_windows() {
        let _ = Command::new("xdotool").args(["windowactivate", "--sync", &w]).env("DISPLAY", display()).status();
        let _ = Command::new("xdotool").args(["windowraise", &w]).env("DISPLAY", display()).status();
    }
    Ok(())
}

/// Bring the agent's Microsoft Edge window to the front (waits briefly for it to appear).
pub fn activate_edge() -> Result<(), String> {
    for _ in 0..30 {
        if let Some(w) = find_windows("cheap-skydive-edge").into_iter().next() {
            let _ = focus_window(&w.id);
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(400));
    }
    Ok(())
}

#[derive(Clone, Debug, Default)]
pub struct WindowInfo {
    pub id: String,
    pub class: String,
    pub title: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub desktop: i32,
}

/// List X11/XWayland windows via `wmctrl -lxG`. Returns empty if wmctrl fails.
pub fn list_windows() -> Vec<WindowInfo> {
    let out = Command::new("wmctrl").args(["-lxG"]).env("DISPLAY", display()).output();
    let mut wins = Vec::new();
    if let Ok(o) = out {
        for line in String::from_utf8_lossy(&o.stdout).lines() {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 8 {
                continue;
            }
            let title = f[7..].join(" ");
            wins.push(WindowInfo {
                id: f[0].to_string(),
                desktop: f[1].parse().unwrap_or(0),
                x: f[2].parse().unwrap_or(0),
                y: f[3].parse().unwrap_or(0),
                w: f[4].parse().unwrap_or(0),
                h: f[5].parse().unwrap_or(0),
                class: f[6].to_string(),
                title,
            });
        }
    }
    wins
}

pub fn active_window_id() -> Option<String> {
    let out = Command::new("xprop").args(["-root", "_NET_ACTIVE_WINDOW"]).env("DISPLAY", display()).output().ok()?;
    let s = String::from_utf8_lossy(&out.stdout);
    let id = s.split_whitespace().last()?.trim().to_string();
    if id.starts_with("0x") { Some(id) } else { None }
}

/// Find windows whose class or title matches (case-insensitive substring).
pub fn find_windows(query: &str) -> Vec<WindowInfo> {
    let q = query.to_lowercase();
    list_windows().into_iter().filter(|w| w.class.to_lowercase().contains(&q) || w.title.to_lowercase().contains(&q)).collect()
}

pub fn focus_window(id: &str) -> Result<(), String> {
    let out = Command::new("xdotool")
        .args(["windowactivate", "--sync", id])
        .env("DISPLAY", display())
        .output()
        .map_err(|e| format!("xdotool windowactivate: {e}"))?;
    if !out.status.success() {
        return Err(format!("xdotool windowactivate {id} failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(())
}

/// Compact OS/window state text for the brain (and for logs).
pub fn window_report() -> String {
    let active = active_window_id().unwrap_or_default();
    let wins = list_windows();
    let mut s = String::new();
    s.push_str(&format!("OS: Ubuntu 24.04 GNOME (X11/XWayland), screen 1920x1080; {} open X window(s), active={}\n", wins.len(), if active.is_empty() { "?" } else { &active }));
    for w in &wins {
        let mark = if w.id == active || w.id.eq_ignore_ascii_case(&active.replace("0x0", "0x")) { " [ACTIVE]" } else { "" };
        s.push_str(&format!("  -{} id={} class={} \"{}\" at ({},{}) {}x{} desktop={}\n", mark, w.id, w.class, w.title, w.x, w.y, w.w, w.h, w.desktop));
    }
    s
}
