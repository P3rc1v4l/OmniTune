use omni_core::job::Maintenance;
use omni_core::{Ctx, Report, ScanResult};

#[derive(Clone, Debug, Default)]
pub struct Disk {
    /// "C:"
    pub name: String,
    pub total: u64,
    pub free: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Metrics {
    /// 0..=100
    pub cpu: f32,
    pub mem_used: u64,
    pub mem_total: u64,
    pub disks: Vec<Disk>,
    /// bytes per second since the previous sample
    pub net_down: u64,
    pub net_up: u64,
    pub uptime_secs: u64,
    pub processes: u32,
}

/// Cheap periodic sampling (no WMI, no process spawning).
#[derive(Default)]
pub struct Sampler {}

impl Sampler {
    pub fn sample(&mut self) -> Metrics { Metrics::default() }
}

pub fn status(_ctx: &Ctx) -> ScanResult { ScanResult::default() }
pub fn maintain(_ctx: &Ctx, _task: Maintenance) -> Report { Report::default() }
