// Real React editor, deterministic IPC, runtime render counts (no source assertions).
import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import {createRequire} from "node:module";
import {fileURLToPath} from "node:url";
const here=path.dirname(fileURLToPath(import.meta.url)),app=path.resolve(here,"../apps/slipi");
const {chromium}=createRequire(import.meta.url)(process.env.SLIPI_PLAYWRIGHT_MODULE||"playwright");
const {build}=createRequire(path.join(app,"package.json"))( "esbuild");
const entry=`import React from "react";import {createRoot} from "react-dom/client";import {CrosshairWorkspace} from "./src/crosshair-workspace";createRoot(document.getElementById("root")).render(<CrosshairWorkspace language="ru"/>);`;
const output=await build({absWorkingDir:app,tsconfigRaw:{compilerOptions:{jsx:"react-jsx"}},stdin:{contents:entry,resolveDir:app,loader:"tsx"},bundle:true,format:"esm",write:false,outdir:"qa",jsx:"automatic",plugins:[{name:"crosshair-qa",setup(builder){
 builder.onResolve({filter:/^@tauri-apps\/api\/core$/},()=>({path:"core",namespace:"qa"}));
 builder.onLoad({filter:/.*/,namespace:"qa"},()=>({contents:"export const invoke=(command,args)=>window.__crosshairQa.invoke(command,args);",loader:"js"}));
 builder.onLoad({filter:/crosshair-workspace\.tsx$/},args=>({contents:fs.readFileSync(args.path,"utf8").replace('function CrosshairEditor({design,','function CrosshairEditor({design,').replace('const t=words[language],[selected,setPrimary]','window.__crosshairQa.editorRenders++; const t=words[language],[selected,setPrimary]').replace('const runningTime=useCrosshairAnimationTime(design,mode','window.__crosshairQa.previewRenders++; const runningTime=useCrosshairAnimationTime(design,mode'),loader:"tsx",resolveDir:path.dirname(args.path)}));
}}]});
const js=output.outputFiles.find(file=>file.path.endsWith(".js")).text,css=output.outputFiles.find(file=>file.path.endsWith(".css"))?.text||"";
const browser=await chromium.launch({channel:"msedge",headless:true});
const page=await browser.newPage({viewport:{width:1440,height:960}}),errors=[];
page.on("pageerror",error=>errors.push(error.message));
const active={id:"qa",name:"QA animation",category:"Custom",color:"#ffffff",size:16,thickness:2,gap:3,dot:false,pixels:[],legacy:{Layers:[{Type:"Cross",Name:"Left",X:-10,Y:0,Length:6,Thickness:2,Gap:3,FillColor:"#ffffff"},{Type:"Circle",Name:"Right",X:10,Y:0,Radius:8,Thickness:2,FillColor:"#ffffff"}],Animation:{Enabled:true,Duration:1000,Trigger:"fire",Activation:"hold",Release:"reset",Loop:true,Tracks:[{Layer:0,Property:"Gap",Keyframes:[{Time:0,Value:3},{Time:1000,Value:20}]}]}}};
await page.route("https://crosshair.test/**",route=>route.fulfill({body:route.request().url().endsWith("app.js")?js:`<!doctype html><html><head><style>body{margin:0;background:#111;color:#eee;font:14px Segoe UI}button,input,select{color:inherit}button{cursor:pointer}*{box-sizing:border-box}${css}</style></head><body><div id="root"></div><script type="module" src="/app.js"></script></body></html>`,contentType:route.request().url().endsWith("app.js")?"text/javascript":"text/html"}));
await page.addInitScript(active=>{
 let clipboard="";Object.defineProperty(navigator,"clipboard",{value:{writeText:async text=>{clipboard=text;},readText:async()=>clipboard}});
 const state=window.__crosshairQa={active,saved:[],editorRenders:0,previewRenders:0,calls:[],clipboard:()=>clipboard};
 state.invoke=async(command,args={})=>{state.calls.push(command);if(command==="crosshair_active")return state.active;if(command==="crosshairs_list")return state.saved;if(command==="crosshairs_catalog")return [];if(command==="crosshair_overlay_is_enabled")return false;if(command==="crosshairs_save"){state.saved=[...state.saved.filter(item=>item.id!==args.design.id),args.design];return state.saved;}if(command==="crosshair_overlay_set"){if(args.design)state.active=args.design;return null;}if(command==="hotkey_settings")return [{action:"crosshair",shortcut:"F7",label:"F7"}];if(command==="hotkey_status")return [];return null;};
},active);
try{
 await page.goto("https://crosshair.test/");await page.getByRole("button",{name:"Редактировать",exact:true}).click();const dialog=page.getByRole("dialog");await dialog.waitFor();
 await page.locator(".sc-layer-select").nth(0).click();await page.locator(".sc-layer-select").nth(1).click({modifiers:["Control"]});assert.equal(await page.locator(".sc-layer.is-selected").count(),2);
 page.once("dialog",value=>value.accept("QA group"));await page.getByRole("button",{name:"Группа",exact:true}).click();assert.equal(await page.locator(".sc-group-badge").count(),2);
 await page.getByRole("spinbutton",{name:"Сдвиг X",exact:true}).fill("20");await page.keyboard.press("Control+s");await page.waitForTimeout(50);assert.deepEqual(await page.evaluate(()=>window.__crosshairQa.saved.at(-1).legacy.Layers.map(layer=>layer.X)),[10,30]);
 await page.locator(".sc-layer-panel h2").click();await page.keyboard.press("Control+z");await page.keyboard.press("Control+s");await page.waitForTimeout(50);assert.deepEqual(await page.evaluate(()=>window.__crosshairQa.saved.at(-1).legacy.Layers.map(layer=>layer.X)),[-10,10]);
 await page.keyboard.press("Control+y");await page.keyboard.press("Control+s");await page.waitForTimeout(50);assert.deepEqual(await page.evaluate(()=>window.__crosshairQa.saved.at(-1).legacy.Layers.map(layer=>layer.X)),[10,30]);
 await page.getByRole("button",{name:"Отразить ↔",exact:true}).click();await page.keyboard.press("Control+s");await page.waitForTimeout(50);assert.deepEqual(await page.evaluate(()=>window.__crosshairQa.saved.at(-1).legacy.Layers.map(layer=>[layer.X,layer.FlipX])),[[30,true],[10,true]]);
 await page.getByRole("button",{name:"Анимация",exact:true}).click();await page.getByRole("button",{name:"Цикл",exact:true}).waitFor();
 await page.evaluate(()=>{window.__crosshairQa.editorRenders=0;window.__crosshairQa.previewRenders=0;});
 await page.getByRole("button",{name:"Воспроизвести",exact:true}).click();await page.waitForTimeout(550);
 const playback=await page.evaluate(()=>({editor:window.__crosshairQa.editorRenders,preview:window.__crosshairQa.previewRenders,time:Number(document.querySelector('.sc-animation-time input').value)}));assert.ok(playback.preview>=10,JSON.stringify(playback));assert.ok(playback.editor<=3,JSON.stringify(playback));assert.ok(playback.time>300,JSON.stringify(playback));
 await page.getByRole("button",{name:"Пауза",exact:true}).click();await page.getByRole("button",{name:"Тест",exact:true}).click();await page.evaluate(()=>{window.__crosshairQa.editorRenders=0;window.__crosshairQa.previewRenders=0;});
 const stage=page.locator(".sc-editor-stage"),box=await stage.boundingBox();await page.mouse.move(box.x+box.width/2,box.y+box.height/2);await page.mouse.down();await page.waitForTimeout(500);
 const fire=await page.evaluate(()=>({editor:window.__crosshairQa.editorRenders,preview:window.__crosshairQa.previewRenders,time:Number(document.querySelector('.sc-animation-time input').value)}));assert.ok(fire.preview>=10,JSON.stringify(fire));assert.ok(fire.editor<=1,JSON.stringify(fire));assert.ok(fire.time>250,JSON.stringify(fire));await page.mouse.up();await page.waitForTimeout(50);assert.equal(Number(await page.locator(".sc-animation-time input").first().inputValue()),0);
 await dialog.getByRole("button",{name:"Назад к библиотеке",exact:true}).click();await page.getByRole("button",{name:"Поделиться",exact:true}).click();await page.waitForFunction(()=>window.__crosshairQa.clipboard().startsWith("SLIPI1:"));
 const shareCode=await page.evaluate(()=>window.__crosshairQa.clipboard());assert.ok(shareCode.length<1500);page.once("dialog",value=>value.accept(shareCode));await page.getByRole("button",{name:"Вставить код",exact:true}).first().click();await page.waitForFunction(()=>window.__crosshairQa.saved.length===2);assert.notEqual(await page.evaluate(()=>window.__crosshairQa.saved[0].id),await page.evaluate(()=>window.__crosshairQa.saved[1].id));
 assert.deepEqual(errors,[]);console.log(JSON.stringify({passed:true,playback,fire,shareCodeLength:shareCode.length,checks:["Ctrl selection/group","move+undo+redo","mirror+save","playback renders isolated","hold-fire renders isolated and resets","clipboard import creates independent saved copy"]},null,2));
}catch(error){console.error(JSON.stringify({errors,body:await page.locator("body").innerText()},null,2));throw error;}finally{await browser.close();}
