//! Windows registrations live on a dedicated thread; IPC never blocks the UI.
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, sync::{atomic::{AtomicBool, AtomicU8, Ordering}, mpsc, Mutex, OnceLock}, time::{Duration, Instant}};
use tauri::{AppHandle, Emitter, Manager};
use windows::Win32::UI::{Input::KeyboardAndMouse::{GetAsyncKeyState, RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_NOREPEAT}, WindowsAndMessaging::{PeekMessageW, MSG, PM_REMOVE, WM_HOTKEY}};

const ACTIONS: [&str;6]=["record","replay","crosshair","widget","widgetEdit","main"];
static CHANNEL:OnceLock<mpsc::Sender<Request>>=OnceLock::new();
static SETTINGS:OnceLock<Mutex<Vec<HotkeyBinding>>>=OnceLock::new();
static STATUS:OnceLock<Mutex<Vec<String>>>=OnceLock::new();
static BUSY:AtomicBool=AtomicBool::new(false);
static CAPTURING:AtomicBool=AtomicBool::new(false);
static OVERLAY_ACTIVE:AtomicBool=AtomicBool::new(false);
static ANIMATION_TRIGGER:AtomicU8=AtomicU8::new(0);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all="camelCase")]
pub struct HotkeyBinding {pub action:String,pub shortcut:String,#[serde(default)]pub label:String}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Parsed {modifiers:u32,key:u32}
enum Request {Save(Vec<HotkeyBinding>,mpsc::Sender<Result<Vec<HotkeyBinding>,String>>),Capture(bool,mpsc::Sender<Result<(),String>>)}
fn defaults()->Vec<HotkeyBinding>{ACTIONS.iter().zip(["Ctrl+Shift+F8","Ctrl+Shift+F9","Ctrl+Shift+F10","Ctrl+Shift+F11","Ctrl+Shift+F12","Ctrl+Shift+Home"]).map(|(action,key)|HotkeyBinding{action:(*action).into(),shortcut:key.into(),label:key.replace('+'," + ")}).collect()}
fn path(app:&AppHandle)->Result<std::path::PathBuf,String>{let root=if let Some(p)=crate::features::portable_root(){p.join("app")}else{app.path().app_data_dir().map_err(|e|e.to_string())?};std::fs::create_dir_all(&root).map_err(|e|e.to_string())?;Ok(root.join("hotkeys.json"))}
fn key_code(key:&str)->Option<u32>{
    let key=key.trim();
    if let Some(n)=key.strip_prefix('F').and_then(|s|s.parse::<u32>().ok()).filter(|n|(1..=24).contains(n)){return Some(0x70+n-1)}
    if key.len()==4&&key.starts_with("Key"){return key.as_bytes().get(3).filter(|b|b.is_ascii_uppercase()).map(|v|*v as u32)}
    if key.len()==6&&key.starts_with("Digit"){return key.as_bytes().get(5).filter(|b|b.is_ascii_digit()).map(|v|*v as u32)}
    if key.len()==7&&key.starts_with("Numpad"){return key.as_bytes().get(6).filter(|b|b.is_ascii_digit()).map(|v|0x60+(*v-b'0')as u32)}
    if key.len()==1{let b=key.as_bytes()[0];if b.is_ascii_alphanumeric(){return Some(b.to_ascii_uppercase()as u32)}}
    Some(match key {"BracketLeft"|"["=>0xDB,"BracketRight"|"]"=>0xDD,"Backslash"|"\\"=>0xDC,"Semicolon"|";"=>0xBA,"Quote"|"'"=>0xDE,"Backquote"|"`"=>0xC0,"Comma"|","=>0xBC,"Period"|"."=>0xBE,"Slash"|"/"=>0xBF,"Minus"|"-"=>0xBD,"Equal"|"="=>0xBB,"Space"=>0x20,"Enter"|"NumpadEnter"=>0x0D,"Tab"=>9,"Escape"=>0x1B,"Backspace"=>8,"Delete"=>0x2E,"Insert"=>0x2D,"Home"=>0x24,"End"=>0x23,"PageUp"=>0x21,"PageDown"=>0x22,"ArrowLeft"=>0x25,"ArrowUp"=>0x26,"ArrowRight"=>0x27,"ArrowDown"=>0x28,"CapsLock"=>0x14,"NumLock"=>0x90,"ScrollLock"=>0x91,"Pause"=>0x13,"PrintScreen"=>0x2C,"ContextMenu"=>0x5D,"NumpadAdd"=>0x6B,"NumpadSubtract"=>0x6D,"NumpadMultiply"=>0x6A,"NumpadDivide"=>0x6F,"NumpadDecimal"=>0x6E,_=>return None})
}
fn parse(value:&str)->Result<Option<Parsed>,String>{
    if value.trim().is_empty(){return Ok(None)}
    let mut modifiers=0;let mut main=None;
    for part in value.split('+').map(str::trim){match part {"Ctrl"|"Control"=>modifiers|=2,"Alt"=>modifiers|=1,"Shift"=>modifiers|=4,"Meta"|"Win"|"Super"=>modifiers|=8,_=>{if main.is_some(){return Err("hotkey_multiple_main_keys".into())}main=Some(key_code(part).ok_or("hotkey_unsupported_key")?)}}}
    Ok(Some(Parsed{modifiers,key:main.ok_or("hotkey_requires_key")?}))
}
fn validate(bindings:&[HotkeyBinding])->Result<(),String>{
    if bindings.len()!=ACTIONS.len(){return Err("hotkey_invalid_actions".into())}
    let mut actions=HashSet::new();let mut keys=HashSet::new();
    for binding in bindings{if !ACTIONS.contains(&binding.action.as_str())||!actions.insert(binding.action.as_str()){return Err("hotkey_invalid_actions".into())}if binding.label.chars().count()>96{return Err("hotkey_invalid_label".into())}if let Some(key)=parse(&binding.shortcut)?{if !keys.insert(key){return Err(format!("hotkey_conflict:{}",binding.action))}}}Ok(())
}
fn unregister(){for id in 1..=ACTIONS.len(){let _=unsafe{UnregisterHotKey(None,id as i32)};}}
fn register(bindings:&[HotkeyBinding])->Result<(),String>{
    for binding in bindings{if let Some(key)=parse(&binding.shortcut)?{let id=ACTIONS.iter().position(|a|*a==binding.action).ok_or("hotkey_invalid_actions")? as i32+1;if let Err(error)=unsafe{RegisterHotKey(None,id,HOT_KEY_MODIFIERS(key.modifiers)|MOD_NOREPEAT,key.key)}{unregister();return Err(format!("hotkey_unavailable:{}:{}",binding.action,error.code().0))}}}Ok(())
}
fn registration_for_save(next:&[HotkeyBinding],previous:&[HotkeyBinding],paused:bool)->Result<(),String>{
    unregister();
    // Assignment pauses dispatch, but Windows must still check ownership before
    // the shortcut is persisted. Otherwise a conflicting key appears to save.
    if let Err(error)=register(next){if !paused{let _=register(previous);}return Err(error)}
    if paused{unregister();}
    Ok(())
}
fn status(value:Vec<String>){if let Ok(mut state)=STATUS.get_or_init(Default::default).lock(){*state=value}}
#[tauri::command]pub fn hotkey_status()->Vec<String>{STATUS.get_or_init(Default::default).lock().map(|v|v.clone()).unwrap_or_default()}
#[tauri::command]pub fn hotkey_settings()->Vec<HotkeyBinding>{SETTINGS.get_or_init(||Mutex::new(defaults())).lock().map(|v|v.clone()).unwrap_or_else(|_|defaults())}
#[tauri::command]pub async fn hotkey_settings_save(bindings:Vec<HotkeyBinding>)->Result<Vec<HotkeyBinding>,String>{validate(&bindings)?;tauri::async_runtime::spawn_blocking(move||{let(tx,rx)=mpsc::channel();CHANNEL.get().ok_or("hotkey_not_ready")?.send(Request::Save(bindings,tx)).map_err(|_|"hotkey_not_ready")?;rx.recv_timeout(Duration::from_secs(5)).map_err(|_|"hotkey_timeout")?}).await.map_err(|e|e.to_string())?}
#[tauri::command]pub async fn hotkey_capture_set(active:bool)->Result<(),String>{tauri::async_runtime::spawn_blocking(move||{let(tx,rx)=mpsc::channel();CHANNEL.get().ok_or("hotkey_not_ready")?.send(Request::Capture(active,tx)).map_err(|_|"hotkey_not_ready")?;rx.recv_timeout(Duration::from_secs(5)).map_err(|_|"hotkey_timeout")?}).await.map_err(|e|e.to_string())?}
pub fn animation_state(enabled:bool,design:Option<&crate::features::CrosshairDesign>){OVERLAY_ACTIVE.store(enabled,Ordering::Relaxed);if let Some(design)=design{let trigger=design.legacy.as_ref().and_then(|l|l.get("Animation")).filter(|a|a.get("Enabled").and_then(|v|v.as_bool())==Some(true)).and_then(|a|a.get("Trigger")).and_then(|v|v.as_str());ANIMATION_TRIGGER.store(match trigger{Some("fire")=>1,Some("aim")=>2,_=>0},Ordering::Relaxed)}}

pub async fn perform_action(app:AppHandle,action:String)->Result<(),String>{
    if crate::source_updates::in_progress(&app){return Err("update_in_progress".into())}
    match action.as_str(){
        "record"=>{if crate::features::clips_is_recording(app.state())?{let a=app.clone();tauri::async_runtime::spawn_blocking(move||crate::features::clips_stop(a.state())).await.map_err(|e|e.to_string())??;}else{let settings=crate::features::clips_settings(app.clone())?;crate::features::clips_start(app.clone(),app.state(),app.state(),Some(settings.fps),Some(settings.bitrate_mbps)).await?;}let _=app.emit("slipi-clips-changed",());},
        "replay"=>{let a=app.clone();tauri::async_runtime::spawn_blocking(move||crate::features::clips_replay_save(a.clone(),a.state())).await.map_err(|e|e.to_string())??;let _=app.emit("slipi-clips-changed",());},
        "crosshair"=>{let enabled=!crate::features::crosshair_overlay_is_enabled(app.clone());if enabled&&crate::features::crosshair_active(app.clone())?.is_none(){return Err("crosshair_not_selected".into())}crate::features::crosshair_overlay_set(app.clone(),enabled,None).await?;},
        "widget"=>{let enabled=!crate::features::fps_overlay_is_enabled(app.clone());crate::features::fps_overlay_set(app.clone(),enabled).await?;},
        "widgetEdit"=>{let settings=crate::features::fps_widget_settings();crate::features::fps_widget_edit_set(app.clone(),!settings.editing).await?;},
        "main"=>{crate::features::fps_widget_focus_main(app.clone()).await?;},
        _=>return Err("hotkey_invalid_actions".into())
    }let _=app.emit("slipi-native-changed",());Ok(())
}
fn dispatch(app:AppHandle,action:String){if CAPTURING.load(Ordering::Relaxed)||BUSY.compare_exchange(false,true,Ordering::SeqCst,Ordering::SeqCst).is_err(){return}tauri::async_runtime::spawn(async move{let result=perform_action(app.clone(),action.clone()).await;let _=app.emit("slipi-action-result",serde_json::json!({"action":action,"error":result.err()}));BUSY.store(false,Ordering::SeqCst);});}

pub fn start(app:AppHandle){
    let(tx,rx)=mpsc::channel();if CHANNEL.set(tx).is_err(){return}
    std::thread::spawn(move||{
        let loaded=path(&app).ok().and_then(|p|std::fs::read(p).ok()).and_then(|b|serde_json::from_slice::<Vec<HotkeyBinding>>(&b).ok()).filter(|v|validate(v).is_ok()).unwrap_or_else(defaults);
        let mut bindings=loaded;if let Ok(mut state)=SETTINGS.get_or_init(||Mutex::new(defaults())).lock(){*state=bindings.clone()}
        if let Err(e)=register(&bindings){status(vec![e]);}
        let mut pause_until:Option<Instant>=None;let mut last_pressed=[false,false];
        loop{
            while let Ok(request)=rx.try_recv(){match request{
                Request::Save(next,response)=>{let result=(||{validate(&next)?;let file=path(&app)?;let temporary=file.with_extension("json.tmp");let bytes=serde_json::to_vec_pretty(&next).map_err(|e|e.to_string())?;registration_for_save(&next,&bindings,pause_until.is_some())?;if let Err(error)=std::fs::write(&temporary,bytes).and_then(|_|std::fs::rename(&temporary,&file)){unregister();if pause_until.is_none(){let _=register(&bindings);}return Err(error.to_string())}bindings=next;if let Ok(mut state)=SETTINGS.get_or_init(||Mutex::new(defaults())).lock(){*state=bindings.clone()}status(vec![]);Ok(bindings.clone())})();let _=response.send(result);},
                Request::Capture(active,response)=>{let result=if active==CAPTURING.load(Ordering::SeqCst){Ok(())}else if active{CAPTURING.store(true,Ordering::SeqCst);unregister();pause_until=Some(Instant::now()+Duration::from_secs(60));Ok(())}else{pause_until=None;let r=register(&bindings);CAPTURING.store(false,Ordering::SeqCst);if let Err(e)=&r{status(vec![e.clone()])}r};let _=response.send(result);}
            }}
            if pause_until.is_some_and(|deadline|Instant::now()>=deadline){pause_until=None;CAPTURING.store(false,Ordering::SeqCst);if let Err(e)=register(&bindings){status(vec![e]);}}
            let mut message=MSG::default();while unsafe{PeekMessageW(&mut message,None,0,0,PM_REMOVE)}.as_bool(){if message.message==WM_HOTKEY&&pause_until.is_none(){if let Some(action)=ACTIONS.get(message.wParam.0.saturating_sub(1)){dispatch(app.clone(),(*action).into())}}}
            let trigger=ANIMATION_TRIGGER.load(Ordering::Relaxed);let active=OVERLAY_ACTIVE.load(Ordering::Relaxed)&&!CAPTURING.load(Ordering::Relaxed)&&!crate::source_updates::in_progress(&app);
            // Only the overlay consumes global mouse state. Broadcasting also woke
            // the main library/editor and FPS windows on every shot.
            for(i,(key,name,required))in [(1,"fire",1),(2,"aim",2)].into_iter().enumerate(){let pressed=active&&trigger==required&&(unsafe{GetAsyncKeyState(key)} as u16&0x8000)!=0;if pressed!=last_pressed[i]{last_pressed[i]=pressed;let _=app.emit_to("crosshair-overlay","slipi-crosshair-trigger",serde_json::json!({"trigger":name,"pressed":pressed}));}}
            std::thread::sleep(Duration::from_millis(if active&&trigger>0{12}else{24}));
        }
    });
}

#[cfg(test)]mod tests{use super::*;
    #[test]fn supported_physical_and_symbol_keys(){assert_eq!(parse("]").unwrap(),parse("BracketRight").unwrap());assert_eq!(parse("F9").unwrap().unwrap().key,0x78);assert_eq!(parse("Ctrl+Alt+Shift+KeyA").unwrap().unwrap().modifiers,7);assert_eq!(parse("Digit0").unwrap().unwrap().key,0x30);assert!(parse("Ctrl+KeyA+KeyB").is_err());assert!(parse("Ctrl").is_err());}
    #[test]fn conflicts_include_aliases_and_modifier_order(){let mut v=defaults();v[0].shortcut="Ctrl+Shift+BracketRight".into();v[1].shortcut="Shift+Ctrl+]".into();assert!(validate(&v).unwrap_err().starts_with("hotkey_conflict"));v[1].shortcut=String::new();assert!(validate(&v).is_ok());}
    #[test]fn assignment_checks_windows_conflicts_while_dispatch_is_paused(){
        // Reserve a free combination under an unrelated registration ID on this
        // test thread; the save path must not remove or silently accept it.
        let function=(13..=24).find(|function|unsafe{RegisterHotKey(None,1000,HOT_KEY_MODIFIERS(15)|MOD_NOREPEAT,0x70+function-1)}.is_ok()).expect("A free test shortcut");
        let mut previous=defaults();for binding in &mut previous{binding.shortcut.clear();}
        let mut next=previous.clone();next[0].shortcut=format!("Ctrl+Alt+Shift+Win+F{function}");
        let result=registration_for_save(&next,&previous,true);
        unsafe{UnregisterHotKey(None,1000)}.unwrap();
        assert!(result.unwrap_err().starts_with("hotkey_unavailable:record:"));
        registration_for_save(&next,&previous,true).unwrap();
        // Successful validation must leave dispatch paused until capture ends.
        unsafe{RegisterHotKey(None,1000,HOT_KEY_MODIFIERS(15)|MOD_NOREPEAT,0x70+function-1)}.unwrap();
        unsafe{UnregisterHotKey(None,1000)}.unwrap();
    }
}
