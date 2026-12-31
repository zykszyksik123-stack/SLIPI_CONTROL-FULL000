import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { MANIFEST, hash, collect, validateManifest, safePath, releaseUrl, compareVersion, planUpdate, applyStaged, verifyTree, archive, pack, apply, check, rollback } from '../scripts/source-update.mjs';
import { spawnSync } from 'node:child_process';

const repo='zykszyksik123-stack/SLIPI_CONTROL-FULL000';
function fixture(t) {
  const home=fs.mkdtempSync(path.join(os.tmpdir(),'slipi-update-test-'));
  t.after(()=>fs.rmSync(home,{recursive:true,force:true}));
  const root=path.join(home,'installed'), staged=path.join(home,'SLIPI_CONTROL');
  const write=(dir,name,body)=>{fs.mkdirSync(path.dirname(path.join(dir,name)),{recursive:true});fs.writeFileSync(path.join(dir,name),body);};
  for(const dir of [root,staged]) for(const name of ['Cargo.toml','apps/slipi/package.json','scripts/source-update.mjs','update-config.json','start.ps1']) write(dir,name,'test source '+name);
  write(root,'obsolete.txt','old'); write(root,'keep.txt','before'); write(staged,'keep.txt','after');write(staged,'new.txt','new');
  const manifest=(dir,version)=>validateManifest({schema:1,repository:repo,version,files:collect(dir)},repo);
  const previous=manifest(root,'0.3.0'), next=manifest(staged,'0.3.1');
  write(root,MANIFEST,JSON.stringify(previous)); write(staged,MANIFEST,JSON.stringify(next));
  return {home,root,staged,previous,next,write,backup:path.join(home,'backup')};
}

test('stable versions compare numerically',()=>{assert.equal(compareVersion('0.3.10','0.3.9'),1);assert.equal(compareVersion('1.0.0','1.0.0'),0);assert.equal(compareVersion('0.3.0','1.0.0'),-1);});
test('paths and release links cannot escape source repository',()=>{
  for(const name of ['../outside','a/../x','/root','C:/x','a\\b','target/file','a/.git/config','node_modules/x','CON.txt','x.','x ','a:b','private.exe','.env','a\u0000b']) assert.throws(()=>safePath(name),name);
  for(const url of ['https://evil.example/x','https://github.com/sliplim/other/releases/download/v1/a.zip','https://github.com/zykszyksik123-stack/SLIPI_CONTROL-FULL000/releases/download/v1/a.zip?x=1']) assert.throws(()=>releaseUrl(repo,url,'a.zip'));
  assert.equal(releaseUrl(repo,`https://github.com/${repo}/releases/download/v0.3.1/SLIPI_CONTROL-0.3.1-source.zip`,'SLIPI_CONTROL-0.3.1-source.zip'),`https://github.com/${repo}/releases/download/v0.3.1/SLIPI_CONTROL-0.3.1-source.zip`);
});
test('update replaces changed files, removes obsolete managed files and preserves user files',t=>{
  const f=fixture(t);f.write(f.root,'my-notes.txt','user');f.write(f.root,'node_modules/local.txt','dependency');
  const result=applyStaged(f.root,f.staged,f.previous,f.next,f.backup);
  assert.equal(result.changed,2);assert.equal(result.removed,1);
  assert.equal(fs.readFileSync(path.join(f.root,'keep.txt'),'utf8'),'after');assert.ok(!fs.existsSync(path.join(f.root,'obsolete.txt')));
  assert.equal(fs.readFileSync(path.join(f.root,'my-notes.txt'),'utf8'),'user');assert.ok(fs.existsSync(path.join(f.root,'node_modules/local.txt')));
  assert.equal(fs.readFileSync(path.join(f.backup,'keep.txt'),'utf8'),'before');assert.equal(JSON.parse(fs.readFileSync(path.join(f.root,MANIFEST))).version,'0.3.1');
  assert.equal(planUpdate(f.root,f.next,f.next).length,0);
});
test('edited project files and new-file collisions stop update before any write',t=>{
  const f=fixture(t);f.write(f.root,'keep.txt','my edit');assert.throws(()=>applyStaged(f.root,f.staged,f.previous,f.next,f.backup),/Local changes/);assert.ok(!fs.existsSync(f.backup));assert.ok(fs.existsSync(path.join(f.root,'obsolete.txt')));
  f.write(f.root,'keep.txt','before');f.write(f.root,'new.txt','user file');assert.throws(()=>planUpdate(f.root,f.previous,f.next),/Local changes/);
});
test('corrupted file and unexpected extra file are rejected before installation',t=>{
  const f=fixture(t);f.write(f.staged,'keep.txt','tampered');assert.throws(()=>verifyTree(f.staged,f.next),/hash mismatch/);
  f.write(f.staged,'keep.txt','after');f.write(f.staged,'target/payload.txt','unexpected');assert.throws(()=>verifyTree(f.staged,f.next),/Unexpected/);
});
test('write failure rolls every touched file back including deletions',t=>{
  const f=fixture(t);assert.throws(()=>applyStaged(f.root,f.staged,f.previous,f.next,f.backup,()=>{throw Error('simulated write failure');}),/simulated/);
  assert.equal(fs.readFileSync(path.join(f.root,'keep.txt'),'utf8'),'before');assert.equal(fs.readFileSync(path.join(f.root,'obsolete.txt'),'utf8'),'old');assert.ok(!fs.existsSync(path.join(f.root,'new.txt')));assert.equal(JSON.parse(fs.readFileSync(path.join(f.root,MANIFEST))).version,'0.3.0');
});
test('malformed manifests, case aliases and foreign repositories are rejected',t=>{
  const f=fixture(t);for(const bad of [{...f.next,repository:'other/repo'},{...f.next,version:'0.3.x'},{...f.next,files:{...f.next.files,'KEEP.txt':f.next.files['keep.txt']}},{...f.next,files:{...f.next.files,'../outside':{size:1,sha256:hash('x')}}}]) assert.throws(()=>validateManifest(bad,repo));
});
test('Windows ZIP round trip retains dotfiles and verifies all hashes', {skip:process.platform!=='win32'}, t=>{
  const f=fixture(t);f.write(f.staged,'.github/workflows/test.yml','name: test');
  const next={...f.next,files:collect(f.staged)};f.write(f.staged,MANIFEST,JSON.stringify(next));
  const zip=path.join(f.home,'source.zip'), dest=path.join(f.home,'unpacked');
  archive('Create',f.staged,zip);archive('Extract',zip,dest);verifyTree(path.join(dest,'SLIPI_CONTROL'),next);
  assert.ok(fs.existsSync(path.join(dest,'SLIPI_CONTROL/.github/workflows/test.yml')));
});

