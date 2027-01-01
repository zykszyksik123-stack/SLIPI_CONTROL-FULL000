//! Bounded media library, protected retention and cancellable, verified exports.
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Emitter, Manager};

static STORE_LOCK: Mutex<()> = Mutex::new(());
static EDITOR_LOCK: Mutex<()> = Mutex::new(());
static EXPORT: OnceLock<Mutex<Option<ExportJob>>> = OnceLock::new();

fn store(app: &AppHandle) -> Result<PathBuf, String> {
    let root = match crate::features::portable_root() {
        Some(root) => root.join("app"),
        None => app.path().app_data_dir().map_err(|e| e.to_string())?,
    };
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    Ok(root)
}
fn hidden(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    command
}
fn read<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> Result<T, String> {
    if !path.exists() {
        return Ok(T::default());
    }
    serde_json::from_slice(&fs::read(path).map_err(|e| e.to_string())?)
        .map_err(|e| format!("Media settings could not be read: {e}"))
}
fn write<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let temp = path.with_extension("pending");
    fs::write(
        &temp,
        serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    fs::rename(temp, path).map_err(|e| e.to_string())
}
fn key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn stamp() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros()
}
fn kind(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "mp4" | "mkv" | "mov" | "webm" => Some("video"),
        "png" | "jpg" | "jpeg" | "webp" | "bmp" => Some("photo"),
        _ => None,
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MediaMetadata {
    pub favorite: bool,
    pub tags: Vec<String>,
}
type Metadata = BTreeMap<String, MediaMetadata>;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaItem {
    pub name: String,
    pub path: String,
    pub bytes: u64,
    pub modified_unix: u64,
    pub media_type: String,
    pub favorite: bool,
    pub tags: Vec<String>,
    pub fingerprint: String,
}
fn fingerprint(info: &fs::Metadata) -> String {
    format!(
        "{}:{}:{}",
        info.len(),
        info.modified()
            .unwrap_or(UNIX_EPOCH)
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        info.created()
            .unwrap_or(UNIX_EPOCH)
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    )
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LibraryQuery {
    page: usize,
    page_size: usize,
    query: String,
    sort: String,
    kind: String,
    favorites: bool,
    tag: String,
}
impl Default for LibraryQuery {
    fn default() -> Self {
        Self {
            page: 0,
            page_size: 4,
            query: String::new(),
            sort: "newest".into(),
            kind: "all".into(),
            favorites: false,
            tag: String::new(),
        }
    }
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaLibrary {
    items: Vec<MediaItem>,
    total: usize,
    matched: usize,
    page: usize,
    pages: usize,
    tags: Vec<String>,
}

fn scan(folder: &Path, metadata: &Metadata) -> Result<Vec<MediaItem>, String> {
    let mut items = Vec::new();
    for entry in fs::read_dir(folder)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
    {
        // Never follow directory junctions/symlinks for enumeration or retention.
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let path = entry.path();
        let Some(media_type) = kind(&path) else {
            continue;
        };
        let Ok(info) = entry.metadata() else {
            continue;
        };
        if info.len() == 0 {
            continue;
        }
        let canonical = path.canonicalize().map_err(|e| e.to_string())?;
        let meta = metadata.get(&key(&canonical)).cloned().unwrap_or_default();
        items.push(MediaItem {
            name: entry.file_name().to_string_lossy().into_owned(),
            path: canonical.to_string_lossy().into_owned(),
            bytes: info.len(),
            modified_unix: info
                .modified()
                .unwrap_or(UNIX_EPOCH)
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            media_type: media_type.into(),
            favorite: meta.favorite,
            tags: meta.tags,
            fingerprint: fingerprint(&info),
        });
    }
    Ok(items)
}
fn library(
    folder: &Path,
    metadata: &Metadata,
    query: &LibraryQuery,
) -> Result<MediaLibrary, String> {
    let mut items = scan(folder, metadata)?;
    let total = items.len();
    let tags = items
        .iter()
        .flat_map(|item| item.tags.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let search = query.query.trim().to_lowercase();
    items.retain(|item| {
        (!query.favorites || item.favorite)
            && (query.kind.is_empty() || query.kind == "all" || query.kind == item.media_type)
            && (query.tag.is_empty() || item.tags.contains(&query.tag))
            && (search.is_empty()
                || item.name.to_lowercase().contains(&search)
                || item
                    .tags
                    .iter()
                    .any(|tag| tag.to_lowercase().contains(&search)))
    });
    items.sort_by(|a, b| match query.sort.as_str() {
        "name" => a
            .name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.path.cmp(&b.path)),
        "size" => b.bytes.cmp(&a.bytes).then(b.path.cmp(&a.path)),
        _ => b
            .modified_unix
            .cmp(&a.modified_unix)
            .then(b.path.cmp(&a.path)),
    });
    let matched = items.len();
    let page_size = query.page_size.clamp(1, 4);
    let pages = matched.div_ceil(page_size).max(1);
    let page = query.page.min(pages - 1);
    let items = items
        .into_iter()
        .skip(page * page_size)
        .take(page_size)
        .collect();
    Ok(MediaLibrary {
        items,
        total,
        matched,
        page,
        pages,
        tags,
    })
}

#[tauri::command]
pub async fn media_library(app: AppHandle, query: LibraryQuery) -> Result<MediaLibrary, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _lock = STORE_LOCK.lock().map_err(|_| "Media store unavailable")?;
        library(
            &crate::features::clip_dir(&app)?,
            &read::<Metadata>(&store(&app)?.join("media-metadata.json"))?,
            &query,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
pub fn media_metadata_set(
    app: AppHandle,
    path: String,
    metadata: MediaMetadata,
) -> Result<(), String> {
    let _lock = STORE_LOCK.lock().map_err(|_| "Media store unavailable")?;
    let path = crate::features::checked_clip_path(&app, &path)?;
    let file = store(&app)?.join("media-metadata.json");
    let mut all: Metadata = read(&file)?;
    let tags = metadata
        .tags
        .into_iter()
        .map(|tag| tag.trim().chars().take(32).collect::<String>())
        .filter(|tag| !tag.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .take(12)
        .collect();
    all.insert(
        key(&path),
        MediaMetadata {
            favorite: metadata.favorite,
            tags,
        },
    );
    write(&file, &all)?;
    let _ = app.emit("slipi-clips-changed", ());
    Ok(())
}
pub(crate) fn metadata_renamed(app: &AppHandle, old: &Path, new: &Path) -> Result<(), String> {
    let _lock = STORE_LOCK.lock().map_err(|_| "Media store unavailable")?;
    let file = store(app)?.join("media-metadata.json");
    let mut all: Metadata = read(&file)?;
    if let Some(metadata) = all.remove(&key(old)) {
        all.insert(key(new), metadata);
        write(&file, &all)?;
    }
    Ok(())
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StoragePolicy {
    enabled: bool,
    max_days: u32,
    max_gib: u32,
}
impl Default for StoragePolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            max_days: 30,
            max_gib: 20,
        }
    }
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoragePlan {
    total_bytes: u64,
    protected_bytes: u64,
    delete_bytes: u64,
    candidates: Vec<MediaItem>,
    remaining_bytes: u64,
}
fn retention_plan(mut items: Vec<MediaItem>, policy: &StoragePolicy, clock: u64) -> StoragePlan {
    let total_bytes: u64 = items.iter().map(|i| i.bytes).sum();
    let protected_bytes: u64 = items.iter().filter(|i| i.favorite).map(|i| i.bytes).sum();
    items.sort_by_key(|i| (i.modified_unix, i.path.clone()));
    let mut remaining_bytes = total_bytes;
    let mut candidates = Vec::new();
    for item in items {
        // Only SLIPI-created completed files; leave imported files and very recent captures alone.
        if item.favorite
            || !item.name.starts_with("SLIPI_")
            || clock.saturating_sub(item.modified_unix) < 60
        {
            continue;
        }
        let expired = policy.max_days > 0
            && clock.saturating_sub(item.modified_unix) > u64::from(policy.max_days) * 86400;
        let over =
            policy.max_gib > 0 && remaining_bytes > u64::from(policy.max_gib) * 1024 * 1024 * 1024;
        if expired || over {
            remaining_bytes = remaining_bytes.saturating_sub(item.bytes);
            candidates.push(item);
        }
    }
    StoragePlan {
        total_bytes,
        protected_bytes,
        delete_bytes: total_bytes - remaining_bytes,
        candidates,
        remaining_bytes,
    }
}
#[tauri::command]
pub fn media_storage_settings(app: AppHandle) -> Result<StoragePolicy, String> {
    read(&store(&app)?.join("media-storage.json"))
}
#[tauri::command]
pub fn media_storage_save(
    app: AppHandle,
    mut policy: StoragePolicy,
) -> Result<StoragePolicy, String> {
    let _lock = STORE_LOCK.lock().map_err(|_| "Media store unavailable")?;
    policy.max_days = policy.max_days.min(3650);
    policy.max_gib = policy.max_gib.min(10000);
    if policy.enabled && policy.max_days == 0 && policy.max_gib == 0 {
        return Err("Choose a retention period or folder limit".into());
    }
    write(&store(&app)?.join("media-storage.json"), &policy)?;
    Ok(policy)
}
#[tauri::command]
pub async fn media_storage_preview(app: AppHandle) -> Result<StoragePlan, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _lock = STORE_LOCK.lock().map_err(|_| "Media store unavailable")?;
        let root = store(&app)?;
        Ok(retention_plan(
            scan(
                &crate::features::clip_dir(&app)?,
                &read::<Metadata>(&root.join("media-metadata.json"))?,
            )?,
            &read(&root.join("media-storage.json"))?,
            now(),
        ))
    })
    .await
    .map_err(|e| e.to_string())?
}
fn cleanup(app: &AppHandle, approved: Option<&BTreeMap<String, String>>) -> Result<usize, String> {
    let _lock = STORE_LOCK.lock().map_err(|_| "Media store unavailable")?;
    let root = store(app)?;
    let policy: StoragePolicy = read(&root.join("media-storage.json"))?;
    if approved.is_none() && !policy.enabled {
        return Ok(0);
    }
    let metadata: Metadata = read(&root.join("media-metadata.json"))?;
    let plan = retention_plan(
        scan(&crate::features::clip_dir(app)?, &metadata)?,
        &policy,
        now(),
    );
    let mut removed = 0;
    for item in plan.candidates {
        if approved.is_some_and(|items| items.get(&item.path) != Some(&item.fingerprint)) {
            continue;
        }
        let checked = crate::features::checked_clip_path(app, &item.path)?;
        // Recheck the exact file before deletion, while metadata/favorites are locked.
        if let Ok(info) = checked.metadata() {
            if fingerprint(&info) == item.fingerprint && fs::remove_file(&checked).is_ok() {
                removed += 1;
            }
        }
    }
    Ok(removed)
}
#[tauri::command]
pub async fn media_storage_cleanup(
    app: AppHandle,
    items: Vec<ApprovedMedia>,
) -> Result<usize, String> {
    tauri::async_runtime::spawn_blocking(move || {
        cleanup(
            &app,
            Some(
                &items
                    .into_iter()
                    .map(|item| (item.path, item.fingerprint))
                    .collect(),
            ),
        )
    })
    .await
    .map_err(|e| e.to_string())?
}
#[derive(Deserialize)]
pub struct ApprovedMedia {
    path: String,
    fingerprint: String,
}
pub(crate) fn apply_retention(app: &AppHandle) {
    let _ = cleanup(app, None);
}

fn duration(text: &str) -> Option<f64> {
    let value = text.split("Duration: ").nth(1)?.split(',').next()?.trim();
    let parts = value
        .split(':')
        .map(str::parse::<f64>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    if parts.len() != 3
        || parts.iter().any(|n| !n.is_finite() || *n < 0.0)
        || parts[1] >= 60.0
        || parts[2] >= 60.0
    {
        return None;
    }
    Some(parts[0] * 3600.0 + parts[1] * 60.0 + parts[2])
}
fn bounded(command: Command, log: &Path, timeout: Duration) -> Result<String, String> {
    bounded_cancelled(command, log, timeout, None)
}
fn bounded_cancelled(
    mut command: Command,
    log: &Path,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> Result<String, String> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err("EXPORT_CANCELLED".into());
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(
            fs::File::create(log).map_err(|e| e.to_string())?,
        ))
        .spawn()
        .map_err(|e| e.to_string())?;
    let start = Instant::now();
    let status = loop {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("EXPORT_CANCELLED".into());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < timeout => thread::sleep(Duration::from_millis(30)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("MEDIA_PROCESS_TIMEOUT".into());
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error.to_string());
            }
        }
    };
    let text = fs::read_to_string(log).unwrap_or_default();
    if !status.success() {
        return Err(format!(
            "FFmpeg failed: {}",
            text.chars()
                .rev()
                .take(1400)
                .collect::<String>()
                .chars()
                .rev()
                .collect::<String>()
        ));
    }
    Ok(text)
}
fn probe(ffmpeg: &Path, path: &Path, log: &Path) -> Result<f64, String> {
    let mut cmd = hidden(ffmpeg);
    cmd.args(["-hide_banner", "-i"])
        .arg(path)
        .args(["-t", "0", "-f", "null", "-"]);
    let text = bounded(cmd, log, Duration::from_secs(20))?;
    duration(&text)
        .filter(|n| *n > 0.0)
        .ok_or("Could not read the video duration".into())
}
fn probe_cancelled(
    ffmpeg: &Path,
    path: &Path,
    log: &Path,
    cancel: &AtomicBool,
) -> Result<f64, String> {
    let mut cmd = hidden(ffmpeg);
    cmd.args(["-hide_banner", "-i"])
        .arg(path)
        .args(["-t", "0", "-f", "null", "-"]);
    let text = bounded_cancelled(cmd, log, Duration::from_secs(20), Some(cancel))?;
    duration(&text)
        .filter(|n| *n > 0.0)
        .ok_or("Could not read the video duration".into())
}
fn bounds(from: f64, to: f64, total: f64) -> Result<f64, String> {
    if !from.is_finite() || !to.is_finite() || from < 0.0 || to - from < 0.1 || to > total + 0.05 {
        return Err("Choose a valid section of at least 0.1 seconds inside the video".into());
    }
    Ok(to.min(total) - from)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorPreview {
    data_url: String,
    from: f64,
    to: f64,
    total: f64,
}
#[tauri::command]
pub async fn media_editor_preview(
    app: AppHandle,
    path: String,
    at: f64,
) -> Result<EditorPreview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _lock = EDITOR_LOCK
            .lock()
            .map_err(|_| "Editor preview unavailable")?;
        let source = crate::features::checked_clip_path(&app, &path)?;
        let ffmpeg = crate::features::ffmpeg_path(&app)?;
        let root = store(&app)?;
        let log = root.join("editor-preview.log");
        let total = probe(&ffmpeg, &source, &log)?;
        if !at.is_finite() || at < 0.0 || at >= total {
            return Err("Preview position is outside the video".into());
        }
        let output = root.join(format!("editor-preview-{}.mp4", stamp()));
        let to = (at + 8.0).min(total);
        let mut command = hidden(&ffmpeg);
        command
            .args(["-y", "-hide_banner", "-loglevel", "error", "-ss"])
            .arg(format!("{at:.3}"))
            .arg("-i")
            .arg(source)
            .args([
                "-t",
                &format!("{:.3}", to - at),
                "-map",
                "0:v:0",
                "-map",
                "0:a:0?",
                "-c:a",
                "aac",
                "-b:a",
                "64k",
                "-vf",
                "scale=640:360:force_original_aspect_ratio=decrease,pad=ceil(iw/2)*2:ceil(ih/2)*2",
                "-r",
                "24",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-crf",
                "27",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "+faststart",
            ])
            .arg(&output);
        let result = bounded(command, &log, Duration::from_secs(45))
            .and_then(|_| fs::read(&output).map_err(|e| e.to_string()))
            .and_then(|bytes| {
                if bytes.len() > 12 * 1024 * 1024 {
                    Err("Preview is too large".into())
                } else {
                    Ok(EditorPreview {
                        data_url: format!(
                            "data:video/mp4;base64,{}",
                            base64::engine::general_purpose::STANDARD.encode(bytes)
                        ),
                        from: at,
                        to,
                        total,
                    })
                }
            });
        let _ = fs::remove_file(output);
        result
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportStatus {
    id: String,
    state: String,
    progress: f64,
    output: Option<String>,
    error: Option<String>,
}
struct ExportJob {
    cancel: Arc<AtomicBool>,
    status: Arc<Mutex<ExportStatus>>,
}
fn jobs() -> &'static Mutex<Option<ExportJob>> {
    EXPORT.get_or_init(|| Mutex::new(None))
}
fn update(status: &Arc<Mutex<ExportStatus>>, state: &str, progress: f64) {
    if let Ok(mut current) = status.lock() {
        current.state = state.into();
        current.progress = progress.clamp(0.0, 1.0);
    }
}

