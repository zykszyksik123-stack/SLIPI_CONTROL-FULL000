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
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

static DATA_WRITE_LOCK: Mutex<()> = Mutex::new(());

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
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .rev()
        .take(20)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n")
}

struct CaptureSession {
    child: Child,
    error_log: PathBuf,
    loopback_stop: Option<Arc<AtomicBool>>,
    loopback_thread: Option<JoinHandle<Result<(), String>>>,
}

impl CaptureSession {
    fn stop(&mut self) -> Result<(), String> {
        if let Some(stop) = self.loopback_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        let worker_error = self
            .loopback_thread
            .take()
            .and_then(|worker| worker.join().ok())
            .and_then(Result::err);
        if let Some(mut stdin) = self.child.stdin.take() {
            let _ = stdin.write_all(b"q\n");
        }
        let status = self.child.wait().map_err(|e| e.to_string())?;
        if let Some(error) = worker_error {
            return Err(format!("WASAPI loopback capture stopped: {error}"));
        }
        if status.success() {
            Ok(())
        } else {
            Err(format!(
                "FFmpeg stopped with {status}: {}",
                capture_error(&self.error_log)
            ))
        }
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
pub struct GameRuntime(Mutex<Option<ActiveGame>>);

#[derive(Default)]
pub struct FpsRuntime {
    child: Mutex<Option<Child>>,
    frames: Arc<Mutex<VecDeque<(u32, f64, Instant)>>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FpsWidgetSettings {
    pub cpu: bool,
    pub gpu: bool,
    pub ram: bool,
    pub ping: bool,
    pub size: u32,
    pub alpha: u32,
    pub position: u32,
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
        if let Ok(active) = self.0.get_mut()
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
    crosshair: bool,
    widget: bool,
    replay: bool,
    performance: bool,
    owns_overlay: bool,
    owns_widget: bool,
    owns_replay: bool,
    previous_power: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveGameView {
    pub game: Option<String>,
    pub title: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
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
}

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

pub const BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI --disable-gpu";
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

fn local_app_data() -> Option<std::ffi::OsString> {
    portable_root()
        .map(|root| root.join("local").into_os_string())
        .or_else(|| std::env::var_os("LOCALAPPDATA"))
}

fn data_dir(app: &AppHandle) -> Result<PathBuf, String> {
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

#[tauri::command]
pub fn games_launch(app: AppHandle, game: String) -> Result<(), String> {
    let profile = games_list(app)?
        .into_iter()
        .find(|item| item.game.eq_ignore_ascii_case(&game))
        .ok_or("Game profile not found")?;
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
pub fn games_running() -> Result<Vec<String>, String> {
    let output = hidden_command("tasklist.exe")
        .args(["/FO", "CSV", "/NH"])
        .output()
        .map_err(|e| format!("Could not query running processes: {e}"))?;
    if !output.status.success() {
        return Err("Windows tasklist returned an error".into());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(text
        .lines()
        .filter_map(|line| line.strip_prefix('"')?.split('"').next())
        .filter_map(|name| name.strip_suffix(".exe"))
        .map(str::to_owned)
        .collect())
}

#[tauri::command]
pub async fn games_auto_tick(
    app: AppHandle,
    runtime: State<'_, GameRuntime>,
    replay_state: State<'_, ReplayState>,
    recorder_state: State<'_, RecorderState>,
    fps_state: State<'_, FpsRuntime>,
) -> Result<ActiveGameView, String> {
    if crate::source_updates::in_progress(&app) { return Err("Update in progress".into()); }
    let profiles = games_list(app.clone())?;
    let running = games_running()?;
    let next = profiles
        .iter()
        .find(|profile| {
            running
                .iter()
                .any(|process| process.eq_ignore_ascii_case(&profile.game))
        })
        .cloned();
    let previous = runtime
        .0
        .lock()
        .map_err(|_| "Game runtime unavailable")?
        .clone();
    if previous.as_ref().map(|active| {
        (
            &active.game,
            active.crosshair,
            active.widget,
            active.replay,
            active.performance,
        )
    }) == next.as_ref().map(|profile| {
        (
            &profile.game,
            profile.crosshair,
            profile.widget,
            profile.replay,
            profile.performance,
        )
    }) {
        return Ok(ActiveGameView {
            game: next.as_ref().map(|profile| profile.game.clone()),
            title: next.as_ref().map(|profile| profile.title.clone()),
        });
    }

    if let Some(active) = previous {
        if active.owns_overlay {
            crosshair_overlay_set(app.clone(), false, None).await?;
        }
        if active.owns_widget {
            let _ = fps_overlay_set(app.clone(), fps_state.clone(), false);
        }
        if active.owns_replay {
            let _ = clips_replay_stop(replay_state.clone());
        }
        if let Some(plan) = active.previous_power {
            let _ = hidden_command("powercfg.exe")
                .args(["/setactive", &plan])
                .status();
        }
    }

    let mut next_active = None;
    if let Some(profile) = &next {
        let owns_overlay = profile.crosshair && !crosshair_overlay_is_enabled(app.clone());
        if owns_overlay {
            crosshair_overlay_set(app.clone(), true, None).await?;
        }
        let owns_widget = if profile.widget && app.get_webview_window("fps-overlay").is_none() {
            fps_overlay_set(app.clone(), fps_state.clone(), true).is_ok()
        } else {
            false
        };
        let owns_replay = if profile.replay && ffmpeg_path(&app).is_ok() {
            let already_running = replay_state
                .0
                .lock()
                .map_err(|_| "Replay state unavailable")?
                .is_some();
            if already_running {
                false
            } else {
                clips_replay_start(
                    app.clone(),
                    replay_state.clone(),
                    recorder_state.clone(),
                    None,
                    None,
                    None,
                )
                .await?;
                true
            }
        } else {
            false
        };
        let previous_power = if profile.performance {
            let output = hidden_command("powercfg.exe")
                .arg("/getactivescheme")
                .output()
                .ok();
            let current = output.and_then(|out| {
                String::from_utf8_lossy(&out.stdout)
                    .split_whitespace()
                    .find(|word| {
                        word.len() == 36 && word.chars().filter(|c| *c == '-').count() == 4
                    })
                    .map(str::to_owned)
            });
            let _ = hidden_command("powercfg.exe")
                .args(["/setactive", "SCHEME_MIN"])
                .status();
            current
        } else {
            None
        };
        next_active = Some(ActiveGame {
            game: profile.game.clone(),
            crosshair: profile.crosshair,
            widget: profile.widget,
            replay: profile.replay,
            performance: profile.performance,
            owns_overlay,
            owns_widget,
            owns_replay,
            previous_power,
        });
    }
    *runtime.0.lock().map_err(|_| "Game runtime unavailable")? = next_active;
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

#[tauri::command]
pub async fn crosshair_overlay_set(
    app: AppHandle,
    enabled: bool,
    design: Option<CrosshairDesign>,
) -> Result<(), String> {
    if let Some(design) = design {
        write_json(&data_dir(&app)?.join("active-crosshair.json"), &design)?;
        app.emit("crosshair-design-changed", design)
            .map_err(|error| error.to_string())?;
    }
    if let Some(window) = app.get_webview_window("crosshair-overlay") {
        if enabled {
            window.show().map_err(|e| e.to_string())?;
            window.set_always_on_top(true).map_err(|e| e.to_string())?;
        } else {
            // Keep the WebView alive. Destroying and recreating a transparent
            // WebView2 window on every toggle can leave WebView2 in an invalid
            // state on Windows (HRESULT 0x8007139F).
            window.hide().map_err(|e| e.to_string())?;
        }
        return Ok(());
    }
    if !enabled {
        return Ok(());
    }

    // Windows WebView2 windows must be created on the UI thread. Commands can
    // run on Tauri's async worker pool, which otherwise produces 0x8007139F.
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    let app_for_ui = app.clone();
    app.run_on_main_thread(move || {
        let result = if let Some(window) = app_for_ui.get_webview_window("crosshair-overlay") {
            window.show().map_err(|error| error.to_string())
        } else {
            WebviewWindowBuilder::new(
                &app_for_ui,
                "crosshair-overlay",
                WebviewUrl::App("index.html?overlay=1".into()),
            )
            .data_directory(webview_data_dir(&app_for_ui))
            .additional_browser_args(BROWSER_ARGS)
            .title("SLIPI CONTROL Crosshair")
            .decorations(false)
            .transparent(true)
            .shadow(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .focused(false)
            .resizable(false)
            .fullscreen(true)
            .visible(true)
            .build()
            .map_err(|error| error.to_string())
            .and_then(|window| {
                window
                    .set_ignore_cursor_events(true)
                    .map_err(|error| error.to_string())
            })
        };
        let _ = sender.send(result);
    })
    .map_err(|error| error.to_string())?;
    receiver
        .recv_timeout(std::time::Duration::from_secs(10))
        .map_err(|error| format!("Crosshair overlay window did not finish starting: {error}"))?
}

#[tauri::command]
pub fn crosshair_active(app: AppHandle) -> Result<Option<CrosshairDesign>, String> {
    let path = data_dir(&app)?.join("active-crosshair.json");
    if path.exists() {
        read_json(&path).map(Some)
    } else {
        Ok(None)
    }
}

#[tauri::command]
pub fn crosshair_overlay_is_enabled(app: AppHandle) -> bool {
    app.get_webview_window("crosshair-overlay")
        .and_then(|window| window.is_visible().ok())
        .unwrap_or(false)
}

fn clip_dir(app: &AppHandle) -> Result<PathBuf, String> {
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
    let output = hidden_command(ffmpeg_path(app)?)
        .args([
            "-hide_banner",
            "-list_devices",
            "true",
            "-f",
            "dshow",
            "-i",
            "dummy",
        ])
        .output()
        .map_err(|e| format!("Could not list audio devices: {e}"))?;
    let text = String::from_utf8_lossy(&output.stderr);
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
pub fn clips_audio_devices(app: AppHandle) -> Result<Vec<String>, String> {
    dshow_audio_devices(&app)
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

fn selected_audio_inputs(app: &AppHandle) -> Vec<String> {
    let settings = clips_audio_settings();
    let devices = dshow_audio_devices(app).unwrap_or_default();
    let find = |saved: &str, terms: &[&str]| -> Option<String> {
        if !saved.trim().is_empty()
            && let Some(found) = devices.iter().find(|name| {
                name.eq_ignore_ascii_case(saved)
                    || name
                        .to_ascii_lowercase()
                        .contains(&saved.to_ascii_lowercase())
            })
        {
            return Some(found.clone());
        }
        devices
            .iter()
            .find(|name| {
                terms
                    .iter()
                    .any(|term| name.to_ascii_lowercase().contains(term))
            })
            .cloned()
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
    selected
}

fn system_loopback_enabled() -> bool {
    clips_audio_settings().system_enabled
}

fn ffmpeg_path(app: &AppHandle) -> Result<PathBuf, String> {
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
    let folder = clip_dir(&app)?;
    let mut items = Vec::new();
    for entry in fs::read_dir(folder).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if !path.is_file()
            || !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"))
        {
            continue;
        }
        let meta = entry.metadata().map_err(|e| e.to_string())?;
        let modified_unix = meta
            .modified()
            .unwrap_or(UNIX_EPOCH)
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        items.push(ClipItem {
            name: entry.file_name().to_string_lossy().into_owned(),
            path: path.to_string_lossy().into_owned(),
            bytes: meta.len(),
            modified_unix,
        });
    }
    items.sort_by_key(|item| std::cmp::Reverse(item.modified_unix));
    Ok(items)
}

#[tauri::command]
pub async fn clips_start(
    app: AppHandle,
    state: State<'_, RecorderState>,
    replay: State<'_, ReplayState>,
    fps: Option<u32>,
    bitrate_mbps: Option<u32>,
) -> Result<String, String> {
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
    let audio_inputs = selected_audio_inputs(&app);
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
    )
    .map_err(|e| format!("Could not start recording: {e}"))?;
    *active = Some(capture);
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
    let audio_inputs = selected_audio_inputs(app);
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
) -> Result<CaptureSession, String> {
    let error_log = output.with_extension("ffmpeg.log");
    let stderr = fs::File::create(&error_log)
        .map_err(|error| format!("Cannot create recorder log: {error}"))?;
    let mut child = capture_command(
        ffmpeg,
        audio_inputs,
        loopback,
        fps,
        bitrate,
        output,
        segmented,
        segment_slots,
        segment_start,
    )
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::from(stderr))
    .spawn()
    .map_err(|e| e.to_string())?;
    let (loopback_stop, loopback_thread) = if loopback {
        let stdin = child
            .stdin
            .take()
            .ok_or("FFmpeg stdin was unavailable for system audio")?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let (ready_sender, ready_receiver) = std::sync::mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("slipi-wasapi-loopback".into())
            .spawn(move || wasapi_loopback(thread_stop, stdin, ready_sender))
            .map_err(|e| {
                let _ = child.kill();
                format!("Could not start WASAPI loopback capture: {e}")
            })?;
        match ready_receiver.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                stop.store(true, Ordering::Relaxed);
                let _ = worker.join();
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
            Err(error) => {
                stop.store(true, Ordering::Relaxed);
                let _ = worker.join();
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("WASAPI did not start: {error}"));
            }
        }
        (Some(stop), Some(worker))
    } else {
        (None, None)
    };
    thread::sleep(Duration::from_millis(350));
    if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
        if let Some(stop) = &loopback_stop {
            stop.store(true, Ordering::Relaxed);
        }
        if let Some(worker) = loopback_thread {
            let _ = worker.join();
        }
        return Err(format!(
            "Screen capture did not start ({status}): {}",
            capture_error(&error_log)
        ));
    }
    Ok(CaptureSession {
        error_log,
        child,
        loopback_stop,
        loopback_thread,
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
    let result = loop {
        if stop.load(Ordering::Relaxed) {
            break Ok(());
        }
        capture
            .read_from_device_to_deque(&mut samples)
            .map_err(|e| e.to_string())?;
        let (first, second) = samples.as_slices();
        sink.write_all(first)
            .and_then(|_| sink.write_all(second))
            .map_err(|e| format!("FFmpeg audio pipe closed: {e}"))?;
        samples.clear();
        if event.wait_for_event(100).is_err() && !stop.load(Ordering::Relaxed) {
            // A silent output endpoint may not signal WASAPI. Keep the audio
            // clock moving with 100 ms of silence instead of aborting capture.
            sink.write_all(&[0_u8; 4800 * 2 * 4])
                .map_err(|error| format!("FFmpeg audio pipe closed: {error}"))?;
        }
    };
    let _ = audio_client.stop_stream();
    result
}

#[allow(clippy::too_many_arguments)]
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
    let mut command = hidden_command(ffmpeg);
    command.args(["-y"]);
    let mut audio_count = 0usize;
    if loopback {
        command.args(["-f", "f32le", "-ar", "48000", "-ac", "2", "-i", "pipe:0"]);
        audio_count += 1;
    }
    for device in audio_inputs {
        command
            .args(["-f", "dshow", "-i"])
            .arg(format!("audio={device}"));
        audio_count += 1;
    }
    command
        .args(["-f", "gdigrab", "-framerate"])
        .arg(fps)
        .args(["-i", "desktop"]);
    let video_input = audio_count;
    command.args(["-map"]).arg(format!("{video_input}:v:0"));
    if audio_count == 0 {
        command.arg("-an");
    } else if audio_count == 1 {
        command.args(["-map", "0:a:0", "-c:a", "aac", "-b:a", "160k"]);
    } else {
        let inputs = (0..audio_count)
            .map(|index| format!("[{index}:a:0]"))
            .collect::<String>();
        let duration = if loopback { "shortest" } else { "longest" };
        let graph = format!(
            "{inputs}amix=inputs={audio_count}:duration={duration}:dropout_transition=2[aout]"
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
        .args(["-c:v", "libx264", "-preset", "veryfast", "-b:v"])
        .arg(bitrate)
        .args([
            "-vf",
            "pad=ceil(iw/2)*2:ceil(ih/2)*2",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ]);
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
        return Ok(());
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
    let capture = start_replay_child(&app, &directory, seconds, fps, bitrate_mbps)?;
    *active = Some(ReplaySession {
        capture,
        directory,
        seconds,
        fps,
        bitrate_mbps,
    });
    Ok(())
}

#[tauri::command]
pub fn clips_replay_stop(state: State<'_, ReplayState>) -> Result<(), String> {
    let mut active = state.0.lock().map_err(|_| "Replay state unavailable")?;
    let Some(mut replay) = active.take() else {
        return Ok(());
    };
    replay.capture.stop()
}

#[tauri::command]
pub fn clips_replay_is_enabled(state: State<'_, ReplayState>) -> Result<bool, String> {
    let mut active = state.0.lock().map_err(|_| "Replay state unavailable")?;
    Ok(active
        .as_mut()
        .is_some_and(|session| session.capture.child.try_wait().ok().flatten().is_none()))
}

#[tauri::command]
pub fn clips_replay_save(app: AppHandle, state: State<'_, ReplayState>) -> Result<String, String> {
    let mut active = state.0.lock().map_err(|_| "Replay state unavailable")?;
    let mut replay = active
        .take()
        .ok_or_else(|| "Replay buffer is not enabled".to_string())?;
    replay.capture.stop()?;
    let result = (|| -> Result<String, String> {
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
        if segments.len() < replay.seconds.div_ceil(5) as usize {
            return Err(
                "Replay buffer is still filling. Wait until it has captured the selected duration."
                    .into(),
            );
        }
        let list = replay.directory.join("list.txt");
        let joined = replay.directory.join("joined.mp4");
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
        let concat = hidden_command(&ffmpeg)
            .args(["-y", "-f", "concat", "-safe", "0", "-i"])
            .arg(&list)
            .args(["-c", "copy"])
            .arg(&joined)
            .output()
            .map_err(|e| e.to_string())?;
        if !concat.status.success() {
            return Err(String::from_utf8_lossy(&concat.stderr)
                .chars()
                .take(1200)
                .collect());
        }
        let output = clip_dir(&app)?.join(format!("SLIPI_replay_{}.mp4", chrono_stamp()));
        let export = hidden_command(&ffmpeg)
            .args(["-y", "-sseof"])
            .arg(format!("-{}", replay.seconds))
            .arg("-i")
            .arg(&joined)
            .args(["-t"])
            .arg(replay.seconds.to_string())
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
            ])
            .arg(&output)
            .output()
            .map_err(|e| e.to_string())?;
        if !export.status.success() {
            return Err(String::from_utf8_lossy(&export.stderr)
                .chars()
                .take(1200)
                .collect());
        }
        Ok(output.to_string_lossy().into_owned())
    })();
    // Keep replay running after a save attempt; the buffer is briefly paused while segments are joined.
    match start_replay_child(
        &app,
        &replay.directory,
        replay.seconds,
        replay.fps,
        replay.bitrate_mbps,
    ) {
        Ok(capture) => *active = Some(ReplaySession { capture, ..replay }),
        Err(error) => {
            return Err(format!(
                "Replay export ended, but the buffer could not restart: {error}"
            ));
        }
    }
    result
}

#[tauri::command]
pub fn clips_stop(state: State<'_, RecorderState>) -> Result<(), String> {
    let mut active = state.0.lock().map_err(|_| "Recorder state unavailable")?;
    let mut capture = active
        .take()
        .ok_or_else(|| "No recording is running".to_string())?;
    capture.stop()
}

#[tauri::command]
pub fn clips_is_recording(state: State<'_, RecorderState>) -> Result<bool, String> {
    let mut active = state.0.lock().map_err(|_| "Recorder state unavailable")?;
    Ok(active
        .as_mut()
        .is_some_and(|capture| capture.child.try_wait().ok().flatten().is_none()))
}

#[tauri::command]
pub fn clips_open(app: AppHandle, path: String) -> Result<(), String> {
    let folder = clip_dir(&app)?;
    let candidate = PathBuf::from(path)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let base = folder.canonicalize().map_err(|e| e.to_string())?;
    if !candidate.starts_with(base) {
        return Err("Clip path is outside the SLIPI clips folder".into());
    }
    norbanner_shell::launcher::open(&candidate.to_string_lossy()).map_err(|e| e.to_string())
}

fn checked_clip_path(app: &AppHandle, path: &str) -> Result<PathBuf, String> {
    let folder = clip_dir(app)?
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let candidate = PathBuf::from(path)
        .canonicalize()
        .map_err(|error| error.to_string())?;
    if !candidate.starts_with(folder)
        || !candidate.is_file()
        || !candidate
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"))
    {
        return Err("Clip path is outside the SLIPI clips folder".into());
    }
    Ok(candidate)
}

#[tauri::command]
pub fn clips_thumbnail(app: AppHandle, path: String) -> Result<Option<String>, String> {
    let candidate = checked_clip_path(&app, &path)?;
    let output = hidden_command(ffmpeg_path(&app)?)
        .args(["-hide_banner", "-loglevel", "error", "-ss", "1", "-i"])
        .arg(candidate)
        .args([
            "-frames:v",
            "1",
            "-vf",
            "scale=480:-2",
            "-f",
            "image2pipe",
            "-vcodec",
            "png",
            "pipe:1",
        ])
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() || output.stdout.is_empty() {
        return Ok(None);
    }
    Ok(Some(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(output.stdout)
    )))
}

#[tauri::command]
pub fn clips_duration(app: AppHandle, path: String) -> Result<Option<u64>, String> {
    let candidate = checked_clip_path(&app, &path)?;
    let output = hidden_command(ffmpeg_path(&app)?)
        .args(["-hide_banner", "-i"])
        .arg(candidate)
        .args(["-t", "0", "-f", "null", "-"])
        .output()
        .map_err(|error| error.to_string())?;
    let text = String::from_utf8_lossy(&output.stderr);
    let Some(start) = text.find("Duration: ") else {
        return Ok(None);
    };
    let value = text[start + 10..]
        .split([',', '\r', '\n'])
        .next()
        .unwrap_or_default()
        .trim();
    let parts: Vec<_> = value.split(':').collect();
    if parts.len() != 3 {
        return Ok(None);
    }
    let (Ok(hours), Ok(minutes), Ok(seconds)) = (
        parts[0].parse::<u64>(),
        parts[1].parse::<u64>(),
        parts[2].parse::<f64>(),
    ) else {
        return Ok(None);
    };
    Ok(Some(
        hours
            .saturating_mul(3600)
            .saturating_add(minutes.saturating_mul(60))
            .saturating_add(seconds.max(0.0).round() as u64),
    ))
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
        || !candidate
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"))
    {
        return Err("Clip path is outside the SLIPI clips folder".into());
    }
    let stem = name.trim().trim_end_matches(".mp4").trim();
    if stem.is_empty() || stem.len() > 120 || stem.chars().any(|ch| "\\/:*?\"<>|".contains(ch)) {
        return Err("Clip name is empty or contains unsupported characters".into());
    }
    let destination = folder.join(format!("{stem}.mp4"));
    if destination.exists() && destination != candidate {
        return Err("A clip with this name already exists".into());
    }
    fs::rename(candidate, destination).map_err(|error| error.to_string())
}

#[tauri::command]
pub fn clips_delete(app: AppHandle, path: String) -> Result<(), String> {
    let folder = clip_dir(&app)?;
    let candidate = PathBuf::from(path)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let base = folder.canonicalize().map_err(|e| e.to_string())?;
    if !candidate.starts_with(base) {
        return Err("Clip path is outside the SLIPI clips folder".into());
    }
    fs::remove_file(candidate).map_err(|e| e.to_string())
}

fn presentmon_path() -> Result<PathBuf, String> {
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
            let cells: Vec<_> = line
                .trim_end()
                .split(',')
                .map(|cell| cell.trim_matches('"').trim())
                .collect();
            if pid_column.is_none() {
                pid_column = cells
                    .iter()
                    .position(|cell| cell.eq_ignore_ascii_case("ProcessID"));
                time_column = cells.iter().position(|cell| {
                    cell.eq_ignore_ascii_case("MsBetweenPresents")
                        || cell.eq_ignore_ascii_case("FrameTime")
                });
            } else if let (Some(pi), Some(ti)) = (pid_column, time_column)
                && cells.len() > ti
                && let (Ok(pid), Ok(ms)) = (cells[pi].parse::<u32>(), cells[ti].parse::<f64>())
                && ms > 0.0
                && ms < 10_000.0
                && let Ok(mut queue) = frames.lock()
            {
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

fn tasklist_processes() -> Result<Vec<(String, u32)>, String> {
    let output = hidden_command("tasklist.exe")
        .args(["/FO", "CSV", "/NH"])
        .output()
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(text
        .lines()
        .filter_map(|line| {
            let cells: Vec<_> = line.trim_matches('"').split("\",\"").collect();
            Some((
                cells
                    .first()?
                    .trim_matches('"')
                    .strip_suffix(".exe")?
                    .to_owned(),
                cells.get(1)?.trim_matches('"').parse::<u32>().ok()?,
            ))
        })
        .collect())
}

#[tauri::command]
pub fn fps_overlay_set(
    app: AppHandle,
    fps: State<'_, FpsRuntime>,
    enabled: bool,
) -> Result<(), String> {
    if enabled {
        start_fps(&fps)?;
        if app.get_webview_window("fps-overlay").is_none() {
            let window = WebviewWindowBuilder::new(
                &app,
                "fps-overlay",
                WebviewUrl::App("index.html?fps=1".into()),
            )
            .data_directory(webview_data_dir(&app))
            .additional_browser_args(BROWSER_ARGS)
            .title("SLIPI FPS")
            .decorations(false)
            .transparent(true)
            .shadow(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .focused(false)
            .resizable(false)
            .inner_size(300.0, 62.0)
            .position(12.0, 12.0)
            .visible(true)
            .build()
            .map_err(|e| e.to_string())?;
            let position = fps_widget_settings().position as i32;
            if let Ok(Some(monitor)) = app.primary_monitor() {
                let size = monitor.size();
                let width = 300_i32;
                let height = 62_i32;
                let x = match position % 3 {
                    0 => 10,
                    1 => (size.width as i32 - width) / 2,
                    _ => size.width as i32 - width - 10,
                };
                let y = if position < 3 {
                    10
                } else {
                    size.height as i32 - height - 10
                };
                let _ = window.set_position(PhysicalPosition::new(x.max(0), y.max(0)));
            }
            window
                .set_ignore_cursor_events(true)
                .map_err(|e| e.to_string())?;
        }
    } else {
        if let Some(window) = app.get_webview_window("fps-overlay") {
            window.close().map_err(|e| e.to_string())?;
        }
        if let Ok(mut child) = fps.child.lock()
            && let Some(mut process) = child.take()
        {
            let _ = process.kill();
            let _ = process.wait();
        }
        if let Ok(mut frames) = fps.frames.lock() {
            frames.clear();
        }
    }
    Ok(())
}

#[tauri::command]
pub fn fps_overlay_is_enabled(app: AppHandle) -> bool {
    app.get_webview_window("fps-overlay").is_some()
}

#[tauri::command]
pub fn fps_current(
    fps: State<'_, FpsRuntime>,
    game: State<'_, GameRuntime>,
) -> Result<Option<u32>, String> {
    let name = game
        .0
        .lock()
        .map_err(|_| "Game runtime unavailable")?
        .as_ref()
        .map(|active| active.game.to_ascii_lowercase());
    let Some(name) = name else {
        return Ok(None);
    };
    let pids: Vec<_> = tasklist_processes()?
        .into_iter()
        .filter(|(process, _)| process.eq_ignore_ascii_case(&name))
        .map(|(_, pid)| pid)
        .collect();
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

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FpsWidgetStats {
    pub gpu_percent: Option<u32>,
    pub ping_ms: Option<u32>,
}

#[tauri::command]
pub fn fps_widget_stats() -> FpsWidgetStats {
    let gpu_percent = hidden_command("nvidia-smi.exe")
        .args([
            "--query-gpu=utilization.gpu",
            "--format=csv,noheader,nounits",
        ])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| {
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .next()
                .and_then(|line| line.trim().parse::<u32>().ok())
        });
    let ping_ms = hidden_command("ping.exe")
        .args(["-n", "1", "-w", "700", "1.1.1.1"])
        .output()
        .ok()
        .and_then(|output| {
            String::from_utf8_lossy(&output.stdout)
                .split_whitespace()
                .find_map(|token| {
                    let value = token
                        .split_once('=')
                        .map(|(_, value)| value)
                        .or_else(|| token.split_once('<').map(|(_, value)| value))?;
                    let digits: String = value
                        .chars()
                        .take_while(|character| character.is_ascii_digit())
                        .collect();
                    digits.parse::<u32>().ok()
                })
        });
    FpsWidgetStats {
        gpu_percent,
        ping_ms,
    }
}

fn legacy_setting(name: &str, fallback: &str) -> String {
    let Some(local) = local_app_data() else {
        return fallback.into();
    };
    fs::read_to_string(PathBuf::from(local).join("SLIPI CONTROL").join(name))
        .unwrap_or_else(|_| fallback.into())
        .trim()
        .to_owned()
}

#[tauri::command]
pub fn fps_widget_settings() -> FpsWidgetSettings {
    let read_bool = |name| legacy_setting(&format!("widget-{name}.txt"), "1") != "0";
    FpsWidgetSettings {
        cpu: read_bool("cpu"),
        gpu: read_bool("gpu"),
        ram: read_bool("ram"),
        ping: read_bool("ping"),
        size: legacy_setting("widget-size.txt", "12")
            .parse()
            .unwrap_or(12)
            .clamp(10, 20),
        alpha: legacy_setting("widget-alpha.txt", "150")
            .parse()
            .unwrap_or(150)
            .clamp(30, 255),
        position: legacy_setting("widgetpos.txt", "0")
            .parse()
            .unwrap_or(0)
            .min(5),
    }
}

#[tauri::command]
pub fn fps_widget_settings_save(settings: FpsWidgetSettings) -> Result<FpsWidgetSettings, String> {
    let root = local_app_data()
        .map(PathBuf::from)
        .ok_or("LOCALAPPDATA is unavailable")?
        .join("SLIPI CONTROL");
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    fs::write(
        root.join("widget-cpu.txt"),
        if settings.cpu { "1" } else { "0" },
    )
    .map_err(|e| e.to_string())?;
    fs::write(
        root.join("widget-gpu.txt"),
        if settings.gpu { "1" } else { "0" },
    )
    .map_err(|e| e.to_string())?;
    fs::write(
        root.join("widget-ram.txt"),
        if settings.ram { "1" } else { "0" },
    )
    .map_err(|e| e.to_string())?;
    fs::write(
        root.join("widget-ping.txt"),
        if settings.ping { "1" } else { "0" },
    )
    .map_err(|e| e.to_string())?;
    fs::write(
        root.join("widget-size.txt"),
        settings.size.clamp(10, 20).to_string(),
    )
    .map_err(|e| e.to_string())?;
    fs::write(
        root.join("widget-alpha.txt"),
        settings.alpha.clamp(30, 255).to_string(),
    )
    .map_err(|e| e.to_string())?;
    fs::write(
        root.join("widgetpos.txt"),
        settings.position.min(5).to_string(),
    )
    .map_err(|e| e.to_string())?;
    Ok(FpsWidgetSettings {
        size: settings.size.clamp(10, 20),
        alpha: settings.alpha.clamp(30, 255),
        position: settings.position.min(5),
        ..settings
    })
}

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
                .any(|arg| arg == "pad=ceil(iw/2)*2:ceil(ih/2)*2")
        );
        assert!(args.iter().any(|arg| arg == "expr:gte(t,n_forced*5)"));
        assert!(args.iter().any(|arg| arg == "-an"));
    }
}
