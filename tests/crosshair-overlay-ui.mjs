// Exercises the production bundled ?overlay=1 entry, canvas pixels and clocks.
// Native monitor placement/IPC is deterministic; the renderer is unmodified.
import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import {createRequire} from "node:module";
import {fileURLToPath} from "node:url";
const app=path.resolve(path.dirname(fileURLToPath(import.meta.url)),"../apps/slipi");
const {chromium}=createRequire(import.meta.url)(process.env.SLIPI_PLAYWRIGHT_MODULE||"playwright");
const base={id:"hold",name:"Actual overlay QA",color:"#ffffff",size:16,thickness:2,gap:3,dot:false,pixels:[],legacy:{Layers:[{Type:"Cross",Count:4,Length:8,Thickness:3,Gap:3,FillColor:"#ff0000",FillOpacity:1,Visible:true}],Animation:{Enabled:true,Duration:1000,Trigger:"fire",Activation:"hold",Release:"reset",Loop:true,Tracks:[{Layer:0,Property:"Gap",Keyframes:[{Time:0,Value:3},{Time:1000,Value:18}]}]}}};
const browser=await chromium.launch({channel:"msedge",headless:true});
const errors=[],checks=[],measurements={};
let diagnosticPage;
async function prepare({design=base,dpr=1}={}){
 const page=await browser.newPage({viewport:{width:512,height:512},deviceScaleFactor:dpr});diagnosticPage=page;
 page.on("pageerror",error=>errors.push(error.message));page.on("console",entry=>{if(entry.type()==="error")errors.push(entry.text());});
 await page.route("https://overlay.test/**",async route=>{
  const name=path.resolve(app,"dist","."+new URL(route.request().url()).pathname.replace(/\/$/,"/index.html"));
  if(!name.startsWith(path.join(app,"dist")+path.sep)){await route.abort();return;}
  await route.fulfill({path:name,contentType:name.endsWith(".js")?"text/javascript":name.endsWith(".css")?"text/css":"text/html",headers:{"Content-Security-Policy":"default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self' ipc: http://ipc.localhost; media-src 'self' data: blob:"}});
 });
 await page.addInitScript(design=>{
  const callbacks=new Map(),listeners=new Map();let id=0;
  const state=window.__overlayQA={active:design,requests:[],draws:[],rafCalls:0,rafCallbacks:0,pendingRaf:new Set(),created:0,closed:0,decodeDelay:0,mutations:0,childMutations:0,monitor:{width:1920,height:1080}};
  const draw=CanvasRenderingContext2D.prototype.drawImage;CanvasRenderingContext2D.prototype.drawImage=function(...args){state.draws.push(performance.now());return draw.apply(this,args);};
  const raf=window.requestAnimationFrame.bind(window),cancel=window.cancelAnimationFrame.bind(window);
  window.requestAnimationFrame=callback=>{state.rafCalls++;let key=raf(time=>{state.pendingRaf.delete(key);state.rafCallbacks++;callback(time);});state.pendingRaf.add(key);return key;};
  window.cancelAnimationFrame=key=>{state.pendingRaf.delete(key);return cancel(key);};
  const bitmap=window.createImageBitmap.bind(window),close=ImageBitmap.prototype.close;
  window.createImageBitmap=async(...args)=>{const delay=state.decodeDelay;if(delay)await new Promise(resolve=>setTimeout(resolve,delay));const image=await bitmap(...args);state.created++;return image;};
  ImageBitmap.prototype.close=function(){state.closed++;return close.call(this);};
  state.emit=(name,payload)=>{for(const [event,handler]of listeners.values())if(event===name)callbacks.get(handler)?.({event:name,id:1,payload});};
  state.change=design=>{state.active=design;state.emit("crosshair-design-changed",design);};
  state.trigger=pressed=>state.emit("slipi-crosshair-trigger",{trigger:"fire",pressed});
  state.observe=()=>{state.mutations=state.childMutations=0;state.observer?.disconnect();state.observer=new MutationObserver(records=>{state.mutations+=records.length;state.childMutations+=records.filter(record=>record.type==="childList").length;});state.observer.observe(document.querySelector('.slipi-game-crosshair'),{subtree:true,attributes:true,childList:true,characterData:true});};
  window.__TAURI_EVENT_PLUGIN_INTERNALS__={unregisterListener:()=>{}};
  window.__TAURI_INTERNALS__={metadata:{currentWindow:{label:"crosshair-overlay"},currentWebview:{label:"crosshair-overlay"}},transformCallback(fn){callbacks.set(++id,fn);return id;},unregisterCallback(key){callbacks.delete(key);},invoke:async(command,args={})=>{
   state.requests.push({command,args:JSON.parse(JSON.stringify(args)),id:state.active.id,at:performance.now()});
   if(command==="plugin:event|listen"){listeners.set(++id,[args.event,args.handler]);return id;}
   if(command==="plugin:event|unlisten"){listeners.delete(args.eventId);return null;}
   if(command==="crosshair_active")return state.active;
   if(command==="crosshair_overlay_configure"){
    const minX=-state.monitor.width/2,minY=-state.monitor.height/2,maxX=-minX,maxY=-minY;
    const left=Math.max(minX,Math.min(maxX-1,args.left)),top=Math.max(minY,Math.min(maxY-1,args.top));
    return {left,top,width:Math.max(left+1,Math.min(maxX,args.left+args.width))-left,height:Math.max(top+1,Math.min(maxY,args.top+args.height))-top,enabled:true};
   }
   return null;
  }};
 },design);
 await page.goto("https://overlay.test/?overlay=1");return page;
}
async function ready(page){await page.locator('.slipi-game-crosshair[data-state="ready"]').waitFor();}
const snapshot=page=>page.evaluate(()=>{
 const state=window.__overlayQA,canvas=document.querySelector('.slipi-game-crosshair canvas'),pixels=canvas.getContext('2d').getImageData(0,0,canvas.width,canvas.height).data;
 let alpha=0,red=0,green=0,blue=0,minX=canvas.width,minY=canvas.height,maxX=-1,maxY=-1,hash=2166136261;
 for(let i=0;i<pixels.length;i+=4){if(pixels[i+3]){const p=i/4,x=p%canvas.width,y=Math.floor(p/canvas.width);alpha++;red+=pixels[i];green+=pixels[i+1];blue+=pixels[i+2];minX=Math.min(minX,x);maxX=Math.max(maxX,x);minY=Math.min(minY,y);maxY=Math.max(maxY,y);}for(let j=0;j<4;j++)hash=Math.imul(hash^pixels[i+j],16777619)>>>0;}
 const host=document.querySelector('.slipi-game-crosshair');return {alpha,red,green,blue,minX,minY,maxX,maxY,hash,width:canvas.width,height:canvas.height,cssWidth:canvas.getBoundingClientRect().width,cssHeight:canvas.getBoundingClientRect().height,mode:host.dataset.mode,frames:Number(host.dataset.frames),cacheBytes:Number(host.dataset.cacheBytes),draws:state.draws.length,rafCalls:state.rafCalls,rafCallbacks:state.rafCallbacks,pending:state.pendingRaf.size,mutations:state.mutations,childMutations:state.childMutations,configure:state.requests.filter(row=>row.command==='crosshair_overlay_configure').length,created:state.created,closed:state.closed};
});
try{
 const page=await prepare();await ready(page);const initial=await snapshot(page);
 assert.equal(await page.locator('nav,.sc-editor').count(),0);assert.equal(initial.mode,"bitmap");assert.ok(initial.width<512&&initial.height<512,JSON.stringify(initial));assert.ok(initial.alpha>20&&initial.red>initial.green*5,JSON.stringify(initial));assert.ok(initial.frames>1&&initial.cacheBytes<=16*1024*1024);measurements.initial=initial;
 checks.push("production overlay entry paints nontransparent red bitmap pixels in a bounded surface");
 await page.evaluate(()=>window.__overlayQA.observe());const idleBefore=await snapshot(page);await page.waitForTimeout(400);const idle=await snapshot(page);
 assert.equal(idle.draws,idleBefore.draws);assert.equal(idle.rafCalls,idleBefore.rafCalls);assert.equal(idle.pending,0);assert.equal(idle.mutations,0);checks.push("idle bitmap has zero draws, RAF scheduling, pending RAF and DOM mutations");
 await page.evaluate(()=>window.__overlayQA.trigger(true));await page.waitForTimeout(550);const hold=await snapshot(page);
 const holdDraws=hold.draws-idle.draws;assert.ok(holdDraws>=8&&holdDraws<=18,`hold draws=${holdDraws}`);assert.notEqual(hold.hash,initial.hash);assert.equal(hold.configure,idle.configure);assert.equal(hold.childMutations,0);measurements.hold={milliseconds:550,draws:holdDraws,configureCalls:hold.configure-idle.configure};
 await page.evaluate(()=>window.__overlayQA.trigger(false));await page.waitForTimeout(60);const release=await snapshot(page);assert.equal(release.hash,initial.hash);await page.waitForTimeout(250);const releasedIdle=await snapshot(page);assert.equal(releasedIdle.draws,release.draws);assert.equal(releasedIdle.pending,0);checks.push("hold changes canvas pixels at <=30fps; release resets exact pixels and stops clock; no frame IPC or child replacement");
 await page.evaluate(()=>window.__overlayQA.emit('crosshair-overlay-visible',false));const hidden=await snapshot(page);await page.evaluate(()=>window.__overlayQA.trigger(true));await page.waitForTimeout(150);const hiddenAfter=await snapshot(page);assert.equal(hiddenAfter.draws,hidden.draws);assert.equal(hiddenAfter.pending,0);await page.evaluate(()=>{window.__overlayQA.trigger(false);window.__overlayQA.emit('crosshair-overlay-visible',true);});checks.push("hidden overlay schedules no animation frames or paints");
 const automatic=structuredClone(base);automatic.id="auto-resume";automatic.legacy.Animation.Trigger="auto";
 await page.evaluate(design=>window.__overlayQA.change(design),automatic);await ready(page);await page.waitForTimeout(100);await page.evaluate(()=>window.__overlayQA.emit('crosshair-overlay-visible',false));await page.waitForTimeout(60);const autoHidden=await snapshot(page);await page.waitForTimeout(160);assert.equal((await snapshot(page)).draws,autoHidden.draws);assert.equal(autoHidden.pending,0);await page.evaluate(()=>window.__overlayQA.emit('crosshair-overlay-visible',true));await page.waitForTimeout(200);const resumed=await snapshot(page);assert.ok(resumed.draws-autoHidden.draws>=3);assert.equal(resumed.configure,autoHidden.configure);checks.push("automatic animation stops while hidden and resumes on native show without reconfiguration");
 const fire=structuredClone(base);fire.id="press";fire.legacy.Animation={...fire.legacy.Animation,Duration:400,Activation:"press",Loop:false};fire.legacy.Animation.Tracks[0].Keyframes[1].Time=400;
 await page.evaluate(design=>window.__overlayQA.change(design),fire);await ready(page);const fireInitial=await snapshot(page);await page.evaluate(()=>{window.__overlayQA.trigger(true);window.__overlayQA.trigger(false);});await page.waitForTimeout(650);const fired=await snapshot(page);assert.notEqual(fired.hash,fireInitial.hash);assert.ok(fired.draws-fireInitial.draws>=6&&fired.draws-fireInitial.draws<=14);assert.equal(fired.pending,0);assert.equal(fired.configure,fireInitial.configure);await page.waitForTimeout(150);assert.equal((await snapshot(page)).draws,fired.draws);measurements.fire={milliseconds:400,draws:fired.draws-fireInitial.draws};checks.push("press animation continues after release, reaches final pixels, then stops without frame IPC");
 // Slow decode makes cancellation deterministic without replacing the renderer.
 const long=structuredClone(base);long.id="cancel-preparation";long.legacy.Animation.Duration=4000;long.legacy.Animation.Tracks[0].Keyframes[1].Time=4000;
 const replacement=structuredClone(base);replacement.id="green-static";replacement.legacy.Animation.Enabled=false;replacement.legacy.Layers[0].FillColor="#00ff00";
 await page.evaluate(design=>{window.__overlayQA.decodeDelay=25;window.__overlayQA.change(design);},long);await page.locator('.slipi-game-crosshair[data-state="preparing"] canvas').waitFor();await page.waitForTimeout(100);await page.evaluate(design=>window.__overlayQA.change(design),replacement);await ready(page);await page.waitForTimeout(150);const replaced=await snapshot(page);assert.equal(replaced.frames,1);assert.ok(replaced.green>replaced.red*5);assert.equal(replaced.created-replaced.closed,1,JSON.stringify(replaced));await page.waitForTimeout(150);assert.equal((await snapshot(page)).created,replaced.created);checks.push("quick design switch cancels in-flight cache, closes old bitmaps and leaves the new static pixels visible");
 const constant=structuredClone(replacement);constant.id="constant-track";constant.legacy.Layers[0].FillColor="#ff0000";constant.legacy.Animation={...base.legacy.Animation,Tracks:[{Layer:0,Property:"FillColor",Keyframes:[{Time:0,Value:"#0000ff"},{Time:1000,Value:"#0000ff"}]}]};
 await page.evaluate(design=>window.__overlayQA.change(design),constant);await ready(page);const constantPixels=await snapshot(page);assert.equal(constantPixels.frames,1);assert.ok(constantPixels.blue>constantPixels.red*5,JSON.stringify(constantPixels));
 const single=structuredClone(constant);single.id="single-track";single.legacy.Animation.Tracks[0].Keyframes=[{Time:0,Value:"#00ff00"}];await page.evaluate(design=>window.__overlayQA.change(design),single);await ready(page);const singlePixels=await snapshot(page);assert.equal(singlePixels.frames,1);assert.ok(singlePixels.green>singlePixels.red*5,JSON.stringify(singlePixels));const staticDraws=singlePixels.draws;await page.waitForTimeout(150);assert.equal((await snapshot(page)).draws,staticDraws);checks.push("constant and single keyframes override different base colors in static cached pixels without animation clocks");
 const offset=structuredClone(replacement);offset.id="dpi-clipped";offset.legacy.Layers=[{Type:"Dot",Count:1,Size:10,FillColor:"#0000ff",FillOpacity:1,Visible:true}];offset.legacy.Display={OffsetX:956,OffsetY:0,Scale:1};
 const dpiPage=await prepare({design:offset,dpr:2});await ready(dpiPage);const clipped=await snapshot(dpiPage);const view=await dpiPage.evaluate(()=>window.__overlayQA.requests.filter(row=>row.command==='crosshair_overlay_configure').at(-1).args);
 assert.ok(clipped.alpha>0&&clipped.blue>clipped.red*5);assert.ok(view.left+view.width<=960);assert.ok(clipped.width<32);assert.equal(clipped.cssWidth,clipped.width/2);assert.equal(clipped.cssHeight,clipped.height/2);assert.ok(clipped.minX+view.left>=946&&clipped.maxX+view.left<=960);measurements.clipped={...clipped,view};checks.push("mock monitor clipping preserves visible edge pixels and physical coordinates at 200% DPI");
 assert.deepEqual(errors,[]);console.log(JSON.stringify({passed:true,checks,measurements,scope:"Production WebView renderer in Edge with deterministic native monitor/IPC; game FPS and native compositor require separate in-game verification"},null,2));
}catch(error){console.error(JSON.stringify({errors,html:await diagnosticPage?.locator('body').innerHTML(),state:await diagnosticPage?.evaluate(()=>{const s=window.__overlayQA;return {...s,pendingRaf:[...s.pendingRaf],observer:undefined};})},null,2));throw error;}finally{await browser.close();}
