import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import test from "node:test";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { transformWithEsbuild } from "vite";

const path=fileURLToPath(new URL("../src/crosshair-render.tsx",import.meta.url));
const {code}=await transformWithEsbuild(readFileSync(path,"utf8"),path,{format:"cjs",jsx:"automatic"});
function load(react=React){const mod={exports:{}};const base=createRequire(path);new Function("require","module","exports",code)(id=>id==="react"?react:base(id),mod,mod.exports);return mod.exports;}
const r=load();
const design={id:"source",name:"Мой прицел",category:"Custom",color:"#aabbcc",size:16,thickness:2,gap:3,dot:false,pixels:[],legacy:{Display:{Scale:1.5,ColorMask:"#ffffff"},Layers:[{Name:"Left",Type:"Custom",Points:[[0,-8],[7,6],[-7,6]],X:-10,Y:4,Scale:1},{Name:"Right",Type:"Circle",Radius:8,X:10,Y:8,Scale:2},{Name:"Locked",Type:"Dot",X:50,Y:50,Locked:true}]}};
const animated=r.setCrosshairAnimation(design,{...r.defaultAnimation(),Enabled:true,Duration:1000,Tracks:[{Layer:0,Property:"X",Keyframes:[{Time:0,Value:-10},{Time:1000,Value:20}]}]});

test("playback handles repeated fire, hold release reset, pause, reverse and loops",()=>{
 const clock=new r.CrosshairPlayback(r.crosshairAnimation(animated));
 clock.trigger(true);assert.equal(clock.advance(240),240);clock.trigger(true);assert.equal(clock.advance(10),250,"duplicate down must not restart");clock.trigger(false);assert.equal(clock.time,0);assert.equal(clock.running,false);
 const paused=new r.CrosshairPlayback({...clock.animation,Release:"pause"});paused.trigger(true);paused.advance(300);paused.trigger(false);assert.equal(paused.advance(200),300);paused.trigger(true);assert.equal(paused.advance(100),400);
 const reverse=new r.CrosshairPlayback({...clock.animation,Release:"reverse"});reverse.trigger(true);reverse.advance(300);reverse.trigger(false);assert.equal(reverse.advance(100),200);assert.equal(reverse.advance(500),0);assert.equal(reverse.running,false);
 const press=new r.CrosshairPlayback({...clock.animation,Activation:"press",Loop:true});press.trigger(true);press.advance(750);press.trigger(false);assert.equal(press.advance(500),250);assert.equal(press.running,true);press.trigger(true);assert.equal(press.time,0);
 const once=new r.CrosshairPlayback(clock.animation);once.trigger(true);assert.equal(once.advance(1400),1000);assert.equal(once.running,false);once.trigger(false);once.trigger(true);assert.equal(once.time,0);
});

test("frame sampling reuses untouched layers and validated tracks without mutating source",()=>{
 assert.equal(r.crosshairAnimation(animated),r.crosshairAnimation(animated));
 const original=r.crosshairLayers(animated),sample=r.crosshairLayers(r.sampleCrosshairAnimation(animated,500));
 assert.equal(sample[0].X,5);assert.notEqual(sample[0],original[0]);assert.equal(sample[1],original[1]);assert.equal(sample[2],original[2]);assert.equal(original[0].X,-10);
 assert.equal(r.interpolateKeyframes([{Time:0,Value:0},{Time:500,Value:20},{Time:1000,Value:0}],500),20);
});

test("group selection, transforms and mirror preserve locks and original snapshots",()=>{
 const group=r.groupCrosshairLayers(animated,[0,1,2],{id:"group-a",name:"Кольцо"});
 assert.deepEqual(r.crosshairLayerSelection(group,0),[0,1]);assert.equal(r.crosshairLayers(group)[2].GroupId,undefined);
 const moved=r.transformCrosshairLayers(group,[0,1,2],{x:5,y:-2}),layers=r.crosshairLayers(moved);
 assert.equal(layers[0].X,-5);assert.equal(layers[1].Y,6);assert.equal(layers[2],r.crosshairLayers(group)[2]);
 assert.equal(r.crosshairLayers(r.sampleCrosshairAnimation(moved,1000))[0].X,25,"group translation also moves position keyframes");
 const scaled=r.crosshairLayers(r.transformCrosshairLayers(group,[0,1],{scale:2}));assert.equal(scaled[0].X,-20);assert.equal(scaled[1].X,20);assert.equal(scaled[1].Scale,4);
 const aligned=r.crosshairLayers(r.transformCrosshairLayers(group,[0,1],{align:"y"}));assert.equal(aligned[0].Y,6);assert.equal(aligned[1].Y,6);
 const mirrored=r.transformCrosshairLayers(group,[0,1],{mirror:"x"});assert.equal(r.crosshairLayers(mirrored)[0].X,10);assert.equal(r.crosshairLayers(mirrored)[0].FlipX,true);
 assert.equal(r.crosshairLayers(r.sampleCrosshairAnimation(mirrored,1000))[0].X,-20,"mirroring reflects animated positions");
 const restored=r.transformCrosshairLayers(mirrored,[0,1],{mirror:"x"});assert.equal(r.crosshairLayers(restored)[0].X,-10);assert.equal(r.crosshairLayers(restored)[0].FlipX,false);
 const svg=renderToStaticMarkup(React.createElement(r.CrosshairParts,{design:mirrored}));assert.match(svg,/scale\(-1 1\)/);
 assert.equal(r.crosshairLayers(animated)[0].GroupId,undefined);assert.equal(r.crosshairLayers(animated)[0].X,-10);
 const ungrouped=r.groupCrosshairLayers(group,[0,1]);assert.deepEqual(r.crosshairLayerSelection(ungrouped,0),[0]);
});

