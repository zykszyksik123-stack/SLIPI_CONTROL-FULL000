// Runs outside the application so the running EXE is never overwritten.
import fs from 'node:fs';
import path from 'node:path';
import {spawn,spawnSync} from 'node:child_process';
import {fileURLToPath} from 'node:url';
import {applyPrepared,preparedUpdate,rollback,updateDirectory,hash} from './source-update.mjs';

const delay=ms=>new Promise(resolve=>setTimeout(resolve,ms));
const readJson=file=>JSON.parse(fs.readFileSync(file,'utf8').replace(/^\uFEFF/,''));
export function alive(pid) { try { process.kill(pid,0);return true; } catch(e) { if(e.code==='ESRCH')return false;throw e; } }
export async function waitForExit(pid,{timeout=120000,isAlive=alive,sleep=delay,cancel=()=>false}={}) {
  const end=Date.now()+timeout;
  while(isAlive(pid)) { if(cancel())throw Error('Update cancelled before application shutdown');if(Date.now()>end)throw Error('The application did not close. The update was not applied.');await sleep(200); }
}

export function preflight(root) {
  if(Number(process.versions.node.split('.')[0])<22)throw Error('Node.js 22 or newer is required');
  const commands=[['cargo.exe',['--version']],['cmd.exe',['/d','/s','/c','npm.cmd --version']]];
  for(const [name,args] of commands) {
    const result=spawnSync(name,args,{cwd:root,encoding:'utf8',windowsHide:true,timeout:30000});
    if(result.error||result.status!==0)throw Error(`${name} is unavailable. Install the build tools listed in README.md.`);
  }
}

function command(program,args,cwd,log) {
  return new Promise((resolve,reject)=>{
    const child=spawn(program,args,{cwd,env:process.env,windowsHide:true,stdio:['ignore','pipe','pipe']});
    let tail='';const output=chunk=>{const text=chunk.toString();tail=(tail+text).slice(-5000);fs.appendFileSync(log,text);};
    child.stdout.on('data',output);child.stderr.on('data',output);child.on('error',reject);
    child.on('exit',code=>code===0?resolve():reject(Error(`${program} exited with code ${code}\n${tail}`)));
  });
}

export async function buildProject(root,status,log) {
  const app=path.join(root,'apps/slipi'), stamp=path.join(app,'node_modules/.slipi-lock');
  const lockHash=hash(fs.readFileSync(path.join(app,'package-lock.json'))).toUpperCase();
  status('dependencies');
  if(!fs.existsSync(stamp)||fs.readFileSync(stamp,'utf8').trim()!==lockHash) {
    await command('cmd.exe',['/d','/s','/c','npm.cmd ci --no-audit --no-fund'],app,log);
    fs.mkdirSync(path.dirname(stamp),{recursive:true});
    fs.writeFileSync(stamp,lockHash);
  }
  status('frontend');await command('cmd.exe',['/d','/s','/c','npm.cmd run build'],app,log);
  status('native');await command('cargo.exe',['build','--locked','--release','-p','slipi-control'],root,log);
  const metadata=spawnSync('cargo.exe',['metadata','--no-deps','--format-version','1','--locked'],{cwd:root,encoding:'utf8',windowsHide:true,timeout:30000});
  if(metadata.error||metadata.status!==0)throw Error('Could not locate the compiled application');
  const exe=path.join(JSON.parse(metadata.stdout).target_directory,'release','slipi-control.exe');
  if(!fs.existsSync(exe))throw Error('The compiled application is missing');return exe;
}

export async function launchAndWait(exe,args,readyFile,root,version,{timeout=60000}={}) {
  if(fs.existsSync(readyFile))fs.unlinkSync(readyFile);
  const child=spawn(exe,[...args,'--update-ready',readyFile],{cwd:path.dirname(exe),env:{...process.env,SLIPI_SOURCE_DIR:root},detached:true,windowsHide:true,stdio:'ignore'});
  let error;child.on('error',e=>{error=e;});child.unref();
  const end=Date.now()+timeout;
  while(Date.now()<end) {
    if(error)throw error;
    if(fs.existsSync(readyFile)) {try {const info=readJson(readyFile);if(info.version===version && info.pid===child.pid)return child.pid;} catch { /* Wait for the atomic marker write. */ } }
    if(child.exitCode!==null||child.signalCode!==null)throw Error('The updated application closed before its interface was ready');
    await delay(200);
  }
  if(child.pid&&alive(child.pid)){child.kill();await waitForExit(child.pid,{timeout:10000});}
  throw Error('The updated interface did not become ready within 60 seconds');
}

