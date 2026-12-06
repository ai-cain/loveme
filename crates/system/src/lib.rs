//! Opt-in aggregate resource sampling and local event throttling.

pub mod activity;
pub mod apps;

use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResourceSample {
    pub cpu_percent: Option<f64>,
    pub memory_percent: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ResourceEvent {
    CpuHigh(f64),
    MemoryHigh(f64),
}

#[derive(Clone, Copy)]
struct CpuTotals {
    total: u64,
    idle: u64,
}

/// No system data is read unless monitoring has been explicitly enabled.
pub struct ResourceMonitor {
    enabled: bool,
    previous_cpu: Option<CpuTotals>,
    last_event: Option<Instant>,
    cooldown: Duration,
    cpu_threshold: f64,
    memory_threshold: f64,
}

impl ResourceMonitor {
    pub fn new(cooldown: Duration, cpu_threshold: f64, memory_threshold: f64) -> io::Result<Self> {
        if !valid_percent(cpu_threshold) || !valid_percent(memory_threshold) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "thresholds must be percentages from 0 to 100",
            ));
        }
        Ok(Self {
            enabled: false,
            previous_cpu: None,
            last_event: None,
            cooldown,
            cpu_threshold,
            memory_threshold,
        })
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled != enabled {
            self.previous_cpu = None;
            self.last_event = None;
        }
        self.enabled = enabled;
    }

    pub fn sample(&mut self) -> io::Result<Option<ResourceSample>> {
        self.sample_paths(Path::new("/proc/stat"), Path::new("/proc/meminfo"))
    }

    fn sample_paths(
        &mut self,
        cpu_path: &Path,
        memory_path: &Path,
    ) -> io::Result<Option<ResourceSample>> {
        if !self.enabled {
            return Ok(None);
        }
        let cpu = read_cpu(cpu_path)?;
        let memory_percent = read_memory(memory_path)?;
        let cpu_percent = self.previous_cpu.and_then(|previous| {
            let total = cpu.total.checked_sub(previous.total)?;
            let idle = cpu.idle.checked_sub(previous.idle)?;
            (total > 0 && idle <= total).then(|| (total - idle) as f64 * 100.0 / total as f64)
        });
        self.previous_cpu = Some(cpu);
        Ok(Some(ResourceSample {
            cpu_percent,
            memory_percent,
        }))
    }

    /// Evaluate a sample, including synthetic samples, without collecting data.
    pub fn event(&mut self, sample: ResourceSample, now: Instant) -> Option<ResourceEvent> {
        if !self.enabled
            || !valid_percent(sample.memory_percent)
            || sample
                .cpu_percent
                .is_some_and(|value| !valid_percent(value))
        {
            return None;
        }
        if self.last_event.is_some_and(|last| {
            now.checked_duration_since(last)
                .is_none_or(|elapsed| elapsed < self.cooldown)
        }) {
            return None;
        }
        let event = if sample.memory_percent >= self.memory_threshold {
            Some(ResourceEvent::MemoryHigh(sample.memory_percent))
        } else {
            sample
                .cpu_percent
                .filter(|value| *value >= self.cpu_threshold)
                .map(ResourceEvent::CpuHigh)
        };
        if event.is_some() {
            self.last_event = Some(now);
        }
        event
    }
}

fn valid_percent(value: f64) -> bool {
    value.is_finite() && (0.0..=100.0).contains(&value)
}

fn read_cpu(path: &Path) -> io::Result<CpuTotals> {
    let mut line = String::new();
    BufReader::new(File::open(path)?).read_line(&mut line)?;
    let mut fields = line.split_whitespace();
    if fields.next() != Some("cpu") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid aggregate CPU sample",
        ));
    }
    let values = fields
        .take(8)
        .map(str::parse::<u64>)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid CPU counter"))?;
    if values.len() < 4 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "incomplete CPU sample",
        ));
    }
    let total = values
        .iter()
        .try_fold(0u64, |sum, value| sum.checked_add(*value))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "CPU counter overflow"))?;
    let idle = values[3]
        .checked_add(values.get(4).copied().unwrap_or(0))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "CPU idle overflow"))?;
    Ok(CpuTotals { total, idle })
}

