//! SLIPI-owned game, crosshair and clip data and commands.
//!
//! Game profiles and crosshairs are stored under the app data directory. The
//! profile reader also imports the old `%LOCALAPPDATA%\\SLIPI CONTROL` JSON
//! file on first use. Screen recording uses a verified FFmpeg build, downloaded
//! on the user's first recording/replay request if no local copy is available.

use std::{
    collections::VecDeque,
    ffi::OsStr,
    fs,
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

static DATA_WRITE_LOCK: Mutex<()> = Mutex::new(());
// Recording and replay share the screen/audio devices. Serialize their lifecycle
// even when a hotkey and the studio issue commands at the same time.
static CAPTURE_OPERATION: Mutex<()> = Mutex::new(());

fn hidden_command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

use base64::Engine;
use serde::{Deserialize, Deserializer, Serialize};
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, State, WebviewUrl, WebviewWindowBuilder,
};
use wasapi::{AudioClient, Direction, SampleType, StreamMode, WaveFormat};

struct ComMta;

impl ComMta {
    fn initialize() -> Result<Self, String> {
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
        // Keep COM initialized for the full lifetime of the WASAPI objects on this worker thread.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|error| format!("Could not initialize COM for WASAPI: {error}"))?;
        Ok(Self)
    }
}

impl Drop for ComMta {
    fn drop(&mut self) {
        unsafe { windows::Win32::System::Com::CoUninitialize() };
    }
}

fn capture_error(path: &Path) -> String {
    let mut bytes = Vec::new();
    if let Ok(mut file) = fs::File::open(path) {
        let length = file.metadata().map(|metadata| metadata.len()).unwrap_or(0);
        let _ = file.seek(SeekFrom::Start(length.saturating_sub(64 * 1024)));
        let _ = file.take(64 * 1024).read_to_end(&mut bytes);
    }
    String::from_utf8_lossy(&bytes)
        .lines()
        .rev()
        .take(20)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n")
}

fn wait_media_process(child: &mut Child, timeout: Duration) -> Result<std::process::ExitStatus, String> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(25)),
            Ok(None) => {
                let _ = child.kill(); let _ = child.wait();
                return Err("MEDIA_PROCESS_TIMEOUT".into());
            }
            Err(error) => {
                let _ = child.kill(); let _ = child.wait();
                return Err(error.to_string());
            }
        }
    }
}

fn run_media_command(mut command: Command, log: &Path, timeout: Duration) -> Result<(std::process::ExitStatus, String), String> {
    let stderr = fs::File::create(log).map_err(|error| error.to_string())?;
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::from(stderr)).spawn().map_err(|error| error.to_string())?;
    let status = wait_media_process(&mut child, timeout)?;
    let mut bytes = Vec::new();
    fs::File::open(log).map_err(|error| error.to_string())?.take(256 * 1024).read_to_end(&mut bytes).map_err(|error| error.to_string())?;
    Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
}

struct CaptureSession {
    child: Child,
    error_log: PathBuf,
    loopback_stop: Option<Arc<AtomicBool>>,
    loopback_thread: Option<JoinHandle<Result<(), String>>>,
    progress_thread: Option<JoinHandle<()>>,
    restore_main: Option<AppHandle>,
    finalize_path: Option<(PathBuf, PathBuf)>,
    event_app: Option<AppHandle>,
    stopped: bool,
}

impl CaptureSession {
    fn stop(&mut self) -> Result<(), String> {
        if self.stopped { return Ok(()); }
        self.stopped = true;
        let completed_clip = self.finalize_path.as_ref().map(|(_, destination)| destination.to_string_lossy().into_owned());
        // Without loopback stdin carries FFmpeg's quit command; with loopback EOF ends the audio stream.
        if let Some(mut stdin) = self.child.stdin.take() { let _ = stdin.write_all(b"q\n"); }
        if let Some(stop) = self.loopback_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        let status = loop {
            match self.child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => {},
                Err(error) => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    break Err(error.to_string());
                }
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill(); let _ = self.child.wait();
                break Err("RECORDER_FINALIZE_TIMEOUT".to_string());
            }
            thread::sleep(Duration::from_millis(30));
        };
        let worker_error = self.loopback_thread.take().and_then(|worker| worker.join().ok()).and_then(Result::err);
        if let Some(worker) = self.progress_thread.take() { let _ = worker.join(); }
        let result = (|| {
            let status = status?;
            if status.success() && let Some((pending, destination)) = self.finalize_path.take() {
                fs::rename(pending, destination).map_err(|error| format!("Could not finalize recording: {error}"))?;
            }
            if let Some(error) = worker_error { return Err(format!("WASAPI loopback capture stopped: {error}")); }
            if status.success() { Ok(()) } else { Err(format!("FFmpeg stopped with {status}: {}", capture_error(&self.error_log))) }
        })();
        if let Some(app) = self.restore_main.take() { restore_recording_window(&app); let _ = app.emit("slipi-clips-changed", ()); }
        if result.is_ok() && let Some(app) = self.event_app.take() { crate::session::record_event(&app, "record-stop", "Recording saved", completed_clip); crate::media::apply_retention(&app); }
        result
    }
}

impl Drop for CaptureSession {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[derive(Default)]
pub struct RecorderState(Mutex<Option<CaptureSession>>);

#[derive(Default)]
pub struct ReplayState(Mutex<Option<ReplaySession>>);

struct ReplaySession {
    capture: CaptureSession,
    directory: PathBuf,
    seconds: u32,
    fps: u32,
    bitrate_mbps: u32,
    started: Instant,
}

impl Drop for ReplayState {
    fn drop(&mut self) {
        if let Ok(active) = self.0.get_mut()
            && let Some(mut replay) = active.take()
        {
            let _ = replay.capture.stop();
        }
    }
}

impl Drop for RecorderState {
    fn drop(&mut self) {
        if let Ok(active) = self.0.get_mut()
            && let Some(mut capture) = active.take()
        {
            let _ = capture.stop();
        }
    }
}

#[derive(Default)]
pub struct GameRuntime {
    active: Mutex<Option<ActiveGame>>,
    ticking: AtomicBool,
    last_scan: Mutex<Option<Instant>>,
    shutting_down: AtomicBool,
}

// Only one process scan/transition may own the automatic resources at a time.
// The guard is Send and never holds a std::sync::Mutex across an await.
struct GameTickGuard<'a>(&'a AtomicBool);
impl Drop for GameTickGuard<'_> {
    fn drop(&mut self) { self.0.store(false, Ordering::Release); }
}
impl GameRuntime {
    fn begin_tick(&self) -> Option<GameTickGuard<'_>> {
        if self.shutting_down.load(Ordering::Acquire){return None}
        let guard=self.ticking.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok().map(|_| GameTickGuard(&self.ticking))?;
        if self.shutting_down.load(Ordering::Acquire){drop(guard);None}else{Some(guard)}
    }
}

pub fn games_prepare_exit(app:&AppHandle)->Result<(),String>{
    let runtime=app.state::<GameRuntime>();runtime.shutting_down.store(true,Ordering::Release);
    let deadline=Instant::now()+Duration::from_secs(35);
    while runtime.ticking.load(Ordering::Acquire){if Instant::now()>=deadline{return Err("A game profile transition is still finishing".into())}thread::sleep(Duration::from_millis(20));}
    Ok(())
}
pub fn games_cancel_exit(app:&AppHandle){app.state::<GameRuntime>().shutting_down.store(false,Ordering::Release);}