// Dependencies are injected only by tests; the production CLI uses the real
// filesystem updater, compiler processes and application readiness handshake.
export async function runLifecycle({wait,apply,build,launch,restore,reopen,status}) {
  let applied=false;
  try {
    status('waiting');await wait();status('applying');await apply();applied=true;
    const exe=await build();status('opening');await launch(exe);status('complete');return {updated:true};
  } catch(error) {
    let recoveryError=null;
    try { if(applied){status('restoring');await restore();} }
    catch(restoreError){recoveryError=restoreError;}
    // A failed shutdown never starts a second copy of the running application.
    try { if(!recoveryError)await reopen(); } catch(e) {recoveryError=e;}
    status('failed',String(error.message)+(recoveryError?`\nRecovery: ${recoveryError.message}`:''));
    return {updated:false,recoveryFailed:Boolean(recoveryError)};
  }
}

export async function execute({root,id,parentPid,executable,args=[]}) {
  const data=preparedUpdate(root,id), dir=data.dir;
  if(!Number.isSafeInteger(parentPid)||parentPid<1)throw Error('Invalid parent process');
  const lockPath=path.join(updateDirectory(root),'restart.lock'), lock=fs.openSync(lockPath,'wx');
  fs.writeFileSync(lock,JSON.stringify({pid:process.pid,transaction:id}));
  const status=(phase,detail='')=>{
    const file=path.join(dir,'status.json'), temporary=file+'.tmp';
    fs.writeFileSync(temporary,JSON.stringify({phase,detail,version:data.next.version}));fs.renameSync(temporary,file);
  };
  let closed=false;
  try {
    const previous=path.join(dir,'previous');fs.mkdirSync(previous);
    const backupExe=path.join(previous,'slipi-control.exe');fs.copyFileSync(executable,backupExe);
    const result=await runLifecycle({
      status,
      wait:async()=>{await waitForExit(parentPid,{cancel:()=>fs.existsSync(path.join(dir,'cancel'))});closed=true;},
      apply:()=>applyPrepared(root,id),
      build:()=>buildProject(root,status,path.join(dir,'update.log')),
      launch:exe=>launchAndWait(exe,args,path.join(dir,'app-ready.json'),root,data.next.version),
      restore:()=>rollback(root),
      reopen:async()=>{
        if(!closed)return;
        fs.copyFileSync(backupExe,executable);
        const child=spawn(executable,args,{cwd:path.dirname(executable),env:{...process.env,SLIPI_SOURCE_DIR:root},detached:true,windowsHide:true,stdio:'ignore'});
        await new Promise((resolve,reject)=>{child.once('spawn',resolve);child.once('error',reject);});child.unref();
      }
    });
    return result;
  } finally {fs.closeSync(lock);fs.unlinkSync(lockPath);}
}

if(process.argv[1]&&path.resolve(process.argv[1])===fileURLToPath(import.meta.url)) {
  const root=process.env.SLIPI_UPDATE_ROOT,id=process.env.SLIPI_UPDATE_TRANSACTION;
  try {
    if(process.argv.includes('--preflight')) {preflight(root);process.stdout.write(JSON.stringify({ready:true})+'\n');process.exit(0);}
    const result=await execute({root,id,parentPid:Number(process.env.SLIPI_UPDATE_PARENT_PID),executable:process.env.SLIPI_UPDATE_EXECUTABLE,args:JSON.parse(process.env.SLIPI_UPDATE_ARGS||'[]')});
    if(!result.updated)process.exitCode=1;
  } catch(error) {
    process.stderr.write(String(error.message)+'\n');
    try {const dir=preparedUpdate(root,id).dir;fs.writeFileSync(path.join(dir,'status.json'),JSON.stringify({phase:'failed',detail:String(error.message)}));} catch { /* The UI also handles a worker exit without status. */ }
    process.exitCode=1;
  }
}
