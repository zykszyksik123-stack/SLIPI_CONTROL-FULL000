import { useEffect, useRef, useState } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { CrosshairParts, CrosshairPlayback, crosshairAnimation, crosshairLayers, legacyOf, sampleCrosshairAnimation, type CrosshairDesign } from "./crosshair-render";

export const OVERLAY_FPS=30;
export const OVERLAY_CACHE_BYTES=16*1024*1024;
export const OVERLAY_CACHE_FRAMES=240;
export type OverlayViewport={left:number;top:number;width:number;height:number;enabled?:boolean};
const finite=(value:unknown,fallback=0)=>Number.isFinite(Number(value))?Number(value):fallback;

/** Conservative bounds include every keyframe extreme, stroke, blur and transform.
 * A radial bound avoids missing intermediate rotations/scales between keyframes.
 * Coordinates are physical pixels relative to the monitor centre, as before. */
export function crosshairOverlayBounds(design:CrosshairDesign):OverlayViewport {
 const animation=crosshairAnimation(design),display=legacyOf(design).Display as Record<string,unknown>|undefined;
 const globalScale=Math.max(.01,finite(display?.Scale,1)),ox=finite(display?.OffsetX),oy=finite(display?.OffsetY),half=display?.HalfPixel===true?.5:0;
 let left=Infinity,top=Infinity,right=-Infinity,bottom=-Infinity;
 const include=(x:number,y:number,r:number)=>{left=Math.min(left,x-r);right=Math.max(right,x+r);top=Math.min(top,y-r);bottom=Math.max(bottom,y+r);};
 const names=["Cross","Circle","Dot","Lines","Square","Triangle","Arrows","Brackets","Segments","Chevron","Custom"];
 for(const [index,layer] of crosshairLayers(design).entries()){
  if(layer.Visible===false)continue;
  const range=(property:string,fallback=0)=>{const values=[finite(layer[property],fallback),...animation.Enabled?animation.Tracks.filter(t=>t.Layer===index&&t.Property===property).flatMap(t=>t.Keyframes.flatMap(k=>typeof k.Value==="number"?[k.Value]:[])):[]];return {min:Math.min(...values),max:Math.max(...values)};};
  const max=(key:string,fallback=0)=>{const r=range(key,fallback);return Math.max(Math.abs(r.min),Math.abs(r.max));};
  const type=typeof layer.Type==="number"?names[layer.Type]:String(layer.Type||"Cross"),count=Math.min(36,Math.max(1,Math.round(finite(layer.Count,4))));
  const length=max("Length",6),gap=max("Gap",3),thick=max("Thickness",2),size=max("Size",4),radius=max("Radius",12);
  let extent=gap+length+thick;
  if(["Circle","Segments","Arcs"].includes(type))extent=radius+thick;
  else if(type==="Dot")extent=(count===1?0:radius)+size;
  else if(type==="Lines")extent=Math.hypot(length/2,gap+(count-1)*(thick+max("Spacing",4))+thick);
  else if(type==="Square")extent=size/Math.SQRT2+thick;
  else if(type==="Triangle")extent=(count===1?0:radius)+size/Math.sqrt(3);
  else if(type==="Arrows"||type==="Chevron")extent=gap+length+size;
  else if(type==="Brackets")extent=layer.Variant==="Round"||!layer.Variant?radius+thick:layer.Variant==="Corner"?Math.max(Math.hypot(size/2,size/2),Math.hypot(size/2,size/2-length))+thick:Math.hypot(size/2,gap+length)+thick;
  else if(type==="Custom")extent=Array.isArray(layer.Points)?Math.max(0,...layer.Points.slice(0,512).flatMap(p=>Array.isArray(p)&&p.length>=2?[Math.hypot(finite(p[0]),finite(p[1]))]:[])):0;
  extent=(extent+max("OutlineWidth")*2+3*Math.max(max("FillBlur"),max("OutlineBlur")))*max("Scale",1)*Math.max(max("ScaleX",1),max("ScaleY",1))*globalScale;
  const x=range("X"),y=range("Y");include(ox+half+x.min*globalScale,oy+half+y.min*globalScale,extent);include(ox+half+x.max*globalScale,oy+half+y.max*globalScale,extent);
 }
 for(const [x,y]of design.pixels||[]){const px=(x-7)*4,py=(y-7)*4;include(ox+half+(px+2)*globalScale,oy+half+(py+2)*globalScale,3*globalScale);}
 if(!Number.isFinite(left))return {left:-1,top:-1,width:2,height:2};
 // Native code intersects this rectangle with the real monitor. Never shrink the
 // design or allocate a giant offscreen texture for imported outlier values.
 const clamp=(v:number)=>Math.max(-1_000_000,Math.min(1_000_000,v));
 left=Math.floor(clamp(left)-2);top=Math.floor(clamp(top)-2);right=Math.ceil(clamp(right)+2);bottom=Math.ceil(clamp(bottom)+2);
 return {left,top,width:Math.max(1,right-left),height:Math.max(1,bottom-top)};
}