#[derive(Default)]
pub struct FpsRuntime {
    child: Mutex<Option<Child>>,
    frames: Arc<Mutex<VecDeque<(u32, f64, Instant)>>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FpsWidgetSettings {
    pub cpu: bool,
    pub gpu: bool,
    pub ram: bool,
    pub ping: bool,
    pub size: u32,
    pub alpha: u32,
    pub position: u32,
    pub fps: bool,
    pub scale: f64,
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub pinned: bool,
    pub editing: bool,
    pub theme: String,
    pub actions: bool,
    pub enabled: bool,
    // None preserves legacy profile automation. An explicit toggle wins over
    // every automatic game transition and survives a restart.
    pub manual_enabled: Option<bool>,
}

impl Default for FpsWidgetSettings {
    fn default()->Self { Self{cpu:true,gpu:true,ram:true,ping:true,fps:true,size:12,alpha:180,position:0,scale:1.0,x:None,y:None,pinned:true,editing:false,theme:"violet".into(),actions:true,enabled:false,manual_enabled:None} }
}

impl Drop for FpsRuntime {
    fn drop(&mut self) {
        if let Ok(child) = self.child.get_mut()
            && let Some(mut process) = child.take()
        {
            let _ = process.kill();
            let _ = process.wait();
        }
    }
}

impl Drop for GameRuntime {
    fn drop(&mut self) {
        if let Ok(active) = self.active.get_mut()
            && let Some(plan) = active
                .as_ref()
                .and_then(|item| item.previous_power.as_ref())
        {
            let _ = hidden_command("powercfg.exe")
                .args(["/setactive", plan])
                .status();
        }
    }
}

#[derive(Clone)]
struct ActiveGame {
    game: String,
    title: String,
    owns_replay: bool,
    previous_power: Option<String>,
    fingerprint: String,
    pids: Vec<u32>,
    previous_overlay: bool,
    capture_pending: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveGameView {
    pub game: Option<String>,
    pub title: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GameProfile {
    #[serde(alias = "Game")]
    pub game: String,
    #[serde(alias = "Title", default, deserialize_with = "null_string")]
    pub title: String,
    #[serde(alias = "Exe", default, deserialize_with = "null_string")]
    pub exe: String,
    #[serde(alias = "Crosshair")]
    pub crosshair: bool,
    #[serde(alias = "Widget")]
    pub widget: bool,
    #[serde(alias = "Replay")]
    pub replay: bool,
    #[serde(alias = "Performance")]
    pub performance: bool,
    pub crosshair_id: Option<String>,
    pub capture: Option<GameCaptureProfile>,
    pub process_names: Vec<String>,
    pub launcher: String,
    pub launch_id: String,
    pub monitor_fps: bool,
    pub install_dir: String,
    pub executable_candidates: Vec<String>,
    pub detection_confidence: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all="camelCase",default)]
pub struct GameCaptureProfile {
    pub fps:u32,pub bitrate_mbps:u32,pub replay_seconds:u32,pub source_id:String,
    pub system_enabled:bool,pub microphone_enabled:bool,pub system_device:String,pub microphone_device:String,
}
impl Default for GameCaptureProfile{fn default()->Self{Self{fps:60,bitrate_mbps:12,replay_seconds:30,source_id:"game:active".into(),system_enabled:true,microphone_enabled:false,system_device:String::new(),microphone_device:String::new()}}}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameProfileChange {
    pub timestamp_unix: u64,
    pub game: String,
    pub profile: GameProfile,
}

fn null_string<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrosshairDesign {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub built_in: bool,
    #[serde(default)]
    pub legacy: Option<serde_json::Value>,
    #[serde(default = "default_crosshair_kind")]
    pub kind: String,
    pub color: String,
    pub size: u8,
    pub thickness: u8,
    pub gap: u8,
    pub dot: bool,
    #[serde(default)]
    pub pixels: Vec<[i16; 2]>,
}

fn default_crosshair_kind() -> String {
    "cross".into()
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipItem {
    pub name: String,
    pub path: String,
    pub bytes: u64,
    pub modified_unix: u64,
    pub media_type: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipLibrary { pub items: Vec<ClipItem>, pub total: usize, pub matched: usize }

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipPreview { pub thumbnail: Option<String>, pub duration: Option<f64> }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ClipCaptureSettings { pub source_id: String, pub minimize_on_record: bool }
impl Default for ClipCaptureSettings {
    fn default() -> Self { Self { source_id: "screen:primary".into(), minimize_on_record: true } }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipCaptureSource {
    pub id: String, pub title: String, pub kind: String,
    pub x: i32, pub y: i32, pub width: i32, pub height: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipSettings {
    pub fps: u32,
    pub bitrate_mbps: u32,
    pub replay_seconds: u32,
    pub folder: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipAudioSettings {
    pub system_enabled: bool,
    pub microphone_enabled: bool,
    pub system_device: String,
    pub microphone_device: String,
}

pub const BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI";
pub fn webview_data_dir(app: &AppHandle) -> PathBuf {
    portable_root()
        .map(|root| root.join("webview2"))
        .unwrap_or_else(|| {
            app.path()
                .app_local_data_dir()
                .unwrap_or_else(|_| std::env::temp_dir().join("SLIPI-CONTROL"))
        })
}

pub fn portable_root() -> Option<PathBuf> {
    let args: Vec<_> = std::env::args_os().collect();
    args.windows(2)
        .find(|pair| pair[0] == "--data-dir")
        .map(|pair| PathBuf::from(&pair[1]))
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| fs::read_to_string(exe.parent()?.join("slipi-profile.txt")).ok())
                .map(|path| PathBuf::from(path.trim()))
        })
        .filter(|path| path.is_absolute())
}

pub(crate) fn local_app_data() -> Option<std::ffi::OsString> {
    portable_root()
        .map(|root| root.join("local").into_os_string())
        .or_else(|| std::env::var_os("LOCALAPPDATA"))
}

pub(crate) fn data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let path = match portable_root() {
        Some(root) => root.join("app"),
        None => app.path().app_data_dir().map_err(|e| e.to_string())?,
    };
    fs::create_dir_all(&path).map_err(|e| e.to_string())?;
    Ok(path)
}

fn profiles_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(data_dir(app)?.join("game-profiles.json"))
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T, String> {
    let raw = fs::read_to_string(path).map_err(|e| e.to_string())?;
    serde_json::from_str(&raw).map_err(|e| e.to_string())
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    let temp = path.with_extension("json.tmp");
    fs::write(&temp, bytes).map_err(|e| e.to_string())?;
    fs::rename(temp, path).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn games_list(app: AppHandle) -> Result<Vec<GameProfile>, String> {
    let path = profiles_path(&app)?;
    if path.exists() {
        return read_json(&path);
    }
    // Keep existing user profiles. The prior WPF version used this exact path
    // and filename; importing is read-only until the new file is saved.
    if let Some(local) = local_app_data() {
        let old = PathBuf::from(local)
            .join("SLIPI CONTROL")
            .join("game-profiles.json");
        if old.exists() {
            let profiles: Vec<GameProfile> = read_json(&old)?;
            write_json(&path, &profiles)?;
            return Ok(profiles);
        }
    }
    Ok(Vec::new())
}

/// Import legacy profiles and crosshairs before the first window is shown.
/// The legacy directory is read-only here: the import routines write only to
/// SLIPI's current app-data directory, so the old files remain recoverable.
pub fn migrate_legacy_data(app: AppHandle) -> Result<(usize, usize), String> {
    let profiles = games_list(app.clone())?;
    let crosshairs = crosshairs_list(app)?;
    Ok((profiles.len(), crosshairs.len()))
}

fn normalized_process(value: &str) -> Result<String, String> {
    let trimmed = value.trim();
    let name = if trimmed.to_ascii_lowercase().ends_with(".exe") {
        &trimmed[..trimmed.len() - 4]
    } else {
        trimmed
    };
    if name.is_empty()
        || name.len() > 200
        || name.contains(['/', '\\', ':'])
        || name.chars().any(char::is_control)
    {
        return Err("Enter a process name without a folder path".into());
    }
    Ok(name.to_owned())
}

fn validated_game_exe(value: &str) -> Result<PathBuf, String> {
    let file = PathBuf::from(value);
    if !file.is_absolute()
        || !file.is_file()
        || !file
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return Err("Choose an existing absolute .exe file for this game".into());
    }
    Ok(file)
}

fn validate_profile(profile:&mut GameProfile)->Result<(),String>{
    if profile.process_names.len()>32{return Err("Use at most 32 process aliases".into())}
    profile.process_names=profile.process_names.iter().map(|s|normalized_process(s)).collect::<Result<_,_>>()?;
    profile.process_names.sort_by_key(|s|s.to_ascii_lowercase());profile.process_names.dedup_by(|a,b|a.eq_ignore_ascii_case(b));
    if !["","manual","steam","epic","launcher"].contains(&profile.launcher.as_str()){return Err("Unknown game launcher".into())}
    if profile.title.len()>500||profile.exe.len()>32_000||profile.install_dir.len()>32_000||profile.launch_id.len()>500{return Err("Profile field is too long".into())}
    if let Some(c)=profile.capture.as_mut(){
        if !(24..=120).contains(&c.fps)||!(4..=40).contains(&c.bitrate_mbps)||!(15..=300).contains(&c.replay_seconds){return Err("Capture profile: FPS 24–120, bitrate 4–40 Mbps, replay 15–300 seconds".into())}
        if c.source_id.len()>1000||c.system_device.len()>1000||c.microphone_device.len()>1000{return Err("Capture profile field is too long".into())}
        c.source_id=c.source_id.trim().to_owned();
    }
    // Discovery candidates are hints, never a command line.
    profile.executable_candidates.truncate(20);Ok(())
}

fn matching_game_pids(profile:&GameProfile,processes:&[crate::discovery::RunningProcess])->Vec<u32>{
    let normalize=|p:&Path|p.to_string_lossy().trim_start_matches("\\\\?\\").replace('/',"\\").to_ascii_lowercase();
    let exe=Path::new(&profile.exe).canonicalize().ok().map(|p|normalize(&p));
    let install=Path::new(&profile.install_dir).canonicalize().ok().map(|p|format!("{}\\",normalize(&p).trim_end_matches('\\')));
    processes.iter().filter(|p|{
        let named=p.name.eq_ignore_ascii_case(&profile.game)||profile.process_names.iter().any(|n|p.name.eq_ignore_ascii_case(n));
        if let Some(path)=p.path.as_ref(){
            let candidate=normalize(Path::new(path));
            if exe.as_ref().is_some_and(|e|&candidate==e){return true}
            // An install directory is authoritative for launcher → real game
            // handoff. Helpers are filtered when collecting the inventory.
            if install.as_ref().is_some_and(|dir|candidate.starts_with(dir))&&!crate::discovery::is_helper(&p.name){return true}
            if exe.is_some()&&!profile.exe.is_empty()&&profile.process_names.is_empty(){return false}
        }
        named
    }).map(|p|p.pid).collect()
}

fn apply_game_capture(app:&AppHandle,config:&GameCaptureProfile,pids:&[u32])->Result<(),String>{
    if app.state::<RecorderState>().0.lock().map_err(|_|"Recorder state unavailable")?.is_some()||app.state::<ReplayState>().0.lock().map_err(|_|"Replay state unavailable")?.is_some(){return Err("Existing manual capture kept its current settings".into())}
    let sources=clips_capture_sources(app.clone())?;
    let source_id=if config.source_id=="game:active"{
        use windows::Win32::{Foundation::HWND,UI::WindowsAndMessaging::GetWindowThreadProcessId};
        sources.iter().filter(|s|s.kind=="window").filter(|s|{
            let Some(value)=s.id.strip_prefix("window:").and_then(|s|usize::from_str_radix(s,16).ok())else{return false};let mut pid=0;
            // SAFETY: a window handle obtained by the capture inventory, with
            // a valid output pointer. Closed windows simply return no PID.
            unsafe{GetWindowThreadProcessId(HWND(value as *mut _),Some(&mut pid));}pids.contains(&pid)
        }).max_by_key(|s|i64::from(s.width)*i64::from(s.height)).map(|s|s.id.clone()).ok_or("GAME_WINDOW_UNAVAILABLE")?
    }else{config.source_id.clone()};
    if !sources.iter().any(|s|s.id==source_id){return Err("CAPTURE_SOURCE_UNAVAILABLE".into())}
    // Empty folder leaves the portable/default library location untouched.
    clips_settings_save(app.clone(),ClipSettings{fps:config.fps,bitrate_mbps:config.bitrate_mbps,replay_seconds:config.replay_seconds,folder:String::new()})?;
    clips_audio_settings_save(ClipAudioSettings{system_enabled:config.system_enabled,microphone_enabled:config.microphone_enabled,system_device:config.system_device.clone(),microphone_device:config.microphone_device.clone()})?;
    clips_capture_settings_save(app.clone(),ClipCaptureSettings{source_id,minimize_on_record:clips_capture_settings(app.clone())?.minimize_on_record})?;Ok(())
}

#[tauri::command]
pub fn games_launch(app: AppHandle, game: String) -> Result<(), String> {
    let profile = games_list(app)?
        .into_iter()
        .find(|item| item.game.eq_ignore_ascii_case(&game))
        .ok_or("Game profile not found")?;
    if profile.launcher == "steam" && !profile.launch_id.is_empty() {
        if !profile.launch_id.bytes().all(|b|b.is_ascii_digit()) { return Err("Invalid Steam app id".into()); }
        return norbanner_shell::launcher::open(&format!("steam://rungameid/{}",profile.launch_id)).map_err(|e|e.to_string());
    }
    if profile.launcher == "epic" && !profile.launch_id.is_empty() {
        if !profile.launch_id.chars().all(|c|c.is_ascii_alphanumeric()||matches!(c,'-'|'_'|':')){return Err("Invalid Epic app id".into())}
        return norbanner_shell::launcher::open(&format!("com.epicgames.launcher://apps/{}?action=launch&silent=true",profile.launch_id)).map_err(|e|e.to_string());
    }
    let file = validated_game_exe(&profile.exe)?;
    Command::new(&file)
        .current_dir(file.parent().ok_or("Game folder not found")?)
        .spawn()
        .map_err(|error| format!("Could not launch {}: {error}", profile.title))?;
    Ok(())
}

#[tauri::command]
pub fn games_save(app: AppHandle, mut profile: GameProfile) -> Result<Vec<GameProfile>, String> {
    let _guard = DATA_WRITE_LOCK
        .lock()
        .map_err(|_| "Data store unavailable")?;
    profile.game = normalized_process(&profile.game)?;
    profile.title = profile.title.trim().to_owned();
    profile.exe = profile.exe.trim().to_owned();
    validate_profile(&mut profile)?;
    let path = profiles_path(&app)?;
    let mut profiles: Vec<GameProfile> = if path.exists() {
        read_json(&path)?
    } else {
        Vec::new()
    };
    if let Some(index) = profiles
        .iter()
        .position(|item| item.game.eq_ignore_ascii_case(profile.game.trim()))
    {
        profiles[index] = profile.clone();
    } else {
        profiles.push(profile.clone());
    }
    write_json(&path, &profiles)?;
    let history_path = data_dir(&app)?.join("game-profile-history.json");
    let mut history: Vec<GameProfileChange> = if history_path.exists() {
        read_json(&history_path).unwrap_or_default()
    } else {
        Vec::new()
    };
    history.push(GameProfileChange {
        timestamp_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
        game: profile.game.clone(),
        profile,
    });
    if history.len() > 100 {
        history.drain(..history.len() - 100);
    }
    write_json(&history_path, &history)?;
    Ok(profiles)
}

#[tauri::command]
pub fn games_export(app: AppHandle) -> Result<String, String> {
    serde_json::to_string_pretty(&games_list(app)?).map_err(|error| error.to_string())
}

#[tauri::command]
pub fn games_import(app: AppHandle, contents: String) -> Result<Vec<GameProfile>, String> {
    let _guard = DATA_WRITE_LOCK
        .lock()
        .map_err(|_| "Data store unavailable")?;
    let imported: Vec<GameProfile> = serde_json::from_str(&contents)
        .map_err(|error| format!("Invalid profile JSON: {error}"))?;
    if imported.len() > 500 {
        return Err("The import contains too many profiles (limit: 500)".into());
    }
    let path = profiles_path(&app)?;
    let mut profiles: Vec<GameProfile> = if path.exists() {
        read_json(&path)?
    } else {
        Vec::new()
    };
    for mut item in imported {
        item.game = normalized_process(&item.game)?;
        item.title = item.title.trim().to_owned();
        item.exe = item.exe.trim().to_owned();
        validate_profile(&mut item)?;
        if item.game.is_empty() {
            continue;
        }
        if let Some(index) = profiles
            .iter()
            .position(|old| old.game.eq_ignore_ascii_case(&item.game))
        {
            profiles[index] = item;
        } else {
            profiles.push(item);
        }
    }
    write_json(&path, &profiles)?;
    Ok(profiles)
}

#[tauri::command]
pub fn games_history(app: AppHandle) -> Result<Vec<GameProfileChange>, String> {
    let path = data_dir(&app)?.join("game-profile-history.json");
    if path.exists() {
        read_json(&path)
    } else {
        Ok(Vec::new())
    }
}

#[tauri::command]
pub fn games_delete(app: AppHandle, game: String) -> Result<Vec<GameProfile>, String> {
    let _guard = DATA_WRITE_LOCK
        .lock()
        .map_err(|_| "Data store unavailable")?;
    let path = profiles_path(&app)?;
    let mut profiles: Vec<GameProfile> = if path.exists() {
        read_json(&path)?
    } else {
        Vec::new()
    };
    profiles.retain(|item| !item.game.eq_ignore_ascii_case(game.trim()));
    write_json(&path, &profiles)?;
    Ok(profiles)
}

#[tauri::command]
pub async fn games_auto_tick(
    app: AppHandle,
    runtime: State<'_, GameRuntime>,
    _replay_state: State<'_, ReplayState>,
    _recorder_state: State<'_, RecorderState>,
    _fps_state: State<'_, FpsRuntime>,
) -> Result<ActiveGameView, String> {
    if crate::source_updates::in_progress(&app) { return Err("Update in progress".into()); }
    let Some(_tick) = runtime.begin_tick() else {
        let active = runtime.active.lock().map_err(|_| "Game runtime unavailable")?;
        return Ok(ActiveGameView {
            game: active.as_ref().map(|active| active.game.clone()),
            title: active.as_ref().map(|active| active.title.clone()),
        });
    };
    // Native Toolhelp enumeration is cached and never spawns tasklist. No
    // polling at all is needed when the library has no configured profiles.
    if runtime.last_scan.lock().map_err(|_|"Game scan state unavailable")?.is_some_and(|at|at.elapsed()<Duration::from_secs(3)) {
        let active=runtime.active.lock().map_err(|_|"Game runtime unavailable")?;
        return Ok(ActiveGameView{game:active.as_ref().map(|a|a.game.clone()),title:active.as_ref().map(|a|a.title.clone())});
    }
    *runtime.last_scan.lock().map_err(|_|"Game scan state unavailable")?=Some(Instant::now());
    let scan_app = app.clone();
    let (profiles, running) = tauri::async_runtime::spawn_blocking(move || {
        let profiles=games_list(scan_app)?;
        let running=if profiles.is_empty(){Vec::new()}else{crate::discovery::process_inventory()?};
        Ok::<_, String>((profiles,running))
    }).await.map_err(|error| error.to_string())??;
    let previous = runtime.active.lock().map_err(|_| "Game runtime unavailable")?.clone();
    let next = profiles
        .iter()
        .filter(|profile|!matching_game_pids(profile,&running).is_empty())
        .min_by_key(|profile|!previous.as_ref().is_some_and(|a|a.game.eq_ignore_ascii_case(&profile.game)))
        .cloned();
    let fingerprint=next.as_ref().map(|p|serde_json::to_string(p).unwrap_or_default());
    if previous.as_ref().map(|a|&a.fingerprint)==fingerprint.as_ref() {
        if let Some(profile)=next.as_ref(){
            let pids=matching_game_pids(profile,&running);crate::session::update_pids(pids.clone());
            if let Some(active)=runtime.active.lock().map_err(|_|"Game runtime unavailable")?.as_mut(){active.pids=pids.clone();}
            if previous.as_ref().is_some_and(|a|a.capture_pending){
                if let Some(config)=profile.capture.as_ref(){if apply_game_capture(&app,config,&pids).is_ok(){
                    let owns_replay=if profile.replay{match clips_replay_start_automatic(app.clone()).await{Ok(owned)=>owned,Err(error)=>{crate::session::record_event(&app,"capture_error",&error,None);false}}}else{false};
                    if let Some(active)=runtime.active.lock().map_err(|_|"Game runtime unavailable")?.as_mut(){active.capture_pending=false;active.owns_replay=owns_replay;}
                    crate::session::record_event(&app,"capture_ready","Game window and profile capture settings applied",None);
                }}
            }
            let save_app=app.clone();let gpu=profile.monitor_fps||(fps_overlay_is_enabled(app.clone())&&fps_widget_settings().gpu);
            tauri::async_runtime::spawn_blocking(move||{crate::session::sample_system(gpu);crate::session::checkpoint(&save_app,false)}).await.map_err(|e|e.to_string())??;
        }
        return Ok(ActiveGameView {
            game: next.as_ref().map(|profile| profile.game.clone()),
            title: next.as_ref().map(|profile| profile.title.clone()),
        });
    }

    if let Some(active) = previous {
        if active.owns_replay {
            let stop_app = app.clone();
            let _ = tauri::async_runtime::spawn_blocking(move || clips_replay_stop(stop_app.state())).await;
        }
        let restore_app=app.clone();
        tauri::async_runtime::spawn_blocking(move||{crate::session::finish(&restore_app,"Game closed or profile changed")?;crate::session::restore_settings(&restore_app)}).await.map_err(|e|e.to_string())??;
        crosshair_overlay_set(app.clone(),active.previous_overlay,crosshair_active(app.clone())?).await?;
        *runtime.active.lock().map_err(|_|"Game runtime unavailable")?=None;
    }

    // Profile visibility is transient. It must never write the user's manual
    // preference, including when leaving a game that originally showed it.
    widget_auto_set(app.clone(), next.as_ref().is_some_and(|profile| profile.widget)).await?;
    let mut next_active = None;
    if let Some(profile) = &next {
        let pids=matching_game_pids(profile,&running);
        let previous_overlay=crosshair_overlay_is_enabled(app.clone());
        let power_snapshot=if profile.performance{Some(crate::session::current_power())}else{None};
        let previous_power=power_snapshot.as_ref().and_then(|r|r.as_ref().ok().cloned());
        // Persist originals first. A crash at any subsequent await can be
        // repaired during the next setup, before another game is detected.
        crate::session::prepare_settings(&app,previous_power.clone(),profile.capture.is_some(),profile.crosshair&&profile.crosshair_id.is_some())?;
        if let Err(error)=crate::session::begin(&app,profile,pids.clone()){let _=crate::session::restore_settings(&app);return Err(error)}
        if let Some(Err(error))=power_snapshot{crate::session::record_event(&app,"profile_error",&error,None);}
        let capture_pending=if let Some(config)=profile.capture.as_ref(){match apply_game_capture(&app,config,&pids){Ok(())=>false,Err(error)=>{crate::session::record_event(&app,"profile_error",&error,None);true}}}else{false};
        let design=if let Some(id)=profile.crosshair_id.as_ref(){crosshairs_list(app.clone()).unwrap_or_default().into_iter().chain(crosshairs_catalog().unwrap_or_default().into_iter()).find(|d|&d.id==id)}else{None};
        if profile.crosshair_id.is_some()&&design.is_none(){crate::session::record_event(&app,"profile_error","Selected crosshair is unavailable",None);}
        if profile.crosshair&&(profile.crosshair_id.is_none()||design.is_some()) {
            if let Err(error)=crosshair_overlay_set(app.clone(), true, design).await{crate::session::record_event(&app,"profile_error",&error,None);}
        }
        let owns_replay = if profile.replay&&!capture_pending {
            // The capture worker checks ownership under CAPTURE_OPERATION;
            // the IPC executor never waits on a long-lived capture mutex.
            match clips_replay_start_automatic(app.clone()).await{Ok(owned)=>owned,Err(error)=>{crate::session::record_event(&app,"capture_error",&error,None);false}}
        } else {
            false
        };
        if previous_power.is_some(){if let Err(error)=crate::session::performance_power(){crate::session::record_event(&app,"profile_error",&error,None);}}
        if profile.monitor_fps{if let Err(error)=start_fps(&app.state::<FpsRuntime>()){crate::session::provider_error(Some(error));}}
        next_active = Some(ActiveGame {
            game: profile.game.clone(),
            title: profile.title.clone(),
            owns_replay,
            previous_power,
            fingerprint:fingerprint.clone().unwrap_or_default(),
            pids,
            previous_overlay,
            capture_pending,
        });
    }
    *runtime.active.lock().map_err(|_| "Game runtime unavailable")? = next_active;
    if !next.as_ref().is_some_and(|p|p.monitor_fps)&&!fps_overlay_is_enabled(app.clone()){stop_fps(&app.state::<FpsRuntime>());}
    let _=app.emit("slipi-sessions-changed",());
    Ok(ActiveGameView {
        game: next.as_ref().map(|profile| profile.game.clone()),
        title: next.as_ref().map(|profile| profile.title.clone()),
    })
}

fn crosshairs_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(data_dir(app)?.join("crosshairs.json"))
}

#[tauri::command]
pub fn crosshairs_list(app: AppHandle) -> Result<Vec<CrosshairDesign>, String> {
    let path = crosshairs_path(&app)?;
    let mut designs: Vec<CrosshairDesign> = if path.exists() {
        read_json(&path)?
    } else {
        Vec::new()
    };
    let marker = data_dir(&app)?.join("crosshairs-legacy-imported");
    if !marker.exists() {
        if let Some(local) = local_app_data() {
            let root = PathBuf::from(local).join("SLIPI CONTROL");
            let library = root.join("crosshair-library.json");
            if library.is_file() {
                let source: serde_json::Value = read_json(&library)?;
                if let Some(items) = source
                    .get("Items")
                    .or_else(|| source.get("items"))
                    .and_then(serde_json::Value::as_array)
                {
                    for design in items.iter().filter_map(legacy_crosshair) {
                        if !designs.iter().any(|existing| existing.id == design.id) {
                            designs.push(design);
                        }
                    }
                }
            }
            let simple = root.join("crosshairs.json");
            if simple.is_file() {
                let source: serde_json::Value = read_json(&simple)?;
                if let Some(items) = source.as_array() {
                    for design in items.iter().filter_map(legacy_crosshair) {
                        if !designs.iter().any(|existing| existing.id == design.id) {
                            designs.push(design);
                        }
                    }
                }
            }
        }
        fs::write(&marker, "done").map_err(|e| e.to_string())?;
    }
    if designs.is_empty() {
        designs.push(CrosshairDesign {
            id: "slipi-default".into(),
            name: "SLIPI default".into(),
            category: "Cross".into(),
            favorite: false,
            built_in: false,
            legacy: None,
            kind: "cross".into(),
            color: "#a979ff".into(),
            size: 15,
            thickness: 2,
            gap: 3,
            dot: true,
            pixels: Vec::new(),
        });
    }
    write_json(&path, &designs)?;
    Ok(designs)
}

fn legacy_crosshair(value: &serde_json::Value) -> Option<CrosshairDesign> {
    let get = |names: &[&str]| {
        names.iter().find_map(|name| {
            value
                .as_object()?
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value)
        })
    };
    let text = |names: &[&str], fallback: &str| {
        get(names)
            .and_then(serde_json::Value::as_str)
            .unwrap_or(fallback)
            .to_owned()
    };
    let number = |value: &serde_json::Value, names: &[&str], fallback: f64| {
        names
            .iter()
            .find_map(|name| {
                value
                    .as_object()?
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(name))
                    .and_then(|(_, item)| item.as_f64())
            })
            .unwrap_or(fallback)
    };
    let layers = get(&["Layers", "layers"])
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    let first = layers.first();
    let layer_num = |names: &[&str], fallback: f64| {
        first
            .map(|layer| number(layer, names, fallback))
            .unwrap_or(fallback)
    };
    let kind = first
        .and_then(|layer| {
            layer
                .as_object()?
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case("Type"))
                .and_then(|(_, value)| value.as_str().or_else(|| value.as_u64().map(|_| "")))
        })
        .unwrap_or("");
    let id = text(&["Id", "id"], "");
    let id = if id.is_empty() {
        format!(
            "legacy-{}",
            text(&["Name", "name"], "crosshair")
                .to_lowercase()
                .replace(' ', "-")
        )
    } else {
        id
    };
    let color = first
        .and_then(|layer| {
            layer
                .as_object()?
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case("FillColor"))
                .and_then(|(_, value)| value.as_str())
        })
        .unwrap_or("#FFFFFF")
        .to_owned();
    Some(CrosshairDesign {
        id,
        name: text(&["Name", "name"], "Imported crosshair"),
        category: text(&["Category", "category"], "Cross"),
        favorite: get(&["Favorite", "favorite"])
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        built_in: false,
        legacy: Some(value.clone()),
        kind: match kind.to_ascii_lowercase().as_str() {
            "circle" => "circle",
            "dot" => "dot",
            "square" => "square",
            "triangle" => "triangle",
            "brackets" => "brackets",
            "chevron" => "chevron",
            "arrows" => "arrows",
            _ => "cross",
        }
        .into(),
        color,
        size: (layer_num(&["Length", "Radius", "Size"], 8.0) * 2.0)
            .round()
            .clamp(7.0, 51.0) as u8,
        thickness: layer_num(&["Thickness"], 2.0).round().clamp(1.0, 6.0) as u8,
        gap: layer_num(&["Gap"], 3.0).round().clamp(0.0, 12.0) as u8,
        dot: kind.eq_ignore_ascii_case("Dot")
            || layers.iter().any(|layer| {
                layer
                    .get("Type")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|name| name.eq_ignore_ascii_case("Dot"))
            }),
        pixels: Vec::new(),
    })
}

#[derive(Deserialize)]
struct CrosshairCatalogRow {
    category: String,
    name: String,
    spec: String,
}

#[tauri::command]
pub fn crosshairs_catalog() -> Result<Vec<CrosshairDesign>, String> {
    let rows: Vec<CrosshairCatalogRow> =
        serde_json::from_str(include_str!("../crosshair-catalog.json"))
            .map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let first = row.spec.split(';').next().unwrap_or_default();
            let tokens: Vec<_> = first.split_whitespace().collect();
            let code = tokens.first().copied().unwrap_or("+");
            let numbers: Vec<f64> = tokens
                .iter()
                .skip(1)
                .filter_map(|token| token.parse::<f64>().ok())
                .collect();
            let n = |index: usize, fallback: f64| numbers.get(index).copied().unwrap_or(fallback);
            let kind = match code {
                "o" => "circle",
                "d" | "q" | "r" => "dot",
                "sq" => "square",
                "tri" => "triangle",
                "ar" => "arrows",
                "ch" => "chevron",
                "br" | "bs" | "bc" => "brackets",
                "sg" => "segments",
                "ln" => "lines",
                "T" => "t",
                "x" => "diagonal",
                _ => "cross",
            };
            let color = tokens
                .iter()
                .find(|token| token.starts_with('#'))
                .copied()
                .unwrap_or("#FFFFFF")
                .to_owned();
            let (size, thickness, gap, dot) = match code {
                "o" => (n(0, 8.0) * 2.0, n(1, 2.0), 0.0, false),
                "d" | "q" => (n(0, 4.0) * 2.0, n(0, 2.0), 0.0, true),
                "r" => (n(2, 8.0) * 2.0, n(1, 2.0), 0.0, true),
                "sq" | "tri" => (n(0, 8.0) * 2.0, n(1, 2.0), 0.0, false),
                "ar" => (n(1, 8.0) * 2.0, n(2, 2.0), n(3, 4.0), true),
                "ch" => (n(1, 8.0) * 2.0, n(3, 2.0), n(4, 3.0), false),
                "y" | "ln" | "sg" => (n(1, 8.0) * 2.0, n(2, 2.0), n(3, 3.0), false),
                "br" => (n(0, 8.0) * 2.0, n(1, 2.0), 0.0, false),
                "bs" => (n(0, 8.0) * 2.0, n(2, 2.0), n(3, 3.0), false),
                "bc" => (n(0, 8.0) * 2.0, n(2, 2.0), 0.0, false),
                _ => (n(0, 8.0) * 2.0, n(1, 2.0), n(2, 3.0), false),
            };
            CrosshairDesign {
                id: format!("builtin:{}/{}", row.category, row.name),
                name: row.name,
                category: row.category,
                favorite: false,
                built_in: true,
                legacy: Some(serde_json::json!({"spec": row.spec})),
                kind: kind.into(),
                color,
                size: size.round().clamp(7.0, 51.0) as u8,
                thickness: thickness.round().clamp(1.0, 6.0) as u8,
                gap: gap.round().clamp(0.0, 12.0) as u8,
                dot,
                pixels: Vec::new(),
            }
        })
        .collect())
}

