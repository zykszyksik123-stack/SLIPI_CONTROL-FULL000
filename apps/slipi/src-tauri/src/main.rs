//! SLIPI CONTROL Gaming Hub. Shared native services remain in norbanner-shell.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod discovery;
mod features;
mod hotkeys;
mod slipi;
mod verification;
mod source_updates;
mod installation;
mod media;
mod session;
mod presentmon;
use std::sync::Mutex;
use tauri::{AppHandle, Manager};

#[tauri::command]
async fn pick_folder(window: tauri::WebviewWindow) -> Option<String> {
    pick(window, None).await
}
#[tauri::command]
async fn pick_game_exe(window: tauri::WebviewWindow) -> Option<String> {
    pick(window, Some(("Game executable".into(), "*.exe".into()))).await
}
async fn pick(window: tauri::WebviewWindow, filter: Option<(String, String)>) -> Option<String> {
    let owner = window.hwnd().ok()?.0 as isize;
    tauri::async_runtime::spawn_blocking(move || {
        pick_path(
            owner,
            filter
                .as_ref()
                .map(|(name, patterns)| (name.as_str(), patterns.as_str())),
        )
    })
    .await
    .ok()
    .flatten()
}
fn pick_path(owner: isize, filter: Option<(&str, &str)>) -> Option<String> {
    use windows::{
        Win32::{
            Foundation::HWND,
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
                CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
            },
            UI::Shell::{
                Common::COMDLG_FILTERSPEC, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog,
                IFileOpenDialog, SIGDN_FILESYSPATH,
            },
        },
        core::{HSTRING, PCWSTR},
    };
    let filter = filter.map(|(name, patterns)| (HSTRING::from(name), HSTRING::from(patterns)));
    // SAFETY: COM on this worker thread only, balanced by CoUninitialize; the
    // strings outlive the dialog, and the returned path is freed once read.
    unsafe {
        let initialized =
            CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok();
        let picked = (|| {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
            if let Some((name, patterns)) = &filter {
                let types = [COMDLG_FILTERSPEC {
                    pszName: PCWSTR(name.as_ptr()),
                    pszSpec: PCWSTR(patterns.as_ptr()),
                }];
                dialog.SetFileTypes(&types).ok()?;
            } else {
                let options = dialog.GetOptions().ok()?;
                dialog
                    .SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)
                    .ok()?;
            }
            dialog.Show(Some(HWND(owner as *mut _))).ok()?;
            let path = dialog
                .GetResult()
                .ok()?
                .GetDisplayName(SIGDN_FILESYSPATH)
                .ok()?;
            let text = path.to_string().ok();
            CoTaskMemFree(Some(path.0 as *const _));
            text
        })();
        if initialized {
            CoUninitialize();
        }
        picked
    }
}

