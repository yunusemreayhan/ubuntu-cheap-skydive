use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::input;
use crate::locate::{self, LocateConfig};
use crate::shot;
use crate::tasks::{ExecState, LogLine, Step, StepState, StepStatus, Task};

pub struct ExecConfig {
    pub locate: LocateConfig,
    pub shots_dir: PathBuf,
}

fn push_log(state: &Arc<Mutex<ExecState>>, repaint: &Arc<dyn Fn() + Send + Sync>, msg: &str, is_error: bool) {
    {
        let mut s = state.lock().unwrap();
        s.log.push(LogLine { text: msg.to_string(), is_error });
        if s.log.len() > 400 {
            let drop = s.log.len() - 400;
            s.log.drain(0..drop);
        }
    }
    repaint();
}

fn set_status(state: &Arc<Mutex<ExecState>>, repaint: &Arc<dyn Fn() + Send + Sync>, msg: &str) {
    {
        state.lock().unwrap().status = msg.to_string();
    }
    repaint();
}

fn stop_requested(state: &Arc<Mutex<ExecState>>) -> bool {
    state.lock().unwrap().stop
}

fn sleep_interruptible(state: &Arc<Mutex<ExecState>>, secs: f64) -> bool {
    let end = std::time::Instant::now() + Duration::from_secs_f64(secs.max(0.0));
    while std::time::Instant::now() < end {
        if stop_requested(state) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    stop_requested(state)
}

pub fn spawn_task(
    task: Task,
    cfg: ExecConfig,
    state: Arc<Mutex<ExecState>>,
    repaint: Arc<dyn Fn() + Send + Sync + 'static>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        {
            let mut s = state.lock().unwrap();
            s.running = true;
            s.stop = false;
            s.steps = task.steps.iter().map(|_| StepState::new()).collect();
            s.log.clear();
            s.latest_point = None;
        }
        repaint();
        push_log(&state, &repaint, &format!("== task: {} ({} steps)", task.name, task.steps.len()), false);
        // Get our own window out of the way: screenshots capture the whole screen.
        if let Err(e) = input::minimize_app() {
            push_log(&state, &repaint, &format!("  could not minimize own window: {e}"), true);
        }
        std::thread::sleep(Duration::from_millis(500));

        let helper = shot::helper_path();
        let total = task.steps.len();
        for (idx, step) in task.steps.iter().enumerate() {
            if stop_requested(&state) {
                break;
            }
            {
                let mut s = state.lock().unwrap();
                s.current_step = Some(idx);
                s.steps[idx].status = StepStatus::Running;
            }
            repaint();
            let label = if step.desc.is_empty() { format!("{} {}", step.action, step.value) } else { step.desc.clone() };
            set_status(&state, &repaint, &format!("step {}/{}: {}", idx + 1, total, label));
            push_log(&state, &repaint, &format!("[step {}/{}] {}", idx + 1, total, label), false);

            let res = execute_step(step, &cfg, &helper, &state, &repaint);
            let stopped = stop_requested(&state);
            let mut s = state.lock().unwrap();
            match res {
                Ok(()) => s.steps[idx].status = if stopped { StepStatus::Skipped } else { StepStatus::Done },
                Err(e) => {
                    s.steps[idx].lines.push(format!("error: {e}"));
                    s.steps[idx].status = StepStatus::Failed;
                    push_log(&state, &repaint, &format!("  ERROR: {e}"), true);
                }
            }
        }
        let stopped = stop_requested(&state);
        {
            let mut s = state.lock().unwrap();
            s.running = false;
            s.current_step = None;
            s.stop = false;
            if s.steps.iter().any(|st| st.status == StepStatus::Failed) {
                s.status = "finished with errors".into();
            } else if stopped {
                s.status = "stopped".into();
            } else {
                s.status = "all steps done".into();
            }
        }
        let _ = input::restore_app();
        repaint();
    })
}

