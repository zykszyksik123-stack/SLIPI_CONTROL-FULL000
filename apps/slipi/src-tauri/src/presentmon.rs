//! Optional FPS provider: downloaded only after an explicit user action.
use serde::Serialize;
use std::{fs,path::{Path,PathBuf},process::{Command,Stdio},sync::Mutex};
use tauri::{AppHandle,Emitter};

// Official Intel console build. Pin both version and SHA-256 so an upstream
// asset replacement cannot silently change the code we install.
const URL:&str="https://github.com/GameTechDev/PresentMon/releases/download/v2.6.1/PresentMon-2.6.1-x64.exe";
const SHA256:&str="809c339627136cb618b1c702a330045614d90bed42a9a4c74f0d817d8142845a";
static INSTALL:Mutex<()>=Mutex::new(());

#[derive(Serialize)]
pub struct ProviderStatus {available:bool,prompted:bool}
fn tool_root()->Result<PathBuf,String>{Ok(PathBuf::from(crate::features::local_app_data().ok_or("LOCALAPPDATA is unavailable")?).join("SLIPI CONTROL"))}
fn hidden(program:&str)->Command{
    use std::os::windows::process::CommandExt;
    let mut command=Command::new(program);command.creation_flags(0x08000000);command
}
pub(crate) fn available()->bool{crate::features::presentmon_path().is_ok()}
#[tauri::command]
pub fn presentmon_status(app:AppHandle)->Result<ProviderStatus,String>{
    Ok(ProviderStatus{available:available(),prompted:crate::features::data_dir(&app)?.join("presentmon-offer-seen").is_file()})
}
#[tauri::command]
pub fn presentmon_prompt_dismiss(app:AppHandle)->Result<(),String>{
    fs::write(crate::features::data_dir(&app)?.join("presentmon-offer-seen"),b"1").map_err(|e|e.to_string())
}
pub(crate) fn offer_if_needed(app:&AppHandle){
    if let Ok(status)=presentmon_status(app.clone()){if !status.available&&!status.prompted{let _=app.emit_to("main","slipi-presentmon-offer",());}}
}
fn verify_hash(path:&Path)->Result<(),String>{
    let check=hidden("certutil.exe").arg("-hashfile").arg(path).arg("SHA256").output().map_err(|e|e.to_string())?;
    let actual=String::from_utf8_lossy(&check.stdout).lines().map(|line|line.chars().filter(|ch|ch.is_ascii_hexdigit()).collect::<String>()).find(|line|line.len()==64);
    if !check.status.success()||actual.as_deref().is_none_or(|value|!value.eq_ignore_ascii_case(SHA256)){return Err("PresentMon SHA-256 verification failed".into());}Ok(())
}
fn download(root:&Path)->Result<(),String>{
    fs::create_dir_all(root).map_err(|e|e.to_string())?;
    let pending=root.join(format!("PresentMon-{}.download",std::process::id()));
    let result=(||{
        let output=hidden("curl.exe").args(["--fail","--silent","--show-error","--location","--proto","=https","--proto-redir","=https","--connect-timeout","20","--max-time","120","--retry","2","--output"]).arg(&pending).arg(URL).stdin(Stdio::null()).output().map_err(|e|e.to_string())?;
        if !output.status.success(){return Err(format!("PresentMon download failed: {}",String::from_utf8_lossy(&output.stderr).trim()));}
        verify_hash(&pending)?;
        fs::rename(&pending,root.join("PresentMon.exe")).map_err(|e|e.to_string())
    })();
    if result.is_err(){let _=fs::remove_file(&pending);}result
}
#[tauri::command]
pub async fn presentmon_install(app:AppHandle)->Result<ProviderStatus,String>{
    let handle=app.clone();
    tauri::async_runtime::spawn_blocking(move||{
        let _guard=INSTALL.lock().map_err(|_|"PresentMon installation unavailable")?;
        if !available(){download(&tool_root()?)?;}
        presentmon_prompt_dismiss(handle.clone())?;
        crate::features::refresh_fps_provider(&handle)?;
        let _=handle.emit("slipi-presentmon-installed",());
        presentmon_status(handle)
    }).await.map_err(|e|e.to_string())?
}

#[cfg(test)]mod tests{
    use super::*;
    #[test]fn checksum_verification_rejects_corrupt_executable(){
        let file=std::env::temp_dir().join(format!("slipi-presentmon-corrupt-{}.bin",std::process::id()));
        fs::write(&file,b"corrupted executable").unwrap();
        let result=verify_hash(&file);let _=fs::remove_file(&file);assert!(result.is_err());
    }
    #[test]#[ignore="Explicit network smoke: downloads the pinned official tool into an isolated directory"]
    fn official_presentmon_download_is_verified(){
        let root=std::env::temp_dir().join(format!("slipi-presentmon-download-{}",std::process::id()));
        fs::create_dir_all(&root).unwrap();let result=download(&root).and_then(|_|verify_hash(&root.join("PresentMon.exe")));let _=fs::remove_dir_all(&root);assert!(result.is_ok(),"{result:?}");
    }
}
