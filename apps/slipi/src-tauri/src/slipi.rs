use std::sync::Mutex;

use serde::Serialize;
use tauri::State;

use norbanner_shell::sysinfo::Sampler;

#[derive(Serialize)]
pub struct Snapshot {
    cpu: f32,
    cpu_available: bool,
    memory_used: u64,
    memory_total: u64,
    disk_used: u64,
    disk_total: u64,
    uptime_seconds: u64,
}

#[tauri::command]
pub fn system_snapshot(sampler: State<'_, Mutex<Sampler>>) -> Snapshot {
    let mut sampler = sampler
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let usage = sampler.sample();
    Snapshot {
        cpu: usage.cpu,
        cpu_available: usage.cpu_available,
        memory_used: usage.memory_used,
        memory_total: usage.memory_total,
        disk_used: usage.disk_used,
        disk_total: usage.disk_total,
        uptime_seconds: usage.uptime_seconds,
    }
}
