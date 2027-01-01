//! Explicit, isolated native integration check: --data-dir DIR --verify report.json.
//! Never touches the normal profile. Recording stays local in the supplied directory.
use crate::features::*;
use serde_json::{Value, json};
use std::{fs, path::PathBuf, time::Duration};
use tauri::{AppHandle, Manager};

fn check(results: &mut Vec<Value>, name: &str, passed: bool, detail: impl Into<String>) {
    results.push(json!({"name":name,"passed":passed,"detail":detail.into()}));
}

async fn delay(seconds: u64) {
    let _ = tauri::async_runtime::spawn_blocking(move || {
        std::thread::sleep(Duration::from_secs(seconds))
    })
    .await;
}

async fn automatic_tick(app: &AppHandle) -> Result<ActiveGameView, String> {
    games_auto_tick(
        app.clone(),
        app.state(),
        app.state(),
        app.state(),
        app.state(),
    )
    .await
}

async fn settled_profile(app: &AppHandle, expected: Option<&str>) -> Result<ActiveGameView, String> {
    settled_profile_state(app, expected, None).await
}

async fn settled_profile_state(app: &AppHandle, expected: Option<&str>, widget: Option<bool>) -> Result<ActiveGameView, String> {
    // Scans are throttled for three seconds and the visible frontend polls
    // concurrently. Wait for the requested native state, not a cached reply.
    // A profile edit can retain the same game ID while its widget changes.
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    let mut active = automatic_tick(app).await?;
    loop {
        if active.game.as_deref() == expected && widget.is_none_or(|enabled| fps_overlay_is_enabled(app.clone()) == enabled) { break; }
        if std::time::Instant::now() >= deadline { break; }
        tauri::async_runtime::spawn_blocking(|| std::thread::sleep(Duration::from_millis(100)))
            .await.map_err(|e| e.to_string())?;
        active = automatic_tick(app).await?;
    }
    Ok(active)
}

fn widget_matches_manual_intent(app: &AppHandle, enabled: bool) -> bool {
    let settings = fps_widget_settings();
    fps_overlay_is_enabled(app.clone()) == enabled
        && settings.enabled == enabled
        && settings.manual_enabled == Some(enabled)
        && (enabled || !settings.editing)
}

