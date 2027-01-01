//! Per-user installation of the self-contained executable; never moves user data.
use std::{path::PathBuf, process::Command, time::{SystemTime,UNIX_EPOCH}};
use serde::Serialize;
const INSTALLER:&str=include_str!("../../../../scripts/install-user.ps1");
#[derive(Serialize)]
#[serde(rename_all="camelCase")]
pub struct InstallationStatus { executable:String,installed:bool,portable_profile:bool }
#[tauri::command]
pub fn installation_status()->Result<InstallationStatus,String>{
    let exe=std::env::current_exe().map_err(|e|e.to_string())?;
    let installed=std::env::var_os("LOCALAPPDATA").map(PathBuf::from).map(|p|p.join("Programs/SLIPI CONTROL/SLIPI CONTROL.exe"));
    Ok(InstallationStatus{installed:installed.is_some_and(|p|p.to_string_lossy().eq_ignore_ascii_case(&exe.to_string_lossy())),executable:exe.to_string_lossy().into_owned(),portable_profile:crate::features::portable_root().is_some()})
}
#[tauri::command]
pub async fn install_for_user(shortcut_only:bool,language:String)->Result<serde_json::Value,String>{
    if crate::features::portable_root().is_some(){return Err("portable-profile-install".into());}
    tauri::async_runtime::spawn_blocking(move||{
        let exe=std::env::current_exe().map_err(|e|e.to_string())?;
        let stamp=SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e|e.to_string())?.as_nanos();
        let directory=std::env::temp_dir().join(format!("slipi-install-{}-{stamp}",std::process::id()));
        std::fs::create_dir(&directory).map_err(|e|e.to_string())?;
        let result=(||{
            let file=directory.join("install-user.ps1");std::fs::write(&file,format!("\u{feff}{}",INSTALLER.trim_start_matches('\u{feff}'))).map_err(|e|e.to_string())?;
            let mut command=Command::new("powershell.exe");
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
            let output=command.args(["-NoProfile","-ExecutionPolicy","Bypass","-File"]).arg(file).args(["-Mode",if shortcut_only{"Shortcut"}else{"Install"},"-Language",if language=="en"{"en"}else{"ru"},"-Executable"]).arg(exe).output().map_err(|e|e.to_string())?;
            if !output.status.success(){return Err(String::from_utf8_lossy(&output.stderr).trim().into());}
            serde_json::from_slice(&output.stdout).map_err(|e|e.to_string())
        })();
        let _=std::fs::remove_dir_all(directory);result
    }).await.map_err(|e|e.to_string())?
}