#[tauri::command]
pub fn crosshairs_save(
    app: AppHandle,
    design: CrosshairDesign,
) -> Result<Vec<CrosshairDesign>, String> {
    let _guard = DATA_WRITE_LOCK
        .lock()
        .map_err(|_| "Data store unavailable")?;
    if design.id.trim().is_empty() {
        return Err("Crosshair id cannot be empty".into());
    }
    if design.name.trim().is_empty() || design.size == 0 || design.thickness == 0 {
        return Err("Crosshair needs a name, non-zero size and thickness".into());
    }
    if design.pixels.len() > 4096 {
        return Err("A pixel crosshair can contain up to 4096 points".into());
    }
    let path = crosshairs_path(&app)?;
    let mut designs: Vec<CrosshairDesign> = if path.exists() {
        read_json(&path)?
    } else {
        Vec::new()
    };
    if let Some(index) = designs.iter().position(|item| item.id == design.id) {
        designs[index] = design;
    } else {
        designs.push(design);
    }
    write_json(&path, &designs)?;
    Ok(designs)
}

#[tauri::command]
pub fn crosshairs_delete(app: AppHandle, id: String) -> Result<Vec<CrosshairDesign>, String> {
    let _guard = DATA_WRITE_LOCK
        .lock()
        .map_err(|_| "Data store unavailable")?;
    let path = crosshairs_path(&app)?;
    let mut designs: Vec<CrosshairDesign> = if path.exists() {
        read_json(&path)?
    } else {
        Vec::new()
    };
    designs.retain(|item| item.id != id);
    write_json(&path, &designs)?;
    Ok(designs)
}

static CROSSHAIR_ENABLED: AtomicBool = AtomicBool::new(false);
static CROSSHAIR_READY: AtomicBool = AtomicBool::new(false);
static CROSSHAIR_CONFIG_GENERATION: AtomicU64 = AtomicU64::new(0);
static CROSSHAIR_REQUEST_GENERATION: AtomicU64 = AtomicU64::new(0);
static CROSSHAIR_WINDOW_LOCK: Mutex<()> = Mutex::new(());
static CROSSHAIR_LAYOUT: Mutex<CrosshairOverlayViewport> = Mutex::new(CrosshairOverlayViewport { left: -32, top: -32, width: 64, height: 64, enabled: false });

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all="camelCase")]
pub struct CrosshairOverlayViewport { left: i32, top: i32, width: u32, height: u32, enabled: bool }

fn clip_crosshair_view(left:i32,top:i32,width:u32,height:u32,monitor_width:u32,monitor_height:u32)->CrosshairOverlayViewport {
    let min_x=-(i64::from(monitor_width)/2);let min_y=-(i64::from(monitor_height)/2);
    let max_x=min_x+i64::from(monitor_width);let max_y=min_y+i64::from(monitor_height);
    let x=i64::from(left).clamp(min_x,max_x-1);let y=i64::from(top).clamp(min_y,max_y-1);
    let right=(i64::from(left)+i64::from(width)).clamp(x+1,max_x);let bottom=(i64::from(top)+i64::from(height)).clamp(y+1,max_y);
    CrosshairOverlayViewport{left:x as i32,top:y as i32,width:(right-x)as u32,height:(bottom-y)as u32,enabled:CROSSHAIR_ENABLED.load(Ordering::Acquire)}
}
fn place_crosshair(app:&AppHandle,window:&tauri::WebviewWindow,view:CrosshairOverlayViewport)->Result<CrosshairOverlayViewport,String>{
    use tauri::{PhysicalPosition,PhysicalSize};
    let monitor=app.primary_monitor().map_err(|e|e.to_string())?.ok_or("No monitor is available")?;
    let size=monitor.size();let origin=monitor.position();let view=clip_crosshair_view(view.left,view.top,view.width,view.height,size.width.max(1),size.height.max(1));
    let position=PhysicalPosition::new(origin.x+size.width as i32/2+view.left,origin.y+size.height as i32/2+view.top);
    let dimensions=PhysicalSize::new(view.width,view.height);
    if window.is_fullscreen().map_err(|e|e.to_string())?{window.set_fullscreen(false).map_err(|e|e.to_string())?;}
    if window.inner_size().map_err(|e|e.to_string())?!=dimensions{window.set_size(dimensions).map_err(|e|e.to_string())?;}
    if window.outer_position().map_err(|e|e.to_string())?!=position{window.set_position(position).map_err(|e|e.to_string())?;}
    window.set_ignore_cursor_events(true).map_err(|e|e.to_string())?;
    Ok(view)
}
fn publish_crosshair_visibility(app:&AppHandle,window:&tauri::WebviewWindow)->Result<(),String>{
    let enabled=CROSSHAIR_ENABLED.load(Ordering::Acquire)&&CROSSHAIR_READY.load(Ordering::Acquire);
    if enabled{window.set_always_on_top(true).map_err(|e|e.to_string())?;window.show().map_err(|e|e.to_string())?;}else{window.hide().map_err(|e|e.to_string())?;}
    app.emit_to("crosshair-overlay","crosshair-overlay-visible",enabled).map_err(|e|e.to_string())
}
fn watch_crosshair_monitor(app:AppHandle){
    thread::spawn(move||{
        let mut previous=None;
        loop{
            thread::sleep(Duration::from_secs(2));
            if app.get_webview_window("crosshair-overlay").is_none(){break;}
            if !CROSSHAIR_ENABLED.load(Ordering::Acquire){continue;}
            let current=app.primary_monitor().ok().flatten().map(|m|(m.position().x,m.position().y,m.size().width,m.size().height,m.scale_factor().to_bits()));
            if previous.is_some()&&current!=previous{
                // Recompile against the new physical monitor bounds/DPI once;
                // no per-frame IPC, resize calls or topology enumeration.
                let _=app.emit_to("crosshair-overlay","crosshair-overlay-monitor-changed",());
            }
            previous=current;
        }
    });
}

#[tauri::command]
pub async fn crosshair_overlay_configure(app:AppHandle,left:i32,top:i32,width:u32,height:u32,ready:bool,generation:u64,design:CrosshairDesign)->Result<CrosshairOverlayViewport,String>{
    if width==0||height==0||width>2_000_010||height>2_000_010||left.unsigned_abs()>1_000_010||top.unsigned_abs()>1_000_010{return Err("Invalid crosshair viewport".into());}
    CROSSHAIR_CONFIG_GENERATION.fetch_max(generation,Ordering::AcqRel);
    tauri::async_runtime::spawn_blocking(move||{
        let _guard=CROSSHAIR_WINDOW_LOCK.lock().map_err(|_|"Crosshair window state unavailable")?;
        let current=crosshair_active(app.clone())?;
        if CROSSHAIR_CONFIG_GENERATION.load(Ordering::Acquire)!=generation||current.as_ref().and_then(|value|serde_json::to_value(value).ok())!=serde_json::to_value(&design).ok(){return Err("crosshair_view_superseded".into());}
        let window=app.get_webview_window("crosshair-overlay").ok_or("Crosshair window unavailable")?;
        let view=place_crosshair(&app,&window,CrosshairOverlayViewport{left,top,width,height,enabled:false})?;
        *CROSSHAIR_LAYOUT.lock().map_err(|_|"Crosshair layout unavailable")?=view;
        CROSSHAIR_READY.store(ready,Ordering::Release);publish_crosshair_visibility(&app,&window)?;Ok(view)
    }).await.map_err(|e|e.to_string())?
}

#[tauri::command]
pub async fn crosshair_overlay_set(app:AppHandle,enabled:bool,design:Option<CrosshairDesign>)->Result<(),String>{
    let generation=CROSSHAIR_REQUEST_GENERATION.fetch_add(1,Ordering::AcqRel)+1;
    let animation_design=design.clone().or_else(||crosshair_active(app.clone()).ok().flatten());
    CROSSHAIR_ENABLED.store(enabled,Ordering::Release);
    crate::hotkeys::animation_state(enabled,animation_design.as_ref());
    let result=tauri::async_runtime::spawn_blocking(move||{
        let _guard=CROSSHAIR_WINDOW_LOCK.lock().map_err(|_|"Crosshair window state unavailable")?;
        if CROSSHAIR_REQUEST_GENERATION.load(Ordering::Acquire)!=generation{return Ok(());}
        if let Some(design)=design{
            // Serialize edits with viewport publication: a late old bitmap must
            // never acknowledge readiness for a more recently selected design.
            write_json(&data_dir(&app)?.join("active-crosshair.json"),&design)?;
            CROSSHAIR_READY.store(false,Ordering::Release);
            if app.get_webview_window("crosshair-overlay").is_some(){app.emit_to("crosshair-overlay","crosshair-design-changed",design).map_err(|e|e.to_string())?;}
        }
        if let Some(window)=app.get_webview_window("crosshair-overlay"){
            let view=*CROSSHAIR_LAYOUT.lock().map_err(|_|"Crosshair layout unavailable")?;place_crosshair(&app,&window,view)?;
            return publish_crosshair_visibility(&app,&window);
        }
        if !CROSSHAIR_ENABLED.load(Ordering::Acquire){return Ok(());}
        // A fullscreen transparent WebView forces desktop-sized composition on
        // every animated shot. Start tiny/hidden; the renderer supplies the exact
        // physical-pixel damage rectangle after preparing its first bitmap.
        let window=WebviewWindowBuilder::new(&app,"crosshair-overlay",WebviewUrl::App("index.html?overlay=1".into()))
            .data_directory(webview_data_dir(&app)).additional_browser_args(BROWSER_ARGS)
            .title("SLIPI CONTROL Crosshair").decorations(false).transparent(true).shadow(false)
            .always_on_top(true).skip_taskbar(true).focused(false).focusable(false).resizable(false)
            .inner_size(64.0,64.0).visible(false)
            .build().map_err(|e|e.to_string())?;
        window.set_ignore_cursor_events(true).map_err(|e|e.to_string())?;
        watch_crosshair_monitor(app.clone());Ok(())
    }).await.map_err(|e|e.to_string())?;
    if result.is_err(){CROSSHAIR_ENABLED.store(false,Ordering::Release);crate::hotkeys::animation_state(false,None);}
    result
}

#[tauri::command]
pub fn crosshair_active(app:AppHandle)->Result<Option<CrosshairDesign>,String>{
    let path=data_dir(&app)?.join("active-crosshair.json");if path.exists(){read_json(&path).map(Some)}else{Ok(None)}
}
#[tauri::command]
pub fn crosshair_overlay_is_enabled(_app:AppHandle)->bool{CROSSHAIR_ENABLED.load(Ordering::Acquire)}

pub(crate) fn clip_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let legacy = local_app_data()
        .map(PathBuf::from)
        .map(|path| path.join("SLIPI CONTROL"));
    let configured = legacy
        .as_ref()
        .map(|root| root.join("record-folder.txt"))
        .filter(|path| path.is_file())
        .and_then(|path| fs::read_to_string(path).ok())
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let path = if let Some(path) = configured {
        path
    } else {
        if let Some(root) = portable_root() {
            root.join("clips")
        } else {
            app.path()
                .video_dir()
                .unwrap_or(data_dir(app)?)
                .join("SLIPI")
        }
    };
    fs::create_dir_all(&path).map_err(|e| e.to_string())?;
    Ok(path)
}

#[tauri::command]
pub fn clips_settings(app: AppHandle) -> Result<ClipSettings, String> {
    let folder = clip_dir(&app)?;
    let legacy = local_app_data()
        .map(PathBuf::from)
        .map(|path| path.join("SLIPI CONTROL"));
    let read = |name: &str, fallback: u32| {
        legacy
            .as_ref()
            .and_then(|root| fs::read_to_string(root.join(format!("clip-{name}.txt"))).ok())
            .and_then(|value| value.trim().parse::<u32>().ok())
            .unwrap_or(fallback)
    };
    Ok(ClipSettings {
        fps: read("fps", 60).clamp(24, 120),
        bitrate_mbps: read("mbit", 12).clamp(4, 40),
        replay_seconds: read("length", 30).clamp(15, 300),
        folder: folder.to_string_lossy().into_owned(),
    })
}

#[tauri::command]
pub fn clips_settings_save(app: AppHandle, settings: ClipSettings) -> Result<ClipSettings, String> {
    if !settings.folder.trim().is_empty() {
        clips_folder_set(app.clone(), settings.folder.clone())?;
    }
    let root = local_app_data()
        .map(PathBuf::from)
        .ok_or("LOCALAPPDATA is unavailable")?
        .join("SLIPI CONTROL");
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let fps = settings.fps.clamp(24, 120);
    let bitrate = settings.bitrate_mbps.clamp(4, 40);
    let seconds = settings.replay_seconds.clamp(15, 300);
    fs::write(root.join("clip-fps.txt"), fps.to_string()).map_err(|e| e.to_string())?;
    fs::write(root.join("clip-mbit.txt"), bitrate.to_string()).map_err(|e| e.to_string())?;
    fs::write(root.join("clip-length.txt"), seconds.to_string()).map_err(|e| e.to_string())?;
    Ok(ClipSettings {
        fps,
        bitrate_mbps: bitrate,
        replay_seconds: seconds,
        folder: clip_dir(&app)?.to_string_lossy().into_owned(),
    })
}

#[tauri::command]
pub fn clips_folder_set(_app: AppHandle, path: String) -> Result<String, String> {
    let folder = PathBuf::from(path.trim());
    fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let folder = folder.canonicalize().map_err(|error| error.to_string())?;
    let root = local_app_data()
        .map(PathBuf::from)
        .ok_or("LOCALAPPDATA is unavailable")?
        .join("SLIPI CONTROL");
    fs::create_dir_all(&root).map_err(|error| error.to_string())?;
    fs::write(
        root.join("record-folder.txt"),
        folder.to_string_lossy().as_bytes(),
    )
    .map_err(|error| error.to_string())?;
    Ok(folder.to_string_lossy().into_owned())
}

fn dshow_audio_devices(app: &AppHandle) -> Result<Vec<String>, String> {
    let mut command = hidden_command(ffmpeg_path(app)?);
    command.args([
            "-hide_banner",
            "-list_devices",
            "true",
            "-f",
            "dshow",
            "-i",
            "dummy",
        ]);
    let log = data_dir(app)?.join("audio-devices.log");
    // DirectShow deliberately exits with an error after printing the devices.
    let (_, text) = run_media_command(command, &log, Duration::from_secs(8))?;
    let mut devices = Vec::new();
    for line in text
        .lines()
        .filter(|line| line.to_ascii_lowercase().contains("(audio)"))
    {
        if let Some(start) = line.find('"')
            && let Some(end) = line[start + 1..].find('"')
        {
            let name = line[start + 1..start + 1 + end].trim();
            if !name.is_empty()
                && !name.starts_with("@device_")
                && !devices
                    .iter()
                    .any(|old: &String| old.eq_ignore_ascii_case(name))
            {
                devices.push(name.to_owned());
            }
        }
    }
    Ok(devices)
}

#[tauri::command]
pub async fn clips_audio_devices(app: AppHandle) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || dshow_audio_devices(&app)).await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub fn clips_audio_settings() -> ClipAudioSettings {
    ClipAudioSettings {
        system_enabled: legacy_setting("clip-speaker-enabled.txt", "1") != "0",
        microphone_enabled: local_app_data().is_some_and(|local| {
            PathBuf::from(local)
                .join("SLIPI CONTROL")
                .join("mic.txt")
                .is_file()
        }),
        system_device: legacy_setting("clip-speaker.txt", ""),
        microphone_device: legacy_setting("clip-micdevice.txt", ""),
    }
}

#[tauri::command]
pub fn clips_audio_settings_save(settings: ClipAudioSettings) -> Result<ClipAudioSettings, String> {
    let root = local_app_data()
        .map(PathBuf::from)
        .ok_or("LOCALAPPDATA is unavailable")?
        .join("SLIPI CONTROL");
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    fs::write(
        root.join("clip-speaker-enabled.txt"),
        if settings.system_enabled { "1" } else { "0" },
    )
    .map_err(|e| e.to_string())?;
    fs::write(root.join("clip-speaker.txt"), settings.system_device.trim())
        .map_err(|e| e.to_string())?;
    fs::write(
        root.join("clip-micdevice.txt"),
        settings.microphone_device.trim(),
    )
    .map_err(|e| e.to_string())?;
    let mic_path = root.join("mic.txt");
    if settings.microphone_enabled {
        fs::write(mic_path, "1").map_err(|e| e.to_string())?;
    } else if mic_path.exists() {
        fs::remove_file(mic_path).map_err(|e| e.to_string())?;
    }
    Ok(settings)
}

fn selected_audio_inputs(app: &AppHandle) -> Result<Vec<String>, String> {
    let settings = clips_audio_settings();
    if !settings.microphone_enabled { return Ok(Vec::new()); }
    let devices = dshow_audio_devices(app)?;
    let find = |saved: &str, terms: &[&str]| -> Option<String> {
        if !saved.trim().is_empty() {
            return devices.iter().find(|name| {
                name.eq_ignore_ascii_case(saved)
                    || name
                        .to_ascii_lowercase()
                        .contains(&saved.to_ascii_lowercase())
            }).cloned();
        }
        devices
            .iter()
            .find(|name| {
                terms
                    .iter()
                    .any(|term| name.to_ascii_lowercase().contains(term))
            })
            .cloned()
            .or_else(|| if saved.trim().is_empty() { devices.first().cloned() } else { None })
    };
    let mut selected = Vec::new();
    if settings.microphone_enabled
        && let Some(device) = find(
            &settings.microphone_device,
            &["microphone", "mic array", "microphone array", "микрофон"],
        )
        && !selected.contains(&device)
    {
        selected.push(device);
    }
    if selected.is_empty() { return Err("MICROPHONE_UNAVAILABLE".into()); }
    Ok(selected)
}

fn system_loopback_enabled() -> bool {
    clips_audio_settings().system_enabled
}

#[tauri::command]
pub fn clips_capture_settings(app: AppHandle) -> Result<ClipCaptureSettings, String> {
    let file = data_dir(&app)?.join("capture-source.json");
    if file.is_file() { read_json(&file) } else { Ok(ClipCaptureSettings::default()) }
}

#[tauri::command]
pub fn clips_capture_settings_save(app: AppHandle, settings: ClipCaptureSettings) -> Result<ClipCaptureSettings, String> {
    let sources = clips_capture_sources(app.clone())?;
    if !sources.iter().any(|source| source.id == settings.source_id) && region_source(&settings.source_id, &sources).is_none() {
        return Err("CAPTURE_SOURCE_UNAVAILABLE".into());
    }
    write_json(&data_dir(&app)?.join("capture-source.json"), &settings)?;
    Ok(settings)
}

#[tauri::command]
pub fn clips_capture_sources(app: AppHandle) -> Result<Vec<ClipCaptureSource>, String> {
    use windows::{core::BOOL, Win32::{Foundation::{HWND, LPARAM}, UI::WindowsAndMessaging::{EnumWindows, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible}}};
    let primary = app.primary_monitor().map_err(|error| error.to_string())?;
    let monitors = app.available_monitors().map_err(|error| error.to_string())?;
    let mut sources = Vec::new();
    for (index, monitor) in monitors.iter().enumerate() {
        let position = monitor.position(); let size = monitor.size();
        let is_primary = primary.as_ref().is_some_and(|item| item.position() == position);
        sources.push(ClipCaptureSource {
            id: if is_primary { "screen:primary".into() } else { format!("screen:{},{}", position.x, position.y) },
            title: monitor.name().cloned().unwrap_or_else(|| format!("Display {}", index + 1)),
            kind: "screen".into(), x: position.x, y: position.y, width: size.width as i32, height: size.height as i32,
        });
    }
    unsafe extern "system" fn visit(hwnd: HWND, parameter: LPARAM) -> BOOL {
        // EnumWindows invokes this synchronously while the vector remains alive.
        let sources = unsafe { &mut *(parameter.0 as *mut Vec<ClipCaptureSource>) };
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() || unsafe { IsIconic(hwnd) }.as_bool() { return BOOL(1); }
        let mut process = 0; unsafe { GetWindowThreadProcessId(hwnd, Some(&mut process)); }
        if process == std::process::id() { return BOOL(1); }
        let mut title = [0u16; 512]; let length = unsafe { GetWindowTextW(hwnd, &mut title) };
        let mut rectangle = Default::default();
        if length <= 0 || unsafe { GetWindowRect(hwnd, &mut rectangle) }.is_err() { return BOOL(1); }
        let width = rectangle.right - rectangle.left; let height = rectangle.bottom - rectangle.top;
        if width < 64 || height < 64 { return BOOL(1); }
        let title = String::from_utf16_lossy(&title[..length as usize]);
        // Also exclude another running installation's control window.
        if title.trim().to_ascii_uppercase().starts_with("SLIPI CONTROL") { return BOOL(1); }
        sources.push(ClipCaptureSource { id: format!("window:{:x}", hwnd.0 as usize), title, kind: "window".into(), x: rectangle.left, y: rectangle.top, width, height });
        BOOL(1)
    }
    unsafe { EnumWindows(Some(visit), LPARAM(&mut sources as *mut _ as isize)) }.map_err(|error| error.to_string())?;
    Ok(sources)
}