fn stage(
    mut command: Command,
    log: &Path,
    cancel: &AtomicBool,
    status: &Arc<Mutex<ExportStatus>>,
    seconds: f64,
    base: f64,
    weight: f64,
) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("EXPORT_CANCELLED".into());
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(
            fs::File::create(log).map_err(|e| e.to_string())?,
        ))
        .spawn()
        .map_err(|e| e.to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or("Missing FFmpeg progress stream")?;
    let progress = Arc::clone(status);
    let reader = thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some(value) = line
                .strip_prefix("out_time_us=")
                .and_then(|v| v.parse::<f64>().ok())
            {
                if let Ok(mut current) = progress.lock() {
                    current.progress = (base + weight * value / 1_000_000.0 / seconds)
                        .clamp(base, (base + weight).min(0.99));
                }
            }
        }
    });
    let start = Instant::now();
    let result = loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            break Err("EXPORT_CANCELLED".into());
        }
        match child.try_wait() {
            Ok(Some(exit)) => {
                break if exit.success() {
                    Ok(())
                } else {
                    Err(format!(
                        "FFmpeg failed: {}",
                        fs::read_to_string(log)
                            .unwrap_or_default()
                            .chars()
                            .take(1600)
                            .collect::<String>()
                    ))
                };
            }
            Ok(None) if start.elapsed() < Duration::from_secs(3600) => {
                thread::sleep(Duration::from_millis(70))
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err("MEDIA_PROCESS_TIMEOUT".into());
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(e.to_string());
            }
        }
    };
    let _ = reader.join();
    result
}
fn export_command(ffmpeg: &Path, source: &Path, from: f64, seconds: f64) -> Command {
    let mut cmd = hidden(ffmpeg);
    cmd.args([
        "-y",
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostats",
        "-progress",
        "pipe:1",
        "-i",
    ])
    .arg(source)
    .args([
        "-ss",
        &format!("{from:.6}"),
        "-t",
        &format!("{seconds:.6}"),
        "-map",
        "0:v:0",
        "-vf",
        "pad=ceil(iw/2)*2:ceil(ih/2)*2",
        "-c:v",
        "libx264",
        "-preset",
        "veryfast",
        "-pix_fmt",
        "yuv420p",
    ]);
    cmd
}
fn export_video(
    app: &AppHandle,
    path: &str,
    from: f64,
    to: f64,
    target_mib: Option<u32>,
    cancel: &AtomicBool,
    status: &Arc<Mutex<ExportStatus>>,
) -> Result<String, String> {
    let source = crate::features::checked_clip_path(app, path)?;
    if kind(&source) != Some("video") {
        return Err("Choose a video file".into());
    }
    let ffmpeg = crate::features::ffmpeg_path(app)?;
    let root = store(app)?;
    let id = stamp();
    let log = root.join(format!("export-{id}.log"));
    let pass = root.join(format!("export-{id}-pass"));
    let total = probe_cancelled(&ffmpeg, &source, &log, cancel)?;
    let seconds = bounds(from, to, total)?;
    let output = crate::features::clip_dir(app)?.join(format!("SLIPI_edit_{id}.mp4"));
    let pending = output.with_extension("mp4.exporting");
    let result = (|| {
        let mut command = export_command(&ffmpeg, &source, from, seconds);
        if let Some(mib) = target_mib.filter(|n| *n > 0) {
            if mib > 4096 {
                return Err("Target size must be between 1 and 4096 MiB".into());
            }
            let bitrate =
                (f64::from(mib) * 1024.0 * 1024.0 * 8.0 * 0.92 / seconds - 96_000.0).floor() as i64;
            if bitrate < 100_000 {
                return Err(
                    "Target size is too small. Choose a shorter section or a larger size".into(),
                );
            }
            command
                .args(["-b:v", &bitrate.to_string(), "-pass", "1", "-passlogfile"])
                .arg(&pass)
                .args(["-an", "-f", "null"])
                .arg(if cfg!(windows) { "NUL" } else { "/dev/null" });
            stage(command, &log, cancel, status, seconds, 0.0, 0.45)?;
            command = export_command(&ffmpeg, &source, from, seconds);
            command
                .args(["-b:v", &bitrate.to_string(), "-pass", "2", "-passlogfile"])
                .arg(&pass);
        } else {
            command.args(["-crf", "20"]);
        }
        command
            .args([
                "-map",
                "0:a?",
                "-c:a",
                "aac",
                "-b:a",
                "96k",
                "-movflags",
                "+faststart",
                "-f",
                "mp4",
            ])
            .arg(&pending);
        let compressed = target_mib.is_some_and(|n| n > 0);
        stage(
            command,
            &log,
            cancel,
            status,
            seconds,
            if compressed { 0.45 } else { 0.0 },
            if compressed { 0.5 } else { 0.95 },
        )?;
        if cancel.load(Ordering::Relaxed) {
            return Err("EXPORT_CANCELLED".into());
        }
        update(status, "verifying", 0.97);
        let exported = probe_cancelled(&ffmpeg, &pending, &log, cancel)?;
        if (exported - seconds).abs() > 0.2 {
            return Err(format!(
                "Export duration verification failed: expected {seconds:.3}s, got {exported:.3}s"
            ));
        }
        let bytes = pending.metadata().map_err(|e| e.to_string())?.len();
        if bytes == 0
            || target_mib.is_some_and(|mib| mib > 0 && bytes > u64::from(mib) * 1024 * 1024)
        {
            return Err(
                "Export exceeds the selected size. Choose a larger size or a shorter section"
                    .into(),
            );
        }
        let mut current = status.lock().map_err(|_| "Export state unavailable")?;
        if cancel.load(Ordering::Relaxed) {
            return Err("EXPORT_CANCELLED".into());
        }
        fs::rename(&pending, &output).map_err(|e| e.to_string())?;
        let output = output.to_string_lossy().into_owned();
        current.state = "done".into();
        current.progress = 1.0;
        current.output = Some(output.clone());
        Ok(output)
    })();
    if result.is_err() {
        let _ = fs::remove_file(pending);
    }
    for suffix in ["-0.log", "-0.log.mbtree"] {
        let _ = fs::remove_file(PathBuf::from(format!("{}{suffix}", pass.to_string_lossy())));
    }
    let _ = fs::remove_file(log);
    result
}
#[tauri::command]
pub fn media_export_start(
    app: AppHandle,
    path: String,
    from: f64,
    to: f64,
    target_mib: Option<u32>,
) -> Result<ExportStatus, String> {
    // Validate paths and numbers before scheduling any worker.
    crate::features::checked_clip_path(&app, &path)?;
    if !from.is_finite() || !to.is_finite() || from < 0.0 || to - from < 0.1 {
        return Err("Choose a valid video section".into());
    }
    let mut jobs = jobs().lock().map_err(|_| "Export state unavailable")?;
    if jobs.as_ref().is_some_and(|job| {
        job.status
            .lock()
            .is_ok_and(|status| matches!(status.state.as_str(), "running" | "verifying"))
    }) {
        return Err("An export is already running".into());
    }
    let initial = ExportStatus {
        id: stamp().to_string(),
        state: "running".into(),
        progress: 0.0,
        output: None,
        error: None,
    };
    let status = Arc::new(Mutex::new(initial.clone()));
    let cancel = Arc::new(AtomicBool::new(false));
    *jobs = Some(ExportJob {
        cancel: Arc::clone(&cancel),
        status: Arc::clone(&status),
    });
    thread::spawn(move || {
        let result = export_video(&app, &path, from, to, target_mib, &cancel, &status);
        if let Ok(mut current) = status.lock() {
            match result {
                Ok(output) => {
                    current.state = "done".into();
                    current.progress = 1.0;
                    current.output = Some(output.clone());
                    crate::session::record_event(
                        &app,
                        "clip-export",
                        "Video export completed",
                        Some(output),
                    );
                }
                Err(error) => {
                    current.state = if error == "EXPORT_CANCELLED" {
                        "cancelled"
                    } else {
                        "failed"
                    }
                    .into();
                    current.error = Some(error);
                }
            }
        }
        let _ = app.emit("slipi-clips-changed", ());
    });
    Ok(initial)
}
#[tauri::command]
pub fn media_export_status() -> Result<Option<ExportStatus>, String> {
    let jobs = jobs().lock().map_err(|_| "Export state unavailable")?;
    jobs.as_ref()
        .map(|job| {
            job.status
                .lock()
                .map(|s| s.clone())
                .map_err(|_| "Export state unavailable".into())
        })
        .transpose()
}
#[tauri::command]
pub fn media_export_cancel(id: String) -> Result<(), String> {
    let jobs = jobs().lock().map_err(|_| "Export state unavailable")?;
    if let Some(job) = jobs.as_ref() {
        if let Ok(status) = job.status.lock() {
            if status.id == id && matches!(status.state.as_str(), "running" | "verifying") {
                job.cancel.store(true, Ordering::Relaxed);
            }
        }
    }
    Ok(())
}