fn take_and_locate(
    target: &str,
    cfg: &ExecConfig,
    helper: &std::path::Path,
    state: &Arc<Mutex<ExecState>>,
    repaint: &Arc<dyn Fn() + Send + Sync + 'static>,
    step_idx: usize,
) -> Result<(u32, u32), String> {
    let shot_path = cfg.shots_dir.join(format!("step{:02}.png", step_idx + 1));
    push_log(state, repaint, "  taking screenshot...", false);
    let img = shot::screenshot(helper, &shot_path)?;
    {
        let mut s = state.lock().unwrap();
        s.latest_screenshot = Some(shot_path.clone());
        if let Some(st) = s.steps.get_mut(step_idx) {
            st.screenshot = Some(shot_path.clone());
        }
    }
    repaint();
    push_log(state, repaint, &format!("  locating: {target}"), false);
    let state_cb = state.clone();
    let repaint_cb = repaint.clone();
    let mut progress = move |line: &str| {
        {
            if let Ok(mut s) = state_cb.lock() {
                if let Some(st) = s.steps.get_mut(step_idx) {
                    st.lines.push(line.to_string());
                }
                s.log.push(LogLine { text: format!("    {line}"), is_error: false });
            }
        }
        repaint_cb();
    };
    let res = locate::locate(&img, target, &cfg.locate, &mut progress)?;
    {
        let mut s = state.lock().unwrap();
        if let Some(st) = s.steps.get_mut(step_idx) {
            st.point = Some(res.point);
        }
        s.latest_point = Some(res.point);
        if let Some(st) = s.steps.get_mut(step_idx) {
            st.lines.push(format!("  => click point ({}, {}) in {} calls", res.point.0, res.point.1, res.calls));
        }
        s.log.push(LogLine {
            text: format!("  => click point ({}, {}) in {} calls", res.point.0, res.point.1, res.calls),
            is_error: false,
        });
    }
    repaint();
    Ok(res.point)
}

fn execute_step(
    step: &Step,
    cfg: &ExecConfig,
    helper: &std::path::Path,
    state: &Arc<Mutex<ExecState>>,
    repaint: &Arc<dyn Fn() + Send + Sync + 'static>,
) -> Result<(), String> {
    let step_idx = state.lock().unwrap().current_step.unwrap_or(0);
    match step.action.as_str() {
        "key" => {
            input::key(&step.value)?;
            push_log(state, repaint, &format!("  key {}", step.value), false);
        }
        "type" => {
            input::type_text(&step.value)?;
            push_log(state, repaint, &format!("  typed {:?}", step.value), false);
        }
        "wait" => {
            push_log(state, repaint, &format!("  waiting {:.1}s", step.seconds), false);
            sleep_interruptible(state, step.seconds);
        }
        "move" => {
            input::move_mouse(step.x, step.y)?;
        }
        "click_at" => {
            input::click_at(step.x, step.y, step.button)?;
            push_log(state, repaint, &format!("  clicked ({},{}) button {}", step.x, step.y, step.button), false);
        }
        "exec" => {
            let child = std::process::Command::new("bash")
                .arg("-lc")
                .arg(&step.value)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map_err(|e| format!("cannot spawn {:?}: {e}", step.value))?;
            push_log(state, repaint, &format!("  launched pid {}: {}", child.id(), step.value), false);
        }
        "scroll" => {
            let ticks: i32 = step.value.parse().unwrap_or(3);
            input::scroll(ticks)?;
        }
        "click" => {
            let target = if step.target.is_empty() { step.value.clone() } else { step.target.clone() };
            let (x, y) = take_and_locate(&target, cfg, helper, state, repaint, step_idx)?;
            input::click_at(x, y, step.button)?;
            push_log(state, repaint, &format!("  clicked ({}, {}) button {}", x, y, step.button), false);
        }
        other => return Err(format!("unknown action: {other}")),
    }
    Ok(())
}