fn selected_capture_source(app: &AppHandle) -> Result<ClipCaptureSource, String> {
    let id = clips_capture_settings(app.clone())?.source_id;
    let sources = clips_capture_sources(app.clone())?;
    region_source(&id, &sources).or_else(|| sources.into_iter().find(|source| source.id == id)).ok_or_else(|| "CAPTURE_SOURCE_UNAVAILABLE".into())
}

fn region_source(id: &str, sources: &[ClipCaptureSource]) -> Option<ClipCaptureSource> {
    let values = id.strip_prefix("region:")?.split(',').map(str::parse::<i32>).collect::<Result<Vec<_>, _>>().ok()?;
    let [x, y, width, height] = values.as_slice() else { return None; };
    if *width < 64 || *height < 64 || *width > 16384 || *height > 16384 { return None; }
    let right = x.checked_add(*width)?; let bottom = y.checked_add(*height)?;
    if !sources.iter().any(|screen| screen.kind == "screen" && *x >= screen.x && *y >= screen.y && right <= screen.x.saturating_add(screen.width) && bottom <= screen.y.saturating_add(screen.height)) { return None; }
    Some(ClipCaptureSource { id: id.into(), title: "Region".into(), kind: "region".into(), x: *x, y: *y, width: *width, height: *height })
}

#[derive(Clone, Copy)]
enum CaptureStartOrigin { Explicit, Automatic }

fn capture_should_minimize(origin: CaptureStartOrigin, source_kind: &str, preference: bool) -> bool {
    matches!(origin, CaptureStartOrigin::Explicit) && matches!(source_kind, "screen" | "region") && preference
}

fn minimize_recording_window(app: &AppHandle, source: &ClipCaptureSource, origin: CaptureStartOrigin) -> Result<bool, String> {
    // Automatic background capture must never change the main window, even
    // when the user opted to minimize for an explicit recording/replay start.
    if !matches!(origin, CaptureStartOrigin::Explicit) { return Ok(false); }
    if !capture_should_minimize(origin, &source.kind, clips_capture_settings(app.clone())?.minimize_on_record) { return Ok(false); }
    if let Some(window) = app.get_webview_window("main") {
        if window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(true) {
            window.minimize().map_err(|error| error.to_string())?;
            // Let DWM present the game/desktop before gdigrab opens its source.
            thread::sleep(Duration::from_millis(180));
            return Ok(true);
        }
    }
    Ok(false)
}

fn restore_recording_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") { let _ = window.unminimize(); let _ = window.show(); }
}

pub(crate) fn ffmpeg_path(app: &AppHandle) -> Result<PathBuf, String> {
    let sibling = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .with_file_name("ffmpeg.exe");
    if sibling.is_file() {
        return Ok(sibling);
    }
    if let Some(local) = local_app_data() {
        let legacy = PathBuf::from(local)
            .join("SLIPI CONTROL")
            .join("ffmpeg.exe");
        if legacy.is_file() {
            return Ok(legacy);
        }
    }
    let output = hidden_command("where.exe")
        .arg("ffmpeg.exe")
        .output()
        .map_err(|_| "FFmpeg is missing. Install FFmpeg and add ffmpeg.exe to PATH, or place it beside SLIPI CONTROL.".to_string())?;
    let found = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| "FFmpeg is missing. Install FFmpeg and add ffmpeg.exe to PATH, or place it beside SLIPI CONTROL.".to_string())?;
    let _ = app;
    Ok(found)
}

#[derive(Deserialize)]
struct FfmpegRelease {
    assets: Vec<FfmpegAsset>,
}

#[derive(Deserialize)]
struct FfmpegAsset {
    name: String,
    browser_download_url: String,
    digest: Option<String>,
}

async fn ensure_ffmpeg(app: &AppHandle) -> Result<PathBuf, String> {
    if let Ok(path) = ffmpeg_path(app) {
        return Ok(path);
    }
    let root = local_app_data()
        .map(PathBuf::from)
        .ok_or("LOCALAPPDATA is unavailable")?
        .join("SLIPI CONTROL");
    tauri::async_runtime::spawn_blocking(move || download_ffmpeg(&root))
        .await
        .map_err(|error| format!("FFmpeg download task failed: {error}"))?
}

fn download_ffmpeg(root: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(root).map_err(|error| error.to_string())?;
    let id = std::process::id();
    let archive_path = root.join(format!("ffmpeg-{id}.download.zip"));
    let unpacked_path = root.join(format!("ffmpeg-{id}.download.exe"));
    let final_path = root.join("ffmpeg.exe");
    let result = (|| {
        let metadata = hidden_command("curl.exe")
            .args([
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--max-time",
                "45",
                "https://api.github.com/repos/BtbN/FFmpeg-Builds/releases/tags/latest",
            ])
            .output()
            .map_err(|error| format!("Windows curl.exe is unavailable: {error}"))?;
        if !metadata.status.success() {
            return Err(format!(
                "Could not read the FFmpeg release page: {}",
                String::from_utf8_lossy(&metadata.stderr).trim()
            ));
        }
        let release: FfmpegRelease = serde_json::from_slice(&metadata.stdout)
            .map_err(|error| format!("Could not read FFmpeg release metadata: {error}"))?;
        let asset = release
            .assets
            .into_iter()
            .find(|asset| asset.name == "ffmpeg-master-latest-win64-gpl.zip")
            .ok_or("The latest FFmpeg release does not contain its Windows x64 build")?;
        let download = hidden_command("curl.exe")
            .args([
                "--fail",
                "--location",
                "--retry",
                "3",
                "--connect-timeout",
                "30",
                "--output",
            ])
            .arg(&archive_path)
            .arg(&asset.browser_download_url)
            .status()
            .map_err(|error| format!("Could not start FFmpeg download: {error}"))?;
        if !download.success() {
            return Err(
                "FFmpeg download failed. Check your internet connection and try again.".into(),
            );
        }
        if let Some(expected) = asset
            .digest
            .as_deref()
            .and_then(|digest| digest.strip_prefix("sha256:"))
        {
            let check = hidden_command("certutil.exe")
                .args(["-hashfile"])
                .arg(&archive_path)
                .arg("SHA256")
                .output()
                .map_err(|error| format!("Could not verify the FFmpeg download: {error}"))?;
            let actual = String::from_utf8_lossy(&check.stdout)
                .lines()
                .map(|line| {
                    line.chars()
                        .filter(|ch| ch.is_ascii_hexdigit())
                        .collect::<String>()
                })
                .find(|line| line.len() == 64)
                .ok_or("Windows could not read the FFmpeg download checksum")?;
            if !actual.eq_ignore_ascii_case(expected) {
                return Err("FFmpeg download checksum did not match the GitHub release".into());
            }
        }
        let archive = fs::File::open(&archive_path).map_err(|error| error.to_string())?;
        let mut archive = zip::ZipArchive::new(archive)
            .map_err(|error| format!("Could not open the FFmpeg archive: {error}"))?;
        let entry_name = archive
            .file_names()
            .filter_map(Result::ok)
            .find(|name| name.ends_with("/bin/ffmpeg.exe"))
            .map(|name| name.into_owned())
            .ok_or("The FFmpeg archive does not contain bin/ffmpeg.exe")?;
        let mut entry = archive
            .by_name(&entry_name)
            .map_err(|error| format!("Could not extract FFmpeg: {error}"))?;
        let mut executable = fs::File::create(&unpacked_path).map_err(|error| error.to_string())?;
        std::io::copy(&mut entry, &mut executable).map_err(|error| error.to_string())?;
        drop(executable);
        fs::rename(&unpacked_path, &final_path).map_err(|error| error.to_string())?;
        Ok(final_path.clone())
    })();
    let _ = fs::remove_file(&archive_path);
    if result.is_err() {
        let _ = fs::remove_file(&unpacked_path);
    }
    result
}

#[tauri::command]
pub fn clips_ffmpeg_available(app: AppHandle) -> bool {
    ffmpeg_path(&app).is_ok()
}

#[tauri::command]
pub async fn clips_ensure_ffmpeg(app: AppHandle) -> Result<String, String> {
    ensure_ffmpeg(&app)
        .await
        .map(|path| path.to_string_lossy().into_owned())
}

#[tauri::command]
pub fn clips_list(app: AppHandle) -> Result<Vec<ClipItem>, String> {
    Ok(read_clip_library(&clip_dir(&app)?, 8, "", "newest")?.items)
}

fn media_type(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() { "mp4" | "mkv" | "webm" | "mov" => Some("video"), "png" | "jpg" | "jpeg" | "webp" | "bmp" => Some("photo"), _ => None }
}

fn read_clip_library(folder: &Path, limit: usize, query: &str, sort: &str) -> Result<ClipLibrary, String> {
    let mut result = ClipLibrary { items: Vec::with_capacity(limit), total: 0, matched: 0 };
    let query = query.to_lowercase();
    for entry in fs::read_dir(folder).map_err(|error| error.to_string())? {
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) { continue; }
        let path = entry.path(); let Some(kind) = media_type(&path) else { continue };
        let Ok(metadata) = entry.metadata() else { continue };
        if metadata.len() == 0 { continue; }
        result.total += 1;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.to_lowercase().contains(&query) { continue; }
        result.matched += 1;
        let item = ClipItem { name, path: path.to_string_lossy().into_owned(), bytes: metadata.len(), modified_unix: metadata.modified().unwrap_or(UNIX_EPOCH).duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(), media_type: kind.into() };
        // Keep only the requested page in memory, even in a folder with thousands of recordings.
        let index = result.items.iter().position(|old| match sort {
            "name" => (item.name.to_lowercase(), &item.path) < (old.name.to_lowercase(), &old.path),
            "size" => (item.bytes, item.modified_unix, &item.path) > (old.bytes, old.modified_unix, &old.path),
            _ => (item.modified_unix, &item.path) > (old.modified_unix, &old.path),
        }).unwrap_or(result.items.len());
        if index < limit { result.items.insert(index, item); result.items.truncate(limit); }
    }
    Ok(result)
}

#[tauri::command]
pub async fn clips_library(app: AppHandle, limit: Option<u32>, query: Option<String>, sort: Option<String>) -> Result<ClipLibrary, String> {
    let limit = if limit == Some(4) { 4 } else { 8 };
    tauri::async_runtime::spawn_blocking(move || read_clip_library(&clip_dir(&app)?, limit, query.as_deref().unwrap_or(""), sort.as_deref().unwrap_or("newest"))).await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn clips_recent(app: AppHandle, limit: Option<u32>) -> Result<Vec<ClipItem>, String> {
    let limit = limit.unwrap_or(1).clamp(1, 8) as usize;
    tauri::async_runtime::spawn_blocking(move || Ok(read_clip_library(&clip_dir(&app)?, limit, "", "newest")?.items)).await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn clips_start(
    app: AppHandle,
    state: State<'_, RecorderState>,
    replay: State<'_, ReplayState>,
    fps: Option<u32>,
    bitrate_mbps: Option<u32>,
) -> Result<String, String> {
    let _ = (&state, &replay);
    tauri::async_runtime::spawn_blocking(move || clips_start_inner(&app, fps, bitrate_mbps)).await.map_err(|error| error.to_string())?
}

fn clips_start_inner(app: &AppHandle, fps: Option<u32>, bitrate_mbps: Option<u32>) -> Result<String, String> {
    let _operation = CAPTURE_OPERATION.lock().map_err(|_| "Recorder state unavailable")?;
    let state = app.state::<RecorderState>(); let replay = app.state::<ReplayState>();
    let ffmpeg = ffmpeg_path(&app)?;
    {
        let mut active_replay = replay.0.lock().map_err(|_| "Replay state unavailable")?;
        if active_replay
            .as_mut()
            .is_some_and(|session| session.capture.child.try_wait().ok().flatten().is_some())
        {
            active_replay.take();
        }
        if active_replay.is_some() {
            return Err("Stop the replay buffer before starting a full recording".into());
        }
    }
    let mut active = state.0.lock().map_err(|_| "Recorder state unavailable")?;
    if active
        .as_mut()
        .is_some_and(|capture| capture.child.try_wait().ok().flatten().is_some())
    {
        active.take();
    }
    if active.is_some() {
        return Err("A recording is already in progress".into());
    }
    let folder = clip_dir(&app)?;
    let file = folder.join(format!("SLIPI_{}.mp4", chrono_stamp()));
    let rate = fps.unwrap_or(60).clamp(24, 120).to_string();
    let bitrate = format!("{}M", bitrate_mbps.unwrap_or(12).clamp(4, 40));
    let audio_inputs = selected_audio_inputs(&app)?;
    let source = selected_capture_source(app)?;
    let minimized = minimize_recording_window(app, &source, CaptureStartOrigin::Explicit)?;
    let capture = spawn_capture(
        ffmpeg,
        &audio_inputs,
        system_loopback_enabled(),
        &rate,
        &bitrate,
        &file,
        false,
        None,
        None,
        Some(&source),
    )
    .map_err(|e| { if minimized { restore_recording_window(app); } format!("Could not start recording: {e}") })?;
    let mut capture = capture;
    capture.event_app = Some(app.clone());
    if minimized { capture.restore_main = Some(app.clone()); }
    *active = Some(capture);
    crate::session::record_event(app, "record-start", &source.title, None);
    let _ = app.emit("slipi-clips-changed", ());
    Ok(file.to_string_lossy().into_owned())
}

fn replay_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let path = local_app_data()
        .map(PathBuf::from)
        .map(|root| root.join("SLIPI CONTROL").join("replay"))
        .unwrap_or(data_dir(app)?.join("replay"));
    fs::create_dir_all(&path).map_err(|e| e.to_string())?;
    Ok(path)
}

fn clear_replay_segments(directory: &Path) -> Result<(), String> {
    for entry in fs::read_dir(directory).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let is_segment = path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("segment-"))
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"));
        if is_segment {
            fs::remove_file(path).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn replay_next_segment_number(directory: &Path, slots: u32) -> u32 {
    let newest = fs::read_dir(directory)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            if !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"))
            {
                return None;
            }
            let stem = path.file_stem()?.to_string_lossy();
            let index = stem.strip_prefix("segment-")?.parse::<u32>().ok()?;
            Some((
                index,
                fs::metadata(path)
                    .and_then(|meta| meta.modified())
                    .unwrap_or(UNIX_EPOCH),
            ))
        })
        .max_by_key(|(_, modified)| *modified)
        .map(|(index, _)| index);
    newest.map_or(0, |index| (index + 1) % slots.max(1))
}

fn start_replay_child(
    app: &AppHandle,
    directory: &Path,
    seconds: u32,
    fps: u32,
    bitrate_mbps: u32,
) -> Result<CaptureSession, String> {
    let ffmpeg = ffmpeg_path(app)?;
    let slots = (seconds.div_ceil(5) + 2).clamp(5, 62).to_string();
    let start_number =
        replay_next_segment_number(directory, slots.parse().unwrap_or(8)).to_string();
    let file = directory.join("segment-%03d.mp4");
    let audio_inputs = selected_audio_inputs(app)?;
    let source = selected_capture_source(app)?;
    spawn_capture(
        ffmpeg,
        &audio_inputs,
        system_loopback_enabled(),
        &fps.to_string(),
        &format!("{bitrate_mbps}M"),
        &file,
        true,
        Some(&slots),
        Some(&start_number),
        Some(&source),
    )
}

#[allow(clippy::too_many_arguments)]
fn spawn_capture(
    ffmpeg: PathBuf,
    audio_inputs: &[String],
    loopback: bool,
    fps: &str,
    bitrate: &str,
    output: &Path,
    segmented: bool,
    segment_slots: Option<&str>,
    segment_start: Option<&str>,
    source: Option<&ClipCaptureSource>,
) -> Result<CaptureSession, String> {
    let backend = capture_video_backend(&ffmpeg)?;
    let error_log = output.with_extension("ffmpeg.log");
    // Keep an MP4 that is still being muxed out of the visible library. The
    // original frames become visible atomically after FFmpeg closes the file.
    let pending = (!segmented).then(|| output.with_extension("mp4.recording"));
    let stderr = fs::File::create(&error_log)
        .map_err(|error| format!("Cannot create recorder log: {error}"))?;
    let mut child = capture_command_backend(
        ffmpeg,
        audio_inputs,
        loopback,
        fps,
        bitrate,
        pending.as_deref().unwrap_or(output),
        segmented,
        segment_slots,
        segment_start,
        source,
        backend,
    )
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::from(stderr))
    .spawn()
    .map_err(|e| e.to_string())?;
    let (first_sender, first_receiver) = std::sync::mpsc::sync_channel(1);
    let progress = match child.stdout.take() {
        Some(progress) => progress,
        None => { let _ = child.kill(); let _ = child.wait(); return Err("RECORDER_PROGRESS_UNAVAILABLE".into()); }
    };
    let progress_thread = thread::spawn(move || {
        let mut sender = Some(first_sender);
        for line in BufReader::new(progress).lines().map_while(Result::ok) {
            if line.strip_prefix("frame=").and_then(|value| value.trim().parse::<u64>().ok()).is_some_and(|frames| frames > 0) {
                if let Some(sender) = sender.take() { let _ = sender.send(()); }
            }
        }
    });
    let (loopback_stop, loopback_thread) = if loopback {
        let stdin = match child.stdin.take() {
            Some(stdin) => stdin,
            None => {
                let _ = child.kill(); let _ = child.wait(); let _ = progress_thread.join();
                return Err("FFmpeg stdin was unavailable for system audio".into());
            }
        };
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let (ready_sender, ready_receiver) = std::sync::mpsc::sync_channel(1);
        let worker = match thread::Builder::new()
            .name("slipi-wasapi-loopback".into())
            .spawn(move || wasapi_loopback(thread_stop, stdin, ready_sender)) {
                Ok(worker) => worker,
                Err(error) => {
                    let _ = child.kill(); let _ = child.wait(); let _ = progress_thread.join();
                    if let Some(path) = &pending { let _ = fs::remove_file(path); }
                    return Err(format!("Could not start WASAPI loopback capture: {error}"));
                }
            };
        match ready_receiver.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                stop.store(true, Ordering::Relaxed);
                let _ = child.kill();
                let _ = child.wait();
                let _ = worker.join();
                let _ = progress_thread.join();
                if let Some(path) = &pending { let _ = fs::remove_file(path); }
                return Err(error);
            }
            Err(error) => {
                stop.store(true, Ordering::Relaxed);
                let _ = child.kill();
                let _ = child.wait();
                let _ = worker.join();
                let _ = progress_thread.join();
                if let Some(path) = &pending { let _ = fs::remove_file(path); }
                return Err(format!("WASAPI did not start: {error}"));
            }
        }
        (Some(stop), Some(worker))
    } else {
        (None, None)
    };
    let startup = Instant::now() + Duration::from_secs(12);
    loop {
        if first_receiver.recv_timeout(Duration::from_millis(50)).is_ok() { break; }
        let status = match child.try_wait() {
            Ok(status) => status,
            Err(error) => {
                if let Some(stop) = &loopback_stop { stop.store(true, Ordering::Relaxed); }
                let _ = child.kill(); let _ = child.wait();
                if let Some(worker) = loopback_thread { let _ = worker.join(); }
                let _ = progress_thread.join();
                if let Some(path) = &pending { let _ = fs::remove_file(path); }
                return Err(error.to_string());
            }
        };
        if status.is_none() && Instant::now() < startup { continue; }
        if let Some(stop) = &loopback_stop {
            stop.store(true, Ordering::Relaxed);
        }
        let _ = child.kill(); let _ = child.wait();
        if let Some(worker) = loopback_thread { let _ = worker.join(); }
        let _ = progress_thread.join();
        if let Some(path) = &pending { let _ = fs::remove_file(path); }
        return Err(format!(
            "Screen capture did not produce its first frame ({status:?}): {}",
            capture_error(&error_log)
        ));
    }
    Ok(CaptureSession {
        error_log,
        child,
        loopback_stop,
        loopback_thread,
        progress_thread: Some(progress_thread),
        restore_main: None,
        finalize_path: pending.map(|path| (path, output.to_path_buf())),
        event_app: None,
        stopped: false,
    })
}

