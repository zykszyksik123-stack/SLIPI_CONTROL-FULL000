//! Durable game-session journal. PresentMon samples stay in memory; checkpoints
//! are written at most once per five seconds, never once per frame.
use std::{collections::BTreeMap, fs, path::{Path, PathBuf}, process::Command, sync::Mutex, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

static JOURNAL: Mutex<Option<LiveSession>> = Mutex::new(None);
static STORE: Mutex<()> = Mutex::new(());
const MAX_POINTS: usize = 43_200; // twelve hours at one-second resolution
const MAX_EVENTS: usize = 10_000;

fn now_ms() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64 }
fn root(app: &AppHandle) -> Result<PathBuf,String> { let p=crate::features::data_dir(app)?.join("sessions");fs::create_dir_all(&p).map_err(|e|e.to_string())?;Ok(p) }
fn valid_id(id:&str)->bool { !id.is_empty() && id.len()<80 && id.chars().all(|c|c.is_ascii_alphanumeric()||c=='-') }
fn session_path(app:&AppHandle,id:&str)->Result<PathBuf,String>{if !valid_id(id){return Err("Invalid session id".into())}Ok(root(app)?.join(format!("{id}.json")))}
fn load<T:for<'de>Deserialize<'de>>(p:&Path)->Result<T,String>{serde_json::from_slice(&fs::read(p).map_err(|e|e.to_string())?).map_err(|e|e.to_string())}
fn save<T:Serialize>(p:&Path,v:&T)->Result<(),String>{
    let bytes=serde_json::to_vec(v).map_err(|e|e.to_string())?;let temp=p.with_extension("pending");
    {use std::io::Write;let mut f=fs::File::create(&temp).map_err(|e|e.to_string())?;f.write_all(&bytes).map_err(|e|e.to_string())?;f.sync_all().map_err(|e|e.to_string())?;}
    // Keep a last-known-good copy. A damaged newest checkpoint never destroys
    // the only recoverable copy of a completed session.
    if p.exists(){fs::copy(p,p.with_extension("bak")).map_err(|e|e.to_string())?;}
    fs::rename(&temp,p).map_err(|e|e.to_string())
}
fn load_record(p:&Path)->Result<SessionRecord,String>{load(p).or_else(|_|load(&p.with_extension("bak")))}

#[derive(Clone,Debug,Default,Serialize,Deserialize)]
#[serde(rename_all="camelCase")]
pub struct FrameMetrics {
    pub frame_count:u64, pub average_fps:Option<f64>,pub low_one_percent_fps:Option<f64>,
    pub p50_ms:Option<f64>,pub p95_ms:Option<f64>,pub p99_ms:Option<f64>,pub max_ms:Option<f64>,
    pub spikes_over_50ms:u64,
}

/// Histogram bins have 0.01ms resolution. Percentiles use the nearest-rank
/// definition; 1% low = 1000 / mean duration of the slowest ceil(n/100) frames.
#[derive(Default)]
struct Frames{bins:BTreeMap<u64,u64>,count:u64,total:f64,max:f64,spikes:u64}
impl Frames{
    fn push(&mut self,ms:f64){if !ms.is_finite()||ms<=0.0||ms>=10_000.0{return}*self.bins.entry((ms*100.0).round()as u64).or_default()+=1;self.count+=1;self.total+=ms;self.max=self.max.max(ms);if ms>50.0{self.spikes+=1}}
    fn percentile(&self,q:f64)->Option<f64>{if self.count==0{return None}let rank=(self.count as f64*q).ceil().max(1.0)as u64;let mut seen=0;for (bin,n)in &self.bins{seen+=n;if seen>=rank{return Some(*bin as f64/100.0)}}None}
    fn metrics(&self)->FrameMetrics{
        let mut remaining=self.count.div_ceil(100);let slow_count=remaining;let mut slow_ms=0.0;
        for(bin,n)in self.bins.iter().rev(){let take=remaining.min(*n);slow_ms+=*bin as f64/100.0*take as f64;remaining-=take;if remaining==0{break}}
        FrameMetrics{frame_count:self.count,average_fps:(self.count>0).then(||1000.0*self.count as f64/self.total),low_one_percent_fps:(slow_count>0&&slow_ms>0.0).then(||1000.0*slow_count as f64/slow_ms),p50_ms:self.percentile(0.5),p95_ms:self.percentile(0.95),p99_ms:self.percentile(0.99),max_ms:(self.count>0).then_some(self.max),spikes_over_50ms:self.spikes}
    }
}

