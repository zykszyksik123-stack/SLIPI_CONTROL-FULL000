import {useEffect,useRef,useState} from "react";
import {invoke} from "@tauri-apps/api/core";
import {listen} from "@tauri-apps/api/event";
import {WidgetStrip} from "./widget-strip";
import {useWidgetTelemetry} from "./widget-telemetry";
import type {WidgetConfig} from "./widget-model";
export type {WidgetConfig} from "./widget-model";
import "./widget.css";

export function WidgetSettings({language}:{language:"ru"|"en"}) {
  const ru=language==="ru",[settings,setSettings]=useState<WidgetConfig|null>(null),[enabled,setEnabled]=useState(false),[busy,setBusy]=useState(false),[saving,setSaving]=useState(false),[error,setError]=useState("");
  const current=useRef<WidgetConfig|null>(null),pending=useRef<Partial<WidgetConfig>>({}),writing=useRef(false),operation=useRef(false),live=useRef(true),timer=useRef<ReturnType<typeof setTimeout>|undefined>(undefined);
  const settingsRevision=useRef(0),visibleRevision=useRef(0);
  const telemetry=useWidgetTelemetry(settings);
  const accept=(value:WidgetConfig)=>{current.current={...value,...pending.current};if(live.current)setSettings(current.current);};
  const flush=async()=>{
    if(writing.current||!current.current)return;writing.current=true;if(live.current)setSaving(true);
    try {while(Object.keys(pending.current).length){const snapshot={...current.current,...pending.current};pending.current={};accept(await invoke<WidgetConfig>("fps_widget_settings_save",{settings:snapshot}));}}
    catch(reason){if(live.current)setError((ru?"Не удалось сохранить виджет: ":"Could not save widget: ")+String(reason));}
    finally{writing.current=false;if(live.current)setSaving(false);}
  };
  useEffect(()=>{
    let active=true;live.current=true;const dispose:Array<()=>void>=[];
    const fail=(reason:unknown)=>{if(active)setError(String(reason));};
    void listen<WidgetConfig>("slipi-widget-settings",e=>{if(active){settingsRevision.current++;accept(e.payload);}}).then(async fn=>{if(!active){fn();return;}dispose.push(fn);const revision=settingsRevision.current;const value=await invoke<WidgetConfig>("fps_widget_settings");if(active&&revision===settingsRevision.current)accept(value);}).catch(fail);
    void listen<boolean>("slipi-widget-visible",e=>{if(active){visibleRevision.current++;setEnabled(e.payload);}}).then(async fn=>{if(!active){fn();return;}dispose.push(fn);const revision=visibleRevision.current;const value=await invoke<boolean>("fps_overlay_is_enabled");if(active&&revision===visibleRevision.current)setEnabled(value);}).catch(fail);
    return()=>{active=false;live.current=false;clearTimeout(timer.current);void flush();dispose.forEach(fn=>fn());};
  },[]);
  const run=async(task:()=>Promise<unknown>)=>{if(operation.current)return;operation.current=true;setBusy(true);setError("");try{await task();const revision=visibleRevision.current,value=await invoke<boolean>("fps_overlay_is_enabled");if(live.current&&revision===visibleRevision.current)setEnabled(value);}catch(reason){if(live.current)setError((ru?"Не удалось изменить виджет: ":"Could not change widget: ")+String(reason));}finally{operation.current=false;if(live.current)setBusy(false);}};
  const save=(patch:Partial<WidgetConfig>)=>{if(!current.current)return;pending.current={...pending.current,...patch};accept({...current.current,...patch});clearTimeout(timer.current);timer.current=setTimeout(()=>void flush(),120);};
  return <section className="slipi-panel slipi-widget-settings"><span className="slipi-kicker">{ru?"ПОВЕРХ ИГРЫ":"IN-GAME OVERLAY"}</span><header className="slipi-section-head"><h2>{ru?"Игровой виджет":"Game widget"}</h2><button disabled={busy} className={enabled?"slipi-primary":"slipi-secondary"} aria-pressed={enabled} onClick={()=>void run(async()=>{await invoke("fps_overlay_set",{enabled:!enabled});})}>{enabled?(ru?"Выключить":"Turn off"):(ru?"Включить":"Turn on")}</button></header>
    <p>{ru?"Компактная полоса с реальными показателями. Ручное отключение сохраняется и имеет приоритет над автоматическими профилями игр.":"A compact bar with real readings. Turning it off manually is saved and takes priority over automatic game profiles."}</p>
    {settings?<><div className="slipi-widget-preview" style={{fontSize:settings.size}}><WidgetStrip settings={settings} readings={telemetry.readings} history={telemetry.history} language={language}/></div><p className="slipi-footnote">{ru?"FPS: текущее значение, минимум, максимум и график последних 48 измерений. «—» означает, что данных нет.":"FPS: current, minimum, maximum and a graph of the last 48 samples. “—” means data is unavailable."}</p>
      <fieldset disabled={busy}><div className="slipi-card-actions"><button className="slipi-secondary" aria-pressed={settings.editing} onClick={()=>void run(async()=>accept(await invoke<WidgetConfig>("fps_widget_edit_set",{enabled:!current.current?.editing})))}>{settings.editing?(ru?"Завершить редактирование":"Finish editing"):(ru?"Редактировать положение":"Edit position")}</button><label><input type="checkbox" checked={settings.pinned} onChange={event=>save({pinned:event.target.checked})}/>{ru?"Закрепить положение":"Lock position"}</label></div>
      <div className="slipi-widget-fields"><label>{ru?"Масштаб":"Scale"}<input aria-label={ru?"Масштаб виджета":"Widget scale"} type="range" min="0.6" max="2.5" step="0.1" value={settings.scale} onChange={event=>save({scale:Number(event.target.value)})}/><output>{settings.scale.toFixed(1)}×</output></label><label>{ru?"Непрозрачность":"Opacity"}<input aria-label={ru?"Непрозрачность виджета":"Widget opacity"} type="range" min="20" max="255" value={settings.alpha} onChange={event=>save({alpha:Number(event.target.value)})}/><output>{Math.round(settings.alpha/255*100)}%</output></label><label>{ru?"Размер текста":"Text size"}<input aria-label={ru?"Размер текста виджета":"Widget text size"} type="number" min="10" max="24" value={settings.size} onChange={event=>{const value=event.target.valueAsNumber;if(Number.isFinite(value))save({size:Math.max(10,Math.min(24,value))});}}/></label>
      <label>{ru?"Оформление":"Appearance"}<select aria-label={ru?"Оформление виджета":"Widget appearance"} value={settings.theme} onChange={event=>save({theme:event.target.value})}><option value="violet">{ru?"Тёмное":"Dark"}</option><option value="glass">{ru?"Стекло":"Glass"}</option><option value="minimal">{ru?"Минимальное":"Minimal"}</option></select></label><label>{ru?"Положение":"Position"}<select aria-label={ru?"Положение виджета":"Widget position"} value={settings.position} onChange={event=>save({position:Number(event.target.value),x:null,y:null})}>{(ru?["Слева сверху","По центру сверху","Справа сверху","Слева снизу","По центру снизу","Справа снизу"]:["Top left","Top center","Top right","Bottom left","Bottom center","Bottom right"]).map((value,index)=><option value={index} key={index}>{value}</option>)}</select></label></div>
      <div className="slipi-widget-checks">{(["fps","cpu","gpu","ram","ping","actions"] as const).map(key=><label key={key}><input type="checkbox" checked={settings[key]} onChange={event=>save({[key]:event.target.checked})}/>{key==="actions"?(ru?"Кнопки действий в режиме редактирования":"Action buttons in edit mode"):key.toUpperCase()}</label>)}</div>
      <small>{ru?"В игре полоса пропускает мышь и клавиши. Для перемещения включите редактирование и снимите закрепление. FPS требует PresentMon.exe; GPU — nvidia-smi. Эксклюзивный полноэкранный режим может скрывать оверлеи Windows — используйте оконный режим без рамки.":"The bar passes mouse and keyboard input through during play. Enable editing and unlock its position to move it. FPS requires PresentMon.exe; GPU requires nvidia-smi. Exclusive fullscreen can hide Windows overlays; use borderless mode."}</small></fieldset></>:<p>{ru?"Загрузка настроек…":"Loading settings…"}</p>}
    {saving?<p role="status" className="slipi-footnote">{ru?"Сохранение…":"Saving…"}</p>:null}{error||telemetry.error?<p role="alert">{error||((ru?"Не удалось получить часть показателей: ":"Some readings could not be loaded: ")+telemetry.error)}</p>:null}
  </section>;
}
