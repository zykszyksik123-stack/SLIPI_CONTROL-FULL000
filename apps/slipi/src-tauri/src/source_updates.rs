//! GitHub-built Windows updates. No Node.js, Rust or compiler is used on the client.
use serde::Serialize;
use std::{path::PathBuf,process::Command,sync::atomic::{AtomicBool,AtomicU64,Ordering},time::{Duration,Instant,SystemTime,UNIX_EPOCH}};
use tauri::{Emitter,Manager};
#[derive(Serialize)]
pub struct UpdateInfo {version:String,notes:Option<String>}
#[derive(Default)]
pub struct UpdateRuntime(AtomicBool);
pub fn in_progress(app:&tauri::AppHandle)->bool {app.try_state::<UpdateRuntime>().is_some_and(|state|state.0.load(Ordering::SeqCst))}
const WORKER:&str=include_str!("../../../../scripts/binary-update.ps1");
const WINDOW:&str=include_str!("../../../../scripts/update-window.ps1");
const LABELS:&str=include_str!("../../../../scripts/update-ui.json");
const CONFIG:&str=include_str!("../../../../update-config.json");
fn source_root() -> Result<PathBuf, String> {
    let mut candidates = Vec::new();
    if let Some(root) = std::env::var_os("SLIPI_SOURCE_DIR") { candidates.push(PathBuf::from(root)); }
    if let Ok(exe) = std::env::current_exe() { candidates.extend(exe.ancestors().skip(1).map(|p| p.to_path_buf())); }
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.."));
    candidates.into_iter().find(|root| root.is_absolute() && root.join("scripts/source-update.mjs").is_file() && root.join("update-config.json").is_file())
        .ok_or_else(|| "Source folder not found. Start the app from its extracted project.".into())
}

fn hidden(program: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let mut command=Command::new(program);command.creation_flags(0x08000000);command
}

fn run(action:&str,extra:&[&std::ffi::OsStr],arguments:&[String])->Result<serde_json::Value,String> {
    static COUNTER:AtomicU64=AtomicU64::new(0);
    let stamp=SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e|e.to_string())?.as_nanos();
    let directory=std::env::temp_dir().join(format!("slipi-update-{}-{stamp}-{}",std::process::id(),COUNTER.fetch_add(1,Ordering::Relaxed)));
    std::fs::create_dir(&directory).map_err(|e|e.to_string())?;
    let result=(||{
        let file=directory.join("binary-update.ps1");std::fs::write(&file,WORKER).map_err(|e|e.to_string())?;
        let config:serde_json::Value=serde_json::from_str(CONFIG).map_err(|e|e.to_string())?;
        let repository=config["repository"].as_str().ok_or("Missing update repository")?;
        let output=hidden("powershell.exe").args(["-NoProfile","-ExecutionPolicy","Bypass","-File"]).arg(&file)
            .args(["-Mode",action,"-Repository",repository,"-CurrentVersion",env!("CARGO_PKG_VERSION")]).args(extra)
            .env("SLIPI_UPDATE_ARGS",serde_json::to_string(arguments).map_err(|e|e.to_string())?).output().map_err(|e|e.to_string())?;
        if !output.status.success(){return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());}
        serde_json::from_slice(&output.stdout).map_err(|e|format!("Invalid update response: {e}"))
    })();
    let _=std::fs::remove_dir_all(directory);result
}
#[tauri::command]
pub async fn check_update()->Result<Option<UpdateInfo>,String> {
    tauri::async_runtime::spawn_blocking(||{
        let result=run("Check",&[],&[])?;
        Ok(if result["available"].as_bool()==Some(true){Some(UpdateInfo{version:result["version"].as_str().ok_or("Missing update version")?.into(),notes:None})}else{None})
    }).await.map_err(|e|e.to_string())?
}
fn install(app:&tauri::AppHandle,version:&str,language:&str)->Result<(),String> {
    let exe=std::env::current_exe().map_err(|e|e.to_string())?;
    let root=exe.parent().ok_or("Missing application folder")?;
    let args:Vec<_>=std::env::args_os().skip(1).collect();
    let args:Vec<String>=args.windows(2).find(|pair|pair[0]=="--data-dir").map(|pair|vec!["--data-dir".into(),pair[1].to_string_lossy().into_owned()])
        .or_else(||crate::features::portable_root().map(|root|vec!["--data-dir".into(),root.to_string_lossy().into_owned()])).unwrap_or_default();
    let _=app.emit("slipi-update-stage","preparing");
    let pid=std::process::id().to_string();
    let prepared=run("Prepare",&["-Root".as_ref(),root.as_os_str(),"-Executable".as_ref(),exe.as_os_str(),"-ParentPid".as_ref(),pid.as_ref(),"-Version".as_ref(),version.as_ref()],&args)?;
    let id=prepared["transaction"].as_str().filter(|id|valid_transaction(id)).ok_or("Invalid update transaction")?;
    if prepared["prepared"].as_bool()!=Some(true){return Err("The update is no longer available".into());}
    let transaction=root.join(".slipi-binary-updates").join(id);
    let bootstrap=transaction.join("bootstrap");std::fs::create_dir(&bootstrap).map_err(|e|e.to_string())?;
    for (name,data) in [("binary-update.ps1",WORKER),("update-window.ps1",WINDOW),("update-ui.json",LABELS)] {std::fs::write(bootstrap.join(name),data).map_err(|e|e.to_string())?;}
    crate::features::games_prepare_exit(app)?;
    if crate::features::clips_is_recording(app.state())?{crate::features::clips_stop(app.state())?;}
    crate::features::clips_replay_stop(app.state())?;
    let mut worker=hidden("powershell.exe").args(["-NoProfile","-STA","-ExecutionPolicy","Bypass","-WindowStyle","Hidden","-File"])
        .arg(bootstrap.join("update-window.ps1")).arg("-ProjectRoot").arg(root).arg("-Transaction").arg(id)
        .arg("-ParentPid").arg(pid).arg("-Executable").arg(&exe).arg("-Language").arg(if language=="en"{"en"}else{"ru"}).arg("-Binary")
        .current_dir(root).spawn().map_err(|e|format!("Could not open the update window: {e}"))?;
    let deadline=Instant::now()+Duration::from_secs(30);
    while !transaction.join("runner-ready").is_file(){
        if let Ok(status)=std::fs::read(transaction.join("status.json")){if let Ok(status)=serde_json::from_slice::<serde_json::Value>(&status){if status["phase"]=="failed"{return Err(status["detail"].as_str().unwrap_or("Updater startup failed").into());}}}
        if worker.try_wait().map_err(|e|e.to_string())?.is_some(){return Err("The update window could not start. The application remains open.".into());}
        if Instant::now()>deadline{let _=std::fs::write(transaction.join("cancel"),b"cancel");return Err("The updater did not become ready. The application remains open.".into());}
        std::thread::sleep(Duration::from_millis(100));
    }
    crate::media::finish_on_exit();
    crate::session::finish_on_exit(app)?;
    let _=app.emit("slipi-update-stage","closing");app.exit(0);Ok(())
}
#[tauri::command]
pub async fn install_update(app:tauri::AppHandle,version:String,language:String) -> Result<(),String> {
    if app.state::<UpdateRuntime>().0.compare_exchange(false,true,Ordering::SeqCst,Ordering::SeqCst).is_err(){return Err("An update is already running".into());}
    let handle=app.clone();
    let result=tauri::async_runtime::spawn_blocking(move||install(&handle,&version,&language)).await.map_err(|e|e.to_string()).and_then(|r|r);
    if result.is_err(){crate::features::games_cancel_exit(&app);app.state::<UpdateRuntime>().0.store(false,Ordering::SeqCst);}
    result
}
fn valid_transaction(value:&str)->bool {
    value.len()==36 && value.chars().enumerate().all(|(i,c)|if [8,13,18,23].contains(&i){c=='-'}else{c.is_ascii_hexdigit()})
}

