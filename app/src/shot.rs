use std::path::{Path, PathBuf};
use std::process::Command;

use image::RgbImage;

/// Take a screenshot with the repo's portal helper and return the decoded RGB image.
fn wake_screen() {
    // Idle screensaver / locked session gives an all-black portal screenshot. Try to wake/unlock.
    let _ = Command::new("loginctl").arg("unlock-session").output();
    let _ = Command::new("xdotool").args(["mousemove", "400", "400"]).env("DISPLAY", ":0").output();
    let _ = Command::new("xdotool").args(["mousemove", "500", "500"]).env("DISPLAY", ":0").output();
    std::thread::sleep(std::time::Duration::from_millis(600));
}

fn grab(helper: &Path, out: &Path) -> Result<RgbImage, String> {
    if let Some(p) = out.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let _ = std::fs::remove_file(out);
    let out_s = out.to_string_lossy().to_string();
    let output = Command::new("python3")
        .arg(helper)
        .arg(&out_s)
        .output()
        .map_err(|e| format!("failed to run screenshot helper: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "screenshot helper failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let img = image::open(out).map_err(|e| format!("cannot open screenshot: {e}"))?.to_rgb8();
    Ok(img)
}

pub fn screenshot(helper: &Path, out: &Path) -> Result<RgbImage, String> {
    // Retry up to 3 times: the portal can fail instantly (error code 2, e.g.
    // transient/busy/locked screen) and a fully black frame means the
    // screen is asleep — wake and try again in both cases.
    let mut last_err = String::new();
    for attempt in 0..3 {
        match grab(helper, out) {
            Ok(img) => {
                let dark = image::imageops::resize(&img, 32, 18, image::imageops::FilterType::Nearest)
                    .pixels()
                    .all(|p| p[0] < 8 && p[1] < 8 && p[2] < 8);
                if !dark || attempt == 2 {
                    return Ok(img);
                }
                wake_screen();
            }
            Err(e) => {
                last_err = e;
                wake_screen();
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(700));
    }
    Err(last_err)
}

/// Resolve the shot.py helper: the copy embedded in the binary (materialised
/// into the XDG cache dir) works for installed apps from any cwd; fall back to
/// repo-relative locations for dev runs.
pub fn helper_path() -> PathBuf {
    let embedded = crate::paths::helper_file();
    if embedded.exists() {
        return embedded;
    }
    let candidates = [
        PathBuf::from("helpers/shot.py"),
        PathBuf::from("app/helpers/shot.py"),
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("helpers/shot.py"),
    ];
    for c in candidates {
        if c.exists() {
            return c;
        }
    }
    embedded
}
