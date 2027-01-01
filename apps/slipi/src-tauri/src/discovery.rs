//! Bounded manifest discovery and cached native process inventory. No tasklist
//! subprocess, drive-wide search or execution of discovered manifest content.
use crate::features::GameProfile;
use std::{collections::BTreeSet,fs,path::{Path,PathBuf},sync::Mutex,time::{Duration,Instant}};

#[derive(Clone,Debug)]
pub struct RunningProcess{pub name:String,pub pid:u32,pub path:Option<String>}
static PROCESSES:Mutex<Option<(Instant,Vec<RunningProcess>)>>=Mutex::new(None);

pub fn is_helper(name:&str)->bool{let name=name.to_ascii_lowercase();["unins","redist","crash","anticheat","easyanticheat","helper","setup","report","launcher","bootstrap","cefsubprocess","unitycrash"].iter().any(|word|name.contains(word))}

#[cfg(windows)]
fn native_processes()->Result<Vec<RunningProcess>,String>{
    use std::{ffi::c_void,mem::size_of};
    type Handle=*mut c_void;
    #[repr(C)]struct Entry{size:u32,usage:u32,pid:u32,heap:usize,module:u32,threads:u32,parent:u32,priority:i32,flags:u32,exe:[u16;260]}
    #[link(name="kernel32")]
    unsafe extern "system"{
        fn CreateToolhelp32Snapshot(flags:u32,pid:u32)->Handle;
        fn Process32FirstW(snapshot:Handle,entry:*mut Entry)->i32;
        fn Process32NextW(snapshot:Handle,entry:*mut Entry)->i32;
        fn OpenProcess(access:u32,inherit:i32,pid:u32)->Handle;
        fn QueryFullProcessImageNameW(process:Handle,flags:u32,path:*mut u16,size:*mut u32)->i32;
        fn CloseHandle(handle:Handle)->i32;
    }
    struct Owned(Handle);impl Drop for Owned{fn drop(&mut self){unsafe{CloseHandle(self.0);}}}
    // SAFETY: each Win32 structure has its documented repr(C) layout and size;
    // the handles are closed by Owned and all buffers outlive the native call.
    unsafe{
        let raw=CreateToolhelp32Snapshot(2,0);if raw as isize == -1{return Err(std::io::Error::last_os_error().to_string())}let snapshot=Owned(raw);
        let mut entry:Entry=std::mem::zeroed();entry.size=size_of::<Entry>()as u32;
        if Process32FirstW(snapshot.0,&mut entry)==0{return Err(std::io::Error::last_os_error().to_string())}
        let mut found=Vec::new();loop{
            let len=entry.exe.iter().position(|v|*v==0).unwrap_or(260);let exe=String::from_utf16_lossy(&entry.exe[..len]);
            if let Some(name)=exe.strip_suffix(".exe").or_else(||exe.strip_suffix(".EXE")){
                let process=OpenProcess(0x1000,0,entry.pid);let path=if !process.is_null(){let process=Owned(process);let mut buffer=vec![0u16;32768];let mut count=buffer.len()as u32;if QueryFullProcessImageNameW(process.0,0,buffer.as_mut_ptr(),&mut count)!=0{Some(String::from_utf16_lossy(&buffer[..count as usize]))}else{None}}else{None};
                found.push(RunningProcess{name:name.to_owned(),pid:entry.pid,path});
            }
            if Process32NextW(snapshot.0,&mut entry)==0{break}
        }Ok(found)
    }
}
#[cfg(not(windows))]
fn native_processes()->Result<Vec<RunningProcess>,String>{Err("Game detection is available on Windows".into())}
pub fn process_inventory()->Result<Vec<RunningProcess>,String>{let mut cache=PROCESSES.lock().map_err(|_|"Process inventory unavailable")?;if let Some((at,rows))=cache.as_ref(){if at.elapsed()<Duration::from_secs(2){return Ok(rows.clone())}}let rows=native_processes()?;*cache=Some((Instant::now(),rows.clone()));Ok(rows)}

