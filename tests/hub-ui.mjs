// Tests the real bundled UI with deterministic IPC. Native/FFmpeg checks run separately.
import fs from 'node:fs';import path from 'node:path';import assert from 'node:assert/strict';import {createRequire} from 'node:module';import {fileURLToPath} from 'node:url';
const {chromium}=createRequire(import.meta.url)(process.env.SLIPI_PLAYWRIGHT_MODULE||'playwright');
const root=path.resolve(path.dirname(fileURLToPath(import.meta.url)),'../apps/slipi');
const catalog=JSON.parse(fs.readFileSync(path.join(root,'src-tauri/crosshair-catalog.json'),'utf8')).map((row,i)=>({id:'builtin:'+i,name:row.name,category:row.category,builtIn:true,favorite:false,legacy:{spec:row.spec},kind:'cross',color:'#ffffff',size:16,thickness:2,gap:3,dot:false,pixels:[]}));
const browser=await chromium.launch({channel:'msedge',headless:true,args:['--disable-gpu','--disable-gpu-sandbox','--in-process-gpu']});
const errors=[],checks=[];const page=await browser.newPage({viewport:{width:1440,height:960}});let diagnosticPage=page;
async function preparePage(page,{widgetEnabled=false,presentmonAvailable=true}={}){
 page.on('pageerror',e=>errors.push(e.message));page.on('console',e=>{if(e.type()==='error')errors.push(e.text());});
 await page.route('https://slipi.test/**',async route=>{const name=path.resolve(root,'dist','.'+new URL(route.request().url()).pathname.replace(/\/$/,'/index.html'));if(!name.startsWith(path.join(root,'dist')+path.sep)){await route.abort();return;}await route.fulfill({path:name,contentType:name.endsWith('.js')?'text/javascript':name.endsWith('.css')?'text/css':name.endsWith('.svg')?'image/svg+xml':'text/html'});});
 await page.addInitScript(({catalog,widgetEnabled,presentmonAvailable})=>{
  const callbacks=new Map(),listeners=new Map();let id=0;
  const state=window.__hubTest={catalog,saved:[],active:catalog.find(v=>v.name.includes('Simple-Ring'))||catalog[0],overlay:false,widget:widgetEnabled,record:false,replay:false,capturing:false,previewCalls:0,maxPreview:0,previewActive:0,opens:[],calls:[],requests:[],
   widgetSettings:{cpu:true,gpu:true,ram:true,ping:true,fps:true,size:12,alpha:180,position:0,scale:1,x:null,y:null,pinned:true,editing:false,theme:'violet',actions:true},
   presentmon:{available:presentmonAvailable,prompted:false},failPresentmonInstall:false,
   hotkeys:['record','replay','crosshair','widget','widgetEdit','main'].map((action,i)=>({action,shortcut:['Ctrl+Shift+F8','Ctrl+Shift+F9','Ctrl+Shift+F10','Ctrl+Shift+F11','Ctrl+Shift+F12','Ctrl+Shift+Home'][i],label:''})),
   settings:{fps:30,bitrateMbps:8,replaySeconds:15,folder:'C:\\SLIPI QA clips'},audio:{systemEnabled:true,microphoneEnabled:false,systemDevice:'',microphoneDevice:''},capture:{sourceId:'screen:primary',minimizeOnRecord:true},
   media:Array.from({length:1000},(_,i)=>({name:`Clip ${String(i).padStart(4,'0')}${i%4===0?'.png':'.mp4'}`,path:`C:\\SLIPI QA clips\\clip${i}${i%4===0?'.png':'.mp4'}`,mediaType:i%4===0?'photo':'video',favorite:false,tags:[],bytes:1024*1024,modifiedUnix:1800000000-i}))};
  const emit=(name,payload)=>{for(const [event,handler] of listeners.values())if(event===name)callbacks.get(handler)?.({event:name,id:1,payload});};
  state.emit=emit;
  window.__TAURI_EVENT_PLUGIN_INTERNALS__={unregisterListener:()=>{}};
  window.__TAURI_INTERNALS__={metadata:{currentWindow:{label:'main'},currentWebview:{label:'main'}},convertFileSrc:p=>p,transformCallback(fn){callbacks.set(++id,fn);return id;},unregisterCallback(key){callbacks.delete(key);},invoke:async(command,args={})=>{
   state.calls.push(command);
   state.requests.push({command,args:JSON.parse(JSON.stringify(args))});
   if(command==='plugin:event|listen'){listeners.set(++id,[args.event,args.handler]);return id;}if(command==='plugin:event|unlisten'){listeners.delete(args.eventId);return null;}
   if(command==='system_snapshot')return {cpu:.23,cpu_available:true,memory_used:8*2**30,memory_total:16*2**30,disk_used:100*2**30,disk_total:500*2**30,uptime_seconds:123456};
   if(command==='games_auto_tick')return {game:null,title:null};if(['games_list','games_history','hotkey_status','sessions_list'].includes(command))return [];if(command==='sessions_current')return null;
   if(command==='fps_current')return 131;if(command==='fps_widget_stats')return {gpuPercent:81,pingMs:12};if(command==='clips_recent')return state.media.slice(0,args.limit||1);
   if(command==='crosshairs_catalog')return state.catalog;if(command==='crosshairs_list')return state.saved;if(command==='crosshair_active')return state.active;
   if(command==='crosshairs_save'){state.saved=[...state.saved.filter(v=>v.id!==args.design.id),args.design];return state.saved;}
   if(command==='crosshairs_delete'){state.saved=state.saved.filter(v=>v.id!==args.id);return state.saved;}
   if(command==='crosshair_overlay_is_enabled')return state.overlay;if(command==='crosshair_overlay_set'){state.overlay=args.enabled;if(args.design)state.active=args.design;return null;}
   if(command==='hotkey_settings')return state.hotkeys;if(command==='hotkey_capture_set'){state.capturing=args.active;return null;}
   if(command==='hotkey_settings_save'){const values=args.bindings.map(v=>v.shortcut).filter(Boolean);if(new Set(values).size!==values.length)throw Error('hotkey_conflict:record');state.hotkeys=args.bindings;return state.hotkeys;}
   if(command==='fps_widget_settings')return state.widgetSettings;if(command==='fps_overlay_is_enabled')return state.widget;
   if(command==='fps_overlay_set'){state.widget=args.enabled;emit('slipi-widget-visible',state.widget);if(state.widget&&!state.presentmon.available&&!state.presentmon.prompted)emit('slipi-presentmon-offer',null);return null;}
   if(command==='presentmon_status')return state.presentmon;
   if(command==='presentmon_prompt_dismiss'){state.presentmon.prompted=true;return null;}
   if(command==='presentmon_install'){if(state.failPresentmonInstall)throw Error('offline test');state.presentmon={available:true,prompted:true};return state.presentmon;}
   if(command==='fps_widget_settings_save'){state.widgetSettings=args.settings;emit('slipi-widget-settings',state.widgetSettings);return state.widgetSettings;}
   if(command==='fps_widget_edit_set'){state.widgetSettings.editing=args.enabled;state.widget=true;emit('slipi-widget-settings',state.widgetSettings);return state.widgetSettings;}
   if(command==='installation_status')return {installed:false,portableProfile:true,executable:'C:\\QA\\SLIPI CONTROL.exe'};
   if(command==='media_library'){
    const q=args.query||{};const matches=state.media.filter(v=>(v.name.toLowerCase().includes((q.query||'').toLowerCase())||v.tags.some(t=>t.includes(q.query||'')))&&(!q.favorites||v.favorite)&&(!q.kind||q.kind==='all'||v.mediaType===q.kind)&&(!q.tag||v.tags.includes(q.tag)));
    const size=Math.min(4,q.pageSize||4),pages=Math.max(1,Math.ceil(matches.length/size)),page=Math.min(q.page||0,pages-1);return {items:matches.slice(page*size,(page+1)*size),total:state.media.length,matched:matches.length,page,pages,tags:[...new Set(state.media.flatMap(v=>v.tags))]};
   }
   if(command==='media_metadata_set'){const item=state.media.find(v=>v.path===args.path);Object.assign(item,args.metadata);return null;}
   if(command==='media_storage_settings')return {enabled:false,maxDays:30,maxGib:20};
   if(command==='media_storage_preview')return {totalBytes:10000000,protectedBytes:0,deleteBytes:0,candidates:[],remainingBytes:10000000};
   if(command==='clips_replay_status')return {enabled:state.replay,availableSeconds:state.replay?4:0,targetSeconds:15};
   if(command==='media_export_status')return null;
   if(command==='clips_library'){
const matched=state.media.filter(v=>v.name.toLowerCase().includes((args.query||'').toLowerCase()));return {items:matched.slice(0,args.limit||8),total:state.media.length,matched:matched.length};}
   if(command==='clips_preview'){state.previewCalls++;state.maxPreview=Math.max(state.maxPreview,++state.previewActive);await new Promise(r=>setTimeout(r,20));state.previewActive--;return {thumbnail:'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j8t0AAAAASUVORK5CYII=',duration:3.25};}
   if(command==='clips_settings')return state.settings;if(command==='clips_audio_settings')return state.audio;if(command==='clips_capture_settings')return state.capture;
   if(command==='clips_capture_sources')return [{id:'screen:primary',kind:'screen',title:'QA monitor',x:0,y:0,width:1920,height:1080},{id:'window:42',kind:'window',title:'QA Game',x:0,y:0,width:1280,height:720}];
   if(command==='clips_settings_save'){state.settings=args.settings;return state.settings;}if(command==='clips_audio_settings_save'){state.audio=args.settings;return state.audio;}if(command==='clips_capture_settings_save'){state.capture=args.settings;return state.capture;}
   if(command==='clips_ffmpeg_available')return true;if(command==='clips_is_recording')return state.record;if(command==='clips_replay_is_enabled')return state.replay;
   if(command==='clips_start'){state.record=true;return 'C:\\QA\\test.mp4';}if(command==='clips_stop_async'){state.record=false;return null;}
   if(command==='clips_replay_start'){state.replay=true;return null;}if(command==='clips_replay_stop_async'){state.replay=false;return null;}
   if(command==='clips_open'){state.opens.push(args.path);return null;}if(command==='clips_audio_devices')return ['QA mic'];
   return null;
  }};
 },{catalog,widgetEnabled,presentmonAvailable});
}
async function waitForWidgetTelemetry(scope){
 for(const value of ['131','23%','81%','50%','12 ms'])await scope.getByText(value,{exact:true}).first().waitFor({state:'visible'});
 assert.ok(await scope.locator('.slipi-fps-history polyline').count()>0,'FPS history contains a sample');
}
async function assertWidgetFits(page){
 const box=await page.locator('.slipi-game-widget').boundingBox(),viewport=page.viewportSize();
 assert.ok(box&&box.width>0&&box.height>0,'widget has visible dimensions');
 assert.ok(box.x>=-1&&box.y>=-1&&box.x+box.width<=viewport.width+1&&box.y+box.height<=viewport.height+1,`widget fits ${viewport.width}×${viewport.height}: ${JSON.stringify(box)}`);
 return box;
}
try{
 await preparePage(page);
 await page.goto('https://slipi.test/');
 assert.equal(await page.locator('.slipi-nav nav button').count(),5);assert.equal(await page.locator('nav small').count(),0);await page.getByText('23%',{exact:true}).first().waitFor();checks.push('five sections, no navigation numbering, telemetry rendering');
 const shots=process.env.SLIPI_QA_SCREENSHOTS;if(shots){fs.mkdirSync(shots,{recursive:true});await page.screenshot({path:path.join(shots,'home.png'),fullPage:true});}
 await page.locator('.slipi-nav nav').getByRole('button',{name:'Игры',exact:true}).click();await page.getByRole('heading',{name:'Твоя библиотека 0',exact:true}).waitFor();await waitForWidgetTelemetry(page.locator('.slipi-widget-preview'));assert.equal(await page.getByRole('heading',{name:'Сейчас запущены',exact:true}).count(),0);checks.push('Games page with visible widget telemetry and removed process block');if(shots)await page.screenshot({path:path.join(shots,'games.png'),fullPage:true});
 await page.locator('.slipi-nav nav').getByRole('button',{name:'Прицелы',exact:true}).click();await page.locator('.sc-tile').first().waitFor();assert.ok(await page.locator('.sc-tile').count()>=125);
 await page.getByRole('spinbutton',{name:'Масштаб',exact:true}).fill('150');await page.waitForTimeout(250);assert.equal(await page.evaluate(()=>window.__hubTest.active.legacy.Display.Scale),1.5);checks.push('catalog, selection and live display scale');
 if(shots)await page.screenshot({path:path.join(shots,'catalog.png'),fullPage:true});
 await page.getByRole('button',{name:'Редактировать',exact:true}).click();const editor=page.getByRole('dialog');await editor.waitFor();
 const title=page.getByRole('textbox',{name:'Название прицела',exact:true});await title.fill('QA Animation');await title.press('End');await title.type(' 123');assert.equal(await title.inputValue(),'QA Animation 123');checks.push('editor input keeps focus while typing');
 await page.getByRole('combobox',{name:'Новый слой',exact:true}).selectOption('Circle');await page.getByRole('spinbutton',{name:'Радиус',exact:true}).fill('18');assert.ok(await editor.locator('svg path[d*="18"]').count()>0);if(shots)await page.screenshot({path:path.join(shots,'editor.png')});
 await page.getByRole('button',{name:'Анимация',exact:true}).click();await page.getByRole('button',{name:'Анимировать параметр',exact:true}).click();await page.getByRole('spinbutton',{name:'Длительность',exact:true}).fill('600');await page.getByLabel('Триггер',{exact:true}).selectOption('auto');await page.getByLabel('Значение',{exact:true}).fill('#00ff00');await page.getByRole('button',{name:'Закрыть',exact:true}).last().click();await page.getByRole('button',{name:'Воспроизвести',exact:true}).click();await page.waitForTimeout(200);assert.ok(Number(await page.getByRole('spinbutton',{name:'Время',exact:true}).first().inputValue())>0);checks.push('keyframes, duration, color and actual animation playback');
 await page.keyboard.press('Control+s');await page.waitForTimeout(250);assert.equal(await page.evaluate(()=>window.__hubTest.saved.at(-1).legacy.Animation.Duration),600);if(shots)await page.screenshot({path:path.join(shots,'animation.png')});
 await editor.getByRole('button',{name:'Назад к библиотеке',exact:true}).click();await page.getByRole('button',{name:'Редактировать',exact:true}).click();assert.equal(await title.inputValue(),'QA Animation 123');await page.getByRole('button',{name:'Анимация',exact:true}).click();assert.equal(await page.getByRole('spinbutton',{name:'Длительность',exact:true}).inputValue(),'600');await editor.getByRole('button',{name:'Назад к библиотеке',exact:true}).click();checks.push('saved crosshair reopens with animation');
 await page.locator('.slipi-nav nav').getByRole('button',{name:'Настройки',exact:true}).click();await page.locator('.slipi-hotkeys .slipi-setting-line').first().waitFor();
 const first=page.locator('.slipi-hotkeys .slipi-setting-line').first();await first.locator('.slipi-binding button').first().click();await page.keyboard.press(']');await page.waitForTimeout(50);assert.equal(await page.evaluate(()=>window.__hubTest.hotkeys[0].shortcut),'BracketRight');assert.equal(await page.evaluate(()=>window.__hubTest.capturing),false);
 await first.locator('.slipi-binding button').first().click();await page.keyboard.press('F9');await page.waitForTimeout(50);assert.equal(await page.evaluate(()=>window.__hubTest.hotkeys[0].shortcut),'F9');
 await first.locator('.slipi-binding button').first().click();await page.keyboard.press('Control+Alt+k');await page.waitForTimeout(50);assert.equal(await page.evaluate(()=>window.__hubTest.hotkeys[0].shortcut),'Ctrl+Alt+KeyK');
 await first.locator('.slipi-binding button').first().click();await page.keyboard.press('Escape');await page.waitForTimeout(50);assert.equal(await page.evaluate(()=>window.__hubTest.capturing),false);await first.getByRole('button',{name:'Удалить назначение'}).click();assert.equal(await page.evaluate(()=>window.__hubTest.hotkeys[0].shortcut),'');await first.getByTitle('По умолчанию').click();checks.push('capture ], F9, modifiers; cancel, clear, restore');
 assert.equal(await page.locator('.slipi-widget-settings').count(),0);await page.locator('.slipi-nav nav').getByRole('button',{name:'Игры',exact:true}).click();const widget=page.locator('.slipi-widget-settings');assert.equal(await widget.count(),1);for(let i=0;i<4;i++){await widget.getByRole('button',{name:'Включить',exact:true}).click();await widget.getByRole('button',{name:'Выключить',exact:true}).click();}await widget.getByRole('button',{name:'Редактировать положение',exact:true}).click();await widget.getByRole('button',{name:'Завершить редактирование',exact:true}).click();checks.push('widget UI repeated toggle/edit flow');
 await waitForWidgetTelemetry(widget.locator('.slipi-widget-preview'));if(shots)await page.screenshot({path:path.join(shots,'settings.png'),fullPage:true});
 await page.locator('.slipi-nav nav').getByRole('button',{name:'Клипы',exact:true}).click();await page.locator('.clips-media-card').last().waitFor();assert.equal(await page.locator('.clips-media-card').count(),4);assert.equal(await page.locator('video').count(),0);
 const firstPage=await page.locator('.clips-media-card h3').allTextContents();
 await page.getByRole('button',{name:'Следующая страница',exact:true}).click();await page.waitForFunction(()=>document.querySelector('.clips-pagination span')?.textContent?.startsWith('2 /'));
 const secondPage=await page.locator('.clips-media-card h3').allTextContents();assert.equal(secondPage.length,4);assert.equal(secondPage.filter(n=>firstPage.includes(n)).length,0);
 await page.getByRole('button',{name:'Предыдущая страница',exact:true}).click();await page.waitForFunction(()=>document.querySelector('.clips-pagination span')?.textContent?.startsWith('1 /'));
 assert.deepEqual(await page.locator('.clips-media-card h3').allTextContents(),firstPage);
 await page.locator('.clips-media-card').first().getByRole('button',{name:'Избранное',exact:true}).click();await page.locator('.clips-media-card').first().getByRole('button',{name:'Избранное',exact:true}).filter({has:page.locator('[aria-pressed=true]')}).count();
 await page.waitForFunction(()=>window.__hubTest.media[0].favorite===true);
 assert.ok(await page.locator('.clips-pagination').count());
await page.locator('.clips-media-card').first().getByRole('button',{name:/Открыть фото/}).click();assert.equal(await page.evaluate(()=>window.__hubTest.opens.length),1);checks.push('1000-file library, bounded 4-card horizontal pages, previous/next without duplicates, favorite persists, no eager video players, open photo');
 await page.getByRole('combobox',{name:'Источник захвата',exact:true}).selectOption('window:42');await page.getByRole('button',{name:'Начать запись',exact:true}).click();await page.getByRole('button',{name:'Остановить и сохранить',exact:true}).waitFor();assert.equal(await page.evaluate(()=>window.__hubTest.capture.sourceId),'window:42');await page.getByRole('button',{name:'Остановить и сохранить',exact:true}).click();await page.getByRole('button',{name:'Начать запись',exact:true}).waitFor();checks.push('chosen source saved, start/stop UI lifecycle');
 if(shots)await page.screenshot({path:path.join(shots,'clips.png'),fullPage:true});
 await page.setViewportSize({width:800,height:600});for(const name of ['Главная','Игры','Прицелы','Клипы','Настройки']){await page.locator('.slipi-nav nav').getByRole('button',{name,exact:true}).click();assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false,name+' horizontal overflow');}
 await page.getByRole('button',{name:'Язык интерфейса',exact:true}).click();await page.locator('.slipi-nav nav').getByRole('button',{name:'Crosshair',exact:true}).click();await page.getByRole('heading',{name:'Crosshair library',exact:true}).waitFor();checks.push('800×600 all five sections, English localization');
 // Open App's real overlay entry point; IPC remains the same deterministic mock.
 const overlayPage=await browser.newPage({viewport:{width:640,height:160}});diagnosticPage=overlayPage;await preparePage(overlayPage,{widgetEnabled:true});await overlayPage.goto('https://slipi.test/?fps=1');
 const overlay=overlayPage.locator('.slipi-game-widget');await waitForWidgetTelemetry(overlay);
 const normalBox=await assertWidgetFits(overlayPage);assert.ok(normalBox.width<400,`compact live strip width ${normalBox.width}`);assert.equal(normalBox.height,20);assert.equal(await overlayPage.locator('nav,.slipi-widget-editor,.slipi-widget-actions').count(),0);assert.equal(await overlay.getByRole('button').count(),0);
 const metricGaps=await overlay.locator('.slipi-telemetry-strip').evaluate(el=>Array.from(el.children).slice(1).map((child,i)=>child.getBoundingClientRect().left-el.children[i].getBoundingClientRect().right));assert.ok(metricGaps.every(gap=>gap>=8&&gap<=10),`metric gaps ${metricGaps}`);
 await overlayPage.waitForFunction(()=>window.__hubTest.requests.some(r=>r.command==='fps_widget_content_size'));
 assert.equal(await overlay.locator('.slipi-fps-extrema').textContent(),'↓131↑131');checks.push('real ?fps overlay: intrinsic width below 400px, 9px metric gaps, measured native size, FPS min/max/history, no normal-mode editor');
 if(shots)await overlay.screenshot({path:path.join(shots,'widget-overlay.png')});
 await overlayPage.evaluate(()=>{const state=window.__hubTest;state.widgetSettings={...state.widgetSettings,cpu:false,gpu:false,ram:false,ping:false,size:16,scale:1.3,editing:true,pinned:false,theme:'glass'};state.emit('slipi-widget-settings',state.widgetSettings);});
 await overlayPage.locator('.slipi-widget-editor').waitFor();assert.equal(await overlay.locator('.slipi-strip-metric').count(),0);assert.equal(await overlay.evaluate(el=>el.classList.contains('theme-glass')),true);await assertWidgetFits(overlayPage);
 await overlay.locator('.slipi-telemetry-strip').dispatchEvent('pointerdown',{button:0});
 for(const name of ['Запись / стоп','Повтор','Прицел','Открыть'])await overlay.getByRole('button',{name,exact:true}).click();
 assert.deepEqual(await overlayPage.evaluate(()=>window.__hubTest.requests.filter(r=>r.command==='fps_widget_action').map(r=>r.args.action)),['record','replay','crosshair','main']);assert.ok(await overlayPage.evaluate(()=>window.__hubTest.calls.includes('plugin:window|start_dragging')));
 if(shots)await overlay.screenshot({path:path.join(shots,'widget-overlay-edit.png')});
 await overlay.getByRole('button',{name:'Закончить редактирование',exact:true}).click();await overlayPage.locator('.slipi-widget-editor').waitFor({state:'hidden'});assert.deepEqual(await overlayPage.evaluate(()=>window.__hubTest.requests.findLast(r=>r.command==='fps_widget_edit_set').args),{enabled:false});
 await overlayPage.evaluate(()=>{const state=window.__hubTest;state.widgetSettings={...state.widgetSettings,editing:true,pinned:true,actions:false};state.emit('slipi-widget-settings',state.widgetSettings);});
 await overlay.getByText('Положение закреплено',{exact:true}).waitFor();assert.equal(await overlay.locator('.slipi-widget-actions,.slipi-widget-drag').count(),0);await overlay.getByRole('button',{name:'Выключить виджет',exact:true}).click();
 assert.deepEqual(await overlayPage.evaluate(()=>window.__hubTest.requests.findLast(r=>r.command==='fps_overlay_set').args),{enabled:false});assert.equal(await overlayPage.evaluate(()=>window.__hubTest.widget),false);checks.push('overlay settings event, drag, four actions, finish editing and explicit OFF false');
 await overlayPage.evaluate(()=>{const state=window.__hubTest;state.widget=true;state.widgetSettings={...state.widgetSettings,cpu:true,gpu:true,ram:true,ping:true,size:24,scale:2.5,editing:true,actions:true};state.emit('slipi-widget-settings',state.widgetSettings);});
 await overlayPage.setViewportSize({width:320,height:90});await overlayPage.waitForFunction(()=>{const el=document.querySelector('.slipi-game-widget'),box=el?.getBoundingClientRect();return el?.style.fontSize==='24px'&&box.width<=innerWidth+1&&box.height<=innerHeight+1;});await assertWidgetFits(overlayPage);await waitForWidgetTelemetry(overlay);
 if(shots)await overlay.screenshot({path:path.join(shots,'widget-overlay-clamped.png')});
 await overlayPage.setViewportSize({width:320,height:30});await overlayPage.waitForFunction(()=>document.querySelector('.slipi-game-widget').getBoundingClientRect().height<=innerHeight+1);await assertWidgetFits(overlayPage);checks.push('maximum 24px/2.5× overlay fits width- and height-clamped small viewports');
 // First-use offers are owned by the main shell, independent of the active tab.
 const setupPage=await browser.newPage();diagnosticPage=setupPage;await preparePage(setupPage,{presentmonAvailable:false});await setupPage.goto('https://slipi.test/');
 assert.equal(await setupPage.getByRole('dialog').count(),0);
 await setupPage.locator('.slipi-nav nav').getByRole('button',{name:'Игры',exact:true}).click();const setupWidget=setupPage.locator('.slipi-widget-settings');await setupWidget.getByRole('button',{name:'Включить',exact:true}).click();
 const offer=setupPage.getByRole('dialog',{name:'Показывать FPS в оверлее?',exact:true});await offer.waitFor();assert.equal(await setupPage.evaluate(()=>window.__hubTest.widget),true);assert.equal(await setupPage.evaluate(()=>window.__hubTest.calls.filter(c=>c==='presentmon_install').length),0);
 await setupPage.keyboard.press('Tab');assert.equal(await setupPage.evaluate(()=>document.activeElement.textContent),'Позже');await setupPage.keyboard.press('Shift+Tab');assert.equal(await setupPage.evaluate(()=>document.activeElement.textContent),'Скачать PresentMon');await setupPage.keyboard.press('Tab');assert.equal(await setupPage.evaluate(()=>document.activeElement.textContent),'Позже');
 await offer.getByRole('button',{name:'Позже',exact:true}).click();await offer.waitFor({state:'hidden'});assert.equal(await setupPage.evaluate(()=>window.__hubTest.presentmon.prompted),true);assert.equal(await setupPage.evaluate(()=>window.__hubTest.widget),true);
 await setupWidget.getByRole('button',{name:'Выключить',exact:true}).click();await setupWidget.getByRole('button',{name:'Включить',exact:true}).click();assert.equal(await setupPage.getByRole('dialog').count(),0);
 await setupWidget.getByRole('button',{name:'Настроить FPS / скачать PresentMon',exact:true}).click();await offer.waitFor();await setupPage.evaluate(()=>window.__hubTest.failPresentmonInstall=true);await offer.getByRole('button',{name:'Скачать PresentMon',exact:true}).click();await offer.getByRole('alert').filter({hasText:'offline test'}).waitFor();assert.equal(await setupPage.evaluate(()=>window.__hubTest.presentmon.available),false);
 await setupPage.evaluate(()=>window.__hubTest.failPresentmonInstall=false);await offer.getByRole('button',{name:'Скачать PresentMon',exact:true}).click();const installed=setupPage.getByRole('dialog',{name:'PresentMon установлен',exact:true});await installed.waitFor();await installed.getByRole('button',{name:'Готово',exact:true}).click();await installed.waitFor({state:'hidden'});await setupWidget.getByRole('button',{name:'PresentMon установлен',exact:true}).waitFor();
 checks.push('first widget enable offers PresentMon without downloading; Later preserves overlay and is remembered; manual setup retries failed download and reports installation');
 await setupPage.reload();await setupPage.getByText('Система подключена',{exact:true}).first().waitFor();await setupPage.evaluate(()=>{const modal=document.createElement('section');modal.id='fake-update';modal.setAttribute('role','dialog');modal.textContent='Updating';document.body.append(modal);const s=window.__hubTest;s.widget=true;s.emit('slipi-presentmon-offer',null);});await setupPage.waitForTimeout(100);assert.equal(await setupPage.locator('[data-presentmon-offer]').count(),0);await setupPage.keyboard.press('Escape');assert.equal(await setupPage.evaluate(()=>window.__hubTest.presentmon.prompted),false);await setupPage.evaluate(()=>document.querySelector('#fake-update').remove());await setupPage.getByRole('dialog',{name:'Показывать FPS в оверлее?',exact:true}).waitFor();await setupPage.keyboard.press('Escape');await setupPage.getByRole('dialog').waitFor({state:'hidden'});assert.equal(await setupPage.evaluate(()=>window.__hubTest.widget),true);checks.push('hotkey/profile offer from Home waits for existing modal; focus trap and Escape keep overlay enabled');
 assert.deepEqual(errors,[]);checks.push('no page or console errors');console.log(JSON.stringify({passed:true,checks,previewCalls:await page.evaluate(()=>window.__hubTest.previewCalls),maxPreview:await page.evaluate(()=>window.__hubTest.maxPreview)},null,2));
}catch(error){console.error(JSON.stringify({errors,body:await diagnosticPage.locator('body').innerText(),calls:await diagnosticPage.evaluate(()=>window.__hubTest?.calls)},null,2));throw error;}finally{await browser.close();}