fn wasapi_loopback(
    stop: Arc<AtomicBool>,
    mut sink: std::process::ChildStdin,
    ready: std::sync::mpsc::SyncSender<Result<(), String>>,
) -> Result<(), String> {
    let result = wasapi_loopback_inner(stop, &mut sink, &ready);
    if let Err(error) = &result {
        let _ = ready.send(Err(error.clone()));
    }
    result
}

fn wasapi_loopback_inner(
    stop: Arc<AtomicBool>,
    sink: &mut std::process::ChildStdin,
    ready: &std::sync::mpsc::SyncSender<Result<(), String>>,
) -> Result<(), String> {
    let _com = ComMta::initialize()?;
    let mut audio_client = AudioClient::new_default_device_client(Direction::Render)
        .join()
        .map_err(|e| format!("No default Windows audio output: {e}"))?;
    let format = WaveFormat::new(32, 32, SampleType::Float, 48_000, 2, None);
    let (_, minimum_period) = audio_client
        .get_device_period()
        .map_err(|e| e.to_string())?;
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: minimum_period,
    };
    // A render endpoint is initialized as a shared capture stream to read the system mix.
    audio_client
        .initialize_client(&format, Direction::Capture, mode, None)
        .map_err(|e| format!("Could not open WASAPI loopback: {e}"))?;
    let event = audio_client
        .set_get_eventhandle()
        .map_err(|e| e.to_string())?;
    let capture = audio_client
        .get_audiocaptureclient()
        .map_err(|e| e.to_string())?;
    audio_client.start_stream().map_err(|e| e.to_string())?;
    let _ = ready.send(Ok(()));
    let mut samples = VecDeque::with_capacity(64 * 1024);
    let started = Instant::now();
    let mut clock = LoopbackClock::default();
    let silence = [0_u8; 4800 * 2 * 4];
    let result = loop {
        if stop.load(Ordering::Relaxed) {
            let remaining = clock.idle_frames(started.elapsed(), 0);
            write_loopback_silence(sink, remaining, &silence)?;
            break Ok(());
        }
        // Drain all queued packets before waiting. Reading only one packet per
        // event can leave a backlog after a scheduler stall.
        while capture.get_next_packet_size().map_err(|e| e.to_string())?.unwrap_or(0) > 0 {
            let info = capture.read_from_device_to_deque(&mut samples).map_err(|e| e.to_string())?;
            let frames = (samples.len() / 8) as u64;
            let (padding, skipped) = clock.packet(info.index, frames, started.elapsed());
            write_loopback_silence(sink, padding, &silence)?;
            samples.drain(..(skipped as usize * 8));
            let (first, second) = samples.as_slices();
            sink.write_all(first).and_then(|_| sink.write_all(second))
                .map_err(|e| format!("FFmpeg audio pipe closed: {e}"))?;
            samples.clear();
        }
        // Fill only the missing part of the clock, with a 100 ms grace period
        // for late packets. A timeout is not an extra 100 ms of audio: writing
        // it unconditionally used to extend the stream on silent transitions.
        let missing = clock.idle_frames(started.elapsed(), 4800);
        write_loopback_silence(sink, missing, &silence)?;
        let _ = event.wait_for_event(30);
    };
    let _ = audio_client.stop_stream();
    result
}

#[derive(Default)]
struct LoopbackClock { sent: u64, origin: Option<(u64, u64)> }
impl LoopbackClock {
    fn elapsed_frames(elapsed: Duration) -> u64 { (elapsed.as_nanos() * 48_000 / 1_000_000_000).min(u64::MAX as u128) as u64 }
    fn packet(&mut self, index: u64, frames: u64, elapsed: Duration) -> (u64, u64) {
        let (origin_index, origin_frame) = *self.origin.get_or_insert_with(|| (index, Self::elapsed_frames(elapsed).saturating_sub(frames)));
        let target = if index >= origin_index { origin_frame.saturating_add(index - origin_index) } else {
            let target = Self::elapsed_frames(elapsed).saturating_sub(frames);
            self.origin = Some((index, target)); target
        };
        let padding = target.saturating_sub(self.sent);
        let skipped = self.sent.saturating_sub(target).min(frames);
        self.sent = self.sent.saturating_add(padding).saturating_add(frames - skipped);
        (padding, skipped)
    }
    fn idle_frames(&mut self, elapsed: Duration, grace: u64) -> u64 {
        let missing = Self::elapsed_frames(elapsed).saturating_sub(grace).saturating_sub(self.sent);
        self.sent += missing; missing
    }
}
fn write_loopback_silence(sink: &mut impl Write, mut frames: u64, silence: &[u8]) -> Result<(), String> {
    while frames > 0 {
        let count = frames.min((silence.len() / 8) as u64);
        sink.write_all(&silence[..count as usize * 8]).map_err(|e| format!("FFmpeg audio pipe closed: {e}"))?;
        frames -= count;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
#[cfg(test)]
fn capture_command(
    ffmpeg: PathBuf,
    audio_inputs: &[String],
    loopback: bool,
    fps: &str,
    bitrate: &str,
    output: &Path,
    segmented: bool,
    segment_slots: Option<&str>,
    segment_start: Option<&str>,
) -> Command {
    capture_command_source(ffmpeg, audio_inputs, loopback, fps, bitrate, output, segmented, segment_slots, segment_start, None)
}

#[allow(clippy::too_many_arguments)]
#[cfg(test)]
fn capture_command_source(
    ffmpeg: PathBuf, audio_inputs: &[String], loopback: bool, fps: &str, bitrate: &str,
    output: &Path, segmented: bool, segment_slots: Option<&str>, segment_start: Option<&str>, source: Option<&ClipCaptureSource>,
) -> Command {
    capture_command_backend(ffmpeg, audio_inputs, loopback, fps, bitrate, output, segmented, segment_slots, segment_start, source, CaptureVideoBackend::Gdi)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CaptureVideoBackend { GraphicsCapture, Gdi }

fn capture_video_backend(ffmpeg: &Path) -> Result<CaptureVideoBackend, String> {
    // A user-supplied older FFmpeg can still record the desktop. The verified
    // current build includes WGC, which also captures GPU-rendered game windows.
    let output = hidden_command(ffmpeg).args(["-hide_banner", "-h", "filter=gfxcapture"])
        .stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
    let available = String::from_utf8_lossy(&output.stdout).contains("Filter gfxcapture");
    Ok(if available { CaptureVideoBackend::GraphicsCapture } else { CaptureVideoBackend::Gdi })
}

#[allow(clippy::too_many_arguments)]
fn capture_command_backend(
    ffmpeg: PathBuf, audio_inputs: &[String], loopback: bool, fps: &str, bitrate: &str,
    output: &Path, segmented: bool, segment_slots: Option<&str>, segment_start: Option<&str>, source: Option<&ClipCaptureSource>, backend: CaptureVideoBackend,
) -> Command {
    let mut command = hidden_command(ffmpeg);
    command.args(["-y", "-hide_banner", "-loglevel", "warning", "-progress", "pipe:1", "-stats_period", "0.1"]);
    // Open video before probing microphone/loopback. Previously audio initialization
    // could consume seconds before gdigrab started, making the beginning disappear.
    // Leave thread_queue_size unset: its input/output scope differs across FFmpeg
    // versions, and an incompatible placement prevents every capture from starting.
    append_capture_video_input(&mut command, fps, source, backend);
    let mut audio_count = 0usize;
    if loopback {
        command.args(["-probesize", "32", "-analyzeduration", "1", "-f", "f32le", "-ar", "48000", "-ac", "2", "-i", "pipe:0"]);
        audio_count += 1;
    }
    for device in audio_inputs {
        command
            .args(["-f", "dshow", "-i"])
            .arg(format!("audio={device}"));
        audio_count += 1;
    }
    command.args(["-map", "0:v:0"]);
    if audio_count == 0 {
        command.arg("-an");
    } else if audio_count == 1 {
        command.args(["-map", "1:a:0", "-af", "asetpts=PTS-STARTPTS,aresample=async=1:first_pts=0", "-c:a", "aac", "-b:a", "160k"]);
    } else {
        let inputs = (1..=audio_count)
            .map(|index| format!("[{index}:a:0]"))
            .collect::<String>();
        let duration = if loopback { "shortest" } else { "longest" };
        let graph = format!(
            "{inputs}amix=inputs={audio_count}:duration={duration}:dropout_transition=2,asetpts=PTS-STARTPTS,aresample=async=1:first_pts=0[aout]"
        );
        command.args([
            "-filter_complex",
            &graph,
            "-map",
            "[aout]",
            "-c:a",
            "aac",
            "-b:a",
            "160k",
        ]);
    }
    if loopback {
        command.arg("-shortest");
    }
    command
        .args(["-c:v", "libx264", "-preset", "veryfast", "-tune", "zerolatency", "-b:v"])
        .arg(bitrate)
        .args([
            "-vf",
            "setpts=PTS-STARTPTS,pad=ceil(iw/2)*2:ceil(ih/2)*2",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ]);
    // Live devices can pause during startup, mode changes or scheduler stalls.
    // MP4's default VFR output preserved multi-second packet gaps (seen in the
    // user's recording), which Windows Media Player could display as black.
    // Duplicate the most recent real frame onto a continuous, seekable timeline.
    command.args(["-fps_mode", "cfr", "-r", fps, "-g"])
        .arg(fps.parse::<u32>().unwrap_or(60).saturating_mul(2).to_string());
    if segmented {
        command.args(["-force_key_frames", "expr:gte(t,n_forced*5)"]);
        command
            .args([
                "-segment_time",
                "5",
                "-reset_timestamps",
                "1",
                "-segment_wrap",
            ])
            .arg(segment_slots.unwrap_or("8"))
            .args(["-segment_start_number"])
            .arg(segment_start.unwrap_or("0"))
            .args(["-segment_format", "mp4", "-f", "segment"]);
    } else {
        command.args(["-f", "mp4"]);
    }
    command.arg(output);
    command
}

fn append_capture_video_input(command: &mut Command, fps: &str, source: Option<&ClipCaptureSource>, backend: CaptureVideoBackend) {
    #[cfg(test)]
    if source.is_some_and(|source| source.id == "test:gapped") {
        command.args(["-f", "lavfi", "-i"])
            .arg(format!("testsrc2=size=64x64:rate={fps}:duration=3,setpts=PTS+if(gte(N\\,15)\\,10/TB\\,0)"));
        return;
    }
    #[cfg(test)]
    if source.is_some_and(|source| source.id == "test:synthetic") {
        command.args(["-re", "-f", "lavfi", "-i"]).arg(format!("testsrc2=size=64x64:rate={fps}"));
        return;
    }
    if backend == CaptureVideoBackend::GraphicsCapture {
        let target = source.filter(|source| source.kind == "window")
            .and_then(|source| source.id.strip_prefix("window:"))
            .and_then(|id| usize::from_str_radix(id, 16).ok())
            .map(|hwnd| format!("hwnd={hwnd}:capture_border=1"))
            .unwrap_or_else(|| graphics_monitor_target(source));
        command.args(["-f", "lavfi", "-i"])
            .arg(format!("gfxcapture={target}:max_framerate={fps}:resize_mode=scale,hwdownload,format=bgra"));
        return;
    }
    command.args(["-f", "gdigrab", "-framerate"]).arg(fps);
    if let Some(source) = source.filter(|source| matches!(source.kind.as_str(), "screen" | "region")) {
        command.args(["-offset_x", &source.x.to_string(), "-offset_y", &source.y.to_string(), "-video_size", &format!("{}x{}", source.width, source.height)]);
    }
    let video_source = source.filter(|source| source.kind == "window").and_then(|source| source.id.strip_prefix("window:")).and_then(|id| usize::from_str_radix(id, 16).ok()).map(|handle| format!("hwnd={handle}"));
    command.args(["-i", video_source.as_deref().unwrap_or("desktop")]);
}

fn graphics_monitor_target(source: Option<&ClipCaptureSource>) -> String {
    use windows::Win32::{Foundation::POINT, Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST}};
    let point = source.map(|s| POINT { x: s.x + s.width / 2, y: s.y + s.height / 2 }).unwrap_or(POINT { x: 0, y: 0 });
    let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
    let mut target = format!("hmonitor={}", monitor.0 as usize);
    if let Some(source) = source.filter(|s| s.kind == "region") {
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            target.push_str(&format!(":crop_left={}:crop_top={}:crop_right={}:crop_bottom={}",
                source.x - info.rcMonitor.left, source.y - info.rcMonitor.top,
                info.rcMonitor.right - source.x - source.width, info.rcMonitor.bottom - source.y - source.height));
        }
    }
    target
}

#[tauri::command]
pub async fn clips_replay_start(
    app: AppHandle,
    state: State<'_, ReplayState>,
    recorder: State<'_, RecorderState>,
    fps: Option<u32>,
    bitrate_mbps: Option<u32>,
    seconds: Option<u32>,
) -> Result<(), String> {
    ensure_ffmpeg(&app).await?;
    let _ = (&state, &recorder);
    tauri::async_runtime::spawn_blocking(move || clips_replay_start_inner(&app, fps, bitrate_mbps, seconds, CaptureStartOrigin::Explicit).map(|_| ())).await.map_err(|error| error.to_string())?
}

async fn clips_replay_start_automatic(app: AppHandle) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || {
        // Availability may enumerate PATH via where.exe. Automatic capture
        // never downloads software and never blocks the async IPC executor.
        if ffmpeg_path(&app).is_err() { return Ok(false); }
        clips_replay_start_inner(&app, None, None, None, CaptureStartOrigin::Automatic)
    }).await.map_err(|error| error.to_string())?
}

fn clips_replay_start_inner(app: &AppHandle, fps: Option<u32>, bitrate_mbps: Option<u32>, seconds: Option<u32>, origin: CaptureStartOrigin) -> Result<bool, String> {
    let _operation = CAPTURE_OPERATION.lock().map_err(|_| "Recorder state unavailable")?;
    let state = app.state::<ReplayState>();
    let recorder = app.state::<RecorderState>();
    {
        let mut active_recording = recorder
            .0
            .lock()
            .map_err(|_| "Recorder state unavailable")?;
        if active_recording
            .as_mut()
            .is_some_and(|capture| capture.child.try_wait().ok().flatten().is_some())
        {
            active_recording.take();
        }
        if active_recording.is_some() {
            return Err("Stop the full recording before starting the replay buffer".into());
        }
    }
    let mut active = state.0.lock().map_err(|_| "Replay state unavailable")?;
    if active
        .as_mut()
        .is_some_and(|session| session.capture.child.try_wait().ok().flatten().is_some())
    {
        active.take();
    }
    if active.is_some() {
        return Ok(false);
    }
    let root = local_app_data()
        .map(PathBuf::from)
        .map(|p| p.join("SLIPI CONTROL"));
    let read = |key: &str, fallback: u32| {
        root.as_ref()
            .and_then(|p| fs::read_to_string(p.join(format!("clip-{key}.txt"))).ok())
            .and_then(|v| v.trim().parse::<u32>().ok())
            .unwrap_or(fallback)
    };
    let seconds = seconds.unwrap_or_else(|| read("length", 30)).clamp(15, 300);
    let fps = fps.unwrap_or_else(|| read("fps", 60)).clamp(24, 120);
    let bitrate_mbps = bitrate_mbps
        .unwrap_or_else(|| read("mbit", 12))
        .clamp(4, 40);
    let directory = replay_dir(&app)?;
    clear_replay_segments(&directory)?;
    let source = selected_capture_source(&app)?;
    let minimized = minimize_recording_window(&app, &source, origin)?;
    let mut capture = start_replay_child(&app, &directory, seconds, fps, bitrate_mbps).map_err(|error| { if minimized { restore_recording_window(&app); } error })?;
    if minimized { capture.restore_main = Some(app.clone()); }
    *active = Some(ReplaySession {
        capture,
        directory,
        seconds,
        fps,
        bitrate_mbps,
        started: Instant::now(),
    });
    crate::session::record_event(app, "replay-start", &source.title, None);
    let _ = app.emit("slipi-clips-changed", ());
    Ok(true)
}

#[tauri::command]
pub fn clips_replay_stop(state: State<'_, ReplayState>) -> Result<(), String> {
    let _operation = CAPTURE_OPERATION.lock().map_err(|_| "Recorder state unavailable")?;
    let mut active = state.0.lock().map_err(|_| "Replay state unavailable")?;
    let Some(mut replay) = active.take() else {
        return Ok(());
    };
    replay.capture.stop()
}

#[tauri::command]
pub fn clips_replay_is_enabled(state: State<'_, ReplayState>) -> Result<bool, String> {
    let mut active = match state.0.try_lock() {
        Ok(active) => active,
        Err(std::sync::TryLockError::WouldBlock) => return Ok(true),
        Err(_) => return Err("Replay state unavailable".into()),
    };
    let ended = active.as_mut().is_some_and(|session| !matches!(session.capture.child.try_wait(), Ok(None)));
    if ended && let Some(mut replay) = active.take() { let _ = replay.capture.stop(); }
    Ok(active.is_some())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayStatus { enabled: bool, available_seconds: f64, target_seconds: u32 }

#[tauri::command]
pub fn clips_replay_status(state: State<'_, ReplayState>) -> Result<ReplayStatus, String> {
    let active = state.0.lock().map_err(|_| "Replay state unavailable")?;
    Ok(match active.as_ref() {
        Some(session) => ReplayStatus { enabled: true, available_seconds: session.started.elapsed().as_secs_f64().min(session.seconds as f64), target_seconds: session.seconds },
        None => ReplayStatus { enabled: false, available_seconds: 0.0, target_seconds: 30 },
    })
}

#[tauri::command]
pub fn clips_replay_save(app: AppHandle, state: State<'_, ReplayState>) -> Result<String, String> {
    let _operation = CAPTURE_OPERATION.lock().map_err(|_| "Recorder state unavailable")?;
    let mut replay = state.0.lock().map_err(|_| "Replay state unavailable")?
        .take()
        .ok_or_else(|| "Replay buffer is not enabled".to_string())?;
    // Keep SLIPI minimized while the encoder is replaced after a save.
    let restore_main = replay.capture.restore_main.take();
    let stopped = replay.capture.stop();
    let list = replay.directory.join("list.txt");
    let joined = replay.directory.join("joined.mp4");
    let result = (|| -> Result<String, String> {
        stopped?;
        let mut segments: Vec<_> = fs::read_dir(&replay.directory)
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name().is_some_and(|name| {
                    name.to_string_lossy().starts_with("segment-")
                        && path
                            .extension()
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"))
                })
            })
            .collect();
        segments.sort_by_key(|path| {
            fs::metadata(path)
                .and_then(|meta| meta.modified())
                .unwrap_or(UNIX_EPOCH)
        });
        if segments.is_empty() { return Err("Replay buffer has no available frames yet".into()); }
        let lines = segments
            .iter()
            .map(|path| {
                let escaped = path
                    .to_string_lossy()
                    .replace('\\', "/")
                    .replace('\'', "'\\''");
                format!("file '{escaped}'")
            })
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(&list, lines).map_err(|e| e.to_string())?;
        let ffmpeg = ffmpeg_path(&app)?;
        let log = replay.directory.join("export.log");
        let mut concat = hidden_command(&ffmpeg);
        concat.args(["-y", "-hide_banner", "-loglevel", "error", "-f", "concat", "-safe", "0", "-i"])
            .arg(&list)
            .args(["-c", "copy"])
            .arg(&joined);
        let (status, detail) = run_media_command(concat, &log, Duration::from_secs(120))?;
        if !status.success() { return Err(detail.chars().take(1200).collect()); }
        // A partial last segment must not make an underfilled buffer look full.
        let mut probe = hidden_command(&ffmpeg);
        probe.args(["-hide_banner", "-i"]).arg(&joined).args(["-t", "0", "-f", "null", "-"]);
        let (_, detail) = run_media_command(probe, &log, Duration::from_secs(12))?;
        let available = parse_media_duration(&detail).filter(|duration| *duration >= 0.1).ok_or("Replay buffer has no available frames yet")?;
        let export_seconds = available.min(replay.seconds as f64);
        let output = clip_dir(&app)?.join(format!("SLIPI_replay_{}.mp4", chrono_stamp()));
        let pending = output.with_extension("mp4.exporting");
        let mut export = hidden_command(&ffmpeg);
        export.args(["-y", "-hide_banner", "-loglevel", "error", "-sseof"])
            .arg(format!("-{export_seconds:.3}"))
            .arg("-i")
            .arg(&joined)
            .args(["-t"])
            .arg(format!("{export_seconds:.3}"))
            .args([
                "-map",
                "0:v:0",
                "-map",
                "0:a?",
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-crf",
                "20",
                "-c:a",
                "aac",
                "-b:a",
                "160k",
                "-movflags",
                "+faststart",
                "-f",
                "mp4",
            ])
            .arg(&pending);
        match run_media_command(export, &log, Duration::from_secs(600)) {
            Ok((status, _)) if status.success() => fs::rename(&pending, &output).map_err(|error| error.to_string())?,
            Ok((_, detail)) => { let _ = fs::remove_file(&pending); return Err(detail.chars().take(1200).collect()); }
            Err(error) => { let _ = fs::remove_file(&pending); return Err(error); }
        }
        Ok(output.to_string_lossy().into_owned())
    })();
    let _ = fs::remove_file(&list);
    let _ = fs::remove_file(&joined);
    // Keep replay running after a save attempt; the buffer is briefly paused while segments are joined.
    match start_replay_child(
        &app,
        &replay.directory,
        replay.seconds,
        replay.fps,
        replay.bitrate_mbps,
    ) {
        Ok(mut capture) => {
            capture.restore_main = restore_main;
            *state.0.lock().map_err(|_| "Replay state unavailable")? = Some(ReplaySession { capture, ..replay });
        }
        Err(error) => {
            if let Some(app) = restore_main { restore_recording_window(&app); }
            let detail = match &result { Ok(path) => format!(" Saved: {path}."), Err(previous) => format!(" {previous}") };
            return Err(format!("Replay export ended, but the buffer could not restart: {error}.{detail}"));
        }
    }
    if let Ok(path) = &result { crate::session::record_event(&app, "replay-save", "Replay saved", Some(path.clone())); crate::media::apply_retention(&app); }
    result
}

