//! XDG-style filesystem locations (best practice for an installed Linux app).
//!
//! | what      | location                                                        |
//! |-----------|-----------------------------------------------------------------|
//! | settings  | `$XDG_CONFIG_HOME/cheap-skydive/settings.json` (~/.config/...)  |
//! | sessions  | `$XDG_DATA_HOME/cheap-skydive/sessions/`       (~/.local/share/...) |
//! | shots     | `$XDG_CACHE_HOME/cheap-skydive/shots/`          (~/.cache/...)     |
//! | helper    | `$XDG_CACHE_HOME/cheap-skydive/helpers/shot.py` (embedded copy)   |
//!
//! Overrides: `CHEAP_SKYDIVE_CONFIG_DIR`, `CHEAP_SKYDIVE_DATA_DIR`,
//! `CHEAP_SKYDIVE_CACHE_DIR`. Legacy repo-relative locations (`./sessions`,
//! `./settings.json`, `./shots`, `app/sessions`, ...) are still read so old
//! dev runs keep showing up in the history list.

use std::path::PathBuf;
use std::sync::OnceLock;

/// The screenshot portal helper, embedded into the binary so an installed
/// `/usr/bin/cheap-skydive` works from any working directory.
pub const SHOT_PY: &str = include_str!("../helpers/shot.py");

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

fn xdg(var: &str, fallback_rel: &str) -> PathBuf {
    if let Some(v) = std::env::var_os(var) {
        if !v.is_empty() {
            return PathBuf::from(v);
        }
    }
    home().join(fallback_rel)
}

pub fn config_dir() -> PathBuf {
    if let Some(v) = std::env::var_os("CHEAP_SKYDIVE_CONFIG_DIR") {
        if !v.is_empty() {
            return PathBuf::from(v);
        }
    }
    xdg("XDG_CONFIG_HOME", ".config").join("cheap-skydive")
}

pub fn data_dir() -> PathBuf {
    if let Some(v) = std::env::var_os("CHEAP_SKYDIVE_DATA_DIR") {
        if !v.is_empty() {
            return PathBuf::from(v);
        }
    }
    xdg("XDG_DATA_HOME", ".local/share").join("cheap-skydive")
}

pub fn cache_dir() -> PathBuf {
    if let Some(v) = std::env::var_os("CHEAP_SKYDIVE_CACHE_DIR") {
        if !v.is_empty() {
            return PathBuf::from(v);
        }
    }
    xdg("XDG_CACHE_HOME", ".cache").join("cheap-skydive")
}

pub fn settings_path() -> PathBuf {
    config_dir().join("settings.json")
}

/// Legacy settings locations still honoured on load (first existing wins).
pub fn legacy_settings_paths() -> Vec<PathBuf> {
    vec![
        PathBuf::from("settings.json"),
        PathBuf::from("app/settings.json"),
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("settings.json"),
    ]
}

pub fn sessions_dir() -> PathBuf {
    data_dir().join("sessions")
}

/// All directories that may contain session JSONs (primary XDG first).
pub fn sessions_dirs() -> Vec<PathBuf> {
    let mut out = vec![sessions_dir()];
    for p in [
        PathBuf::from("sessions"),
        PathBuf::from("app/sessions"),
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("sessions"),
    ] {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

pub fn shots_dir() -> PathBuf {
    cache_dir().join("shots")
}

pub fn ensure_dirs() {
    let _ = std::fs::create_dir_all(config_dir());
    let _ = std::fs::create_dir_all(sessions_dir());
    let _ = std::fs::create_dir_all(shots_dir());
}

/// The AT-SPI tree helper, likewise embedded so installed binaries work anywhere.
pub const ATSPI_PY: &str = include_str!("../helpers/atspi_tree.py");

/// Materialise the embedded AT-SPI helper into the cache dir (rewritten only when changed).
pub fn atspi_helper_file() -> PathBuf {
    static P: OnceLock<PathBuf> = OnceLock::new();
    P.get_or_init(|| {
        let dir = cache_dir().join("helpers");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("atspi_tree.py");
        let current = std::fs::read_to_string(&path).unwrap_or_default();
        if current != ATSPI_PY {
            let _ = std::fs::write(&path, ATSPI_PY);
        }
        path
    })
    .clone()
}

/// The CDP/AT-SPI page-reading helper, likewise embedded.
pub const PAGE_PY: &str = include_str!("../helpers/page_read.py");

/// Materialise the embedded page-read helper into the cache dir (rewritten only when changed).
pub fn page_helper_file() -> PathBuf {
    static P: OnceLock<PathBuf> = OnceLock::new();
    P.get_or_init(|| {
        let dir = cache_dir().join("helpers");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("page_read.py");
        let current = std::fs::read_to_string(&path).unwrap_or_default();
        if current != PAGE_PY {
            let _ = std::fs::write(&path, PAGE_PY);
        }
        path
    })
    .clone()
}

/// Materialise the embedded screenshot helper into the cache dir (rewritten
/// only when its content changed). Returns its path.
pub fn helper_file() -> PathBuf {
    static P: OnceLock<PathBuf> = OnceLock::new();
    P.get_or_init(|| {
        let dir = cache_dir().join("helpers");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("shot.py");
        let current = std::fs::read_to_string(&path).unwrap_or_default();
        if current != SHOT_PY {
            let _ = std::fs::write(&path, SHOT_PY);
        }
        path
    })
    .clone()
}