pub fn finish_on_exit() {
    let status = if let Ok(jobs) = jobs().lock() {
        jobs.as_ref().map(|job| {
            job.cancel.store(true, Ordering::Relaxed);
            Arc::clone(&job.status)
        })
    } else {
        None
    };
    if let Some(status) = status {
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline
            && status
                .lock()
                .is_ok_and(|value| matches!(value.state.as_str(), "running" | "verifying"))
        {
            thread::sleep(Duration::from_millis(40));
        }
    }
}

/// Runs only in an explicitly marked disposable portable profile. It uses the
/// same native command entry points and serialized shapes as the React UI.
pub async fn verify_pipeline(
    app: &AppHandle,
    root: &Path,
) -> Result<Vec<serde_json::Value>, String> {
    use serde_json::json;
    let canonical = root.canonicalize().map_err(|e| e.to_string())?;
    if !canonical.join("ALLOW_VERIFICATION").is_file()
        || crate::features::portable_root()
            .and_then(|p| p.canonicalize().ok())
            .as_ref()
            != Some(&canonical)
    {
        return Err("Media verification requires a marked isolated data directory".into());
    }
    let folder = crate::features::clip_dir(app)?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if !folder.starts_with(&canonical) {
        return Err("Verification media folder is outside the isolated profile".into());
    }
    let mut checks = Vec::new();
    let prefix = format!("SLIPI_verify_{}", stamp());
    let source = folder.join(format!("{prefix}_source.mp4"));
    let source_text = source.to_string_lossy().into_owned();
    let log = store(app)?.join("verify-media.log");
    let ffmpeg = crate::features::ffmpeg_path(app)?;
    let command_ffmpeg = ffmpeg.clone();
    let command_source = source.clone();
    let command_log = log.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut make = hidden(command_ffmpeg);
        make.args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x180:rate=30",
            "-t",
            "6",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(command_source);
        bounded(make, &command_log, Duration::from_secs(30))
    })
    .await
    .map_err(|e| e.to_string())??;
    let mut created = vec![source.clone()];
    let result=async {
        for index in 0..11{let path=folder.join(format!("{prefix}_page_{index:02}.mp4"));fs::write(&path,[index as u8;10]).map_err(|e|e.to_string())?;created.push(path);}
        media_metadata_set(app.clone(),source_text.clone(),MediaMetadata{favorite:true,tags:vec!["verification-win".into()]})?;
        let mut seen=BTreeSet::new();let mut pages=0;for page in 0..3{let query:LibraryQuery=serde_json::from_value(json!({"page":page,"pageSize":4,"query":prefix,"sort":"name"})).map_err(|e|e.to_string())?;let response=media_library(app.clone(),query).await?;pages=response.pages;for item in response.items{seen.insert(item.path);}}
        checks.push(json!({"name":"media horizontal pagination","passed":seen.len()==12&&pages==3,"detail":format!("{} unique files across {} pages, four cards per page",seen.len(),pages)}));
        let query:LibraryQuery=serde_json::from_value(json!({"page":0,"pageSize":4,"favorites":true,"tag":"verification-win","query":prefix})).map_err(|e|e.to_string())?;let favorite=media_library(app.clone(),query).await?;
        checks.push(json!({"name":"media favorite and tag persistence","passed":favorite.matched==1&&favorite.items[0].favorite&&favorite.items[0].tags==["verification-win"],"detail":"Native metadata command, JSON persistence, combined favorite/tag filter"}));
        let preview=media_editor_preview(app.clone(),source_text.clone(),0.5).await?;let preview_json=serde_json::to_value(&preview).map_err(|e|e.to_string())?;
        checks.push(json!({"name":"media editor playable preview","passed":preview.data_url.starts_with("data:video/mp4;base64,")&&(preview.total-6.0).abs()<0.1&&preview_json.get("dataUrl").is_some(),"detail":format!("Bounded H.264 preview: {} characters, total {:.3}s",preview.data_url.len(),preview.total)}));
        let initial=media_export_start(app.clone(),source_text.clone(),0.733,3.267,Some(1))?;let started=Instant::now();let completed=loop{let status=media_export_status()?.ok_or("Missing export job")?;if !matches!(status.state.as_str(),"running"|"verifying"){break status;}if started.elapsed()>Duration::from_secs(90){media_export_cancel(initial.id.clone())?;return Err("Verification export timed out".into());}tauri::async_runtime::spawn_blocking(||thread::sleep(Duration::from_millis(100))).await.map_err(|e|e.to_string())?;};
        if let Some(output)=completed.output.as_ref(){let output=PathBuf::from(output);created.push(output.clone());let total=probe(&ffmpeg,&output,&log)?;let bytes=output.metadata().map_err(|e|e.to_string())?.len();checks.push(json!({"name":"media precise compressed export","passed":completed.state=="done"&&(total-2.534).abs()<0.1&&bytes<=1024*1024,"detail":format!("from=.733 to=3.267, duration={total:.3}s, size={bytes} bytes, target <=1MiB, two-pass encoding and verification")}));}else{return Err(format!("Verification export failed: {:?}",completed.error));}
        let cancel_job=media_export_start(app.clone(),source_text.clone(),0.0,5.0,Some(1))?;media_export_cancel(cancel_job.id)?;let started=Instant::now();let cancelled=loop{let status=media_export_status()?.ok_or("Missing cancelled job")?;if !matches!(status.state.as_str(),"running"|"verifying"){break status;}if started.elapsed()>Duration::from_secs(15){return Err("Cancel verification timed out".into());}tauri::async_runtime::spawn_blocking(||thread::sleep(Duration::from_millis(70))).await.map_err(|e|e.to_string())?;};
        checks.push(json!({"name":"media export cancellation","passed":cancelled.state=="cancelled"&&cancelled.output.is_none(),"detail":format!("state={}, elapsed={}ms",cancelled.state,started.elapsed().as_millis())}));
        let policy_file=store(app)?.join("media-storage.json");let saved_policy=fs::read(&policy_file).ok();
        let old=folder.join(format!("{prefix}_old.mp4"));let protected=folder.join(format!("{prefix}_protected.mp4"));for path in [&old,&protected]{fs::write(path,[1;12]).map_err(|e|e.to_string())?;let file=fs::File::options().write(true).open(path).map_err(|e|e.to_string())?;file.set_times(fs::FileTimes::new().set_modified(UNIX_EPOCH+Duration::from_secs(now().saturating_sub(3*86400)))) .map_err(|e|e.to_string())?;created.push(path.clone());}
        media_metadata_set(app.clone(),protected.to_string_lossy().into_owned(),MediaMetadata{favorite:true,tags:vec![]})?;media_storage_save(app.clone(),StoragePolicy{enabled:false,max_days:1,max_gib:0})?;
        let approved=vec![&old,&protected].into_iter().map(|path|Ok(ApprovedMedia{path:path.canonicalize().map_err(|e|e.to_string())?.to_string_lossy().into_owned(),fingerprint:fingerprint(&path.metadata().map_err(|e|e.to_string())?)})).collect::<Result<Vec<_>,String>>()?;
        let old_modified=old.metadata().and_then(|info|info.modified()).map_err(|e|e.to_string())?;
        fs::write(&old,[2;13]).map_err(|e|e.to_string())?;fs::File::options().write(true).open(&old).and_then(|file|file.set_times(fs::FileTimes::new().set_modified(old_modified))).map_err(|e|e.to_string())?;
        let stale_deletion=media_storage_cleanup(app.clone(),approved).await?;
        checks.push(json!({"name":"media retention rejects changed preview file","passed":stale_deletion==0&&old.exists()&&protected.exists(),"detail":"A planned file was replaced while retaining its old timestamp; the stale fingerprint was rejected"}));
        let refreshed=vec![&old,&protected].into_iter().map(|path|Ok(ApprovedMedia{path:path.canonicalize().map_err(|e|e.to_string())?.to_string_lossy().into_owned(),fingerprint:fingerprint(&path.metadata().map_err(|e|e.to_string())?)})).collect::<Result<Vec<_>,String>>()?;
        let deletion=media_storage_cleanup(app.clone(),refreshed).await;
        if let Some(bytes)=saved_policy{fs::write(&policy_file,bytes).map_err(|e|e.to_string())?;}else{let _=fs::remove_file(&policy_file);}
        checks.push(json!({"name":"media safe retention protects favorite","passed":deletion?==1&&!old.exists()&&protected.exists(),"detail":"Only the approved old test file was deleted; an equally old favorite remains protected"}));
        Ok::<(),String>(())
    }.await;
    finish_on_exit();
    for path in created {
        let _ = fs::remove_file(path);
    }
    let _ = fs::remove_file(log);
    result?;
    Ok(checks)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(name: &str, bytes: u64, modified: u64, favorite: bool) -> MediaItem {
        MediaItem {
            name: name.into(),
            path: name.into(),
            bytes,
            modified_unix: modified,
            media_type: "video".into(),
            favorite,
            tags: vec![],
            fingerprint: format!("{bytes}:{modified}"),
        }
    }
    #[test]
    fn retention_protects_favorites_imports_and_new_files() {
        let policy = StoragePolicy {
            enabled: true,
            max_days: 1,
            max_gib: 1,
        };
        let plan = retention_plan(
            vec![
                item("SLIPI_old.mp4", 2 << 30, 1, false),
                item("SLIPI_star.mp4", 2 << 30, 1, true),
                item("holiday.mp4", 2 << 30, 1, false),
                item("SLIPI_current.mp4", 2 << 30, 200_000, false),
            ],
            &policy,
            200_010,
        );
        assert_eq!(plan.candidates.len(), 1);
        assert_eq!(plan.candidates[0].name, "SLIPI_old.mp4");
        assert_eq!(plan.protected_bytes, 2 << 30);
    }
    #[test]
    fn trim_rejects_invalid_or_outside_ranges() {
        for (from, to, total) in [
            (f64::NAN, 3., 4.),
            (-1., 3., 4.),
            (3., 2., 4.),
            (0., 5., 4.),
            (1., 1.01, 4.),
        ] {
            assert!(bounds(from, to, total).is_err());
        }
        assert_eq!(bounds(1.25, 2.75, 4.).unwrap(), 1.5);
    }
    #[test]
    fn pages_reach_every_file_without_deleting_or_repeating() {
        let root = std::env::temp_dir().join(format!("slipi-pages-{}", stamp()));
        fs::create_dir_all(&root).unwrap();
        for index in 0..23 {
            fs::write(
                root.join(format!("SLIPI_{index:02}.mp4")),
                [index as u8; 10],
            )
            .unwrap();
        }
        let mut paths = BTreeSet::new();
        for page in 0..6 {
            let result = library(
                &root,
                &Metadata::new(),
                &LibraryQuery {
                    page,
                    page_size: 4,
                    sort: "name".into(),
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(result.pages, 6);
            for item in result.items {
                assert!(paths.insert(item.path));
            }
        }
        assert_eq!(paths.len(), 23);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 23);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn metadata_filter_search_and_out_of_range_page_are_stable() {
        let root = std::env::temp_dir().join(format!("slipi-filter-{}", stamp()));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("SLIPI_a.mp4");
        fs::write(&path, [1; 10]).unwrap();
        let mut metadata = Metadata::new();
        metadata.insert(
            key(&path.canonicalize().unwrap()),
            MediaMetadata {
                favorite: true,
                tags: vec!["win".into()],
            },
        );
        let page = library(
            &root,
            &metadata,
            &LibraryQuery {
                page: 999,
                page_size: 4,
                query: "win".into(),
                favorites: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(page.page, 0);
        assert_eq!(page.matched, 1);
        assert!(page.items[0].favorite);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    #[ignore = "requires installed FFmpeg via SLIPI_FFMPEG_TEST_BIN"]
    fn real_ffmpeg_trim_checks_duration_and_cancel_terminates_child() {
        let ffmpeg = PathBuf::from(
            std::env::var_os("SLIPI_FFMPEG_TEST_BIN").expect("SLIPI_FFMPEG_TEST_BIN"),
        );
        let root = std::env::temp_dir().join(format!("slipi-export-check-{}", stamp()));
        fs::create_dir_all(&root).unwrap();
        let source = root.join("source.mp4");
        let log = root.join("test.log");
        let mut make = hidden(&ffmpeg);
        make.args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x90:rate=30",
            "-t",
            "4",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&source);
        bounded(make, &log, Duration::from_secs(20)).unwrap();
        let target = root.join("trim.mp4");
        let mut command = export_command(&ffmpeg, &source, 0.733, 1.567);
        command.args(["-an", "-crf", "20"]).arg(&target);
        let status = Arc::new(Mutex::new(ExportStatus {
            id: "test".into(),
            state: "running".into(),
            progress: 0.0,
            output: None,
            error: None,
        }));
        stage(
            command,
            &log,
            &AtomicBool::new(false),
            &status,
            1.567,
            0.0,
            0.95,
        )
        .unwrap();
        let actual = probe(&ffmpeg, &target, &log).unwrap();
        assert!((actual - 1.567).abs() < 0.08, "actual={actual}");
        let mut slow = hidden(&ffmpeg);
        slow.args([
            "-re",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x90:rate=30",
            "-t",
            "30",
            "-progress",
            "pipe:1",
            "-f",
            "null",
        ])
        .arg(if cfg!(windows) { "NUL" } else { "/dev/null" });
        let cancel=Arc::new(AtomicBool::new(false));
        let signal=Arc::clone(&cancel);
        let canceller=thread::spawn(move||{thread::sleep(Duration::from_millis(250));signal.store(true,Ordering::Relaxed);});
        let start = Instant::now();
        assert_eq!(
            stage(slow, &log, &cancel, &status, 30., 0., 1.).unwrap_err(),
            "EXPORT_CANCELLED"
        );
        canceller.join().unwrap();
        assert!(start.elapsed() < Duration::from_secs(3));
        fs::remove_dir_all(root).unwrap();
    }
}