#[tauri::command]
pub fn clips_stop(state: State<'_, RecorderState>) -> Result<(), String> {
    let _operation = CAPTURE_OPERATION.lock().map_err(|_| "Recorder state unavailable")?;
    let mut active = state.0.lock().map_err(|_| "Recorder state unavailable")?;
    let mut capture = active
        .take()
        .ok_or_else(|| "No recording is running".to_string())?;
    capture.stop()
}

#[tauri::command]
pub async fn clips_stop_async(app: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || { let result = clips_stop(app.state()); if result.is_ok() { crate::media::apply_retention(&app); } let _ = app.emit("slipi-clips-changed", ()); result }).await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn clips_replay_stop_async(app: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || { let result = clips_replay_stop(app.state()); if result.is_ok() { crate::session::record_event(&app, "replay-stop", "Replay stopped", None); } let _ = app.emit("slipi-clips-changed", ()); result }).await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn clips_replay_save_async(app: AppHandle) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || { let result = clips_replay_save(app.clone(), app.state()); if result.is_ok() { crate::media::apply_retention(&app); } let _ = app.emit("slipi-clips-changed", ()); result }).await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub fn clips_is_recording(state: State<'_, RecorderState>) -> Result<bool, String> {
    let mut active = match state.0.try_lock() {
        Ok(active) => active,
        Err(std::sync::TryLockError::WouldBlock) => return Ok(true),
        Err(_) => return Err("Recorder state unavailable".into()),
    };
    let ended = active.as_mut().is_some_and(|capture| !matches!(capture.child.try_wait(), Ok(None)));
    if ended && let Some(mut capture) = active.take() { let _ = capture.stop(); }
    Ok(active.is_some())
}

#[tauri::command]
pub fn clips_open(app: AppHandle, path: String) -> Result<(), String> {
    let candidate = checked_clip_path(&app, &path)?;
    norbanner_shell::launcher::open(&candidate.to_string_lossy()).map_err(|e| e.to_string())
}

pub(crate) fn checked_clip_path(app: &AppHandle, path: &str) -> Result<PathBuf, String> {
    let folder = clip_dir(app)?
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let candidate = PathBuf::from(path)
        .canonicalize()
        .map_err(|error| error.to_string())?;
    if !candidate.starts_with(folder)
        || !candidate.is_file()
        || media_type(&candidate).is_none()
    {
        return Err("Clip path is outside the SLIPI clips folder".into());
    }
    Ok(candidate)
}

fn parse_media_duration(text: &str) -> Option<f64> {
    let start = text.find("Duration: ")? + 10;
    let value = text[start..].split([',', '\r', '\n']).next()?.trim();
    let mut parts = value.split(':');
    let hours = parts.next()?.parse::<f64>().ok()?; let minutes = parts.next()?.parse::<f64>().ok()?; let seconds = parts.next()?.parse::<f64>().ok()?;
    if parts.next().is_some() || hours < 0.0 || !(0.0..60.0).contains(&minutes) || !(0.0..60.0).contains(&seconds) { return None; }
    let duration = hours * 3600.0 + minutes * 60.0 + seconds;
    (duration.is_finite() && duration >= 0.0).then_some(duration)
}

static PREVIEW_LOCK: Mutex<()> = Mutex::new(());

#[tauri::command]
pub async fn clips_preview(app: AppHandle, path: String) -> Result<ClipPreview, String> {
    tauri::async_runtime::spawn_blocking(move || clip_preview_inner(&app, &path)).await.map_err(|error| error.to_string())?
}

fn clip_preview_inner(app: &AppHandle, path: &str) -> Result<ClipPreview, String> {
        use std::hash::{Hash, Hasher};
        let _permit = PREVIEW_LOCK.lock().map_err(|_| "Preview state unavailable")?;
        let candidate = checked_clip_path(&app, &path)?;
        let metadata = candidate.metadata().map_err(|error| error.to_string())?;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        candidate.hash(&mut hasher); metadata.len().hash(&mut hasher); metadata.modified().unwrap_or(UNIX_EPOCH).hash(&mut hasher);
        let directory = data_dir(&app)?.join("media-preview-cache"); fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
        let stem = format!("{:x}", hasher.finish()); let image = directory.join(format!("{stem}.png")); let info = directory.join(format!("{stem}.txt"));
        if !info.is_file() {
            // A single bounded worker generates both the image and duration; no video decoding in the UI.
            let mut command = hidden_command(ffmpeg_path(&app)?);
            command.args(["-y", "-hide_banner", "-nostats", "-i"]).arg(&candidate)
                .args(["-frames:v", "1", "-vf", "scale=480:270:force_original_aspect_ratio=decrease", "-threads", "1"]).arg(&image);
            match run_media_command(command, &info, Duration::from_secs(12)) {
                Ok((status, _)) if status.success() => {},
                Ok(_) => { let _ = fs::remove_file(&image); },
                Err(error) => { let _ = fs::remove_file(&image); let _ = fs::remove_file(&info); return Err(error); },
            }
            // Limit cache growth independently of the size of the user's video library.
            let mut cached: Vec<_> = fs::read_dir(&directory).map_err(|error| error.to_string())?.filter_map(Result::ok).collect();
            cached.sort_by_key(|entry| entry.metadata().and_then(|meta| meta.modified()).unwrap_or(UNIX_EPOCH));
            let remove_count = cached.len().saturating_sub(64);
            for entry in cached.into_iter().take(remove_count) { let _ = fs::remove_file(entry.path()); }
        }
        let thumbnail = fs::read(&image).ok().filter(|bytes| bytes.len() <= 2 * 1024 * 1024).map(|bytes| format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)));
        let duration = if media_type(&candidate) == Some("photo") { None } else { parse_media_duration(&fs::read_to_string(&info).unwrap_or_default()) };
        Ok(ClipPreview { thumbnail, duration })
}

#[tauri::command]
pub async fn clips_thumbnail(app: AppHandle, path: String) -> Result<Option<String>, String> {
    Ok(clips_preview(app, path).await?.thumbnail)
}

#[tauri::command]
pub async fn clips_duration(app: AppHandle, path: String) -> Result<Option<u64>, String> {
    Ok(clips_preview(app, path).await?.duration.map(|duration| duration.round() as u64))
}

#[tauri::command]
pub fn clips_open_location(app: AppHandle, path: Option<String>) -> Result<(), String> {
    let folder = clip_dir(&app)?
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let target = if let Some(path) = path {
        let candidate = PathBuf::from(path)
            .canonicalize()
            .map_err(|error| error.to_string())?;
        if !candidate.starts_with(&folder) {
            return Err("Clip path is outside the SLIPI clips folder".into());
        }
        format!("/select,{}", candidate.display())
    } else {
        folder.to_string_lossy().into_owned()
    };
    Command::new("explorer.exe")
        .arg(target)
        .spawn()
        .map(|_| ())
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn clips_rename(app: AppHandle, path: String, name: String) -> Result<(), String> {
    let folder = clip_dir(&app)?
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let candidate = PathBuf::from(path)
        .canonicalize()
        .map_err(|error| error.to_string())?;
    if !candidate.starts_with(&folder)
        || !candidate.is_file()
        || media_type(&candidate).is_none()
    {
        return Err("Clip path is outside the SLIPI clips folder".into());
    }
    let extension = candidate.extension().and_then(|value| value.to_str()).unwrap_or("mp4");
    let trimmed = name.trim();
    let stem = trimmed.strip_suffix(&format!(".{extension}")).unwrap_or(trimmed).trim();
    let device_name = stem.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&device_name.as_str())
        || ["COM", "LPT"].iter().any(|prefix| device_name.strip_prefix(prefix).is_some_and(|suffix| suffix.len() == 1 && matches!(suffix.as_bytes()[0], b'1'..=b'9')));
    if stem.is_empty() || stem.len() > 120 || stem.ends_with('.') || reserved || stem.chars().any(|ch| ch.is_control() || "\\/:*?\"<>|".contains(ch)) {
        return Err("Clip name is empty or contains unsupported characters".into());
    }
    let destination = folder.join(format!("{stem}.{extension}"));
    if destination.exists() && destination != candidate {
        return Err("A clip with this name already exists".into());
    }
    fs::rename(&candidate, &destination).map_err(|error| error.to_string())?;
    crate::media::metadata_renamed(&app, &candidate, &destination)
}

#[tauri::command]
pub fn clips_delete(app: AppHandle, path: String) -> Result<(), String> {
    let candidate = checked_clip_path(&app, &path)?;
    fs::remove_file(candidate).map_err(|e| e.to_string())
}

pub(crate) fn presentmon_path() -> Result<PathBuf, String> {
    let sibling = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .with_file_name("PresentMon.exe");
    if sibling.is_file() {
        return Ok(sibling);
    }
    if let Some(local) = local_app_data() {
        let legacy = PathBuf::from(local)
            .join("SLIPI CONTROL")
            .join("PresentMon.exe");
        if legacy.is_file() {
            return Ok(legacy);
        }
    }
    Err("PresentMon.exe is required for live FPS. Put it beside SLIPI CONTROL or in %LOCALAPPDATA%\\SLIPI CONTROL.".into())
}

fn presentmon_cells(line:&str)->Vec<String>{
    let mut cells=Vec::new();let mut field=String::new();let mut quoted=false;let mut chars=line.trim_end_matches(['\r','\n']).chars().peekable();
    while let Some(c)=chars.next(){match c{'"' if quoted&&chars.peek()==Some(&'"')=>{field.push('"');chars.next();},'"'=>quoted=!quoted,',' if !quoted=>{cells.push(field.trim().to_owned());field.clear();},_=>field.push(c)}}
    cells.push(field.trim().to_owned());cells
}

#[cfg(test)]mod presentmon_csv_tests{
    use super::*;
    #[test]fn quoted_names_do_not_shift_frame_columns(){assert_eq!(presentmon_cells("\"Game, Deluxe.exe\",123,16.67"),vec!["Game, Deluxe.exe","123","16.67"]);assert_eq!(presentmon_cells("\"a\"\"b\",1"),vec!["a\"b","1"]);}
}

fn start_fps(state: &FpsRuntime) -> Result<(), String> {
    let mut slot = state.child.lock().map_err(|_| "FPS state unavailable")?;
    if slot
        .as_mut()
        .is_some_and(|p| p.try_wait().ok().flatten().is_none())
    {
        return Ok(());
    }
    slot.take();
    let tool = presentmon_path()?;
    let mut child = hidden_command(tool)
        .args([
            "--output_stdout",
            "--stop_existing_session",
            "--session_name",
            "SLIPI_CONTROL",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .stdin(Stdio::null())
        .spawn()
        .map_err(|e| format!("Could not start PresentMon: {e}"))?;
    let stdout = child.stdout.take().ok_or("PresentMon stdout unavailable")?;
    let frames = state.frames.clone();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let mut pid_column = None;
        let mut time_column = None;
        while reader.read_line(&mut line).unwrap_or(0) > 0 {
            let cells=presentmon_cells(&line);
            if pid_column.is_none() || time_column.is_none() {
                pid_column = cells
                    .iter()
                    .position(|cell| cell.eq_ignore_ascii_case("ProcessID"));
                time_column = cells.iter().position(|cell| {
                    cell.eq_ignore_ascii_case("MsBetweenPresents")
                        || cell.eq_ignore_ascii_case("FrameTime")
                        || cell.eq_ignore_ascii_case("CPUFrameTime")
                });
            } else if let (Some(pi), Some(ti)) = (pid_column, time_column)
                && cells.len() > ti.max(pi)
                && let (Ok(pid), Ok(ms)) = (cells[pi].parse::<u32>(), cells[ti].parse::<f64>())
                && ms.is_finite() && ms > 0.0
                && ms < 10_000.0
                && let Ok(mut queue) = frames.lock()
            {
                crate::session::record_frame(pid,ms);
                queue.push_back((pid, ms, Instant::now()));
                while queue
                    .front()
                    .is_some_and(|(_, _, at)| at.elapsed().as_secs() > 5)
                {
                    queue.pop_front();
                }
                while queue.len() > 20_000 {
                    queue.pop_front();
                }
            }
            line.clear();
        }
    });
    *slot = Some(child);
    Ok(())
}

fn stop_fps(state:&FpsRuntime){
    if let Ok(mut slot)=state.child.lock(){if let Some(mut p)=slot.take(){let _=p.kill();let _=p.wait();}}
    if let Ok(mut frames)=state.frames.lock(){frames.clear();}
}

pub(crate) fn refresh_fps_provider(app:&AppHandle)->Result<(),String>{
    let settings=fps_widget_settings();
    if (fps_overlay_is_enabled(app.clone())&&settings.fps)||crate::session::wants_fps(){start_fps(&app.state::<FpsRuntime>())?;}Ok(())
}


static WIDGET_WINDOW_LOCK:Mutex<()>=Mutex::new(());

struct WidgetRequests {
    entry: Mutex<()>,
    generation: AtomicU64,
    manual: AtomicU8,
    automatic: AtomicBool,
}

impl WidgetRequests {
    const fn new() -> Self {
        Self { entry: Mutex::new(()), generation: AtomicU64::new(0), manual: AtomicU8::new(0), automatic: AtomicBool::new(false) }
    }

    fn manual_request(&self, enabled: Option<bool>) -> Result<u64, String> {
        let _entry = self.entry.lock().map_err(|_| "Widget requests unavailable")?;
        // Publish intent before queueing the blocking worker. An automatic or
        // appearance task that gets the window lock first already sees OFF.
        if let Some(enabled) = enabled { self.manual.store(if enabled { 2 } else { 1 }, Ordering::Release); }
        Ok(self.generation.fetch_add(1, Ordering::AcqRel) + 1)
    }

    fn snapshot(&self) -> u64 { self.generation.load(Ordering::Acquire) }
    fn is_current(&self, generation: u64) -> bool { self.snapshot() == generation }
    fn manual_override(&self) -> Option<bool> {
        match self.manual.load(Ordering::Acquire) { 1 => Some(false), 2 => Some(true), _ => None }
    }

    fn publish_show(&self, settings: &FpsWidgetSettings, publish: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        // Order the final SHOW and visible event against receipt of manual OFF.
        // Never hold this gate while creating a webview or preparing its layout.
        let _entry = self.entry.lock().map_err(|_| "Widget requests unavailable")?;
        if widget_enabled(settings, self.automatic.load(Ordering::Acquire), self.manual_override()) {
            publish()?;
        }
        Ok(())
    }
}

static WIDGET_REQUESTS: WidgetRequests = WidgetRequests::new();

fn widget_enabled(settings: &FpsWidgetSettings, automatic: bool, pending_manual: Option<bool>) -> bool {
    pending_manual.or(settings.manual_enabled).unwrap_or(settings.enabled || automatic)
}

fn apply_widget_manual_intent(settings: &mut FpsWidgetSettings, intent: Option<bool>) {
    if let Some(enabled) = intent {
        settings.enabled = enabled;
        settings.manual_enabled = Some(enabled);
        if !enabled { settings.editing = false; }
    }
}

fn merge_widget_appearance(mut requested: FpsWidgetSettings, current: &FpsWidgetSettings) -> FpsWidgetSettings {
    // Frontend saves may have been started before the native visibility/edit
    // command. These three fields are exclusively owned by native commands.
    requested.enabled = current.enabled;
    requested.manual_enabled = current.manual_enabled;
    requested.editing = current.editing;
    requested
}