test('unsafe ZIP entries are refused before any extraction', {skip:process.platform!=='win32'}, t=>{
  const f=fixture(t), zip=path.join(f.home,'unsafe.zip'),dest=path.join(f.home,'extracted');
  const result=spawnSync('powershell.exe',['-NoProfile','-NonInteractive','-Command',"Add-Type -AssemblyName System.IO.Compression.FileSystem; $z=[IO.Compression.ZipFile]::Open($env:SLIPI_TEST_ZIP,'Create'); $z.CreateEntry('SLIPI_CONTROL/../outside.txt') | Out-Null; $z.Dispose()"],{env:{...process.env,SLIPI_TEST_ZIP:zip},windowsHide:true,encoding:'utf8'});
  assert.equal(result.status,0,result.stderr);assert.throws(()=>archive('Extract',zip,dest),/Invalid ZIP segment/);assert.ok(!fs.existsSync(dest));
});

test('complete ZIP update pipeline, repeat check, hash rejection and manual rollback', {skip:process.platform!=='win32'}, async t=>{
  const f=fixture(t);
  for(const dir of [f.root,f.staged]) {
    f.write(dir,'update-config.json',JSON.stringify({schema:1,repository:repo,manifestAsset:'latest-source.json'}));
    const version=dir===f.root?'0.3.0':'0.3.1';
    f.write(dir,'Cargo.toml',`[workspace.package]\nversion = "${version}"\n`);
    f.write(dir,'apps/slipi/package.json',JSON.stringify({version}));
  }
  const old=pack(f.root,path.join(f.home,'old-release'),'0.3.0');
  const latest=pack(f.staged,path.join(f.home,'new-release'),'0.3.1');
  archive('Extract',old.zip,path.join(f.home,'client'));
  const root=path.join(f.home,'client/SLIPI_CONTROL');f.write(root,'user-notes.txt','keep me');
  const manifest=fs.readFileSync(latest.manifest), bytes=fs.readFileSync(latest.zip);
  const network=async url=>url.endsWith('/latest-source.json')?manifest:bytes;
  assert.equal((await check(root,network)).available,true);
  await assert.rejects(apply(root,async url=>url.endsWith('/latest-source.json')?manifest:Buffer.from('bad zip')),/SHA-256/);
  assert.equal(JSON.parse(fs.readFileSync(path.join(root,MANIFEST))).version,'0.3.0');
  const result=await apply(root,network);assert.equal(result.version,'0.3.1');assert.equal(result.removed,1);
  assert.equal((await check(root,network)).available,false);assert.equal((await apply(root,network)).updated,false);
  assert.equal(fs.readFileSync(path.join(root,'user-notes.txt'),'utf8'),'keep me');
  assert.equal(rollback(root).version,'0.3.0');assert.equal(fs.readFileSync(path.join(root,'keep.txt'),'utf8'),'before');
  assert.ok(fs.existsSync(path.join(root,'obsolete.txt')));assert.ok(!fs.existsSync(path.join(root,'new.txt')));
});
