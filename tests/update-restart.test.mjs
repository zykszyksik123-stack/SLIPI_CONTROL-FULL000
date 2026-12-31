import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {spawnSync} from 'node:child_process';
import {runLifecycle,waitForExit,launchAndWait,buildProject,preflight} from '../scripts/update-runner.mjs';
import {collect,prepareUpdate,applyPrepared,pack,archive,MANIFEST} from '../scripts/source-update.mjs';

function lifecycle(failAt) {
  const calls=[];
  const step=name=>async()=>{calls.push(name);if(name===failAt)throw Error(name+' failed');return 'new.exe';};
  return {calls,steps:{wait:step('wait'),apply:step('apply'),build:step('build'),launch:step('launch'),restore:step('restore'),reopen:step('reopen'),status:phase=>calls.push(phase)}};
}
test('restart waits for shutdown and launches only after applying and building',async()=>{
  const {calls,steps}=lifecycle();assert.equal((await runLifecycle(steps)).updated,true);
  assert.deepEqual(calls,['waiting','wait','applying','apply','build','opening','launch','complete']);
});
test('build and readiness failures restore sources and reopen the previous version',async()=>{
  for(const stage of ['build','launch']) {
    const {calls,steps}=lifecycle(stage);assert.equal((await runLifecycle(steps)).updated,false);
    assert.deepEqual(calls.slice(-4),['restoring','restore','reopen','failed']);
  }
});
test('restore failure is reported and does not launch inconsistent sources',async()=>{
  const {calls,steps}=lifecycle('build');steps.restore=async()=>{calls.push('restore');throw Error('restore failed');};
  assert.equal((await runLifecycle(steps)).recoveryFailed,true);assert.ok(!calls.includes('reopen'));
});
test('failure before apply does not restore unrelated backups',async()=>{
  const {calls,steps}=lifecycle('apply');await runLifecycle(steps);assert.ok(!calls.includes('restore'));assert.ok(calls.includes('reopen'));
});
test('shutdown wait respects completion, cancellation and timeout',async()=>{
  let count=0;await waitForExit(123,{isAlive:()=>count++<2,sleep:async()=>{}});assert.equal(count,3);
  await assert.rejects(waitForExit(123,{isAlive:()=>true,cancel:()=>true}),/cancelled/);
  await assert.rejects(waitForExit(123,{isAlive:()=>true,timeout:-1}),/did not close/);
});
test('new process must acknowledge its PID and version; timeout stops it',async t=>{
  const home=fs.mkdtempSync(path.join(os.tmpdir(),'slipi-ready-test-'));t.after(()=>fs.rmSync(home,{recursive:true,force:true}));
  const script=path.join(home,'ready.mjs'),ready=path.join(home,'app-ready.json');
  fs.writeFileSync(script,`import fs from 'node:fs';const file=process.argv[process.argv.indexOf('--update-ready')+1];fs.writeFileSync(file,JSON.stringify({pid:process.pid,version:'9.0.0'}));setTimeout(()=>{},15000);`);
  const pid=await launchAndWait(process.execPath,[script],ready,home,'9.0.0',{timeout:5000});process.kill(pid);
  fs.writeFileSync(script,`import fs from 'node:fs';const file=process.argv[process.argv.indexOf('--update-ready')+1];fs.writeFileSync(file,JSON.stringify({pid:0,version:'wrong'}));setTimeout(()=>{},15000);`);
  await assert.rejects(launchAndWait(process.execPath,[script],ready,home,'9.0.0',{timeout:600}),/did not become ready/);
});
test('prepare downloads and verifies without changing sources, then applies offline', {skip:process.platform!=='win32'}, async t=>{
  const home=fs.mkdtempSync(path.join(os.tmpdir(),'slipi-prepare-test-'));t.after(()=>fs.rmSync(home,{recursive:true,force:true}));
  const repository='zykszyksik123-stack/SLIPI_CONTROL-FULL000';
  const write=(root,name,text)=>{const file=path.join(root,name);fs.mkdirSync(path.dirname(file),{recursive:true});fs.writeFileSync(file,text);};
  const old=path.join(home,'old'),next=path.join(home,'next');
  for(const [root,version] of [[old,'0.3.1'],[next,'0.3.2']]) {
    write(root,'Cargo.toml',`[workspace.package]\nversion = "${version}"\n`);write(root,'apps/slipi/package.json',JSON.stringify({version}));
    write(root,'update-config.json',JSON.stringify({schema:1,repository,manifestAsset:'latest-source.json'}));
    for(const name of ['scripts/source-update.mjs','start.ps1'])write(root,name,version);
  }
  const previous=pack(old,path.join(home,'old-release'),'0.3.1'),release=pack(next,path.join(home,'new-release'),'0.3.2');
  archive('Extract',previous.zip,path.join(home,'client'));const root=path.join(home,'client/SLIPI_CONTROL');
  const get=async url=>fs.readFileSync(url.endsWith('/latest-source.json')?release.manifest:release.zip);
  await assert.rejects(prepareUpdate(root,'0.3.3',get),/version changed/);
  const prepared=await prepareUpdate(root,'0.3.2',get);assert.equal(prepared.prepared,true);
  assert.equal(JSON.parse(fs.readFileSync(path.join(root,MANIFEST))).version,'0.3.1');
  assert.equal(fs.readFileSync(path.join(root,'start.ps1'),'utf8'),'0.3.1');
  assert.equal((await applyPrepared(root,prepared.transaction)).version,'0.3.2');
  assert.equal(JSON.parse(fs.readFileSync(path.join(root,MANIFEST))).version,'0.3.2');
});
test('a changed file after preparation aborts installation before any replacement', {skip:process.platform!=='win32'}, async t=>{
  const home=fs.mkdtempSync(path.join(os.tmpdir(),'slipi-late-edit-'));t.after(()=>fs.rmSync(home,{recursive:true,force:true}));
  const root=path.join(home,'project');fs.mkdirSync(root);
  const repository='zykszyksik123-stack/SLIPI_CONTROL-FULL000', id='a1234567-1234-5678-9abc-0123456789ab';
  const write=(name,bytes)=>{const file=path.join(root,name);fs.mkdirSync(path.dirname(file),{recursive:true});fs.writeFileSync(file,bytes);};
  for(const name of ['Cargo.toml','apps/slipi/package.json','scripts/source-update.mjs','start.ps1'])write(name,'initial');
  write('update-config.json',JSON.stringify({schema:1,repository,manifestAsset:'latest-source.json'}));
  const previous={schema:1,repository,version:'0.3.1',files:collect(root)};write(MANIFEST,JSON.stringify(previous));
  const staged=path.join(root,'.slipi-updates',id,'extracted/SLIPI_CONTROL');fs.mkdirSync(staged,{recursive:true});
  for(const name of Object.keys(previous.files)){const file=path.join(staged,name);fs.mkdirSync(path.dirname(file),{recursive:true});fs.copyFileSync(path.join(root,name),file);}
  fs.writeFileSync(path.join(staged,'start.ps1'),'updated');
  const next={...previous,version:'0.3.2',files:collect(staged)};fs.writeFileSync(path.join(staged,MANIFEST),JSON.stringify(next));
  write(`.slipi-updates/${id}/prepared.json`,JSON.stringify({schema:1,previous,next}));write('start.ps1','my late edit');
  await assert.rejects(applyPrepared(root,id),/Local changes/);assert.equal(fs.readFileSync(path.join(root,'start.ps1'),'utf8'),'my late edit');
  assert.equal(JSON.parse(fs.readFileSync(path.join(root,MANIFEST))).version,'0.3.1');
});

