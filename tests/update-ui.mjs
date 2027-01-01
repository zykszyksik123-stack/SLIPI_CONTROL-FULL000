// Browser-only IPC harness. Never imported into the product bundle.
// Set SLIPI_PLAYWRIGHT_MODULE to a separately installed playwright package.
import {createRequire} from 'node:module';
import {fileURLToPath} from 'node:url';
import fs from 'node:fs';
import path from 'node:path';
import http from 'node:http';
import assert from 'node:assert/strict';
const {chromium}=createRequire(import.meta.url)(process.env.SLIPI_PLAYWRIGHT_MODULE||'playwright');
const root=path.resolve(path.dirname(fileURLToPath(import.meta.url)),'../apps/slipi/dist');
const server=http.createServer((request,response)=>{
  const filename=path.resolve(root,'.'+decodeURIComponent(new URL(request.url,'http://localhost').pathname).replace(/\/$/,'/index.html'));
  if(!filename.startsWith(root+path.sep)){response.writeHead(403).end();return;}
  fs.readFile(filename,(error,bytes)=>{if(error){response.writeHead(404).end();return;}response.setHeader('Content-Type',filename.endsWith('.js')?'text/javascript':filename.endsWith('.css')?'text/css':'text/html');response.end(bytes);});
});
await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
let browser;
try {
  browser=await chromium.launch({channel:'msedge',headless:true,args:["--disable-gpu","--disable-gpu-sandbox","--in-process-gpu"]});
  const page=await browser.newPage({viewport:{width:1280,height:840}}),errors=[];
  page.on('pageerror',e=>errors.push(e.message));page.on('console',m=>{if(m.type()==='error')errors.push(m.text());});
  await page.addInitScript(()=>{
    const callbacks=new Map();let id=0;
    window.__TAURI_EVENT_PLUGIN_INTERNALS__={unregisterListener:()=>{}};
    window.__updateTest={available:true,fail:false,checks:0,installs:[],readyCalls:0};
    window.__TAURI_INTERNALS__={
      transformCallback(fn){const key=++id;callbacks.set(key,fn);return key;},unregisterCallback(key){callbacks.delete(key);},
      invoke:async(command,args={})=>{
        const state=window.__updateTest;
        if(command==='check_update'){state.checks++;return state.available?{version:'0.3.9',notes:null}:null;}
        if(command==='install_update'){state.installs.push(args);if(state.fail)throw Error('Build tools unavailable');return new Promise(()=>{});}
        if(command==='update_app_ready'){state.readyCalls++;return null;}
        if(command==='hotkey_status'||command==='games_list'||command==='games_history'||command==='clips_list'||command==='clips_recent'||command==='hotkey_settings')return [];
        if(command==='games_auto_tick')return {game:null,title:null};
        if(command==='system_snapshot')throw Error('No telemetry in update-only UI test');
        if(command==='plugin:event|listen')return ++id;
        if(command==='plugin:event|unlisten')return null;
        return null;
      }
    };
  });
  await page.route('http://slipi.test/**',async route=>{const name=path.resolve(root,'.'+new URL(route.request().url()).pathname.replace(/\/$/,'/index.html'));if(!name.startsWith(root+path.sep)){await route.abort();return;}await route.fulfill({path:name,contentType:name.endsWith('.js')?'text/javascript':name.endsWith('.css')?'text/css':'text/html'});});
  await page.goto('http://slipi.test/');
  await page.locator('nav').getByRole('button',{name:'Настройки',exact:true}).click();
  const check=page.getByRole('button',{name:'Проверить обновления',exact:true});
  await check.click();const dialog=page.getByRole('dialog');await dialog.waitFor();
  assert.match(await dialog.textContent(),/0\.3\.9/);assert.equal(await page.evaluate(()=>window.__updateTest.installs.length),0);
  assert.equal(await page.getByRole('button',{name:'Нет, позже'}).evaluate(e=>document.activeElement===e),true);
  await page.keyboard.press('Shift+Tab');assert.equal(await page.getByRole('button',{name:'Да, обновить'}).evaluate(e=>document.activeElement===e),true);
  await page.keyboard.press('Tab');assert.equal(await page.getByRole('button',{name:'Нет, позже'}).evaluate(e=>document.activeElement===e),true);
  await page.getByRole('button',{name:'Нет, позже'}).click();assert.equal(await dialog.count(),0);assert.equal(await page.evaluate(()=>window.__updateTest.installs.length),0);
  await check.click();await dialog.waitFor();await page.keyboard.press('Escape');assert.equal(await dialog.count(),0);
  await page.evaluate(()=>window.__updateTest.available=false);await check.click();await page.getByText('У вас последняя версия.',{exact:true}).waitFor();assert.equal(await dialog.count(),0);
  await page.evaluate(()=>{window.__updateTest.available=true;window.__updateTest.fail=true;});
  await check.click();await dialog.waitFor();await page.getByRole('button',{name:'Да, обновить'}).click();await page.getByText(/Build tools unavailable/).waitFor();assert.equal(await check.isEnabled(),true);
  await page.locator('.slipi-setting select').first().selectOption('en');
  await page.getByRole('button',{name:'Check for updates',exact:true}).click();await dialog.waitFor();assert.match(await dialog.textContent(),/reopen automatically/);
  await page.getByRole('button',{name:'No, later'}).click();await page.locator('.slipi-setting select').first().selectOption('ru');
  await page.evaluate(()=>window.__updateTest.fail=false);await check.click();await dialog.waitFor();
  for(const viewport of [{width:800,height:600},{width:1280,height:840}]) {
    await page.setViewportSize(viewport);assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    const box=await dialog.boundingBox();assert.ok(box&&box.y>=0&&box.y+box.height<=viewport.height);
    assert.ok(Math.abs(box.x+box.width/2-viewport.width/2)<2);assert.ok(Math.abs(box.y+box.height/2-viewport.height/2)<2);
  }
  if(process.env.SLIPI_UI_SCREENSHOT)await page.screenshot({path:process.env.SLIPI_UI_SCREENSHOT});
  await page.getByRole('button',{name:'Да, обновить'}).click();
  assert.deepEqual(await page.evaluate(()=>window.__updateTest.installs),[{version:'0.3.9',language:'ru'},{version:'0.3.9',language:'ru'}]);
  assert.ok(await page.locator('.slipi-panel button').filter({hasText:'Обновление…'}).isDisabled());
  await page.getByRole('dialog',{name:'Подготовка обновления'}).waitFor();
  await page.keyboard.press('Control+1');await page.keyboard.press('Escape');
  assert.ok(await page.getByRole('dialog',{name:'Подготовка обновления'}).isVisible());
  assert.equal(await page.locator('nav button[aria-current=page]').getAttribute('aria-label'),'Настройки');
  assert.equal(await page.locator('#root').evaluate(e=>e.inert),true);
  assert.ok(await page.evaluate(()=>window.__updateTest.readyCalls)>0);assert.deepEqual(errors,[]);
  console.log(JSON.stringify({passed:true,checks:['check before confirm','cancel and Escape do not install','focus trap','current version','error retry','RU/EN','800x600 dialog','confirmed pinned-version IPC','duplicate click disabled','React readiness callback','no console errors']},null,2));
} finally {await browser?.close();server.close();}