fn normalized_widget(mut settings:FpsWidgetSettings)->FpsWidgetSettings {
    settings.size=settings.size.clamp(10,24);settings.alpha=settings.alpha.clamp(20,255);
    settings.position=settings.position.min(5);
    settings.scale=if settings.scale.is_finite(){settings.scale.clamp(0.6,2.5)}else{1.0};
    if !["violet","glass","minimal"].contains(&settings.theme.as_str()){settings.theme="violet".into();}
    settings
}
struct WidgetMeasurement { settings:FpsWidgetSettings, width:u32, height:u32 }
static WIDGET_MEASUREMENT:Mutex<Option<WidgetMeasurement>>=Mutex::new(None);
fn widget_measurement_matches(left:&FpsWidgetSettings,right:&FpsWidgetSettings)->bool {
    left.size==right.size&&left.fps==right.fps&&left.cpu==right.cpu&&left.gpu==right.gpu&&left.ram==right.ram&&left.ping==right.ping&&left.editing==right.editing&&left.actions==right.actions
}
fn widget_base_height(settings:&FpsWidgetSettings)->u32 {settings.size+8+if settings.editing{if settings.actions{84}else{54}}else{0}}
fn valid_widget_measurement(width:u32,height:u32,current:&FpsWidgetSettings,measured:&FpsWidgetSettings)->bool {
    widget_measurement_matches(current,measured)&&(20..=4096).contains(&width)&&height==widget_base_height(current)
}
fn widget_dimensions(settings:&FpsWidgetSettings)->(u32,u32){
    if let Ok(measurement)=WIDGET_MEASUREMENT.lock(){if let Some(value)=measurement.as_ref().filter(|value|widget_measurement_matches(settings,&value.settings)){return ((value.width as f64*settings.scale).round()as u32,(value.height as f64*settings.scale).round()as u32)}}
    let widths=[(settings.fps,164),(settings.cpu,56),(settings.gpu,56),(settings.ram,56),(settings.ping,68)];
    let count=widths.iter().filter(|(enabled,_)|*enabled).count()as u32;
    let content=8+count.saturating_sub(1)*9+widths.into_iter().filter(|(enabled,_)|*enabled).map(|(_,width)|width).sum::<u32>();
    let width=(content as f64*settings.size as f64/12.0).max(if settings.editing{360.0}else{140.0}).ceil();
    let height=widget_base_height(settings);
    ((width*settings.scale).round()as u32,(height as f64*settings.scale).round()as u32)
}
fn place_widget_geometry(app:&AppHandle,window:&tauri::WebviewWindow,settings:&FpsWidgetSettings)->Result<(),String>{
    let (logical_width,logical_height)=widget_dimensions(settings);
    let dpi=window.scale_factor().unwrap_or(1.0);
    let (desired_width,desired_height)=((logical_width as f64*dpi).round()as u32,(logical_height as f64*dpi).round()as u32);
    let monitors=app.available_monitors().map_err(|e|e.to_string())?;
    let monitor=monitors.iter().find(|monitor|{
        if let(Some(x),Some(y))=(settings.x,settings.y){let p=monitor.position();let size=monitor.size();x>=p.x&&y>=p.y&&x<p.x+size.width as i32&&y<p.y+size.height as i32}else{false}
    }).or(monitors.first()).ok_or("No monitor is available")?;
    let bounds=monitor.size();let origin=monitor.position();
    let (width,height)=(desired_width.min(bounds.width),desired_height.min(bounds.height));
    let size=tauri::PhysicalSize::new(width,height);
    if window.inner_size().ok()!=Some(size){window.set_size(size).map_err(|e|e.to_string())?;}
    let x=settings.x.unwrap_or_else(||origin.x+match settings.position%3{0=>12,1=>(bounds.width as i32-width as i32)/2,_=>bounds.width as i32-width as i32-12});
    let y=settings.y.unwrap_or_else(||origin.y+if settings.position<3{12}else{bounds.height as i32-height as i32-12});
    let max_x=origin.x+(bounds.width.saturating_sub(width))as i32;let max_y=origin.y+(bounds.height.saturating_sub(height))as i32;
    let position=PhysicalPosition::new(x.clamp(origin.x,max_x),y.clamp(origin.y,max_y));
    if window.outer_position().ok()!=Some(position){window.set_position(position).map_err(|e|e.to_string())?;}
    Ok(())
}
fn place_widget(app:&AppHandle,window:&tauri::WebviewWindow,settings:&FpsWidgetSettings)->Result<(),String>{
    place_widget_geometry(app,window,settings)?;
    window.set_ignore_cursor_events(!settings.editing).map_err(|e|e.to_string())?;
    window.set_always_on_top(true).map_err(|e|e.to_string())?;
    app.emit("slipi-widget-settings",settings).map_err(|e|e.to_string())?;
    Ok(())
}
#[tauri::command]
pub async fn fps_widget_content_size(app:AppHandle,width:u32,height:u32,settings:FpsWidgetSettings)->Result<(),String>{
    tauri::async_runtime::spawn_blocking(move||{
        let _guard=WIDGET_WINDOW_LOCK.lock().map_err(|_|"Widget state unavailable")?;
        let current=fps_widget_settings();
        // Reject obsolete React measurements and unbounded window dimensions.
        // Width is intrinsic, before CSS scale; height is native-owned.
        if !valid_widget_measurement(width,height,&current,&settings){return Ok(())}
        *WIDGET_MEASUREMENT.lock().map_err(|_|"Widget measurement unavailable")?=Some(WidgetMeasurement{settings:current.clone(),width:width.max(if current.editing{360}else{20}),height});
        if let Some(window)=app.get_webview_window("fps-overlay"){place_widget_geometry(&app,&window,&current)?;}
        Ok(())
    }).await.map_err(|e|e.to_string())?
}
// Caller owns WIDGET_WINDOW_LOCK. Reuse the hidden webview so toggling never
// races a close/create cycle, and play mode is always click-through.
fn widget_render_locked(app:&AppHandle,settings:&FpsWidgetSettings)->Result<(),String>{
    let enabled=widget_enabled(settings,WIDGET_REQUESTS.automatic.load(Ordering::Acquire),WIDGET_REQUESTS.manual_override());
    let session_fps=crate::session::wants_fps();
    if (!enabled||!settings.fps)&&!session_fps{
        let fps=app.state::<FpsRuntime>();
        if let Ok(mut slot)=fps.child.lock(){if let Some(mut process)=slot.take(){let _=process.kill();let _=process.wait();}}
        if let Ok(mut frames)=fps.frames.lock(){frames.clear();}
    }
    if !enabled{
        if let Some(window)=app.get_webview_window("fps-overlay"){window.hide().map_err(|e|e.to_string())?;}
        app.emit("slipi-widget-visible",false).map_err(|e|e.to_string())?;
        return Ok(())
    }
    // FPS is an optional provider, not a prerequisite for the CPU/RAM widget.
    if settings.fps{if let Err(error)=start_fps(&app.state::<FpsRuntime>()){let _=app.emit("slipi-widget-provider-error",error);}}
    let window=if let Some(window)=app.get_webview_window("fps-overlay"){window}else{
        // Build from this blocking worker. On Windows WebView2 creation is asynchronous;
        // invoking build from a synchronous IPC/main-thread callback deadlocks its message pump.
        WebviewWindowBuilder::new(app,"fps-overlay",WebviewUrl::App("index.html?fps=1".into()))
            .data_directory(webview_data_dir(app)).additional_browser_args(BROWSER_ARGS)
            .title("SLIPI CONTROL Widget").decorations(false).transparent(true).shadow(false)
            .always_on_top(true).skip_taskbar(true).focused(false).resizable(false)
            .inner_size(330.0,190.0).position(12.0,12.0).visible(false)
            .build().map_err(|e|format!("Could not open widget: {e}"))?
    };
    place_widget(app,&window,settings)?;
    // A manual OFF can arrive while WebView2 is being created. Do not publish
    // an obsolete SHOW after that newer intent has already been received.
    WIDGET_REQUESTS.publish_show(settings,||{
        window.show().map_err(|e|e.to_string())?;
        if settings.fps{crate::presentmon::offer_if_needed(app);}
        app.emit("slipi-widget-visible",true).map_err(|e|e.to_string())
    })
}

async fn widget_auto_set(app:AppHandle,enabled:bool)->Result<(),String>{
    let generation=WIDGET_REQUESTS.snapshot();
    tauri::async_runtime::spawn_blocking(move||{
        let _guard=WIDGET_WINDOW_LOCK.lock().map_err(|_|"Widget state unavailable")?;
        if !WIDGET_REQUESTS.is_current(generation){return Ok(())}
        WIDGET_REQUESTS.automatic.store(enabled,Ordering::Release);
        widget_render_locked(&app,&fps_widget_settings())
    }).await.map_err(|e|e.to_string())?
}

pub fn restore_widget(app:AppHandle){
    let generation=WIDGET_REQUESTS.snapshot();
    tauri::async_runtime::spawn_blocking(move||{
        let result=(||{
            let _guard=WIDGET_WINDOW_LOCK.lock().map_err(|_|"Widget state unavailable")?;
            if !WIDGET_REQUESTS.is_current(generation){return Ok(())}
            // Read only after taking the lock; never restore an async snapshot.
            let mut settings=fps_widget_settings();settings.editing=false;
            let settings=save_widget(settings)?;
            widget_render_locked(&app,&settings)
        })();
        if let Err(error)=result {eprintln!("SLIPI widget restore: {error}");}
    });
}
#[tauri::command]
pub async fn fps_overlay_set(app:AppHandle,enabled:bool)->Result<(),String>{
    let generation=WIDGET_REQUESTS.manual_request(Some(enabled))?;
    tauri::async_runtime::spawn_blocking(move||{
        let _guard=WIDGET_WINDOW_LOCK.lock().map_err(|_|"Widget state unavailable")?;
        if !WIDGET_REQUESTS.is_current(generation){return Ok(())}
        let mut settings=fps_widget_settings();
        apply_widget_manual_intent(&mut settings,WIDGET_REQUESTS.manual_override());
        let settings=save_widget(settings)?;
        widget_render_locked(&app,&settings)?;
        app.emit("slipi-widget-settings",&settings).map_err(|e|e.to_string())
    }).await.map_err(|e|e.to_string())?
}
#[tauri::command]
pub fn fps_overlay_is_enabled(app:AppHandle)->bool{app.get_webview_window("fps-overlay").and_then(|w|w.is_visible().ok()).unwrap_or(false)}
#[tauri::command]
pub async fn fps_widget_edit_set(app:AppHandle,enabled:bool)->Result<FpsWidgetSettings,String>{
    let generation=WIDGET_REQUESTS.manual_request(enabled.then_some(true))?;
    tauri::async_runtime::spawn_blocking(move||{
        let _guard=WIDGET_WINDOW_LOCK.lock().map_err(|_|"Widget state unavailable")?;
        if !WIDGET_REQUESTS.is_current(generation){return Ok(fps_widget_settings())}
        let mut settings=fps_widget_settings();
        apply_widget_manual_intent(&mut settings,WIDGET_REQUESTS.manual_override());
        settings.editing=enabled;
        let settings=save_widget(settings)?;
        widget_render_locked(&app,&settings)?;
        app.emit("slipi-widget-settings",&settings).map_err(|e|e.to_string())?;Ok(settings)
    }).await.map_err(|e|e.to_string())?
}
#[tauri::command]
pub async fn fps_widget_position_save(app:AppHandle,x:i32,y:i32)->Result<FpsWidgetSettings,String>{tauri::async_runtime::spawn_blocking(move||{let _guard=WIDGET_WINDOW_LOCK.lock().map_err(|_|"Widget state unavailable")?;let mut settings=fps_widget_settings();settings.x=Some(x);settings.y=Some(y);let settings=save_widget(settings)?;app.emit("slipi-widget-settings",&settings).map_err(|e|e.to_string())?;Ok(settings)}).await.map_err(|e|e.to_string())?}
#[tauri::command]
pub async fn fps_widget_action(app:AppHandle,action:String)->Result<(),String>{crate::hotkeys::perform_action(app,action).await}
#[tauri::command]
pub async fn fps_widget_focus_main(app:AppHandle)->Result<(),String>{let window=app.get_webview_window("main").ok_or("Main window is unavailable")?;window.unminimize().map_err(|e|e.to_string())?;window.show().map_err(|e|e.to_string())?;window.set_focus().map_err(|e|e.to_string())}

fn fps_current_blocking(
    fps: State<'_, FpsRuntime>,
    game: State<'_, GameRuntime>,
) -> Result<Option<u32>, String> {
    if !fps_widget_settings().fps {
        return Ok(None);
    }
    let pids = game
        .active
        .lock()
        .map_err(|_| "Game runtime unavailable")?
        .as_ref()
        .map(|active| active.pids.clone());
    let Some(pids) = pids else {
        return Ok(None);
    };
    let frames = fps.frames.lock().map_err(|_| "FPS samples unavailable")?;
    let recent: Vec<_> = frames
        .iter()
        .filter(|(pid, _, at)| pids.contains(pid) && at.elapsed().as_secs_f64() < 2.0)
        .map(|(_, ms, _)| *ms)
        .collect();
    if recent.is_empty() {
        return Ok(None);
    }
    let average = recent.iter().sum::<f64>() / recent.len() as f64;
    Ok((average > 0.0).then_some((1000.0 / average).round() as u32))
}

#[tauri::command]
pub async fn fps_current(app:AppHandle)->Result<Option<u32>,String>{tauri::async_runtime::spawn_blocking(move||fps_current_blocking(app.state(),app.state())).await.map_err(|e|e.to_string())?}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FpsWidgetStats {
    pub gpu_percent: Option<u32>,
    pub ping_ms: Option<u32>,
}

pub(crate) fn cached_gpu_reading()->(Option<f64>,Option<f64>){
    static CACHE:Mutex<Option<(Instant,(Option<f64>,Option<f64>))>>=Mutex::new(None);
    let Ok(mut cache)=CACHE.lock()else{return(None,None)};
    if let Some((at,values))=cache.as_ref(){if at.elapsed()<Duration::from_secs(10){return *values}}
    let result=(||{
        let mut child=hidden_command("nvidia-smi.exe").args(["--query-gpu=utilization.gpu,temperature.gpu","--format=csv,noheader,nounits"]).stdout(Stdio::piped()).stderr(Stdio::null()).stdin(Stdio::null()).spawn().ok()?;
        if !wait_media_process(&mut child,Duration::from_millis(1500)).ok()?.success(){return None}
        let mut text=String::new();child.stdout.take()?.take(16*1024).read_to_string(&mut text).ok()?;
        let row=text.lines().next()?;let mut cells=row.split(',').map(|s|s.trim().parse::<f64>().ok().filter(|v|v.is_finite()));
        Some((cells.next().flatten().filter(|v|(0.0..=100.0).contains(v)),cells.next().flatten().filter(|v|(-30.0..=150.0).contains(v))))
    })().unwrap_or((None,None));*cache=Some((Instant::now(),result));result
}