test("moving/deleting a selected block retains animation's layer identity",()=>{
 const reordered=r.reorderCrosshairLayers(animated,[0,1],1);
 assert.equal(r.crosshairLayers(reordered)[1].Name,"Left");assert.equal(r.crosshairAnimation(reordered).Tracks[0].Layer,1);
 const removed=r.removeCrosshairLayers(reordered,[0,1]);assert.equal(r.crosshairLayers(removed).length,2,"locked layer is retained");assert.equal(r.crosshairAnimation(removed).Tracks.length,0);
 assert.equal(r.crosshairLayers(animated).length,3,"prior snapshot remains usable for undo");
});

test("compressed clipboard code round-trips Unicode, groups, pixels and animation with a fresh id",async()=>{
 const grouped=r.groupCrosshairLayers({...animated,pixels:[[1,2],[3,4]]},[0,1],{id:"g",name:"Группа"});
 const encoded=await r.encodeCrosshairCode(grouped);assert.match(encoded,/^SLIPI1:[A-Za-z0-9_-]+$/);assert.ok(encoded.length<JSON.stringify(grouped).length);
 const decoded=await r.decodeCrosshairCode(encoded);assert.notEqual(decoded.id,grouped.id);assert.equal(decoded.name,grouped.name);assert.deepEqual(decoded.legacy,grouped.legacy);assert.deepEqual(decoded.pixels,grouped.pixels);assert.equal(decoded.builtIn,false);
 await assert.rejects(r.decodeCrosshairCode("SLIPI1:garbage"));await assert.rejects(r.decodeCrosshairCode("not-a-code"));
 const huge={...design,legacy:{Layers:Array.from({length:129},()=>({Type:"Dot"}))}};await assert.rejects(r.decodeCrosshairCode(await r.encodeCrosshairCode(huge)),/invalid/);
 const bomb={...design,legacy:{padding:"a".repeat(2_097_153)}};await assert.rejects(r.encodeCrosshairCode(bomb),/too_large/);
});

test("animation hook schedules no idle frames, limits paints, pauses hidden views and cancels on release",()=>{
 const effects=[],paints=[];let cleanup,now=0,next=0;const queue=new Map();
 const old={window:globalThis.window,document:globalThis.document,raf:globalThis.requestAnimationFrame,caf:globalThis.cancelAnimationFrame,performance:globalThis.performance};
 const fakeWindow=new EventTarget(),fakeDocument=new EventTarget();fakeDocument.visibilityState="visible";
 Object.assign(globalThis,{window:fakeWindow,document:fakeDocument,requestAnimationFrame:callback=>{queue.set(++next,callback);return next;},cancelAnimationFrame:id=>queue.delete(id)});Object.defineProperty(globalThis,"performance",{value:{now:()=>now},configurable:true});
 const hooks=load({...React,useState:value=>[value,value=>paints.push(value)],useMemo:fn=>fn(),useEffect:fn=>effects.push(fn)});
 const frame=milliseconds=>{now+=milliseconds;const callbacks=[...queue.values()];queue.clear();for(const callback of callbacks)callback(now);};
 const trigger=pressed=>{const event=new Event("slipi-crosshair-trigger");event.detail={trigger:"fire",pressed};fakeWindow.dispatchEvent(event);};
 try{
  hooks.useCrosshairAnimationTime(animated,true);cleanup=effects[0]();assert.equal(queue.size,0);
  trigger(true);assert.equal(queue.size,1);const before=paints.length;frame(4);assert.equal(paints.length,before);frame(12);assert.equal(paints.at(-1),16);
  fakeDocument.visibilityState="hidden";fakeDocument.dispatchEvent(new Event("visibilitychange"));assert.equal(queue.size,0);
  now+=1000;fakeDocument.visibilityState="visible";fakeDocument.dispatchEvent(new Event("visibilitychange"));frame(16);assert.equal(paints.at(-1),32,"hidden time must not jump playback");
  trigger(false);assert.equal(queue.size,0);assert.equal(paints.at(-1),0);cleanup();cleanup=null;
 }finally{cleanup?.();Object.assign(globalThis,{window:old.window,document:old.document,requestAnimationFrame:old.raf,cancelAnimationFrame:old.caf});Object.defineProperty(globalThis,"performance",{value:old.performance,configurable:true});}
});
