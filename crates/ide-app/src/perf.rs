use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

pub const ENV: &str = "IDE_PERF_RUN";
pub const SCROLL_FRAMES: usize = 600;
pub const SCROLL_STEP_PX: f64 = 48.0;
pub const SETTLE_TICKS: u32 = 60;
pub const TYPED_CHARS: usize = 120;
pub const PROBE_FILE: &str = "ide_perf_probe.cpp";

#[derive(Debug, Default)]
pub struct FrameClock {
    started: Option<Instant>,
    recording: bool,
    samples: Vec<f64>,
}

pub type SharedClock = Rc<RefCell<FrameClock>>;

impl FrameClock {
    pub fn frame_started(&mut self) {
        self.started = Some(Instant::now());
    }

    pub fn frame_painted(&mut self) {
        if let Some(t) = self.started.take()
            && self.recording
        {
            self.samples.push(t.elapsed().as_secs_f64() * 1000.0);
        }
    }

    pub fn start_recording(&mut self) {
        self.samples.clear();
        self.recording = true;
    }

    pub fn stop_recording(&mut self) -> Vec<f64> {
        self.recording = false;
        std::mem::take(&mut self.samples)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameStats {
    pub count: usize,
    pub mean: f64,
    pub p50: f64,
    pub p99: f64,
    pub max: f64,
}

pub fn frame_stats(samples: &[f64]) -> Option<FrameStats> {
    if samples.is_empty() {
        return None;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    let at =
        |q: f64| sorted[((sorted.len() as f64 * q).ceil() as usize).clamp(1, sorted.len()) - 1];
    Some(FrameStats {
        count: sorted.len(),
        mean: sorted.iter().sum::<f64>() / sorted.len() as f64,
        p50: at(0.5),
        p99: at(0.99),
        max: sorted[sorted.len() - 1],
    })
}

pub fn largest_cpp_file(root: &Path, files: &[PathBuf]) -> Option<(PathBuf, u64)> {
    files
        .iter()
        .filter(|p| ide_core::symbols::is_cpp_file(p))
        .filter_map(|p| {
            let abs = root.join(p);
            let len = std::fs::metadata(&abs).ok()?.len();
            Some((abs, len))
        })
        .max_by_key(|(_, len)| *len)
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    WaitIndex,
    FindingFile,
    Opening {
        path: PathBuf,
        ticks: u32,
    },
    Scrolling {
        ticks: u32,
    },
    Typing {
        typed: usize,
        took_ms: Vec<f64>,
    },
    Editing {
        written: Option<Instant>,
        ticks: u32,
    },
    Finishing {
        ticks: u32,
    },
}

pub struct PerfRun {
    pub clock: SharedClock,
    pub step: Step,
    pub edit: bool,
    pub index_ready: bool,
}

impl PerfRun {
    pub fn from_env() -> Option<PerfRun> {
        let value = std::env::var(ENV).ok()?;
        Some(PerfRun {
            clock: Rc::new(RefCell::new(FrameClock::default())),
            step: Step::WaitIndex,
            edit: value.split(',').any(|v| v.trim() == "edit"),
            index_ready: false,
        })
    }

    pub fn recorded_frames(&self) -> usize {
        self.clock.borrow().samples.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizes_frame_times() {
        assert_eq!(frame_stats(&[]), None);
        let samples: Vec<f64> = (1..=100).map(f64::from).collect();
        let s = frame_stats(&samples).unwrap();
        assert_eq!(s.count, 100);
        assert_eq!(s.p50, 50.0);
        assert_eq!(s.p99, 99.0);
        assert_eq!(s.max, 100.0);
        assert!((s.mean - 50.5).abs() < 1e-9);
        let one = frame_stats(&[3.0]).unwrap();
        assert_eq!((one.p50, one.p99, one.max), (3.0, 3.0, 3.0));
    }

    #[test]
    fn records_only_while_recording() {
        let mut clock = FrameClock::default();
        clock.frame_started();
        clock.frame_painted();
        clock.start_recording();
        clock.frame_painted();
        clock.frame_started();
        clock.frame_painted();
        assert_eq!(clock.stop_recording().len(), 1);
        clock.frame_started();
        clock.frame_painted();
        assert!(clock.samples.is_empty());
    }

    #[test]
    fn picks_largest_cpp_file() {
        let dir = std::env::temp_dir().join(format!("ide-perf-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.cpp"), "int a;").unwrap();
        std::fs::write(dir.join("big.h"), "x".repeat(500)).unwrap();
        std::fs::write(dir.join("huge.txt"), "x".repeat(5000)).unwrap();
        let files = vec![
            PathBuf::from("a.cpp"),
            PathBuf::from("big.h"),
            PathBuf::from("huge.txt"),
            PathBuf::from("missing.cpp"),
        ];
        let found = largest_cpp_file(&dir, &files);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(found, Some((dir.join("big.h"), 500)));
    }
}
