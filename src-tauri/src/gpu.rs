use std::{
    io::{BufRead, BufReader},
    os::windows::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
};

use serde::Serialize;

const MIB: f64 = 1_048_576.0;

#[derive(Clone, Debug, Serialize)]
pub struct Sample {
    pub name: String,
    pub util: f32,
    pub mem_used: u64,
    pub mem_total: u64,
    pub temp: Option<f32>,
    pub power: Option<f32>,
}

/// Owns the long-running `nvidia-smi` child so it can be killed on exit.
#[derive(Clone, Default)]
pub struct Handle(Arc<Mutex<Option<Child>>>);

impl Handle {
    pub fn kill(&self) {
        if let Some(mut child) = self.0.lock().ok().and_then(|mut c| c.take()) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub struct Probe {
    nvidia: Option<Arc<Mutex<Option<Sample>>>>,
    generic: Option<sysinfo::Gpus>,
    misses: u32,
}

impl Probe {
    pub fn new(child: &Handle) -> Self {
        Self {
            nvidia: Self::start_nvidia(child),
            generic: None,
            misses: 0,
        }
    }

    fn start_nvidia(child: &Handle) -> Option<Arc<Mutex<Option<Sample>>>> {
        let mut process = Command::new("nvidia-smi")
            .args([
                "--query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw",
                "--format=csv,noheader,nounits",
                "-l",
                "1",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000)
            .spawn()
            .ok()?;
        let stdout = process.stdout.take()?;
        *child.0.lock().ok()? = Some(process);

        let latest = Arc::new(Mutex::new(None));
        let slot = Arc::clone(&latest);
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some(sample) = parse_nvidia(&line) {
                    if let Ok(mut guard) = slot.lock() {
                        *guard = Some(sample);
                    }
                }
            }
            if let Ok(mut guard) = slot.lock() {
                *guard = None;
            }
        });
        Some(latest)
    }

    /// Returns the latest GPU reading, or `None` when no GPU could be found.
    ///
    /// Falls back to the system performance counters when `nvidia-smi` is
    /// unavailable or stops producing data.
    pub fn read(&mut self) -> Option<Sample> {
        if let Some(latest) = &self.nvidia {
            let sample = latest.lock().ok().and_then(|guard| guard.clone());
            if let Some(sample) = sample {
                self.misses = 0;
                return Some(sample);
            }
        }

        self.misses = self.misses.saturating_add(1);
        if self.nvidia.is_some() && self.misses < 5 {
            return None;
        }
        if self.generic.is_none() {
            self.generic = sysinfo::Gpus::new_with_refreshed_list().ok();
        }

        let gpus = self.generic.as_mut()?;
        gpus.refresh(false);
        let gpu = gpus
            .iter()
            .max_by(|a, b| a.total_memory().cmp(&b.total_memory()))?;
        Some(Sample {
            name: gpu.model().unwrap_or("GPU").trim().to_owned(),
            util: gpu.usage().unwrap_or(0.0).clamp(0.0, 100.0),
            mem_used: gpu.used_memory().unwrap_or(0),
            mem_total: gpu.total_memory().unwrap_or(0),
            temp: None,
            power: None,
        })
    }
}

fn parse_nvidia(line: &str) -> Option<Sample> {
    let mut fields = line.trim().split(',');
    let name = fields.next()?.trim().trim_start_matches("NVIDIA ").to_owned();
    let number = |v: &str| v.trim().parse::<f32>().ok();
    let mut next = || fields.next().and_then(|v| number(&v));
    let util = next()?;
    let mem_used = next()? as f64 * MIB;
    let mem_total = next()? as f64 * MIB;
    let temp = next();
    let power = next();
    Some(Sample {
        name,
        util: util.clamp(0.0, 100.0),
        mem_used: mem_used as u64,
        mem_total: mem_total as u64,
        temp,
        power,
    })
}