fn focus_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}
fn main() {
    let mut builder = tauri::Builder::default();
    if features::portable_root().is_none() {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| {
            focus_main(app)
        }));
    }
    let result=builder
        .manage(source_updates::UpdateRuntime::default())
        .manage(Mutex::new(norbanner_shell::sysinfo::Sampler::default()))
        .manage(features::RecorderState::default()).manage(features::ReplayState::default())
        .manage(features::FpsRuntime::default()).manage(features::GameRuntime::default())
        .setup(|app| {
            verification::stage("setup entered");
            let window_config=app.config().app.windows[0].clone();
            let mut builder=tauri::WebviewWindowBuilder::from_config(app,&window_config)?;
            builder=builder.data_directory(features::webview_data_dir(app.handle())).additional_browser_args(features::BROWSER_ARGS);
            builder=builder.initialization_script("window.addEventListener('error',e=>window.__TAURI_INTERNALS__?.invoke('frontend_error',{message:String(e.message)}));window.addEventListener('unhandledrejection',e=>window.__TAURI_INTERNALS__?.invoke('frontend_error',{message:String(e.reason)}));");
            verification::stage("creating webview");
            let window=builder.build()?;
            let _=window.show();
            verification::stage("webview created");
            if let Err(error)=features::migrate_legacy_data(app.handle().clone()) { eprintln!("SLIPI data import: {error}"); }
            verification::stage("data loaded");
            if let Err(error)=session::recover_on_start(app.handle()) { eprintln!("SLIPI recovery: {error}"); }
            hotkeys::start(app.handle().clone());
            if features::portable_root().is_none() {features::restore_widget(app.handle().clone());}
            verification::start_if_requested(app.handle().clone());
            Ok(())
        })
        .on_window_event(|window,event| {
            if window.label()=="main" { if let tauri::WindowEvent::CloseRequested{api,..}=event {
                api.prevent_close();
                let app=window.app_handle().clone();
                tauri::async_runtime::spawn_blocking(move || { if let Err(error)=features::games_prepare_exit(&app){eprintln!("SLIPI profile shutdown: {error}");}let _=features::clips_stop(app.state());let _=features::clips_replay_stop(app.state());media::finish_on_exit();if let Err(error)=session::finish_on_exit(&app){eprintln!("SLIPI shutdown recovery: {error}");}app.exit(0); });
            } }
        })
        .invoke_handler(tauri::generate_handler![
            slipi::system_snapshot,
            features::games_list,
            features::games_save,
            features::games_delete,
            features::games_import,
            features::games_export,
            features::games_history,
            features::games_auto_tick,
            features::crosshairs_list,
            features::crosshairs_catalog,
            features::crosshairs_save,
            features::crosshairs_delete,
            features::crosshair_overlay_set,
            features::crosshair_overlay_is_enabled,
            features::crosshair_overlay_configure,
            features::clips_list,
            features::clips_recent,
            features::clips_library,
            features::clips_preview,
            features::clips_capture_sources,
            features::clips_capture_settings,
            features::clips_capture_settings_save,
            features::clips_replay_status,
            media::media_library,
            media::media_metadata_set,
            media::media_storage_settings,
            media::media_storage_save,
            media::media_storage_preview,
            media::media_storage_cleanup,
            media::media_editor_preview,
            media::media_export_start,
            media::media_export_status,
            media::media_export_cancel,
            session::sessions_list,
            session::sessions_current,
            session::sessions_get,
            session::sessions_delete,
            session::sessions_note,
            session::sessions_recover,
            features::clips_settings,
            features::clips_settings_save,
            features::clips_folder_set,
            features::clips_audio_devices,
            features::clips_audio_settings,
            features::clips_audio_settings_save,
            features::clips_ffmpeg_available,
            features::clips_ensure_ffmpeg,
            features::clips_start,
            features::clips_replay_start,
            features::clips_replay_stop,
            features::clips_replay_is_enabled,
            features::clips_replay_save,
            features::fps_overlay_set,
            features::fps_overlay_is_enabled,
            features::fps_current,
            presentmon::presentmon_status,
            presentmon::presentmon_prompt_dismiss,
            presentmon::presentmon_install,
            features::fps_widget_stats,
            features::fps_widget_settings,
            features::fps_widget_settings_save,
            features::fps_widget_content_size,
            features::fps_widget_edit_set,
            features::fps_widget_position_save,
            features::fps_widget_action,
            features::fps_widget_focus_main,
            features::clips_stop_async,
            features::clips_replay_stop_async,
            features::clips_replay_save_async,
            features::clips_stop,
            features::clips_is_recording,
            features::clips_open,
            features::clips_open_location,
            features::clips_thumbnail,
            features::clips_duration,
            features::clips_rename,
            features::clips_delete,
            features::games_launch,
            discovery::games_discover,
            features::crosshair_active,
            hotkeys::hotkey_status,
            hotkeys::hotkey_settings,
            hotkeys::hotkey_settings_save,
            hotkeys::hotkey_capture_set,
            installation::installation_status,
            installation::install_for_user,
            verification::frontend_error,
            source_updates::check_update,source_updates::install_update,source_updates::update_app_ready,
            pick_folder,pick_game_exe
        ]).run(tauri::generate_context!());
    if let Err(error) = result {
        eprintln!("SLIPI CONTROL: {error}");
    }
}
