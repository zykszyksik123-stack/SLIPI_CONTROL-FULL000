import assert from "node:assert/strict";
import { readFileSync,existsSync,readdirSync } from "node:fs";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import test from "node:test";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { transformWithEsbuild } from "vite";
const source=fileURLToPath(new URL("../src/",import.meta.url));
async function load(file,stubs={}){const name=source+file;const {code}=await transformWithEsbuild(readFileSync(name,"utf8"),name,{format:"cjs",jsx:"automatic"});const mod={exports:{}};const base=createRequire(name);new Function("require","module","exports",code)(id=>id in stubs?stubs[id]:base(id),mod,mod.exports);return mod.exports;}
const renderer=await load("crosshair-render.tsx");
const catalog=JSON.parse(readFileSync(new URL("../src-tauri/crosshair-catalog.json",import.meta.url),"utf8"));
const design={id:"test",name:"Test",color:"#aa77ff",size:15,thickness:2,gap:3,dot:true,pixels:[]};
test("every bundled preset renders valid SVG",()=>{assert.ok(catalog.length>=125);for(const row of catalog){const preset={...design,legacy:{spec:row.spec}};const html=renderToStaticMarkup(React.createElement(renderer.CrosshairParts,{design:preset}));assert.match(html,/<svg/);assert.doesNotMatch(html,/NaN|Infinity|undefined/);assert.ok(renderer.crosshairLayers(preset).length>0,row.name);}});
test("layer editing preserves the original design and display settings",()=>{const original={...design,legacy:{Display:{Scale:1.5},Layers:[{Type:"Circle",Radius:12,FillColor:"#ffffff"}]}};const changed=renderer.editCrosshairLayer(original,0,{Radius:22});assert.equal(renderer.crosshairLayers(original)[0].Radius,12);assert.equal(renderer.crosshairLayers(changed)[0].Radius,22);assert.equal(changed.legacy.Display.Scale,1.5);const added=renderer.addCrosshairLayer(changed,"Dot");assert.equal(renderer.crosshairLayers(added).length,2);assert.equal(renderer.crosshairLayers(renderer.removeCrosshairLayer(added,1)).length,1);});
test("malformed stored refresh values recover to supported defaults",async()=>{const storage=new Map();globalThis.localStorage={getItem:key=>storage.get(key)??null,setItem:(key,value)=>storage.set(key,value)};const prefs=await load("preferences.ts");for(const bad of ["garbage","-1","0","2501"]){storage.set("refresh",bad);assert.equal(prefs.numberPreference("refresh",2500,[1000,2500,5000]),2500);}prefs.setPreference("refresh","5000");assert.equal(prefs.numberPreference("refresh",2500,[1000,2500,5000]),5000);globalThis.localStorage={getItem:()=>{throw Error("blocked")},setItem:()=>{throw Error("blocked")}};assert.equal(prefs.getPreference("x"),null);assert.doesNotThrow(()=>prefs.setPreference("x","y"));});
test("all frontend invokes have native handlers",()=>{const front=readdirSync(source).filter(file=>/\.tsx?$/.test(file)).map(file=>readFileSync(source+file,"utf8")).join("\n");const native=readFileSync(new URL("../src-tauri/src/main.rs",import.meta.url),"utf8");const handlers=native.slice(native.indexOf("generate_handler!["));for(const match of front.matchAll(/invoke(?:<[^;]*?>)?\(\s*["']([a-z_]+)["']/g))assert.ok(handlers.includes(match[1]),match[1]);});
test("five accessible navigation buttons and no removed destinations",async()=>{globalThis.localStorage={getItem:()=>null,setItem:()=>{}};globalThis.window={location:{search:""}};const prefs=await load("preferences.ts");const app=await load("App.tsx",{"./slipi-shell.css":{},"./hub-refinements.css":{},"./branding":{DeltaLogo:()=>null},"./crosshair-workspace":{CrosshairWorkspace:()=>null},"./clips-workspace":{ClipsWorkspace:()=>null},"./hotkey-settings":{HotkeySettings:()=>null},"./widget-settings":{WidgetSettings:()=>null},"./widget-overlay":{WidgetOverlay:()=>null},"./installation-settings":{InstallationSettings:()=>null},"./session":{SessionPanel:()=>null,GameProfileOptions:()=>null},"./updates":{},"./preferences":prefs,"./crosshair-render":renderer,"@tauri-apps/api/core":{invoke:async()=>null},"@tauri-apps/api/event":{listen:async()=>()=>{}},"@tauri-apps/api/window":{getCurrentWindow:()=>({})}});const html=renderToStaticMarkup(React.createElement(app.ShellApp));const nav=html.slice(html.indexOf("<nav"),html.indexOf("</nav>"));assert.equal((nav.match(/<button/g)||[]).length,5);for(const label of ["Главная","Игры","Прицелы","Клипы","Настройки"])assert.ok(nav.includes(label));assert.doesNotMatch(html,/Персонализация|Norbanner|Rust|СОСТОЯНИЕ МОДУЛЕЙ/);assert.ok(!existsSync(source+"NorbannerSettings.tsx"));assert.match(html,/СИСТЕМНЫЕ ПОКАЗАТЕЛИ/);assert.doesNotMatch(nav,/<small/);assert.match(html,/—/);});

test("locked layers cannot be changed or deleted until unlocked",()=>{const locked=renderer.editCrosshairLayer(design,0,{Locked:true});assert.equal(renderer.editCrosshairLayer(locked,0,{Radius:99}),locked);assert.equal(renderer.removeCrosshairLayer(locked,0),locked);const unlocked=renderer.editCrosshairLayer(locked,0,{Locked:false});assert.equal(renderer.crosshairLayers(renderer.editCrosshairLayer(unlocked,0,{Radius:99}))[0].Radius,99);});

test("animation interpolates geometry and colors without changing saved layers",()=>{
 const original={...design,legacy:{Display:{Scale:1.5},Layers:[{Type:"Circle",Radius:10,FillColor:"#000000"}]}};
 const animated=renderer.setCrosshairAnimation(original,{...renderer.defaultAnimation(),Enabled:true,Duration:1000,Tracks:[{Layer:0,Property:"Radius",Keyframes:[{Time:0,Value:10},{Time:1000,Value:30}]},{Layer:0,Property:"FillColor",Keyframes:[{Time:0,Value:"#000000"},{Time:1000,Value:"#ffffff"}]}]});
 const midpoint=renderer.sampleCrosshairAnimation(animated,500);assert.equal(renderer.crosshairLayers(midpoint)[0].Radius,20);assert.equal(renderer.crosshairLayers(midpoint)[0].FillColor,"#808080");assert.equal(midpoint.legacy.Display.Scale,1.5);
 assert.equal(renderer.crosshairLayers(animated)[0].Radius,10);assert.equal(renderer.crosshairLayers(renderer.sampleCrosshairAnimation(animated,-5))[0].Radius,10);assert.equal(renderer.crosshairLayers(renderer.sampleCrosshairAnimation(animated,2000))[0].Radius,30);
 const disabled=renderer.setCrosshairAnimation(animated,{...renderer.crosshairAnimation(animated),Enabled:false});assert.equal(renderer.sampleCrosshairAnimation(disabled,500),disabled);
});

test("animation survives serialization and follows layers through reordering and deletion",()=>{
 const original={...design,legacy:{Layers:[{Type:"Circle",Radius:10},{Type:"Dot",Size:4}]}};
 const animated=renderer.setCrosshairAnimation(original,{...renderer.defaultAnimation(),Enabled:true,Tracks:[{Layer:0,Property:"Radius",Keyframes:[{Time:0,Value:10},{Time:300,Value:20}]}]});
 const saved=JSON.parse(JSON.stringify(animated));assert.deepEqual(renderer.crosshairAnimation(saved),renderer.crosshairAnimation(animated));
 const moved=renderer.moveCrosshairLayer(saved,0,1);assert.equal(renderer.crosshairAnimation(moved).Tracks[0].Layer,1);assert.equal(renderer.crosshairLayers(renderer.sampleCrosshairAnimation(moved,300))[1].Radius,20);
 assert.equal(renderer.crosshairAnimation(renderer.removeCrosshairLayer(moved,1)).Tracks.length,0);
});