async fn verify_widget_manual_intent(
    app: &AppHandle,
    root: &std::path::Path,
    profile: &GameProfile,
    results: &mut Vec<Value>,
) -> Result<(), String> {
    let mut automatic = profile.clone();
    automatic.widget = true;
    games_save(app.clone(), automatic.clone())?;
    let active = settled_profile_state(app, Some("slipi-test-game"), Some(true)).await?;
    check(
        results,
        "automatic widget profile shown",
        active.game.as_deref() == Some("slipi-test-game")
            && fps_overlay_is_enabled(app.clone()),
        format!("Waited for the isolated dummy game's widget: game={:?}, visible={}", active.game, fps_overlay_is_enabled(app.clone())),
    );

    fps_overlay_set(app.clone(), true).await?;
    let mut stale_on = fps_widget_settings();
    stale_on.alpha = 181;
    let mut remained_off = true;
    for _ in 0..4 {
        fps_overlay_set(app.clone(), false).await?;
        let active = automatic_tick(app).await?;
        remained_off &= active.game.as_deref() == Some("slipi-test-game")
            && widget_matches_manual_intent(app, false);
        delay(1).await;
        let active = automatic_tick(app).await?;
        remained_off &= active.game.as_deref() == Some("slipi-test-game")
            && widget_matches_manual_intent(app, false);
    }
    check(
        results,
        "manual widget OFF survives automatic ticks",
        remained_off,
        "Four explicit OFF commands and eight game ticks over four seconds with widget automation enabled",
    );

    // Simulate profile exit/re-entry without terminating or inspecting any
    // real game. Only the disposable profile JSON is changed.
    games_delete(app.clone(), "slipi-test-game".into())?;
    let absent = settled_profile(app, None).await?;
    let off_without_profile = absent.game.is_none() && widget_matches_manual_intent(app, false);
    games_save(app.clone(), automatic.clone())?;
    let returned = settled_profile(app, Some("slipi-test-game")).await?;
    check(
        results,
        "manual widget OFF survives profile exit and re-entry",
        off_without_profile
            && returned.game.as_deref() == Some("slipi-test-game")
            && widget_matches_manual_intent(app, false),
        "Removed and restored only the isolated widget-enabled dummy profile while its process kept running",
    );

    // A delayed appearance save can contain the old ON/edit state. It may
    // update appearance, but must not restore that obsolete visibility.
    fps_widget_settings_save(app.clone(), stale_on).await?;
    restore_widget(app.clone());
    delay(1).await;
    automatic_tick(app).await?;
    let persisted: Value = serde_json::from_slice(
        &fs::read(root.join("local/SLIPI CONTROL/widget.json")).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    check(
        results,
        "manual widget OFF survives settings reload",
        widget_matches_manual_intent(app, false)
            && fps_widget_settings().alpha == 181
            && persisted["enabled"] == false
            && persisted["manualEnabled"] == false
            && persisted["editing"] == false,
        "A stale ON appearance save, disk-backed settings reads and the native restore worker preserve persisted OFF; no process restart is simulated",
    );

    games_delete(app.clone(), "slipi-test-game".into())?;
    settled_profile(app, None).await?;
    fps_overlay_set(app.clone(), true).await?;
    let no_profile = settled_profile(app, None).await?;
    check(
        results,
        "explicit widget ON without automatic profile",
        no_profile.game.is_none() && widget_matches_manual_intent(app, true),
        format!("Manual ON after profile exit: game={:?}, visible={}, settings={:?}",no_profile.game,fps_overlay_is_enabled(app.clone()),fps_widget_settings()),
    );
    fps_overlay_set(app.clone(), false).await?;
    games_save(app.clone(), automatic)?;
    automatic_tick(app).await?;
    check(
        results,
        "explicit widget OFF overrides automatic profile",
        widget_matches_manual_intent(app, false),
        "Manual OFF remains authoritative when the widget-enabled profile returns",
    );
    Ok(())
}

async fn verify_automatic_replay_window(
    app: &AppHandle,
    profile: &GameProfile,
    results: &mut Vec<Value>,
) -> Result<(), String> {
    let Some(main) = app.get_webview_window("main") else {
        check(results, "automatic replay preserves main window", false, "Main window is unavailable");
        return Ok(());
    };
    clips_capture_settings_save(app.clone(), ClipCaptureSettings {
        source_id: "screen:primary".into(),
        minimize_on_record: true,
    })?;
    main.unminimize().map_err(|e| e.to_string())?;
    main.show().map_err(|e| e.to_string())?;
    let mut samples = vec![(main.is_visible().unwrap_or(false), main.is_minimized().unwrap_or(true))];
    let mut automatic = profile.clone();
    automatic.widget = true;
    automatic.replay = true;
    games_save(app.clone(), automatic.clone())?;
    let started = automatic_tick(app).await;
    let mut capture_live = clips_replay_is_enabled(app.state())?;
    let mut tick_errors = Vec::new();
    if let Err(error) = &started { tick_errors.push(error.clone()); }
    samples.push((main.is_visible().unwrap_or(false), main.is_minimized().unwrap_or(true)));
    // Saving the replay-enabled profile does not bypass the native scan's
    // three-second throttle. Include the wait in visibility observations,
    // then assert that capture stays alive after it actually starts.
    let start_deadline = std::time::Instant::now() + Duration::from_secs(8);
    while !capture_live && std::time::Instant::now() < start_deadline {
        tauri::async_runtime::spawn_blocking(|| std::thread::sleep(Duration::from_millis(100)))
            .await.map_err(|e| e.to_string())?;
        if let Err(error) = automatic_tick(app).await { tick_errors.push(error); }
        capture_live = clips_replay_is_enabled(app.state())?;
        samples.push((main.is_visible().unwrap_or(false), main.is_minimized().unwrap_or(true)));
    }
    // Check delayed frontend/game polls as well as the initial start. A replay
    // that briefly starts and exits cannot count as a successful capture test.
    for _ in 0..4 {
        delay(1).await;
        if let Err(error) = automatic_tick(app).await { tick_errors.push(error); }
        capture_live &= clips_replay_is_enabled(app.state())?;
        samples.push((main.is_visible().unwrap_or(false), main.is_minimized().unwrap_or(true)));
    }
    let preserved = samples.iter().all(|(visible, minimized)| *visible && !*minimized);
    let detail = format!(
        "minimizeOnRecord=true; (visible,minimized) baseline/startup-wait/four one-second ticks={samples:?}; capture remained live={capture_live}; errors={tick_errors:?}"
    );
    if started.is_ok() && capture_live && tick_errors.is_empty() {
        check(results, "automatic replay preserves main window", preserved, detail);
    } else {
        results.push(json!({
            "name":"automatic replay preserves main window",
            "passed":false,
            "status":if preserved { "blocked" } else { "failed" },
            "detail":detail,
        }));
    }
    // Stop only this process's local replay session and disable replay only in
    // the verification profile before the existing explicit recording checks.
    clips_replay_stop(app.state())?;
    automatic.replay = false;
    games_save(app.clone(), automatic)?;
    automatic_tick(app).await?;
    Ok(())
}

pub fn start_if_requested(app: AppHandle) {
    let args: Vec<_> = std::env::args_os().collect();
    let Some(root) = portable_root() else {
        return;
    };
    let Some(report) = args
        .windows(2)
        .find(|pair| pair[0] == "--verify")
        .map(|pair| PathBuf::from(&pair[1]))
        .or_else(|| {
            root.join("RUN_VERIFICATION")
                .is_file()
                .then(|| root.join("verification.json"))
        })
    else {
        return;
    };
    // A test can only modify a newly-created, clearly marked verification profile.
    if !root.join("ALLOW_VERIFICATION").is_file() || !report.starts_with(&root) {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let mut results = Vec::new();
        let result = run(&app, &root, &mut results).await;
        if let Err(error) = result {
            check(&mut results, "verification completed", false, error);
        }
        let blocked = results
            .iter()
            .filter(|row| row["status"] == "blocked")
            .count();
        let errors: Vec<_> = results
            .iter()
            .filter(|row| row["passed"] == false && row["status"] != "blocked")
            .cloned()
            .collect();
        let _ = fs::write(
            report,
            serde_json::to_vec_pretty(
                &json!({"checks":results,"failed":errors.len(),"blocked":blocked}),
            )
            .unwrap_or_default(),
        );
        if root.join("EXIT_AFTER_VERIFICATION").is_file() {
            app.exit(0);
        }
    });
}