export function overlayCachePlan(view:OverlayViewport,duration:number,animated:boolean){
 const count=animated?Math.ceil(duration/(1000/OVERLAY_FPS))+1:1,bytes=view.width*view.height*4*count;
 return {count,bytes,cached:count<=OVERLAY_CACHE_FRAMES&&bytes<=OVERLAY_CACHE_BYTES};
}
const svgViewport=(view:OverlayViewport)=>({x:80+view.left,y:80+view.top,width:view.width,height:view.height});
function svgText(design:CrosshairDesign,view:OverlayViewport){return renderToStaticMarkup(<CrosshairParts design={design} viewport={svgViewport(view)}/>);}
async function raster(design:CrosshairDesign,view:OverlayViewport):Promise<ImageBitmap>{
 const image=new Image();
 // The native CSP permits data images, not blob images. Keep the same policy
 // in the shipped WebView rather than relying on a browser-only test origin.
 image.src=`data:image/svg+xml;charset=utf-8,${encodeURIComponent(svgText(design,view))}`;
 await image.decode();return await createImageBitmap(image);
}

/** Actual game overlay: a cropped canvas, not the fullscreen editor/SVG tree.
 * Precomputation runs once per design. A shot only selects an existing bitmap.
 * A bounded live SVG fallback retains long/large designs instead of dropping
 * tracks, scaling saved data, allocating unbounded caches or freezing playback. */
