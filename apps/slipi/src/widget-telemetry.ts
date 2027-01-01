import {useEffect,useRef,useState} from "react";
import {invoke} from "@tauri-apps/api/core";
import {appendFpsSample,emptyReadings,type WidgetConfig} from "./widget-model";

// One awaited sampling loop per view. Hidden overlays do not query providers.
export function useWidgetTelemetry(settings:WidgetConfig|null,visibleOnly=false) {
  const config=useRef(settings);config.current=settings;
  const [readings,setReadings]=useState(emptyReadings),[history,setHistory]=useState<Array<number|null>>([]),[error,setError]=useState("");
  useEffect(()=>{
    let live=true,timer:ReturnType<typeof setTimeout>|undefined;
    const tick=async()=>{
      const current=config.current;
      try {
        if(current&&(!visibleOnly||await invoke<boolean>("fps_overlay_is_enabled"))) {
          const [system,providers,fps]=await Promise.allSettled([
            current.cpu||current.ram?invoke<{cpu:number;cpu_available:boolean;memory_used:number;memory_total:number}>("system_snapshot"):Promise.resolve(null),
            current.gpu||current.ping?invoke<{gpuPercent:number|null;pingMs:number|null}>("fps_widget_stats"):Promise.resolve(null),
            current.fps?invoke<number|null>("fps_current"):Promise.resolve(null),
          ]);
          if(!live)return;
          const value=emptyReadings();
          if(system.status==="fulfilled"&&system.value){value.cpu=system.value.cpu_available?system.value.cpu*100:null;value.ram=system.value.memory_total>0?system.value.memory_used/system.value.memory_total*100:null;}
          if(providers.status==="fulfilled"&&providers.value){value.gpu=providers.value.gpuPercent;value.ping=providers.value.pingMs;}
          if(fps.status==="fulfilled")value.fps=fps.value;
          setReadings(value);setHistory(items=>appendFpsSample(items,value.fps));
          const failure=[system,providers,fps].find(v=>v.status==="rejected");setError(failure?.status==="rejected"?String(failure.reason):"");
        }
      } catch(reason){if(live)setError(String(reason));}
      if(live)timer=setTimeout(tick,2000);
    };
    void tick();return()=>{live=false;clearTimeout(timer);};
  },[visibleOnly]);
  return {readings,history,error};
}
