//! Source ZIP updates use the same audited Node helper as START_SLIPI.cmd.
use serde::Serialize;
use std::{path::PathBuf, process::Command};

#[derive(Serialize)]
pub struct UpdateInfo {
    version: String,
    notes: Option<String>,
}

fn source_root() -> Result<PathBuf, String> {
    let mut candidates = Vec::new();
    if let Some(root) = std::env::var_os("SLIPI_SOURCE_DIR") { candidates.push(PathBuf::from(root)); }
    if let Ok(exe) = std::env::current_exe() { candidates.extend(exe.ancestors().skip(1).map(|p| p.to_path_buf())); }
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.."));
    candidates.into_iter().find(|root| root.join("scripts/source-update.mjs").is_file() && root.join("update-config.json").is_file())
        .ok_or_else(|| "Source folder not found. Start the app with START_SLIPI.cmd from the extracted project.".into())
}

fn run(action: &str) -> Result<serde_json::Value, String> {
    use std::os::windows::process::CommandExt;
    let root = source_root()?;
    let output = Command::new("node.exe")
        .arg(root.join("scripts/source-update.mjs")).arg(action).arg("--root").arg(&root)
        .current_dir(root).creation_flags(0x08000000).output()
        .map_err(|e| format!("Node.js 22+ is required for source ZIP updates: {e}"))?;
    if !output.status.success() { return Err(String::from_utf8_lossy(&output.stderr).trim().to_string()); }
    serde_json::from_slice(&output.stdout).map_err(|e| format!("Invalid update response: {e}"))
}

#[tauri::command]
pub async fn check_update() -> Result<Option<UpdateInfo>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let result = run("check")?;
        if result["available"].as_bool() == Some(true) {
            Ok(Some(UpdateInfo { version:result["version"].as_str().unwrap_or_default().into(), notes:result["notes"].as_str().map(String::from) }))
        } else { Ok(None) }
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn install_update() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(|| run("apply").map(|_| ())).await.map_err(|e| e.to_string())?
}