/// Called only after React has mounted. The worker requires both matching PID
/// and compiled version, so an old window cannot acknowledge a new build.
#[tauri::command]
pub fn update_app_ready() -> Result<(),String> {
    let args:Vec<_>=std::env::args_os().collect();
    let Some(marker)=args.windows(2).find(|p|p[0]=="--update-ready").map(|p|PathBuf::from(&p[1])) else{return Ok(());};
    let mut roots=vec![std::env::current_exe().map_err(|e|e.to_string())?.parent().ok_or("Missing application folder")?.join(".slipi-binary-updates")];
    if let Ok(root)=source_root(){roots.push(root.join(".slipi-updates"));}
    let expected_roots:Vec<_>=roots.into_iter().filter_map(|p|p.canonicalize().ok()).collect();
    if marker.file_name().and_then(|n|n.to_str())!=Some("app-ready.json"){return Err("Invalid ready marker".into());}
    let parent=marker.parent().ok_or("Invalid ready marker parent")?.canonicalize().map_err(|e|e.to_string())?;
    if !expected_roots.iter().any(|root|parent.parent()==Some(root.as_path())) || !parent.file_name().and_then(|n|n.to_str()).is_some_and(valid_transaction){return Err("Ready marker must belong to an update transaction".into());}
    let destination=parent.join("app-ready.json");
    let temporary=parent.join("app-ready.tmp");
    let value=serde_json::json!({"pid":std::process::id(),"version":env!("CARGO_PKG_VERSION")});
    std::fs::write(&temporary,serde_json::to_vec(&value).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
    std::fs::rename(temporary,destination).map_err(|e|e.to_string())
}
#[cfg(test)]
mod tests {
    #[test] fn transaction_identifiers_cannot_escape_the_update_folder(){
        assert!(super::valid_transaction("a1234567-1234-5678-9abc-0123456789ab"));
        for bad in ["../outside","a1234567/1234-5678-9abc-0123456789ab","a1234567-1234-5678-9abc-0123456789az",""]{assert!(!super::valid_transaction(bad));}
    }
}
