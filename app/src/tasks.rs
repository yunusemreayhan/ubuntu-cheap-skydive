use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Step {
    /// action: key | type | wait | click | click_at | scroll | move | exec
    pub action: String,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub desc: String,
    #[serde(default)]
    pub seconds: f64,
    #[serde(default = "one")]
    pub button: u8,
    #[serde(default)]
    pub x: u32,
    #[serde(default)]
    pub y: u32,
}

fn one() -> u8 {
    1
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    pub name: String,
    #[serde(default)]
    pub steps: Vec<Step>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepStatus {
    Pending,
    Running,
    Done,
    Failed,
    Skipped,
}

impl StepStatus {
    pub fn label(&self) -> &'static str {
        match self {
            StepStatus::Pending => "pending",
            StepStatus::Running => "running",
            StepStatus::Done => "done",
            StepStatus::Failed => "FAILED",
            StepStatus::Skipped => "skipped",
        }
    }
}

#[derive(Clone, Debug)]
pub struct StepState {
    pub status: StepStatus,
    pub lines: Vec<String>,
    pub point: Option<(u32, u32)>,
    pub screenshot: Option<std::path::PathBuf>,
}

impl StepState {
    pub fn new() -> Self {
        Self { status: StepStatus::Pending, lines: Vec::new(), point: None, screenshot: None }
    }
}

#[derive(Clone, Debug)]
pub struct LogLine {
    pub text: String,
    pub is_error: bool,
}

#[derive(Clone, Default)]
pub struct ExecState {
    pub running: bool,
    pub stop: bool,
    pub current_step: Option<usize>,
    pub steps: Vec<StepState>,
    pub log: Vec<LogLine>,
    pub status: String,
    pub latest_screenshot: Option<std::path::PathBuf>,
    pub latest_point: Option<(u32, u32)>,
}