fn fps_widget_stats_blocking(app:&AppHandle) -> FpsWidgetStats {
    static CACHE:Mutex<Option<(Instant,FpsWidgetStats)>>=Mutex::new(None);
    if !fps_overlay_is_enabled(app.clone()){return FpsWidgetStats{gpu_percent:None,ping_ms:None}}
    let settings = fps_widget_settings();
    if let Ok(cache)=CACHE.lock(){if let Some((at,stats))=cache.as_ref(){if at.elapsed()<Duration::from_secs(10){return FpsWidgetStats{gpu_percent:if settings.gpu{stats.gpu_percent}else{None},ping_ms:if settings.ping{stats.ping_ms}else{None}}}}}
    let gpu_percent = if settings.gpu{cached_gpu_reading().0.map(|v|v.round()as u32)}else{None};
    let ping_ms = settings.ping.then(|| hidden_command("ping.exe")
        .args(["-n", "1", "-w", "700", "1.1.1.1"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| parse_ping_latency(&output.stdout))).flatten();
    let result=FpsWidgetStats {
        gpu_percent,
        ping_ms,
    };if let Ok(mut cache)=CACHE.lock(){*cache=Some((Instant::now(),result.clone()));}result
}

fn parse_ping_latency(output: &[u8]) -> Option<u32> {
    output.split(|byte| byte.is_ascii_whitespace()).find_map(|token| {
        let separator = token.iter().position(|byte| matches!(*byte, b'=' | b'<'))?;
        let value = &token[separator + 1..];
        let digits = value.iter().take_while(|byte| byte.is_ascii_digit()).count();
        // Windows ping uses ms in English and мс in Russian. Read the raw units
        // because redirected Russian output can use OEM CP866 or Windows-1251.
        let unit = &value[digits..];
        if digits == 0 || ![b"ms".as_slice(), "мс".as_bytes(), &[0xac, 0xe1], &[0xec, 0xf1]].contains(&unit) {
            return None;
        }
        std::str::from_utf8(&value[..digits]).ok()?.parse().ok()
    })
}

#[tauri::command]
pub async fn fps_widget_stats(app:AppHandle)->Result<FpsWidgetStats,String>{tauri::async_runtime::spawn_blocking(move||fps_widget_stats_blocking(&app)).await.map_err(|e|e.to_string())}

fn legacy_setting(name: &str, fallback: &str) -> String {
    let Some(local) = local_app_data() else {
        return fallback.into();
    };
    fs::read_to_string(PathBuf::from(local).join("SLIPI CONTROL").join(name))
        .unwrap_or_else(|_| fallback.into())
        .trim()
        .to_owned()
}

fn widget_settings_path()->Result<PathBuf,String>{let root=local_app_data().map(PathBuf::from).ok_or("LOCALAPPDATA unavailable")?.join("SLIPI CONTROL");fs::create_dir_all(&root).map_err(|e|e.to_string())?;Ok(root.join("widget.json"))}
#[tauri::command]
pub fn fps_widget_settings()->FpsWidgetSettings{
    if let Ok(path)=widget_settings_path(){if let Ok(settings)=read_json::<FpsWidgetSettings>(&path){return normalized_widget(settings)}}
    let read_bool=|name|legacy_setting(&format!("widget-{name}.txt"),"1")!="0";
    normalized_widget(FpsWidgetSettings{cpu:read_bool("cpu"),gpu:read_bool("gpu"),ram:read_bool("ram"),ping:read_bool("ping"),size:legacy_setting("widget-size.txt","12").parse().unwrap_or(12),alpha:legacy_setting("widget-alpha.txt","150").parse().unwrap_or(150),position:legacy_setting("widgetpos.txt","0").parse().unwrap_or(0),..Default::default()})
}
fn save_widget(settings:FpsWidgetSettings)->Result<FpsWidgetSettings,String>{let _guard=DATA_WRITE_LOCK.lock().map_err(|_|"Settings store unavailable")?;let settings=normalized_widget(settings);write_json(&widget_settings_path()?,&settings)?;Ok(settings)}
#[tauri::command]
pub async fn fps_widget_settings_save(app:AppHandle,settings:FpsWidgetSettings)->Result<FpsWidgetSettings,String>{tauri::async_runtime::spawn_blocking(move||{
    let _guard=WIDGET_WINDOW_LOCK.lock().map_err(|_|"Widget state unavailable")?;
    let settings=save_widget(merge_widget_appearance(settings,&fps_widget_settings()))?;
    if app.get_webview_window("fps-overlay").is_some(){widget_render_locked(&app,&settings)?;}
    app.emit("slipi-widget-settings",&settings).map_err(|e|e.to_string())?;Ok(settings)
}).await.map_err(|e|e.to_string())?}

fn chrono_stamp() -> String {
    // Epoch-based names avoid a clock dependency and collisions.
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn widget_measurements_reject_stale_settings_and_unbounded_sizes() {
        let current=FpsWidgetSettings::default();
        assert!(valid_widget_measurement(338,20,&current,&current));
        for (width,height) in [(0,20),(19,20),(4097,20),(338,0),(338,21)]{assert!(!valid_widget_measurement(width,height,&current,&current));}
        let mut changed=current.clone();changed.fps=false;assert!(!valid_widget_measurement(338,20,&changed,&current));
        changed=current.clone();changed.size=24;assert!(!valid_widget_measurement(338,20,&changed,&current));
        changed=current.clone();changed.editing=true;assert!(!valid_widget_measurement(338,20,&changed,&current));
        assert!(valid_widget_measurement(360,104,&changed,&changed));
        changed.alpha=100;changed.position=5;changed.scale=2.0;assert!(valid_widget_measurement(360,104,&changed,&changed));
    }
    #[test]
    fn capture_region_must_fit_one_monitor_and_uses_physical_offsets() {
        let screen=ClipCaptureSource{id:"screen:-1920,0".into(),title:"Left".into(),kind:"screen".into(),x:-1920,y:0,width:1920,height:1080};
        let sources=vec![screen];
        let valid=region_source("region:-1800,100,640,480",&sources).unwrap();
        assert_eq!((valid.x,valid.y,valid.width,valid.height),(-1800,100,640,480));
        for id in ["region:0,0,640,480","region:-1800,100,1,480","region:-1800,100,2147483647,480","region:NaN,0,640,480","region:-100,0,640,480"] { assert!(region_source(id,&sources).is_none(),"{id}"); }
        let command=capture_command_source(PathBuf::from("ffmpeg.exe"),&[],false,"30","8M",Path::new("clip.mp4"),false,None,None,Some(&valid));
        let args=command.get_args().map(|arg|arg.to_string_lossy()).collect::<Vec<_>>();
        assert!(args.windows(2).any(|args|args==["-offset_x","-1800"]));
        assert!(args.windows(2).any(|args|args==["-video_size","640x480"]));
    }
    #[test]
    fn game_tick_guard_rejects_overlapping_scans_and_releases_after_failure() {
        let runtime = Arc::new(GameRuntime::default());
        let tick = runtime.begin_tick().unwrap();
        let concurrent = runtime.clone();
        assert!(thread::spawn(move || concurrent.begin_tick().is_none()).join().unwrap());
        drop(tick);
        assert!(runtime.begin_tick().is_some());
        let failed_transition = || -> Result<(), &'static str> {
            let _tick = runtime.begin_tick().unwrap();
            Err("profile failed")
        };
        assert!(failed_transition().is_err());
        assert!(runtime.begin_tick().is_some());
    }

    #[test]
    fn automatic_capture_never_minimizes_even_with_explicit_minimize_preference() {
        for source in ["screen", "window"] {
            for preference in [false, true] {
                assert!(!capture_should_minimize(CaptureStartOrigin::Automatic, source, preference));
            }
        }
        assert!(capture_should_minimize(CaptureStartOrigin::Explicit, "screen", true));
        assert!(!capture_should_minimize(CaptureStartOrigin::Explicit, "screen", false));
        assert!(!capture_should_minimize(CaptureStartOrigin::Explicit, "window", true));
    }

    #[test]
    fn explicit_widget_off_survives_profiles_restart_and_stale_appearance_save() {
        let root = std::env::temp_dir().join(format!("slipi-widget-off-test-{}", chrono_stamp()));
        fs::create_dir_all(&root).unwrap();
        let file = root.join("widget.json");
        let mut settings = FpsWidgetSettings::default();
        let mut stale_frontend = settings.clone();
        stale_frontend.enabled = true;
        stale_frontend.editing = true;
        stale_frontend.size = 19;
        assert!(widget_enabled(&settings, true, None), "legacy profiles still show the widget");
        assert!(!widget_enabled(&settings, false, None), "profile exit hides a transient widget");
        apply_widget_manual_intent(&mut settings, Some(false));
        for automatic in [true, false, true] {
            assert!(!widget_enabled(&settings, automatic, None));
            write_json(&file, &settings).unwrap();
            settings = read_json(&file).unwrap();
        }
        let settings = merge_widget_appearance(stale_frontend, &settings);
        assert_eq!((settings.manual_enabled, settings.enabled, settings.editing, settings.size), (Some(false), false, false, 19));
        write_json(&file, &settings).unwrap();
        let restarted: FpsWidgetSettings = read_json(&file).unwrap();
        assert!(!widget_enabled(&restarted, true, None));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn manual_widget_intent_invalidates_queued_startup_profile_and_enable_tasks() {
        let requests = WidgetRequests::new();
        let startup = requests.snapshot();
        let profile = requests.snapshot();
        let old_enable = requests.manual_request(Some(true)).unwrap();
        let disable = requests.manual_request(Some(false)).unwrap();
        for stale in [startup, profile, old_enable] { assert!(!requests.is_current(stale)); }
        assert!(requests.is_current(disable));
        let old_disk = FpsWidgetSettings { enabled: true, manual_enabled: Some(true), ..Default::default() };
        assert!(!widget_enabled(&old_disk, true, requests.manual_override()), "OFF applies before its worker writes disk");
        let edit_off = requests.manual_request(None).unwrap();
        let mut current = old_disk;
        apply_widget_manual_intent(&mut current, requests.manual_override());
        current.editing = false;
        assert!(requests.is_current(edit_off));
        assert_eq!(current.manual_enabled, Some(false));
        assert!(!widget_enabled(&current, true, None));
    }

    #[test]
    fn manual_widget_off_orders_against_final_show_publication() {
        let requests = Arc::new(WidgetRequests::new());
        requests.manual_request(Some(true)).unwrap();
        let settings = FpsWidgetSettings { enabled: true, manual_enabled: Some(true), ..Default::default() };
        let (show_started_tx, show_started_rx) = std::sync::mpsc::channel();
        let (finish_show_tx, finish_show_rx) = std::sync::mpsc::channel();
        let publishing = requests.clone();
        let stale_settings = settings.clone();
        let show = thread::spawn(move || publishing.publish_show(&stale_settings, || {
            show_started_tx.send(()).unwrap();
            finish_show_rx.recv().unwrap();
            Ok(())
        }).unwrap());
        show_started_rx.recv().unwrap();
        // OFF cannot be received between the final enabled check and SHOW/event.
        assert!(requests.entry.try_lock().is_err());
        let disabling = requests.clone();
        let off = thread::spawn(move || disabling.manual_request(Some(false)).unwrap());
        finish_show_tx.send(()).unwrap();
        show.join().unwrap();
        let off_generation = off.join().unwrap();
        assert!(requests.is_current(off_generation));
        // A webview finishing creation after OFF cannot publish its stale ON.
        requests.publish_show(&settings, || panic!("obsolete SHOW after manual OFF")).unwrap();
    }

    #[test]
    fn explicit_widget_on_survives_profile_exit_and_edit_off_does_not_enable_hidden_widget() {
        let mut settings = FpsWidgetSettings::default();
        settings.editing = false;
        assert!(!widget_enabled(&settings, false, None));
        apply_widget_manual_intent(&mut settings, Some(true));
        settings.editing = true;
        assert!(widget_enabled(&settings, false, None));
        settings.editing = false;
        assert!(widget_enabled(&settings, false, None));
        apply_widget_manual_intent(&mut settings, Some(false));
        settings.editing = false;
        assert!(!widget_enabled(&settings, true, None));
        let legacy: FpsWidgetSettings = serde_json::from_str(r#"{"enabled":false}"#).unwrap();
        assert_eq!(legacy.manual_enabled, None);
        assert!(widget_enabled(&legacy, true, None));
    }

    #[test]
    fn ping_latency_ignores_packet_bytes_and_handles_english_and_russian_output() {
        for (output, expected) in [
            (b"Reply from 1.1.1.1: bytes=32 time=7ms TTL=57".as_slice(), 7),
            (b"Reply from 1.1.1.1: bytes=32 time<1ms TTL=57".as_slice(), 1),
            ("Ответ от 1.1.1.1: число байт=32 время=19мс TTL=57".as_bytes(), 19),
            (b"1.1.1.1: =32 \xa2\xe0\xa5\xac\xef=17\xac\xe1 TTL=57".as_slice(), 17),
            (b"1.1.1.1: =32 \xe2\xf0\xe5\xec\xff<1\xec\xf1 TTL=57".as_slice(), 1),
        ] {
            assert_eq!(parse_ping_latency(output), Some(expected));
        }
        for output in [
            b"Request timed out.".as_slice(),
            b"Reply from 192.168.1.1: Destination host unreachable.".as_slice(),
            b"Packets: Sent = 1, Received = 0, Lost = 1 (100% loss)".as_slice(),
            b"bytes=32 TTL=57".as_slice(),
            b"time=4294967296ms".as_slice(),
            b"time=ms".as_slice(),
        ] {
            assert_eq!(parse_ping_latency(output), None);
        }
    }
    #[test]
    fn process_names_are_normalized_and_paths_rejected() {
        assert_eq!(normalized_process("  CS2.EXE ").unwrap(), "CS2");
        assert!(normalized_process("C:\\Games\\game.exe").is_err());
        assert!(normalized_process(".exe").is_err());
        assert!(normalized_process("  ").is_err());
    }
    #[test]
    fn launcher_rejects_non_executables_and_missing_files() {
        assert!(validated_game_exe("relative.exe").is_err());
        assert!(validated_game_exe("C:\\definitely-missing\\game.exe").is_err());
        assert!(validated_game_exe("C:\\Windows\\win.ini").is_err());
    }
    #[test]
    fn json_settings_can_be_replaced_and_read_back() {
        let root = std::env::temp_dir().join(format!("slipi-store-test-{}", chrono_stamp()));
        fs::create_dir_all(&root).unwrap();
        let file = root.join("settings.json");
        write_json(&file, &vec!["first"]).unwrap();
        write_json(&file, &vec!["second", "third"]).unwrap();
        assert_eq!(
            read_json::<Vec<String>>(&file).unwrap(),
            vec!["second", "third"]
        );
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn clips_keep_only_requested_media_in_memory_without_removing_older_files() {
        let root = std::env::temp_dir().join(format!("slipi-library-test-{}", chrono_stamp()));
        fs::create_dir_all(&root).unwrap();
        for index in 0..24 {
            let extension = if index % 2 == 0 { "MP4" } else { "png" };
            let mut file = fs::File::create(root.join(format!("Moment-{index:02}.{extension}"))).unwrap();
            file.write_all(&vec![1; index + 1]).unwrap();
            file.set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000 + index as u64)).unwrap();
        }
        fs::write(root.join("unfinished.mp4.recording"), b"pending").unwrap();
        fs::write(root.join("unrelated.txt"), b"keep").unwrap();
        fs::write(root.join("empty.mp4"), b"").unwrap();
        fs::create_dir(root.join("directory.mp4")).unwrap();
        let latest = read_clip_library(&root, 8, "", "newest").unwrap();
        assert_eq!((latest.items.len(), latest.total, latest.matched), (8, 24, 24));
        assert_eq!(latest.items[0].name, "Moment-23.png");
        assert_eq!(latest.items[7].name, "Moment-16.MP4");
        let photos = read_clip_library(&root, 4, ".PNG", "name").unwrap();
        assert_eq!((photos.items.len(), photos.total, photos.matched), (4, 24, 12));
        assert_eq!(photos.items[0].name, "Moment-01.png");
        assert!(photos.items.iter().all(|item| item.media_type == "photo"));
        assert_eq!(read_clip_library(&root, 1, "", "size").unwrap().items[0].bytes, 24);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 28);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn media_duration_parser_handles_fractional_hours_and_invalid_metadata() {
        assert_eq!(parse_media_duration("Duration: 01:02:03.25, start: 0"), Some(3723.25));
        for value in ["Duration: N/A", "Duration: 00:00:NaN", "Duration: -1:00:00", "Duration: 00:60:00", "Duration: 00:00:01:00", "missing"] {
            assert_eq!(parse_media_duration(value), None, "{value}");
        }
    }
    #[test]
    fn recorder_uses_selected_window_and_opens_video_before_both_audio_inputs() {
        let source = ClipCaptureSource { id: "window:123abc".into(), title: "Game".into(), kind: "window".into(), x: 0, y: 0, width: 641, height: 479 };
        let command = capture_command_source(PathBuf::from("ffmpeg.exe"), &["Microphone".into()], true, "60", "12M", Path::new("clip.mp4"), false, None, None, Some(&source));
        let args: Vec<_> = command.get_args().map(|argument| argument.to_string_lossy().into_owned()).collect();
        let inputs: Vec<_> = args.windows(2).filter(|pair| pair[0] == "-i").map(|pair| pair[1].as_str()).collect();
        assert_eq!(inputs, vec!["hwnd=1194684", "pipe:0", "audio=Microphone"]);
        assert!(args.iter().any(|argument| argument.contains("amix=inputs=2:duration=shortest")));
        assert!(args.iter().any(|argument| argument == "-shortest"));
        assert!(!args.iter().any(|argument| ["-ss", "-sseof", "-t"].contains(&argument.as_str())));
    }
    #[test]
    fn recorder_uses_explicit_monitor_coordinates() {
        let source = ClipCaptureSource { id: "screen:-1920,0".into(), title: "Second monitor".into(), kind: "screen".into(), x: -1920, y: 0, width: 1920, height: 1080 };
        let command = capture_command_source(PathBuf::from("ffmpeg.exe"), &[], false, "30", "8M", Path::new("clip.mp4"), false, None, None, Some(&source));
        let args: Vec<_> = command.get_args().map(|argument| argument.to_string_lossy().into_owned()).collect();
        assert!(args.windows(2).any(|pair| pair == ["-offset_x", "-1920"]));
        assert!(args.windows(2).any(|pair| pair == ["-video_size", "1920x1080"]));
        assert!(args.windows(2).any(|pair| pair == ["-i", "desktop"]));
    }
    #[test]
    fn real_capture_inputs_omit_version_dependent_thread_queue_size() {
        let screen = ClipCaptureSource { id: "screen:0,0".into(), title: "Monitor".into(), kind: "screen".into(), x: 0, y: 0, width: 1920, height: 1080 };
        let window = ClipCaptureSource { id: "window:123abc".into(), title: "Game".into(), kind: "window".into(), x: 0, y: 0, width: 641, height: 479 };
        // Exercise production gdigrab paths: the synthetic integration source
        // bypasses these arguments and cannot catch an invalid device option.
        for source in [None, Some(&screen), Some(&window)] {
            for loopback in [false, true] {
                for microphone in [false, true] {
                    let audio_inputs = if microphone { vec!["Microphone".into()] } else { vec![] };
                    let command = capture_command_source(PathBuf::from("ffmpeg.exe"), &audio_inputs, loopback, "30", "8M", Path::new("clip.mp4"), false, None, None, source);
                    let args: Vec<_> = command.get_args().map(|argument| argument.to_string_lossy().into_owned()).collect();
                    assert!(args.windows(2).any(|pair| pair == ["-f", "gdigrab"]));
                    assert!(!args.iter().any(|argument| argument == "-thread_queue_size"), "{args:?}");
                    let inputs: Vec<_> = args.windows(2).filter(|pair| pair[0] == "-i").map(|pair| pair[1].as_str()).collect();
                    let mut expected = vec![if source.is_some_and(|source| source.kind == "window") { "hwnd=1194684" } else { "desktop" }];
                    if loopback { expected.push("pipe:0"); }
                    if microphone { expected.push("audio=Microphone"); }
                    assert_eq!(inputs, expected);
                }
            }
        }
    }
    #[test]
    #[cfg(windows)]
    fn bounded_media_process_is_killed_and_reaped_on_timeout() {
        let mut child = hidden_command("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", "Start-Sleep -Seconds 30"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        assert_eq!(wait_media_process(&mut child, Duration::from_millis(100)).unwrap_err(), "MEDIA_PROCESS_TIMEOUT");
        assert!(child.try_wait().unwrap().is_some());
    }
    #[test]
    #[ignore = "Set SLIPI_FFMPEG_TEST_BIN to an installed FFmpeg; uses synthetic video only"]
    fn synthetic_capture_waits_for_first_frame_and_finalizes_without_leading_trim() {
        let ffmpeg = PathBuf::from(std::env::var_os("SLIPI_FFMPEG_TEST_BIN").expect("SLIPI_FFMPEG_TEST_BIN"));
        let root = std::env::temp_dir().join(format!("slipi-capture-test-{}", chrono_stamp()));
        fs::create_dir_all(&root).unwrap();
        let output = root.join("synthetic.mp4");
        let source = ClipCaptureSource { id: "test:synthetic".into(), title: "Synthetic".into(), kind: "test".into(), x: 0, y: 0, width: 64, height: 64 };
        let mut session = spawn_capture(ffmpeg.clone(), &[], false, "30", "4M", &output, false, None, None, Some(&source)).unwrap();
        assert!(!output.exists(), "A recording must remain hidden until it is finalized");
        assert!(session.child.try_wait().unwrap().is_none());
        thread::sleep(Duration::from_millis(1200));
        session.stop().unwrap();
        session.stop().unwrap();
        assert!(output.is_file());
        assert!(!output.with_extension("mp4.recording").exists());
        let mut decode = hidden_command(ffmpeg);
        decode.args(["-hide_banner", "-i"]).arg(&output).args(["-vf", "showinfo", "-frames:v", "1", "-f", "null", "-"]);
        let (status, detail) = run_media_command(decode, &root.join("decode.log"), Duration::from_secs(12)).unwrap();
        assert!(status.success(), "{detail}");
        assert!(detail.contains("pts_time:0"), "The first frame must start at zero: {detail}");
        assert!(parse_media_duration(&detail).is_some_and(|duration| duration >= 1.0));
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn recorder_builds_padded_video_and_segment_keyframes() {
        let command = capture_command(
            PathBuf::from("ffmpeg.exe"),
            &[],
            false,
            "60",
            "12M",
            Path::new("out.mp4"),
            true,
            Some("8"),
            Some("0"),
        );
        let args: Vec<_> = command
            .get_args()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert!(
            args.iter()
                .any(|arg| arg == "setpts=PTS-STARTPTS,pad=ceil(iw/2)*2:ceil(ih/2)*2")
        );
        assert!(args.iter().any(|arg| arg == "expr:gte(t,n_forced*5)"));
        assert!(args.iter().any(|arg| arg == "-an"));
        assert!(args.windows(2).any(|pair| pair == ["-fps_mode", "cfr"]));
        assert!(args.windows(2).any(|pair| pair == ["-r", "60"]));
        assert!(args.windows(2).any(|pair| pair == ["-g", "120"]));
    }

    #[test]
    fn loopback_clock_silence_and_late_packets_do_not_duplicate_audio_time() {
        let mut clock = LoopbackClock::default();
        assert_eq!(clock.packet(0, 480, Duration::from_millis(10)), (0, 0));
        assert_eq!(clock.idle_frames(Duration::from_millis(110), 4800), 0);
        assert_eq!(clock.idle_frames(Duration::from_millis(210), 4800), 4800);
        // An actual packet for time already covered by fallback silence is skipped.
        assert_eq!(clock.packet(480, 480, Duration::from_millis(210)), (0, 480));
        assert_eq!(clock.packet(5280, 480, Duration::from_millis(220)), (0, 0));
        assert_eq!(clock.idle_frames(Duration::from_millis(220), 0), 4800);
        assert_eq!(clock.sent, 10_560);
        assert_eq!(clock.idle_frames(Duration::from_millis(220), 0), 0);
    }

    #[test]
    fn graphics_window_capture_uses_hwnd_and_downloads_compatible_pixels() {
        let source = ClipCaptureSource { id: "window:123abc".into(), title: "Game".into(), kind: "window".into(), x: 0, y: 0, width: 641, height: 479 };
        let command = capture_command_backend(PathBuf::from("ffmpeg.exe"), &[], false, "60", "12M", Path::new("clip.mp4"), false, None, None, Some(&source), CaptureVideoBackend::GraphicsCapture);
        let args: Vec<_> = command.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(args.iter().any(|a| a == "gfxcapture=hwnd=1194684:capture_border=1:max_framerate=60:resize_mode=scale,hwdownload,format=bgra"));
        assert!(!args.iter().any(|a| a == "gdigrab"));
    }

    #[test]
    #[ignore = "Set SLIPI_FFMPEG_TEST_BIN; real MP4 regression for a ten-second capture stall"]
    fn live_capture_gap_is_encoded_as_continuous_cfr_frames() {
        let ffmpeg = PathBuf::from(std::env::var_os("SLIPI_FFMPEG_TEST_BIN").expect("SLIPI_FFMPEG_TEST_BIN"));
        let root = std::env::temp_dir().join(format!("slipi-capture-gap-{}", chrono_stamp()));
        fs::create_dir_all(&root).unwrap();
        let source = ClipCaptureSource { id: "test:gapped".into(), title: "Synthetic ten-second stall".into(), kind: "test".into(), x: 0, y: 0, width: 64, height: 64 };
        let output = root.join("continuous.mp4");
        let command = capture_command_source(ffmpeg.clone(), &[], false, "30", "4M", &output, false, None, None, Some(&source));
        let (status, detail) = run_media_command(command, &root.join("encode.log"), Duration::from_secs(30)).unwrap();
        assert!(status.success(), "{detail}");
        let mut decode = hidden_command(&ffmpeg);
        decode.args(["-hide_banner", "-i"]).arg(&output).args(["-vf", "showinfo", "-an", "-f", "null", "-"]);
        let (status, detail) = run_media_command(decode, &root.join("decode.log"), Duration::from_secs(30)).unwrap();
        assert!(status.success(), "{detail}");
        let timestamps: Vec<f64> = detail.lines().filter_map(|line| line.split("pts_time:").nth(1)?.split_whitespace().next()?.parse().ok()).collect();
        assert!(timestamps.len() >= 380, "Expected real duplicated frames across the stall, got {}", timestamps.len());
        assert_eq!(timestamps.first(), Some(&0.0));
        assert!(timestamps.windows(2).all(|p| p[1] - p[0] > 0.0 && p[1] - p[0] < 0.034), "A live-device gap leaked into MP4 timestamps");
        assert!(parse_media_duration(&detail).is_some_and(|n| (12.9..13.1).contains(&n)), "{detail}");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[ignore = "Set SLIPI_FFMPEG_TEST_BIN; real PCM pipe startup/EOF test without audio hardware"]
    fn system_audio_pipe_starts_video_promptly_and_ends_on_pcm_eof() {
        let ffmpeg = PathBuf::from(std::env::var_os("SLIPI_FFMPEG_TEST_BIN").expect("SLIPI_FFMPEG_TEST_BIN"));
        let root = std::env::temp_dir().join(format!("slipi-audio-pipe-{}", chrono_stamp()));
        fs::create_dir_all(&root).unwrap();
        let output = root.join("audio.mp4");
        let source = ClipCaptureSource { id: "test:synthetic".into(), title: "Synthetic".into(), kind: "test".into(), x: 0, y: 0, width: 64, height: 64 };
        let mut command = capture_command_source(ffmpeg.clone(), &[], true, "30", "4M", &output, false, None, None, Some(&source));
        let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped())
            .stderr(Stdio::from(fs::File::create(root.join("encode.log")).unwrap())).spawn().unwrap();
        let mut pcm = child.stdin.take().unwrap();
        let progress = child.stdout.take().unwrap();
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        let reader = thread::spawn(move || {
            let mut sender=Some(sender);
            for line in BufReader::new(progress).lines().map_while(Result::ok) {
                if line.strip_prefix("frame=").and_then(|v|v.trim().parse::<u64>().ok()).is_some_and(|n|n>0) {
                    if let Some(sender)=sender.take(){let _=sender.send(());}
                }
            }
        });
        let writer = thread::spawn(move || {
            for _ in 0..60 { pcm.write_all(&[0_u8; 960 * 8]).unwrap(); thread::sleep(Duration::from_millis(20)); }
        });
        let first = receiver.recv_timeout(Duration::from_secs(3));
        writer.join().unwrap();
        let status=wait_media_process(&mut child,Duration::from_secs(10)).unwrap();reader.join().unwrap();
        assert!(first.is_ok(),"Video did not start during the 1.2-second PCM stream: {}",capture_error(&root.join("encode.log")));
        assert!(status.success(),"{}",capture_error(&root.join("encode.log")));
        let mut decode=hidden_command(ffmpeg);
        decode.args(["-hide_banner","-i"]).arg(output).args(["-f","null","-"]);
        let (status,detail)=run_media_command(decode,&root.join("decode.log"),Duration::from_secs(12)).unwrap();
        assert!(status.success(),"{detail}");
        assert!(detail.contains("Audio: aac"),"{detail}");
        assert!(parse_media_duration(&detail).is_some_and(|n|(1.0..1.6).contains(&n)),"PCM EOF must stop video promptly: {detail}");
        fs::remove_dir_all(root).unwrap();
    }
}