fn values(text:&str,key:&str)->Vec<String>{
    let needle=format!("\"{key}\"");text.split(&needle).skip(1).filter_map(|rest|rest.trim_start().strip_prefix('"')?.split('"').next().map(|s|s.replace("\\\\","\\"))).collect()
}
fn executables(folder:&Path,depth:u32,budget:&mut u32,out:&mut Vec<(i64,PathBuf)>,title:&str){
    if depth>5||*budget==0{return}let Ok(entries)=fs::read_dir(folder)else{return};
    for entry in entries.flatten(){if *budget==0{break}*budget-=1;let p=entry.path();let Ok(m)=fs::symlink_metadata(&p)else{continue};if m.file_type().is_symlink(){continue}let name=entry.file_name().to_string_lossy().to_ascii_lowercase();
        if is_helper(&name){continue}if m.is_dir(){executables(&p,depth+1,budget,out,title)}else if p.extension().is_some_and(|s|s.eq_ignore_ascii_case("exe")){
            let compact: String=title.chars().filter(|c|c.is_alphanumeric()).flat_map(char::to_lowercase).collect();let stem=p.file_stem().unwrap_or_default().to_string_lossy().to_ascii_lowercase();let matching=!compact.is_empty()&&compact.contains(&stem.replace(['-','_',' '],""));
            let score=if matching{100}else{0}+if name.contains("shipping"){40}else{0}+if p.to_string_lossy().to_ascii_lowercase().contains("win64"){20}else{0}+((m.len()/1_000_000).min(30)as i64);
            out.push((score,p));
        }
    }
}
fn steam_profile(title:String,directory:PathBuf,id:String)->Option<GameProfile>{
    let directory=directory.canonicalize().ok()?;let mut candidates=Vec::new();executables(&directory,0,&mut 6000,&mut candidates,&title);candidates.sort_by(|a,b|b.0.cmp(&a.0).then(a.1.cmp(&b.1)));candidates.truncate(20);
    let path=candidates.first().map(|(_,p)|p.clone());let game=path.as_ref().and_then(|p|p.file_stem()).map(|s|s.to_string_lossy().into_owned()).unwrap_or_else(||format!("steam-{id}"));
    Some(GameProfile{game,title,exe:path.map(|p|p.to_string_lossy().into_owned()).unwrap_or_default(),launcher:"steam".into(),launch_id:id,install_dir:directory.to_string_lossy().into_owned(),executable_candidates:candidates.iter().map(|(_,p)|p.to_string_lossy().into_owned()).collect(),detection_confidence:if candidates.len()==1{"single-executable"}else{"folder-match"}.into(),..Default::default()})
}
fn epic_profile(row:&serde_json::Value)->Option<GameProfile>{
    let get=|key:&str|row[key].as_str().unwrap_or("").to_owned();let directory=PathBuf::from(get("InstallLocation")).canonicalize().ok()?;
    let path=directory.join(get("LaunchExecutable")).canonicalize().ok()?;if !path.starts_with(&directory)||!path.extension()?.eq_ignore_ascii_case("exe"){return None}
    Some(GameProfile{game:path.file_stem()?.to_string_lossy().into_owned(),title:get("DisplayName"),exe:path.to_string_lossy().into_owned(),launcher:"epic".into(),launch_id:get("AppName"),install_dir:directory.to_string_lossy().into_owned(),executable_candidates:vec![path.to_string_lossy().into_owned()],detection_confidence:"manifest".into(),..Default::default()})
}
fn discover()->Vec<GameProfile>{
    let mut steam=Vec::new();if let Some(p)=std::env::var_os("ProgramFiles(x86)"){steam.push(PathBuf::from(p).join("Steam"))}
    #[cfg(windows)]{
        use std::{process::Command,os::windows::process::CommandExt};let mut command=Command::new("reg.exe");command.creation_flags(0x0800_0000);
        if let Ok(output)=command.args(["query","HKCU\\Software\\Valve\\Steam","/v","SteamPath"]).output(){if let Some(p)=String::from_utf8_lossy(&output.stdout).lines().find_map(|l|l.split_once("REG_SZ").map(|(_,p)|p.trim())){steam.push(PathBuf::from(p))}}
    }
    let mut libraries=BTreeSet::new();for folder in steam{libraries.insert(folder.clone());if let Ok(text)=fs::read_to_string(folder.join("steamapps/libraryfolders.vdf")){libraries.extend(values(&text,"path").into_iter().map(PathBuf::from))}}
    let mut found=Vec::new();for library in libraries{let apps=library.join("steamapps");let Ok(entries)=fs::read_dir(&apps)else{continue};for entry in entries.flatten().take(1000){let name=entry.file_name().to_string_lossy().into_owned();if !name.starts_with("appmanifest_")||!name.ends_with(".acf"){continue}let Ok(text)=fs::read_to_string(entry.path())else{continue};let Some(dir)=values(&text,"installdir").into_iter().next()else{continue};if dir.contains(['/','\\',':'])||dir==".."{continue}let title=values(&text,"name").into_iter().next().unwrap_or_else(||dir.clone());let id=values(&text,"appid").into_iter().next().unwrap_or_else(||name.trim_start_matches("appmanifest_").trim_end_matches(".acf").into());if !id.bytes().all(|b|b.is_ascii_digit()){continue}if let Some(p)=steam_profile(title,apps.join("common").join(dir),id){found.push(p)}}}
    if let Some(data)=std::env::var_os("ProgramData"){if let Ok(entries)=fs::read_dir(PathBuf::from(data).join("Epic/EpicGamesLauncher/Data/Manifests")){for entry in entries.flatten().take(1000){if !entry.path().extension().is_some_and(|s|s=="item"){continue}if let Ok(text)=fs::read_to_string(entry.path()){if let Ok(row)=serde_json::from_str(&text){if let Some(p)=epic_profile(&row){found.push(p)}}}}}}
    found.sort_by_key(|p|p.title.to_lowercase());found.dedup_by(|a,b|a.launcher==b.launcher&&a.launch_id==b.launch_id);found
}
#[tauri::command]
pub async fn games_discover()->Result<Vec<GameProfile>,String>{tauri::async_runtime::spawn_blocking(discover).await.map_err(|e|e.to_string())}

#[cfg(test)]mod tests{
    use super::*;
    #[test]fn reads_manifest_paths(){assert_eq!(values("\"path\" \"D:\\\\SteamLibrary\"\n\"path\" \"E:\\\\Games\"","path"),vec!["D:\\SteamLibrary","E:\\Games"])}
    #[test]fn filters_launchers_and_helpers(){for p in["UnityCrashHandler64","EasyAntiCheat","Launcher","unins000","EpicWebHelper"]{assert!(is_helper(p))}assert!(!is_helper("cs2"));assert!(!is_helper("game-Win64-Shipping"));}
    #[test]fn epic_manifest_cannot_escape_install_folder(){let temp=std::env::temp_dir();let row=serde_json::json!({"InstallLocation":temp,"LaunchExecutable":"C:\\Windows\\System32\\cmd.exe"});assert!(epic_profile(&row).is_none());}
}