#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(rename_all="camelCase")]
pub struct SessionPoint{pub offset_ms:u64,#[serde(flatten)]pub metrics:FrameMetrics}
#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(rename_all="camelCase")]
pub struct SessionSystemPoint{pub offset_ms:u64,pub cpu_percent:Option<f64>,pub ram_percent:Option<f64>,pub gpu_percent:Option<f64>,pub cpu_temp_c:Option<f64>,pub gpu_temp_c:Option<f64>}
#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(rename_all="camelCase")]
pub struct SessionEvent{pub offset_ms:u64,pub kind:String,pub detail:String,pub clip:Option<String>}
#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(rename_all="camelCase")]
pub struct SessionRecord{
    pub id:String,pub game:String,pub title:String,pub started_unix_ms:u64,pub ended_unix_ms:Option<u64>,
    pub recovered:bool,pub metrics:FrameMetrics,pub points:Vec<SessionPoint>,pub events:Vec<SessionEvent>,
    pub profile:serde_json::Value,pub provider_error:Option<String>,pub timeline_truncated:bool,
    #[serde(default)] pub system_points:Vec<SessionSystemPoint>,
    #[serde(default)] pub updated_unix_ms:u64,
    #[serde(default)] pub display_reduced:bool,
}
struct LiveSession{record:SessionRecord,pids:Vec<u32>,frames:Frames,bucket:Frames,bucket_second:u64,start:Instant,last_flush:Instant}
impl LiveSession{
    fn flush_bucket(&mut self,second:u64){
        if self.bucket.count>0{if self.record.points.len()>=MAX_POINTS{self.record.points.remove(0);self.record.timeline_truncated=true}self.record.points.push(SessionPoint{offset_ms:self.bucket_second*1000,metrics:self.bucket.metrics()});self.bucket=Frames::default();}
        self.bucket_second=second;
    }
    fn snapshot(&self)->SessionRecord{let mut r=self.record.clone();r.metrics=self.frames.metrics();if self.bucket.count>0{r.points.push(SessionPoint{offset_ms:self.bucket_second*1000,metrics:self.bucket.metrics()})}r}
}

pub fn begin(app:&AppHandle,profile:&crate::features::GameProfile,pids:Vec<u32>)->Result<(),String>{
    let mut lock=JOURNAL.lock().map_err(|_|"Session journal unavailable")?;
    if lock.is_some(){return Err("A session is already active".into())}
    let at=now_ms();let id=format!("{at}-{}",std::process::id());
    let record=SessionRecord{id,game:profile.game.clone(),title:profile.title.clone(),started_unix_ms:at,ended_unix_ms:None,recovered:false,metrics:FrameMetrics::default(),points:Vec::new(),events:vec![SessionEvent{offset_ms:0,kind:"start".into(),detail:profile.title.clone(),clip:None}],profile:serde_json::to_value(profile).map_err(|e|e.to_string())?,provider_error:None,timeline_truncated:false,system_points:Vec::new(),updated_unix_ms:at,display_reduced:false};
    save(&session_path(app,&record.id)?,&record)?;
    *lock=Some(LiveSession{record,pids,frames:Frames::default(),bucket:Frames::default(),bucket_second:0,start:Instant::now(),last_flush:Instant::now()});Ok(())
}
pub fn update_pids(pids:Vec<u32>){if let Ok(mut lock)=JOURNAL.lock(){if let Some(s)=lock.as_mut(){s.pids=pids}}}
pub fn record_frame(pid:u32,ms:f64){if let Ok(mut lock)=JOURNAL.lock(){if let Some(s)=lock.as_mut(){if s.pids.contains(&pid){let second=s.start.elapsed().as_secs();if second!=s.bucket_second{s.flush_bucket(second)}s.frames.push(ms);s.bucket.push(ms);}}}}
pub fn record_event(app:&AppHandle,kind:&str,detail:&str,clip:Option<String>){
    if let Ok(mut lock)=JOURNAL.lock(){if let Some(s)=lock.as_mut(){if s.record.events.len()<MAX_EVENTS{s.record.events.push(SessionEvent{offset_ms:s.start.elapsed().as_millis()as u64,kind:kind.chars().take(80).collect(),detail:detail.chars().take(2000).collect(),clip});}}}
    let _=checkpoint(app,false);
}
pub fn provider_error(message:Option<String>){if let Ok(mut lock)=JOURNAL.lock(){if let Some(s)=lock.as_mut(){s.record.provider_error=message}}}
pub fn wants_fps()->bool{JOURNAL.lock().ok().and_then(|lock|lock.as_ref().map(|s|s.record.profile.get("monitorFps").and_then(|v|v.as_bool()).unwrap_or(false))).unwrap_or(false)}
pub fn sample_system(gpu:bool){
    static SAMPLER:Mutex<Option<norbanner_shell::sysinfo::Sampler>>=Mutex::new(None);
    let usage=SAMPLER.lock().ok().map(|mut slot|slot.get_or_insert_with(Default::default).sample());
    let (gpu_percent,gpu_temp_c)=if gpu{crate::features::cached_gpu_reading()}else{(None,None)};
    if let Ok(mut lock)=JOURNAL.lock(){if let Some(s)=lock.as_mut(){let (cpu_percent,ram_percent)=usage.map(|u|((u.cpu_available).then_some(u.cpu as f64*100.0),(u.memory_total>0).then(||u.memory_used as f64/u.memory_total as f64*100.0))).unwrap_or((None,None));
        if s.record.system_points.len()>=MAX_POINTS{s.record.system_points.remove(0);s.record.timeline_truncated=true}
        s.record.system_points.push(SessionSystemPoint{offset_ms:s.start.elapsed().as_millis()as u64,cpu_percent,ram_percent,gpu_percent,cpu_temp_c:None,gpu_temp_c});
    }}
}
pub fn checkpoint(app:&AppHandle,force:bool)->Result<(),String>{let mut lock=JOURNAL.lock().map_err(|_|"Session journal unavailable")?;if let Some(s)=lock.as_mut(){s.record.updated_unix_ms=now_ms();if force||s.last_flush.elapsed()>=Duration::from_secs(5){save(&session_path(app,&s.record.id)?,&s.snapshot())?;s.last_flush=Instant::now();}}Ok(())}
pub fn finish(app:&AppHandle,reason:&str)->Result<(),String>{let mut lock=JOURNAL.lock().map_err(|_|"Session journal unavailable")?;if let Some(mut s)=lock.take(){s.flush_bucket(s.start.elapsed().as_secs());s.record.metrics=s.frames.metrics();s.record.ended_unix_ms=Some(now_ms());s.record.events.push(SessionEvent{offset_ms:s.start.elapsed().as_millis()as u64,kind:"end".into(),detail:reason.into(),clip:None});if let Err(error)=save(&session_path(app,&s.record.id)?,&s.record){*lock=Some(s);return Err(error)}}Ok(())}

#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(rename_all="camelCase")]
struct SettingBackup{scope:String,name:String,bytes:Option<Vec<u8>>}
#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(rename_all="camelCase")]
struct Recovery{settings:Vec<SettingBackup>,power:Option<String>}
const APP_SETTINGS:&[&str]=&["capture-source.json","active-crosshair.json"];
const CAPTURE_SETTINGS:&[&str]=&["clip-fps.txt","clip-mbit.txt","clip-length.txt","clip-speaker-enabled.txt","clip-speaker.txt","clip-micdevice.txt","mic.txt","record-folder.txt"];
fn capture_root()->Result<PathBuf,String>{let p=crate::features::local_app_data().map(PathBuf::from).ok_or("LOCALAPPDATA unavailable")?.join("SLIPI CONTROL");fs::create_dir_all(&p).map_err(|e|e.to_string())?;Ok(p)}
fn backup_path(app:&AppHandle,b:&SettingBackup)->Result<PathBuf,String>{
    match b.scope.as_str(){"app" if APP_SETTINGS.contains(&b.name.as_str())=>Ok(crate::features::data_dir(app)?.join(&b.name)),"capture" if CAPTURE_SETTINGS.contains(&b.name.as_str())=>Ok(capture_root()?.join(&b.name)),_=>Err("Invalid recovery setting".into())}
}
fn restore_bytes(path:&Path,bytes:&Option<Vec<u8>>)->Result<(),String>{match bytes{Some(bytes)=>fs::write(path,bytes).map_err(|e|e.to_string()),None=>match fs::remove_file(path){Ok(())=>Ok(()),Err(e)if e.kind()==std::io::ErrorKind::NotFound=>Ok(()),Err(e)=>Err(e.to_string())}}}
fn power_command(args:&[&str])->Result<String,String>{let mut c=Command::new("powercfg.exe");#[cfg(windows)]{use std::os::windows::process::CommandExt;c.creation_flags(0x0800_0000);}let o=c.args(args).output().map_err(|e|e.to_string())?;if !o.status.success(){return Err("Windows could not change the power scheme".into())}Ok(String::from_utf8_lossy(&o.stdout).into_owned())}
pub fn current_power()->Result<String,String>{power_command(&["/getactivescheme"])?.split_whitespace().find(|s|s.len()==36&&s.bytes().filter(|b|*b==b'-').count()==4&&s.bytes().all(|b|b.is_ascii_hexdigit()||b==b'-')).map(str::to_owned).ok_or("Active Windows power scheme unavailable".into())}
pub fn performance_power()->Result<(),String>{power_command(&["/setactive","SCHEME_MIN"]).map(|_|())}
/// Write the recovery ledger *before* changing any setting or power scheme.
pub fn prepare_settings(app:&AppHandle,power:Option<String>,capture:bool,crosshair:bool)->Result<(),String>{
    let path=root(app)?.join("recovery.json");if path.exists(){return Err("Restore the previous session before applying another profile".into())}
    let mut settings=Vec::new();for(scope,names)in[("app",APP_SETTINGS),("capture",CAPTURE_SETTINGS)]{for name in names{
        if scope=="capture"&&!capture||scope=="app"&&(*name=="capture-source.json"&&!capture||*name=="active-crosshair.json"&&!crosshair){continue}
        let mut b=SettingBackup{scope:scope.into(),name:(*name).into(),bytes:None};let p=backup_path(app,&b)?;b.bytes=match fs::read(p){Ok(v)=>Some(v),Err(e)if e.kind()==std::io::ErrorKind::NotFound=>None,Err(e)=>return Err(e.to_string())};settings.push(b)}}
    save(&path,&Recovery{settings,power})
}
pub fn restore_settings(app:&AppHandle)->Result<(),String>{
    let p=root(app)?.join("recovery.json");if !p.exists(){return Ok(())}let recovery:Recovery=load(&p).or_else(|_|load(&p.with_extension("bak")))?;
    // All entries are checked before the first write; a tampered journal cannot
    // turn restoration into an arbitrary filesystem write.
    let paths:Vec<_>=recovery.settings.iter().map(|b|backup_path(app,b)).collect::<Result<_,_>>()?;
    for(b,path)in recovery.settings.iter().zip(paths){restore_bytes(&path,&b.bytes)?}
    if let Some(power)=recovery.power{if power.len()!=36||!power.bytes().all(|b|b.is_ascii_hexdigit()||b==b'-'){return Err("Invalid saved power scheme".into())}power_command(&["/setactive",&power])?;}
    fs::remove_file(&p).map_err(|e|e.to_string())?;let _=fs::remove_file(p.with_extension("bak"));Ok(())
}
pub fn recover_on_start(app:&AppHandle)->Result<(),String>{
    let _guard=STORE.lock().map_err(|_|"Session store unavailable")?;restore_settings(app)?;
    for entry in fs::read_dir(root(app)?).map_err(|e|e.to_string())?.flatten(){let p=entry.path();if p.extension().is_some_and(|e|e=="json")&&p.file_stem().is_some_and(|s|valid_id(&s.to_string_lossy())&&s!="recovery"){if let Ok(mut r)=load_record(&p){if r.ended_unix_ms.is_none(){let last=r.points.last().map(|p|p.offset_ms+1000).unwrap_or(0).max(r.events.last().map(|e|e.offset_ms).unwrap_or(0)).max(r.updated_unix_ms.saturating_sub(r.started_unix_ms));r.ended_unix_ms=Some(r.started_unix_ms+last);r.recovered=true;r.events.push(SessionEvent{offset_ms:last,kind:"recovery".into(),detail:"Session interrupted; original settings restored".into(),clip:None});save(&p,&r)?;}}}}
    Ok(())
}
pub fn finish_on_exit(app:&AppHandle)->Result<(),String>{crate::features::games_prepare_exit(app)?;let result=finish(app,"Application closed");let restored=restore_settings(app);result.and(restored)}

fn display_record(mut r:SessionRecord)->SessionRecord{
    if r.points.len()>1500{let step=r.points.len().div_ceil(1500);r.points=r.points.chunks(step).filter_map(|chunk|chunk.iter().max_by(|a,b|a.metrics.max_ms.unwrap_or(0.0).total_cmp(&b.metrics.max_ms.unwrap_or(0.0))).cloned()).collect();r.display_reduced=true;}
    if r.system_points.len()>1500{let step=r.system_points.len().div_ceil(1500);r.system_points=r.system_points.chunks(step).filter_map(|chunk|chunk.last().cloned()).collect();r.display_reduced=true;}
    if r.events.len()>2000{r.events.drain(1..r.events.len()-1999);r.display_reduced=true;}r
}
fn current_id()->Result<Option<String>,String>{Ok(JOURNAL.lock().map_err(|_|"Session journal unavailable")?.as_ref().map(|s|s.record.id.clone()))}
#[tauri::command]
pub fn sessions_current()->Result<Option<SessionRecord>,String>{Ok(JOURNAL.lock().map_err(|_|"Session journal unavailable")?.as_ref().map(|s|display_record(s.snapshot())))}

/// Unknown timeline fields are skipped by serde without allocating their
/// point/event arrays. This summary is cached by file length + modification time.
#[derive(Deserialize)]
#[serde(rename_all="camelCase")]
struct Summary{id:String,game:String,title:String,started_unix_ms:u64,ended_unix_ms:Option<u64>,recovered:bool,metrics:FrameMetrics,profile:serde_json::Value,provider_error:Option<String>,timeline_truncated:bool}
impl Summary{fn record(self)->SessionRecord{SessionRecord{id:self.id,game:self.game,title:self.title,started_unix_ms:self.started_unix_ms,ended_unix_ms:self.ended_unix_ms,recovered:self.recovered,metrics:self.metrics,points:vec![],events:vec![],profile:self.profile,provider_error:self.provider_error,timeline_truncated:self.timeline_truncated,system_points:vec![],updated_unix_ms:0,display_reduced:false}}}
fn list_blocking(app:&AppHandle)->Result<Vec<SessionRecord>,String>{
    static CACHE:Mutex<BTreeMap<PathBuf,(u64,SystemTime,SessionRecord)>>=Mutex::new(BTreeMap::new());
    let _guard=STORE.lock().map_err(|_|"Session store unavailable")?;
    let mut paths:Vec<_>=fs::read_dir(root(app)?).map_err(|e|e.to_string())?.flatten().map(|e|e.path()).filter(|p|p.extension().is_some_and(|e|e=="json")&&p.file_stem().and_then(|s|s.to_str()).is_some_and(|s|s.split('-').next().is_some_and(|n|n.parse::<u64>().is_ok()))).collect();
    paths.sort_by(|a,b|b.file_name().cmp(&a.file_name()));paths.truncate(200);
    let mut cache=CACHE.lock().map_err(|_|"Session summary cache unavailable")?;cache.retain(|p,_|paths.contains(p));let mut records=Vec::new();
    for p in paths{let Ok(metadata)=fs::metadata(&p)else{continue};let modified=metadata.modified().unwrap_or(UNIX_EPOCH);if let Some((length,time,record))=cache.get(&p){if *length==metadata.len()&&*time==modified{records.push(record.clone());continue}}
        if let Ok(summary)=load::<Summary>(&p).or_else(|_|load(&p.with_extension("bak"))){let record=summary.record();cache.insert(p,(metadata.len(),modified,record.clone()));records.push(record)}
    }records.sort_by_key(|r|std::cmp::Reverse(r.started_unix_ms));Ok(records)
}
#[tauri::command]
pub async fn sessions_list(app:AppHandle)->Result<Vec<SessionRecord>,String>{tauri::async_runtime::spawn_blocking(move||list_blocking(&app)).await.map_err(|e|e.to_string())?}
#[tauri::command]
pub async fn sessions_get(app:AppHandle,id:String)->Result<SessionRecord,String>{tauri::async_runtime::spawn_blocking(move||{if current_id()?.as_deref()==Some(id.as_str()){if let Some(current)=sessions_current()?{return Ok(current)}}load_record(&session_path(&app,&id)?).map(display_record)}).await.map_err(|e|e.to_string())?}
#[tauri::command]
pub fn sessions_delete(app:AppHandle,id:String)->Result<(),String>{let _guard=STORE.lock().map_err(|_|"Session store unavailable")?;if current_id()?.as_deref()==Some(id.as_str()){return Err("Cannot delete the current session".into())}let p=session_path(&app,&id)?;fs::remove_file(&p).map_err(|e|e.to_string())?;let _=fs::remove_file(p.with_extension("bak"));Ok(())}
#[tauri::command]
pub fn sessions_note(app:AppHandle,note:String)->Result<(),String>{if current_id()?.is_none(){return Err("No active session".into())}record_event(&app,"note",note.trim(),None);checkpoint(&app,true)}
#[tauri::command]
pub async fn sessions_recover(app:AppHandle)->Result<(),String>{tauri::async_runtime::spawn_blocking(move||{if current_id()?.is_some(){return Err("A game is active; close it before restoring settings".into())}recover_on_start(&app)?;app.emit("slipi-sessions-changed",()).map_err(|e|e.to_string())}).await.map_err(|e|e.to_string())?}

#[cfg(test)]
mod tests{
    use super::*;
    fn temp(name:&str)->PathBuf{let p=std::env::temp_dir().join(format!("slipi-session-{name}-{}-{}",std::process::id(),now_ms()));fs::create_dir_all(&p).unwrap();p}
    #[test]fn percentiles_and_low_use_real_durations(){let mut f=Frames::default();for _ in 0..99{f.push(10.0)}f.push(100.0);let m=f.metrics();assert_eq!(m.frame_count,100);assert_eq!(m.p50_ms,Some(10.0));assert_eq!(m.p99_ms,Some(10.0));assert_eq!(m.max_ms,Some(100.0));assert_eq!(m.low_one_percent_fps,Some(10.0));assert_eq!(m.spikes_over_50ms,1);assert!((m.average_fps.unwrap()-100000.0/1090.0).abs()<0.0001);}
    #[test]fn unavailable_is_not_zero(){let mut f=Frames::default();for x in[0.0,-1.0,f64::NAN,f64::INFINITY,10000.0]{f.push(x)}assert_eq!(f.metrics().average_fps,None);assert_eq!(f.metrics().p99_ms,None);}
    #[test]fn recovery_preserves_absence_and_exact_bytes(){let p=temp("restore").join("setting");let bytes=Some(vec![0,255,10,13]);restore_bytes(&p,&bytes).unwrap();assert_eq!(fs::read(&p).unwrap(),bytes.unwrap());restore_bytes(&p,&None).unwrap();assert!(!p.exists());restore_bytes(&p,&None).unwrap();}
    #[test]fn checkpoint_keeps_previous_good_copy(){let p=temp("journal").join("session.json");let r=SessionRecord{id:"valid".into(),game:"game".into(),title:"Игра".into(),started_unix_ms:1,ended_unix_ms:Some(2),recovered:false,metrics:FrameMetrics::default(),points:vec![],events:vec![],profile:serde_json::json!({}),provider_error:None,timeline_truncated:false,system_points:vec![],updated_unix_ms:2,display_reduced:false};save(&p,&r).unwrap();save(&p,&r).unwrap();fs::write(&p,b"{broken").unwrap();assert_eq!(load_record(&p).unwrap().title,"Игра");assert!(!valid_id("../setting"));assert!(!valid_id("C:\\file"));}
    #[test]fn bounded_display_preserves_spikes_without_changing_summary(){
        let mut frames=Frames::default();for _ in 0..2999{frames.push(10.0)}frames.push(250.0);let summary=frames.metrics();
        let record=SessionRecord{id:"display".into(),game:"game".into(),title:"Game".into(),started_unix_ms:0,ended_unix_ms:Some(3_000_000),recovered:false,metrics:summary.clone(),points:(0..3000).map(|i|{let mut f=Frames::default();f.push(if i==1235{250.0}else{10.0});SessionPoint{offset_ms:i*1000,metrics:f.metrics()}}).collect(),events:(0..3000).map(|i|SessionEvent{offset_ms:i*1000,kind:"note".into(),detail:i.to_string(),clip:None}).collect(),profile:serde_json::json!({}),provider_error:None,timeline_truncated:false,system_points:vec![],updated_unix_ms:3_000_000,display_reduced:false};
        let shown=display_record(record);assert!(shown.points.len()<=1500);assert_eq!(shown.events.len(),2000);assert_eq!(shown.events.first().unwrap().offset_ms,0);assert_eq!(shown.events.last().unwrap().offset_ms,2_999_000);assert!(shown.points.iter().any(|p|p.metrics.max_ms==Some(250.0)));assert_eq!(shown.metrics.frame_count,summary.frame_count);assert_eq!(shown.metrics.low_one_percent_fps,summary.low_one_percent_fps);
    }
}