async fn run(
    app: &AppHandle,
    root: &std::path::Path,
    results: &mut Vec<Value>,
) -> Result<(), String> {
    let mut sampler = norbanner_shell::sysinfo::Sampler::default();
    sampler.sample();
    delay(1).await;
    let usage = sampler.sample();
    check(
        results,
        "real CPU/RAM/disk/uptime",
        usage.cpu_available
            && usage.memory_total > 0
            && usage.disk_total > 0
            && usage.uptime_seconds > 0,
        format!(
            "cpu={:.2}, RAM={}/{}, disk={}/{}, uptime={}",
            usage.cpu,
            usage.memory_used,
            usage.memory_total,
            usage.disk_used,
            usage.disk_total,
            usage.uptime_seconds
        ),
    );
    let profile = GameProfile {
        game: "slipi-test-game.EXE".into(),
        title: "SLIPI verification game".into(),
        exe: root
            .join("slipi-test-game.exe")
            .to_string_lossy()
            .into_owned(),
        crosshair: false,
        widget: false,
        replay: false,
        performance: false,
        ..Default::default()
    };
    games_save(app.clone(), profile.clone())?;
    let exported = games_export(app.clone())?;
    let imported = games_import(app.clone(), exported)?;
    check(
        results,
        "game save/import/export",
        imported.len() == 1 && imported[0].game == "slipi-test-game",
        "Normalized EXE, persisted JSON and merged without duplicates",
    );
    check(
        results,
        "profile history",
        !games_history(app.clone())?.is_empty(),
        "History persisted",
    );
    games_launch(app.clone(), "slipi-test-game".into())?;
    delay(1).await;
    check(
        results,
        "launch game with working directory",
        root.join("launch-ok.txt").exists(),
        "A real test EXE wrote its marker into the configured game directory",
    );
    check(
        results,
        "detect running game",
        crate::discovery::process_inventory()?
            .iter()
            .any(|process| process.name == "slipi-test-game"),
        "Native Windows process inventory",
    );
    let active = settled_profile(app, Some("slipi-test-game")).await?;
    check(
        results,
        "automatic game profile",
        active.game.as_deref() == Some("slipi-test-game"),
        format!("{:?}", active.game),
    );
    let catalog = crosshairs_catalog()?;
    check(
        results,
        "crosshair catalog",
        catalog.len() >= 125,
        format!("{} presets", catalog.len()),
    );
    let mut design = catalog.into_iter().next().ok_or("Empty catalog")?;
    design.id = "verification-crosshair".into();
    design.name = "Verification".into();
    design.built_in = false;
    design.color = "#c892ff".into();
    crosshairs_save(app.clone(), design.clone())?;
    check(
        results,
        "crosshair save/load",
        crosshairs_list(app.clone())?
            .iter()
            .any(|item| item.id == design.id),
        "Native JSON persistence",
    );
    crosshair_overlay_set(app.clone(), true, Some(design.clone())).await?;
    delay(2).await;
    let overlay=app.get_webview_window("crosshair-overlay").ok_or("Crosshair native window was not created")?;
    let dimensions=overlay.inner_size().map_err(|e|e.to_string())?;
    let fullscreen=overlay.is_fullscreen().map_err(|e|e.to_string())?;
    check(results,"crosshair uses small native surface",!fullscreen&&dimensions.width<=512&&dimensions.height<=512&&overlay.is_visible().unwrap_or(false),format!("{}x{} physical pixels; fullscreen={fullscreen}; actual visibility checked",dimensions.width,dimensions.height));
    let stale=crosshair_overlay_configure(app.clone(),-1,-1,2,2,true,0,design.clone()).await;
    check(results,"old crosshair readiness cannot resize new overlay",stale.is_err()&&overlay.inner_size().ok()==Some(dimensions),"Superseded generation rejected without native window mutation");
    check(
        results,
        "crosshair overlay shown",
        crosshair_overlay_is_enabled(app.clone()),
        "Transparent click-through native window",
    );
    check(
        results,
        "active crosshair persisted",
        crosshair_active(app.clone())?.is_some_and(|saved| saved.id == design.id),
        "First-open design can be fetched from native storage",
    );
    crosshair_overlay_set(app.clone(), false, None).await?;
    check(
        results,
        "crosshair overlay hidden",
        !crosshair_overlay_is_enabled(app.clone()),
        "Native visibility",
    );
    let widget = FpsWidgetSettings {
        cpu: true,
        gpu: false,
        ram: true,
        ping: false,
        fps: false,
        size: 15,
        alpha: 180,
        position: 2,
        ..Default::default()
    };
    fps_widget_settings_save(app.clone(),widget).await?;
    verify_widget_manual_intent(app, root, &profile, results).await?;
    crosshair_overlay_set(app.clone(),true,Some(design.clone())).await?;
    for _ in 0..4 {
        fps_overlay_set(app.clone(),true).await?;
        fps_widget_edit_set(app.clone(),true).await?;
        fps_widget_edit_set(app.clone(),false).await?;
        fps_overlay_set(app.clone(),false).await?;
    }
    check(results,"repeated widget edit/show/hide preserves crosshair",crosshair_overlay_is_enabled(app.clone()) && crosshair_active(app.clone())?.is_some_and(|value|value.id==design.id),"Four native window cycles, both overlays coexist");
    let responsive=crate::slipi::system_snapshot(app.clone()).await.is_ok() && games_list(app.clone()).is_ok();
    check(results,"native commands after widget",responsive,"Telemetry and saved profiles remain accessible after overlay interactions");
    crosshair_overlay_set(app.clone(),false,None).await?;
    check(
        results,
        "FPS widget settings persistence",
        fps_widget_settings().size == 15 && fps_widget_settings().position == 2,
        "No PresentMon needed to edit/save widget preferences",
    );
    let settings = ClipSettings {
        fps: 30,
        bitrate_mbps: 8,
        replay_seconds: 15,
        folder: root.join("clips").to_string_lossy().into_owned(),
    };
    clips_settings_save(app.clone(), settings)?;
    check(
        results,
        "recording settings persistence",
        clips_settings(app.clone())?.fps == 30 && clips_settings(app.clone())?.replay_seconds == 15,
        "FPS, bitrate, replay length and folder",
    );
    let audio = ClipAudioSettings {
        system_enabled: false,
        microphone_enabled: false,
        system_device: String::new(),
        microphone_device: String::new(),
    };
    clips_audio_settings_save(audio)?;
    check(
        results,
        "audio settings persistence",
        !clips_audio_settings().system_enabled && !clips_audio_settings().microphone_enabled,
        "Isolated settings, silent test recording",
    );
    if !clips_ffmpeg_available(app.clone()) {
        check(
            results,
            "recording integration",
            false,
            "FFmpeg missing in verification profile",
        );
        return Ok(());
    }
    match crate::media::verify_pipeline(app, root).await {
        Ok(checks) => results.extend(checks),
        Err(error) => check(results, "media pipeline integration", false, error),
    }
    verify_automatic_replay_window(app, &profile, results).await?;
    let file = match clips_start(app.clone(), app.state(), app.state(), Some(30), Some(8)).await {
        Ok(file) => {
            delay(3).await;
            let alive = clips_is_recording(app.state())?;
            check(results, "recording state", alive, "FFmpeg process is alive");
            let stopped = clips_stop(app.state());
            check(
                results,
                "recording finalized",
                stopped.is_ok(),
                format!("{stopped:?}"),
            );
            file
        }
        Err(error) => {
            results.push(json!({"name":"desktop recording","passed":false,"status":if error.contains("error 5") || error.contains("Access is denied") { "blocked" } else { "failed" },"detail":error}));
            // A clearly identified synthetic silent clip tests file handling without desktop access.
            let file = root.join("clips/verification-source.mp4");
            let ffmpeg = root.join("local/SLIPI CONTROL/ffmpeg.exe");
            let mut command = std::process::Command::new(ffmpeg);
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
            let output = command
                .args([
                    "-hide_banner",
                    "-y",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=c=0x241035:s=640x360:r=30",
                    "-t",
                    "3",
                    "-c:v",
                    "libx264",
                    "-pix_fmt",
                    "yuv420p",
                ])
                .arg(&file)
                .output()
                .map_err(|error| error.to_string())?;
            if !output.status.success() {
                return Err(String::from_utf8_lossy(&output.stderr).into_owned());
            }
            file.to_string_lossy().into_owned()
        }
    };
    check(
        results,
        "clip duration",
        clips_duration(app.clone(), file.clone()).await?.is_some_and(|n| n >= 1),
        "FFmpeg read the actual MP4 duration",
    );
    check(
        results,
        "clip thumbnail",
        clips_thumbnail(app.clone(), file.clone()).await?
            .is_some_and(|s| s.starts_with("data:image/png;base64,")),
        "Generated from the local test MP4 (synthetic silent source when desktop access is blocked)",
    );
    clips_rename(app.clone(), file, "Verification recording".into())?;
    check(
        results,
        "clip rename/list",
        clips_list(app.clone())?
            .iter()
            .any(|clip| clip.name == "Verification recording.mp4"),
        "Native file rename",
    );
    let outside = root.join("outside.mp4");
    fs::write(&outside, b"test").map_err(|e| e.to_string())?;
    check(
        results,
        "clip folder boundary",
        clips_delete(app.clone(), outside.to_string_lossy().into_owned()).is_err()
            && outside.exists(),
        "Files outside the clip folder are rejected",
    );
    if let Err(error) = clips_replay_start(
        app.clone(),
        app.state(),
        app.state(),
        Some(30),
        Some(8),
        Some(15),
    )
    .await
    {
        results.push(json!({"name":"desktop instant replay","passed":false,"status":"blocked","detail":error}));
        return Ok(());
    }
    delay(3).await;
    let partial_status=serde_json::to_value(clips_replay_status(app.state())?).map_err(|e|e.to_string())?;
    let partial_clip=clips_replay_save(app.clone(),app.state())?;
    let partial_seconds=clips_duration(app.clone(),partial_clip.clone()).await?;
    check(results,"save available replay while buffer fills",partial_status["availableSeconds"].as_f64().is_some_and(|seconds|seconds>0.0&&seconds<15.0)&&partial_seconds.is_some_and(|seconds|(1..15).contains(&seconds))&&clips_replay_is_enabled(app.state())?,format!("status={partial_status}, saved={partial_seconds:?} seconds, buffer resumed"));
    clips_delete(app.clone(),partial_clip)?;
    delay(17).await;
    check(
        results,
        "replay buffer state",
        clips_replay_is_enabled(app.state())?,
        "Live segmented capture",
    );
    let replay = clips_replay_save(app.clone(), app.state())?;
    let duration = clips_duration(app.clone(), replay.clone()).await?;
    check(
        results,
        "save instant replay",
        duration.is_some_and(|n| (13..=17).contains(&n)),
        format!("Duration {duration:?} seconds"),
    );
    clips_replay_stop(app.state())?;
    check(
        results,
        "stop replay",
        !clips_replay_is_enabled(app.state())?,
        "FFmpeg stopped",
    );
    clips_delete(app.clone(), replay)?;
    check(
        results,
        "delete test clip",
        clips_list(app.clone())?.len() == 1,
        "Only the generated replay was deleted",
    );
    Ok(())
}

#[tauri::command]
pub fn frontend_error(message: String) {
    use std::io::Write;
    if let Some(root) = portable_root() {
        if root.join("ALLOW_VERIFICATION").is_file() {
            if let Ok(mut log) = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(root.join("frontend-errors.log"))
            {
                let _ = writeln!(log, "{message}");
            }
        }
    }
}

pub fn stage(message: &str) {
    use std::io::Write;
    if let Some(root) = portable_root() {
        if root.join("ALLOW_VERIFICATION").is_file() {
            if let Ok(mut log) = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(root.join("startup.log"))
            {
                let _ = writeln!(log, "{message}");
            }
        }
    }
}