test('real build runner compiles and reopens a minimal test application', {skip:process.platform!=='win32',timeout:90000}, async t=>{
  const home=fs.mkdtempSync(path.join(os.tmpdir(),'slipi-build-runner-'));
  const previousTarget=process.env.CARGO_TARGET_DIR;process.env.CARGO_TARGET_DIR=path.join(home,'target');
  t.after(()=>{if(previousTarget===undefined)delete process.env.CARGO_TARGET_DIR;else process.env.CARGO_TARGET_DIR=previousTarget;fs.rmSync(home,{recursive:true,force:true,maxRetries:10,retryDelay:200});});
  const app=path.join(home,'apps/slipi');fs.mkdirSync(app,{recursive:true});fs.mkdirSync(path.join(home,'src'));
  fs.writeFileSync(path.join(app,'package.json'),JSON.stringify({name:'slipi-runner-test',version:'1.0.0',scripts:{build:'node -e "require(\'fs\').writeFileSync(\'frontend-ok\',\'ok\')"'}}));
  fs.writeFileSync(path.join(app,'package-lock.json'),JSON.stringify({name:'slipi-runner-test',version:'1.0.0',lockfileVersion:3,packages:{'':{name:'slipi-runner-test',version:'1.0.0'}}}));
  fs.writeFileSync(path.join(home,'Cargo.toml'),'[package]\nname = "slipi-control"\nversion = "9.8.7"\nedition = "2021"\n');
  fs.writeFileSync(path.join(home,'Cargo.lock'),'version = 4\n\n[[package]]\nname = "slipi-control"\nversion = "9.8.7"\n');
  fs.writeFileSync(path.join(home,'src/main.rs'),`fn main(){let args:Vec<_>=std::env::args().collect();let file=&args[args.iter().position(|x|x=="--update-ready").unwrap()+1];std::fs::write(file,format!("{{\\\"pid\\\":{},\\\"version\\\":\\\"9.8.7\\\"}}",std::process::id())).unwrap();std::thread::sleep(std::time::Duration::from_secs(30));}`);
  preflight(home);const phases=[];const exe=await buildProject(home,p=>phases.push(p),path.join(home,'build.log'));
  assert.deepEqual(phases,['dependencies','frontend','native']);assert.ok(fs.existsSync(path.join(app,'frontend-ok')));
  const pid=await launchAndWait(exe,[],path.join(home,'ready.json'),home,'9.8.7',{timeout:5000});process.kill(pid);
  await new Promise(resolve=>setTimeout(resolve,300));
});