fn read_memory(path: &Path) -> io::Result<f64> {
    let mut total = None;
    let mut available = None;
    for line in BufReader::new(File::open(path)?).lines() {
        let line = line?;
        let mut fields = line.split_whitespace();
        match fields.next() {
            Some("MemTotal:") => total = fields.next().and_then(|v| v.parse::<u64>().ok()),
            Some("MemAvailable:") => available = fields.next().and_then(|v| v.parse::<u64>().ok()),
            _ => (),
        }
        if total.is_some() && available.is_some() {
            break;
        }
    }
    match (total, available) {
        (Some(total), Some(available)) if total > 0 && available <= total => {
            Ok((total - available) as f64 * 100.0 / total as f64)
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid memory sample",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_monitor_does_not_open_sources_or_emit_events() {
        let mut monitor = ResourceMonitor::new(Duration::from_secs(60), 90.0, 85.0).unwrap();
        assert_eq!(
            monitor
                .sample_paths(Path::new("/missing/cpu"), Path::new("/missing/memory"))
                .unwrap(),
            None
        );
        assert_eq!(
            monitor.event(
                ResourceSample {
                    cpu_percent: Some(99.0),
                    memory_percent: 99.0
                },
                Instant::now()
            ),
            None
        );
    }

    #[test]
    fn synthetic_events_are_throttled_and_reset_on_disable() {
        let mut monitor = ResourceMonitor::new(Duration::from_secs(60), 90.0, 85.0).unwrap();
        monitor.set_enabled(true);
        let now = Instant::now();
        let sample = ResourceSample {
            cpu_percent: Some(92.0),
            memory_percent: 30.0,
        };
        assert_eq!(
            monitor.event(sample, now),
            Some(ResourceEvent::CpuHigh(92.0))
        );
        assert_eq!(monitor.event(sample, now + Duration::from_secs(59)), None);
        assert_eq!(
            monitor.event(sample, now + Duration::from_secs(60)),
            Some(ResourceEvent::CpuHigh(92.0))
        );
        assert_eq!(
            monitor.event(
                ResourceSample {
                    cpu_percent: None,
                    memory_percent: f64::NAN
                },
                now + Duration::from_secs(120)
            ),
            None
        );
        monitor.set_enabled(false);
        monitor.set_enabled(true);
        assert_eq!(
            monitor.event(sample, now),
            Some(ResourceEvent::CpuHigh(92.0))
        );
    }

    #[test]
    fn fixture_sampling_uses_cpu_deltas_and_memory_available() {
        let directory = std::env::temp_dir().join(format!(
            "loveme-system-test-{}-{:?}",
            std::process::id(),
            Instant::now()
        ));
        std::fs::create_dir(&directory).unwrap();
        let cpu = directory.join("stat");
        let memory = directory.join("meminfo");
        std::fs::write(&cpu, "cpu 10 0 10 80 0 0 0 0\n").unwrap();
        std::fs::write(&memory, "MemTotal: 1000 kB\nMemAvailable: 250 kB\n").unwrap();
        let mut monitor = ResourceMonitor::new(Duration::ZERO, 90.0, 85.0).unwrap();
        monitor.set_enabled(true);
        assert_eq!(
            monitor.sample_paths(&cpu, &memory).unwrap().unwrap(),
            ResourceSample {
                cpu_percent: None,
                memory_percent: 75.0
            }
        );
        std::fs::write(&cpu, "cpu 30 0 20 150 0 0 0 0\n").unwrap();
        assert_eq!(
            monitor
                .sample_paths(&cpu, &memory)
                .unwrap()
                .unwrap()
                .cpu_percent,
            Some(30.0)
        );
        monitor.set_enabled(false);
        monitor.set_enabled(true);
        assert_eq!(
            monitor
                .sample_paths(&cpu, &memory)
                .unwrap()
                .unwrap()
                .cpu_percent,
            None
        );
        std::fs::remove_dir_all(directory).unwrap();
    }
}
