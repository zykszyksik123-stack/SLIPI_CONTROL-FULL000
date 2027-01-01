import {useEffect,useRef,useState} from "react";
import {invoke} from "@tauri-apps/api/core";
import {listen} from "@tauri-apps/api/event";
import {getCurrentWindow} from "@tauri-apps/api/window";
import {getPreference} from "./preferences";
import {widgetLayout,type WidgetConfig} from "./widget-model";
import {WidgetStrip} from "./widget-strip";
import {useWidgetTelemetry} from "./widget-telemetry";
import "./widget.css";

export function WidgetOverlay({language}:{language?:"ru"|"en"}) {
  const selectedLanguage=language||(getPreference("slipi.language")==="en"?"en":"ru"),ru=selectedLanguage==="ru";
  const [settings,setSettings]=useState<WidgetConfig|null>(null),[error,setError]=useState("");
  const [contentWidth,setContentWidth]=useState<number|null>(null);
  const [viewport,setViewport]=useState(()=>({width:window.innerWidth,height:window.innerHeight}));
  const stripRoot=useRef<HTMLDivElement>(null),current=useRef(settings);current.current=settings;
  const moved=useRef<ReturnType<typeof setTimeout>|undefined>(undefined);
  const dragUntil=useRef(0);
  const telemetry=useWidgetTelemetry(settings,true);
  useEffect(()=>{
    let live=true,revision=0;const disposers:Array<()=>void>=[];
    document.documentElement.classList.add("slipi-widget-document");document.body.classList.add("slipi-widget-document");
    const fail=(reason:unknown)=>{if(live)setError(String(reason));};
    void listen<WidgetConfig>("slipi-widget-settings",event=>{revision++;if(live)setSettings(event.payload);}).then(async fn=>{if(!live){fn();return;}disposers.push(fn);const requested=revision;const value=await invoke<WidgetConfig>("fps_widget_settings");if(live&&requested===revision)setSettings(value);}).catch(fail);
    const resize=()=>setViewport({width:window.innerWidth,height:window.innerHeight});
    window.addEventListener("resize",resize);resize();
    void getCurrentWindow().onMoved(event=>{
      // Native placement also sends move events, especially when a right-aligned
      // strip changes width. Only an unlocked edit can create a custom position.
      if(Date.now()>dragUntil.current||!current.current?.editing||current.current.pinned)return;
      dragUntil.current=Date.now()+1500;
      clearTimeout(moved.current);moved.current=setTimeout(()=>{dragUntil.current=0;if(live&&current.current?.editing&&!current.current.pinned)void invoke("fps_widget_position_save",{x:event.payload.x,y:event.payload.y}).catch(fail);},350);
    }).then(fn=>{if(live)disposers.push(fn);else fn();}).catch(fail);
    return()=>{live=false;clearTimeout(moved.current);window.removeEventListener("resize",resize);disposers.forEach(fn=>fn());document.documentElement.classList.remove("slipi-widget-document");document.body.classList.remove("slipi-widget-document");};
  },[]);
  useEffect(()=>{
    if(!settings||!stripRoot.current)return;
    const strip=stripRoot.current.querySelector<HTMLElement>(".slipi-telemetry-strip");if(!strip)return;
    let live=true,timer:ReturnType<typeof setTimeout>|undefined,last="";
    const measure=()=>{
      // offsetWidth is measured before CSS zoom, so native placement can apply
      // the requested scale/DPI once. Never feed the clamped viewport back in.
      const width=Math.max(settings.editing?360:1,strip.offsetWidth),height=widgetLayout(settings).height;
      setContentWidth(width);const key=`${width}:${height}`;if(key===last)return;last=key;
      clearTimeout(timer);timer=setTimeout(()=>void invoke("fps_widget_content_size",{width,height,settings}).catch(reason=>{if(live)setError(String(reason));}),35);
    };
    const observer=new ResizeObserver(measure);observer.observe(strip);measure();
    return()=>{live=false;clearTimeout(timer);observer.disconnect();};
  },[settings?.size,settings?.scale,settings?.fps,settings?.cpu,settings?.gpu,settings?.ram,settings?.ping,settings?.editing,settings?.actions]);
  if(!settings)return null;
  const layout=widgetLayout(settings);
  const width=contentWidth??layout.width;
  const scale=Math.min(settings.scale,Math.max(1,viewport.width)/width,Math.max(1,viewport.height)/layout.height);
  const act=(action:string)=>void invoke("fps_widget_action",{action}).then(()=>setError("")).catch(reason=>setError(String(reason)));
  return <div className={`slipi-game-widget theme-${settings.theme}${settings.editing?" is-editing":""}`} style={{width,height:layout.height,opacity:settings.alpha/255,fontSize:settings.size,zoom:scale}}>
    <div ref={stripRoot} className={settings.editing&&!settings.pinned?"slipi-widget-drag":""} onPointerDown={event=>{if(settings.editing&&!settings.pinned&&event.button===0){dragUntil.current=Date.now()+1500;void getCurrentWindow().startDragging().catch(reason=>{dragUntil.current=0;setError(String(reason));});}}}><WidgetStrip settings={settings} readings={telemetry.readings} history={telemetry.history} language={selectedLanguage}/></div>
    {settings.editing?<div className="slipi-widget-editor">
      <div className="slipi-widget-editor-head"><span>{settings.pinned?(ru?"Положение закреплено":"Position locked"):(ru?"Перетащите полосу для перемещения":"Drag the bar to move")}</span><button aria-label={ru?"Закончить редактирование":"Finish editing"} onClick={()=>void invoke("fps_widget_edit_set",{enabled:false}).catch(reason=>setError(String(reason)))}>✓</button><button aria-label={ru?"Выключить виджет":"Turn off widget"} onClick={()=>void invoke("fps_overlay_set",{enabled:false}).catch(reason=>setError(String(reason)))}>×</button></div>
      {settings.actions?<div className="slipi-widget-actions"><button onClick={()=>act("record")}>{ru?"Запись / стоп":"Record / stop"}</button><button onClick={()=>act("replay")}>{ru?"Повтор":"Replay"}</button><button onClick={()=>act("crosshair")}>{ru?"Прицел":"Crosshair"}</button><button onClick={()=>act("main")}>{ru?"Открыть":"Open"}</button></div>:null}
      {error||telemetry.error?<small className="slipi-widget-error" role="alert" title={error||telemetry.error}>{error||telemetry.error}</small>:null}
    </div>:null}
  </div>;
}