export function CrosshairOverlay(){
 const [design,setDesign]=useState<CrosshairDesign|null>(null),[revision,setRevision]=useState(0);
 const host=useRef<HTMLDivElement>(null),generation=useRef(Math.floor(performance.timeOrigin*1000));
 useEffect(()=>{
  let live=true;const disposals:(()=>void)[]=[];
  const attach=<T,>(name:string,callback:(payload:T)=>void)=>listen<T>(name,event=>{if(live)callback(event.payload);}).then(fn=>{if(live)disposals.push(fn);else fn();});
  const transparent=[document.documentElement,document.body,document.getElementById("root")].filter((item):item is HTMLElement=>!!item);
  const old=transparent.map(item=>({background:item.style.background,margin:item.style.margin,overflow:item.style.overflow}));
  transparent.forEach(item=>{item.style.background="transparent";item.style.margin="0";item.style.overflow="hidden";});
  void Promise.all([
   attach<CrosshairDesign>("crosshair-design-changed",setDesign),
   attach("crosshair-overlay-monitor-changed",()=>setRevision(value=>value+1)),
   attach<{trigger:string;pressed:boolean}>("slipi-crosshair-trigger",detail=>window.dispatchEvent(new CustomEvent("slipi-crosshair-trigger",{detail}))),
   attach<boolean>("crosshair-overlay-visible",detail=>window.dispatchEvent(new CustomEvent("slipi-crosshair-visible",{detail})))
  ]).then(()=>invoke<CrosshairDesign|null>("crosshair_active")).then(value=>{if(live)setDesign(current=>current??value);}).catch(()=>{});
  return()=>{live=false;disposals.forEach(fn=>fn());transparent.forEach((item,i)=>Object.assign(item.style,old[i]));};
 },[]);
 useEffect(()=>{
  const target=host.current;if(!design||!target)return;
  const requestGeneration=++generation.current;
  let disposed=false,frame=0,last=0,lastPaint=-Infinity,visible=true,paintFps=OVERLAY_FPS,playback:CrosshairPlayback|undefined,paint:(time:number)=>void=()=>{},svg:SVGSVGElement|undefined,removeResize=()=>{};
  const bitmaps:ImageBitmap[]=[];const animation=crosshairAnimation(design),animated=animation.Enabled&&animation.Tracks.some(track=>track.Keyframes.some(key=>key.Value!==track.Keyframes[0]?.Value)),clock=new CrosshairPlayback(animation);
  target.replaceChildren();target.dataset.state="preparing";
  const cancel=()=>{if(frame)cancelAnimationFrame(frame);frame=0;};
  const tick=(now:number)=>{frame=0;if(disposed||!visible||document.hidden||!clock.running)return;
   if(now-lastPaint>=1000/paintFps-.5){clock.advance(now-last);last=now;lastPaint=now;paint(clock.time);}
   if(clock.running)frame=requestAnimationFrame(tick);
  };
  const schedule=()=>{if(!frame&&visible&&!document.hidden&&clock.running){last=performance.now();frame=requestAnimationFrame(tick);}};
  const trigger=(event:Event)=>{const detail=(event as CustomEvent<{trigger:string;pressed:boolean}>).detail;if(!animated||!detail||detail.trigger!==animation.Trigger)return;
   // Events arriving during preparation change the clock, never await decoding.
   const now=performance.now();if(clock.running&&playback)clock.advance(now-last);last=now;
   clock.trigger(detail.pressed);if(playback){paint(clock.time);if(clock.running)schedule();else cancel();}
  };
  const visibility=()=>{cancel();if(!document.hidden&&visible)schedule();};
  const nativeVisibility=(event:Event)=>{visible=(event as CustomEvent<boolean>).detail!==false;if(!visible){cancel();if(animation.Trigger!=="auto")clock.trigger(false);}else{if(animation.Trigger==="auto"&&animated){if(clock.time>=animation.Duration)clock.time=0;clock.running=true;}paint(clock.time);schedule();}};
  window.addEventListener("slipi-crosshair-trigger",trigger);window.addEventListener("slipi-crosshair-visible",nativeVisibility);document.addEventListener("visibilitychange",visibility);
  void(async()=>{
   const requested=crosshairOverlayBounds(design),view=await invoke<OverlayViewport>("crosshair_overlay_configure",{...requested,ready:false,generation:requestGeneration,design});if(disposed)return;visible=view.enabled!==false;
   const canvas=document.createElement("canvas"),context=canvas.getContext("2d",{alpha:true});if(!context)throw Error("Overlay canvas unavailable");
   canvas.width=view.width;canvas.height=view.height;canvas.style.display="block";
   const size=()=>{const dpr=window.devicePixelRatio||1;target.style.width=canvas.style.width=`${view.width/dpr}px`;target.style.height=canvas.style.height=`${view.height/dpr}px`;if(svg){svg.style.width=canvas.style.width;svg.style.height=canvas.style.height;}};
   target.append(canvas);size();window.addEventListener("resize",size);removeResize=()=>window.removeEventListener("resize",size);
   const plan=overlayCachePlan(view,animation.Duration,animated);let paints=0;
   const first=await raster(sampleCrosshairAnimation(design,0),view);if(disposed){first.close();window.removeEventListener("resize",size);return;}bitmaps.push(first);
   const blit=(image:ImageBitmap)=>{context.clearRect(0,0,view.width,view.height);context.drawImage(image,0,0);target.dataset.paints=String(++paints);};
   blit(first);
   // Show the static first frame immediately. Preparation never queues a click.
   const configured=await invoke<OverlayViewport>("crosshair_overlay_configure",{...view,ready:true,generation:requestGeneration,design});if(disposed)return;visible=configured.enabled!==false;
   const livePaint=(time:number)=>{const template=document.createElement("template");template.innerHTML=svgText(sampleCrosshairAnimation(design,time),view);const replacement=template.content.firstElementChild as unknown as SVGSVGElement;replacement.style.cssText=`display:block;width:${canvas.style.width};height:${canvas.style.height}`;if(svg)svg.replaceWith(replacement);else target.append(replacement);svg=replacement;canvas.style.display="none";target.dataset.paints=String(++paints);};
   // While the cache warms, clicks use the bounded live renderer immediately.
   // Compilation cannot hold up fire/release, even on a newly selected design.
   playback=clock;paint=livePaint;if(animation.Trigger==="auto"&&animated)clock.running=true;if(animated){paint(clock.time);schedule();}
   if(plan.cached){
    for(let i=1;i<plan.count;i++){if(disposed)break;const image=await raster(sampleCrosshairAnimation(design,i/(plan.count-1)*animation.Duration),view);if(disposed){image.close();break;}bitmaps.push(image);}
    if(disposed){window.removeEventListener("resize",size);return;}
    svg?.remove();svg=undefined;canvas.style.display="block";target.dataset.mode="bitmap";target.dataset.cacheBytes=String(plan.bytes);target.dataset.frames=String(bitmaps.length);
    let previous=-1;paint=time=>{const index=animated?Math.min(bitmaps.length-1,Math.round(time/animation.Duration*(bitmaps.length-1))):0;if(index!==previous){previous=index;blit(bitmaps[index]);}};
   }else{
    // SVG owns the fallback surface. Release the unused raster storage instead
    // of retaining a monitor-sized bitmap plus canvas behind the live drawing.
    bitmaps.splice(0).forEach(image=>image.close());canvas.width=1;canvas.height=1;
    target.dataset.mode="bounded-svg";target.dataset.cacheBytes=String(view.width*view.height*4);target.dataset.frames="1";
    // Large designs retain their physical size and are clipped only at monitor
    // boundaries, like the former fullscreen window. Cap their redraw rate.
    paintFps=view.width*view.height>512*512?15:OVERLAY_FPS;paint=livePaint;paint(clock.time);size();
   }
   target.dataset.width=String(view.width);target.dataset.height=String(view.height);target.dataset.state="ready";playback=clock;
   paint(clock.time);schedule();
  })().catch(error=>{if(!disposed&&!String(error).includes("crosshair_view_superseded")){target.dataset.state="error";console.error("SLIPI crosshair overlay",error);}});
  return()=>{disposed=true;cancel();removeResize();window.removeEventListener("slipi-crosshair-trigger",trigger);window.removeEventListener("slipi-crosshair-visible",nativeVisibility);document.removeEventListener("visibilitychange",visibility);bitmaps.forEach(image=>image.close());target.replaceChildren();};
 },[design,revision]);
 return <div ref={host} className="slipi-game-crosshair" style={{position:"absolute",left:0,top:0,pointerEvents:"none",overflow:"hidden",contain:"strict",background:"transparent"}} aria-hidden="true"/>;
}
