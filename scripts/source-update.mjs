// Source ZIP updater. Uses only Node.js built-ins and Windows PowerShell.
import fs from 'node:fs';
import path from 'node:path';
import { createHash, randomUUID } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

export const MANIFEST = 'source-manifest.json';
const HERE = path.dirname(fileURLToPath(import.meta.url));
const EXCLUDE = new Set(['.git', 'node_modules', 'target', 'dist', 'gen', '.tauri', '.slipi-updates', '.slipi-binary-updates', 'release', '.cargo']);
export const hash = bytes => createHash('sha256').update(bytes).digest('hex');
const json = file => JSON.parse(fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, ''));
const writeJson = (file, data) => fs.writeFileSync(file, JSON.stringify(data, null, 2) + '\n');
const exists = file => fs.existsSync(file);
const fail = message => { throw Error(message); };

export function safePath(name) {
  if (typeof name !== 'string' || name.length > 240 || /[\\:<>"|?*\x00-\x1f]/.test(name)) fail(`Unsafe path: ${name}`);
  const parts = name.split('/');
  if (parts.some(p => !p || p === '.' || p === '..' || /[. ]$/.test(p) || /^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\.|$)/i.test(p) || EXCLUDE.has(p.toLowerCase()))) fail(`Protected path: ${name}`);
  if (/\.(exe|dll|pdb|log|mp4)$/i.test(name) || parts.some(p => /^\.env(?:\.|$)/i.test(p))) fail(`Not a source file: ${name}`);
  return name;
}

function guarded(root, name) {
  safePath(name);
  let cursor = path.resolve(root);
  if (fs.lstatSync(cursor).isSymbolicLink()) fail('Project root cannot be a link');
  for (const part of name.split('/')) {
    cursor = path.join(cursor, part);
    try { if (fs.lstatSync(cursor).isSymbolicLink()) fail(`Link in project path: ${name}`); }
    catch (error) { if (error.code !== 'ENOENT') throw error; }
  }
  return cursor;
}

export function collect(root, prefix = '') {
  const files = {};
  for (const entry of fs.readdirSync(path.join(root, prefix), { withFileTypes: true }).sort((a,b) => a.name.localeCompare(b.name))) {
    if (EXCLUDE.has(entry.name) || entry.name === MANIFEST || entry.name === 'latest-source.json' || /\.(log|exe|dll|pdb|mp4)$/i.test(entry.name)) continue;
    const name = prefix + entry.name;
    safePath(name);
    if (entry.isSymbolicLink()) fail(`Link cannot be packaged: ${name}`);
    if (entry.isDirectory()) Object.assign(files, collect(root, name + '/'));
    else if (entry.isFile()) { const bytes = fs.readFileSync(path.join(root, name)); files[name] = { sha256: hash(bytes), size: bytes.length }; }
  }
  return files;
}

export function validateManifest(manifest, repository) {
  if (manifest?.schema !== 1 || manifest.repository !== repository || !/^\d+\.\d+\.\d+$/.test(manifest.version)) fail('Invalid source manifest identity/version');
  if (!manifest.files || typeof manifest.files !== 'object' || Array.isArray(manifest.files) || Object.keys(manifest.files).length > 15000) fail('Invalid file manifest');
  const names = new Set();
  let total = 0;
  for (const [name, info] of Object.entries(manifest.files)) {
    safePath(name);
    if (name === MANIFEST || names.has(name.toLowerCase())) fail(`Duplicate/reserved path: ${name}`);
    names.add(name.toLowerCase());
    if (!/^[a-f0-9]{64}$/.test(info?.sha256) || !Number.isSafeInteger(info.size) || info.size < 0 || info.size > 67108864) fail(`Invalid file metadata: ${name}`);
    total += info.size;
  }
  if (total > 1073741824) fail('Manifest too large');
  for (const name of ['Cargo.toml','apps/slipi/package.json','scripts/source-update.mjs','update-config.json','start.ps1']) if (!manifest.files[name]) fail(`Missing required source file: ${name}`);
  return manifest;
}

export function compareVersion(a, b) {
  const left = a.split('.').map(Number), right = b.split('.').map(Number);
  for (let i=0; i<3; i++) { if (left[i] !== right[i]) return Math.sign(left[i] - right[i]); }
  return 0;
}

function config(root) {
  const value = json(guarded(root, 'update-config.json'));
  if (value.schema !== 1 || !/^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(value.repository) || value.manifestAsset !== 'latest-source.json') fail('Invalid update-config.json');
  return value;
}

export function releaseUrl(repository, url, name) {
  const parsed = new URL(url);
  const prefix = `/${repository}/releases/download/`;
  if (parsed.origin !== 'https://github.com' || parsed.username || parsed.password || parsed.search || parsed.hash || !parsed.pathname.startsWith(prefix)) fail('Update URL is outside the configured GitHub repository');
  const segments = parsed.pathname.slice(prefix.length).split('/');
  if (segments.length !== 2 || !segments[0] || segments[1] !== name || !/^SLIPI_CONTROL-\d+\.\d+\.\d+-source\.zip$/.test(name)) fail('Invalid release ZIP URL');
  return parsed.href;
}

async function download(url, limit) {
  const response = await fetch(url, { signal: AbortSignal.timeout(120000), headers: { 'User-Agent': 'SLIPI-CONTROL-source-updater', 'Accept': 'application/octet-stream' } });
  if (response.status === 404) fail('Source release not published yet (latest-source.json is missing)');
  if (!response.ok) fail(`GitHub HTTP ${response.status}`);
  const finalUrl = new URL(response.url);
  if (finalUrl.protocol !== 'https:' || !(finalUrl.hostname === 'github.com' || finalUrl.hostname.endsWith('.githubusercontent.com'))) fail('Unexpected download redirect');
  const parts = []; let size = 0;
  for await (const chunk of response.body) { size += chunk.length; if (size > limit) fail('Download exceeds size limit'); parts.push(chunk); }
  return Buffer.concat(parts);
}

export async function check(root, get = download) {
  const settings = config(root);
  const installed = exists(path.join(root, MANIFEST)) ? validateManifest(json(path.join(root, MANIFEST)), settings.repository) : null;
  const current = installed?.version ?? json(path.join(root, 'apps/slipi/package.json')).version;
  const url = `https://github.com/${settings.repository}/releases/latest/download/${settings.manifestAsset}`;
  const remote = validateManifest(JSON.parse((await get(url, 8 * 1024 * 1024)).toString('utf8')), settings.repository);
  const asset = remote.archive;
  if (!asset || !/^[a-f0-9]{64}$/.test(asset.sha256) || !Number.isSafeInteger(asset.size) || asset.size < 1 || asset.size > 268435456) fail('Invalid archive metadata');
  releaseUrl(settings.repository, asset.url, asset.name);
  if (asset.name !== `SLIPI_CONTROL-${remote.version}-source.zip`) fail('ZIP version mismatch');
  return { available: compareVersion(remote.version, current) > 0, version: remote.version, current, notes: `https://github.com/${settings.repository}/releases`, remote };
}

export function archive(mode, source, destination) {
  const result = spawnSync('powershell.exe', ['-NoProfile','-NonInteractive','-ExecutionPolicy','Bypass','-File',path.join(HERE,'archive.ps1'),'-Mode',mode,'-Source',source,'-Destination',destination], { encoding:'utf8', windowsHide:true, timeout:180000 });
  if (result.error || result.status !== 0) fail(`ZIP ${mode} failed: ${result.error?.message ?? result.stderr}`);
}

export function verifyTree(root, manifest) {
  const files = collect(root);
  if (JSON.stringify(Object.keys(files).sort()) !== JSON.stringify(Object.keys(manifest.files).sort())) fail('Archive file list does not match manifest');
  for (const [name, info] of Object.entries(files)) if (info.sha256 !== manifest.files[name].sha256 || info.size !== manifest.files[name].size) fail(`File hash mismatch: ${name}`);
  // Reject excluded extras as well; source ZIPs must contain exactly the listed files.
  const walk = (dir, prefix='') => { for (const entry of fs.readdirSync(dir, {withFileTypes:true})) {
    const name=prefix+entry.name;
    if (entry.isSymbolicLink()) fail(`Link in archive: ${name}`);
    if (entry.isDirectory()) walk(path.join(dir,entry.name),name+'/');
    else if (name !== MANIFEST && !Object.hasOwn(manifest.files,name)) fail(`Unexpected archive file: ${name}`);
  } };
  walk(root);
}

export function planUpdate(root, previous, next) {
  validateManifest(previous, next.repository);
  validateManifest(next, previous.repository);
  const changes = [];
  const oldNames = new Map(Object.keys(previous.files).map(name => [name.toLowerCase(),name]));
  for (const name of Object.keys(next.files)) if (oldNames.has(name.toLowerCase()) && oldNames.get(name.toLowerCase()) !== name) fail(`Case-only path rename requires a clean ZIP extraction: ${name}`);
  for (const name of new Set([...Object.keys(previous.files), ...Object.keys(next.files)])) {
    const old = previous.files[name], wanted = next.files[name];
    const destination = guarded(root, name);
    const local = exists(destination) ? hash(fs.readFileSync(destination)) : null;
    if (wanted && local === wanted.sha256) continue;
    if (local !== null && local !== old?.sha256) fail(`Local changes conflict with update: ${name}. Save your changes before updating.`);
    if (wanted || local !== null) changes.push({ name, remove: !wanted });
  }
  return changes;
}

function put(root, name, bytes) {
  const destination = guarded(root, name);
  fs.mkdirSync(path.dirname(destination), {recursive:true});
  const temporary = destination + `.slipi-${randomUUID()}.tmp`;
  fs.writeFileSync(temporary, bytes, {flag:'wx'});
  fs.renameSync(temporary, destination);
}

export function applyStaged(root, staged, previous, next, backup, afterWrite = () => {}) {
  verifyTree(staged, next);
  const changes = planUpdate(root, previous, next);
  fs.mkdirSync(backup, {recursive:false});
  const snapshot = [...changes.map(c=>c.name), MANIFEST];
  const originals = snapshot.map(name => ({name, existed:exists(guarded(root,name))}));
  for (const original of originals) if (original.existed) {
    const to=path.join(backup,original.name); fs.mkdirSync(path.dirname(to),{recursive:true}); fs.copyFileSync(guarded(root,original.name),to);
  }
  writeJson(path.join(backup,'rollback.json'), originals);
  const touched = [];
  try {
    for (const change of changes) {
      touched.push(change.name);
      if (change.remove) fs.unlinkSync(guarded(root,change.name));
      else put(root,change.name,fs.readFileSync(guarded(staged,change.name)));
      afterWrite(change.name);
    }
    touched.push(MANIFEST);
    const {archive: ignored, ...installed} = next;
    put(root,MANIFEST,JSON.stringify(installed,null,2)+'\n');
  } catch (error) {
    for (const name of touched.reverse()) {
      const original=originals.find(o=>o.name===name);
      if (original.existed) put(root,name,fs.readFileSync(path.join(backup,name)));
      else if (exists(guarded(root,name))) fs.unlinkSync(guarded(root,name));
    }
    throw error;
  }
  return { updated:true, version:next.version, changed:changes.filter(c=>!c.remove).length, removed:changes.filter(c=>c.remove).length, backup };
}

export function updateDirectory(root) {
  const updates = path.join(root,'.slipi-updates');
  if (exists(updates) && fs.lstatSync(updates).isSymbolicLink()) fail('Update directory cannot be a link');
  fs.mkdirSync(updates,{recursive:true});
  return updates;
}

export async function withUpdateLock(root, work) {
  const updates=updateDirectory(root);
  const restart=path.join(updates,'restart.lock');
  if (exists(restart) && json(restart).pid !== process.pid) fail('An automatic update is already running');
  const lockPath=path.join(updates,'update.lock');
  const lock=fs.openSync(lockPath,'wx');
  try { return await work(); }
  finally { fs.closeSync(lock); fs.unlinkSync(lockPath); }
}

async function prepareUnlocked(root, expectedVersion, get) {
    const result=await check(root, get);
    if (!result.available) return {updated:false,version:result.current};
    if (expectedVersion && result.version !== expectedVersion) fail('The available version changed. Check for updates again.');
    if (!exists(path.join(root,MANIFEST))) fail('source-manifest.json is missing. Extract a published source ZIP; use Git to update Git checkouts.');
    const previous=validateManifest(json(path.join(root,MANIFEST)),result.remote.repository);
    const id=randomUUID(), transaction=path.join(updateDirectory(root),id); fs.mkdirSync(transaction);
    const bytes=await get(result.remote.archive.url,268435456);
    if (bytes.length !== result.remote.archive.size || hash(bytes) !== result.remote.archive.sha256) fail('ZIP SHA-256/size mismatch; update not applied');
    const zip=path.join(transaction,'source.zip'); fs.writeFileSync(zip,bytes);
    archive('Extract',zip,path.join(transaction,'extracted'));
    const staged=path.join(transaction,'extracted','SLIPI_CONTROL');
    const included=validateManifest(json(path.join(staged,MANIFEST)),result.remote.repository);
    if (included.version !== result.remote.version || JSON.stringify(included.files) !== JSON.stringify(result.remote.files)) fail('ZIP and release manifest disagree');
    if (config(staged).repository !== result.remote.repository) fail('Update cannot change repository');
    verifyTree(staged,result.remote);
    planUpdate(root,previous,result.remote);
    writeJson(path.join(transaction,'prepared.json'),{schema:1,previous,next:result.remote});
    return {prepared:true,transaction:id,version:result.version};
}

export function transactionDirectory(root, id) {
  if (!/^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$/i.test(id)) fail('Invalid update transaction');
  const dir=path.join(updateDirectory(root),id);
  if (!fs.statSync(dir).isDirectory() || fs.lstatSync(dir).isSymbolicLink()) fail('Invalid transaction directory');
  return dir;
}

export function preparedUpdate(root,id) {
  const dir=transactionDirectory(root,id), data=json(path.join(dir,'prepared.json'));
  if(data.schema!==1) fail('Invalid prepared update');
  const repository=config(root).repository;
  validateManifest(data.previous,repository);validateManifest(data.next,repository);
  return {dir,...data};
}

export async function prepareUpdate(root,version,get=download) {
  if(version && !/^\d+\.\d+\.\d+$/.test(version)) fail('Invalid update version');
  return withUpdateLock(root,()=>prepareUnlocked(root,version,get));
}

function applyPreparedUnlocked(root,id) {
  const data=preparedUpdate(root,id);
  const current=validateManifest(json(path.join(root,MANIFEST)),data.previous.repository);
  if(JSON.stringify(current)!==JSON.stringify(data.previous)) fail('Installed version changed while preparing the update');
  const result=applyStaged(root,path.join(data.dir,'extracted','SLIPI_CONTROL'),data.previous,data.next,path.join(data.dir,'backup'));
  writeJson(path.join(updateDirectory(root),'last-result.json'),result);
  return result;
}

export async function applyPrepared(root,id) {
  return withUpdateLock(root,()=>applyPreparedUnlocked(root,id));
}

export function snapshotBootstrap(root,id) {
  const dir=path.join(transactionDirectory(root,id),'bootstrap');fs.mkdirSync(dir);
  for(const name of ['source-update.mjs','archive.ps1','update-runner.mjs','update-window.ps1','update-ui.json']) {
    fs.copyFileSync(guarded(root,'scripts/'+name),path.join(dir,name));
  }
  return dir;
}

export async function apply(root, get = download) {
  return withUpdateLock(root,async()=>{
    const ready=await prepareUnlocked(root,null,get);
    return ready.prepared ? applyPreparedUnlocked(root,ready.transaction) : ready;
  });
}

export function pack(root, output, version) {
  const relativeOutput=path.relative(path.resolve(root),path.resolve(output));
  if (!relativeOutput || (!relativeOutput.startsWith('..'+path.sep) && !path.isAbsolute(relativeOutput))) fail('Release output must be outside the source tree');
  const repository=config(root).repository;
  if (!/^\d+\.\d+\.\d+$/.test(version)) fail('Release version must be X.Y.Z');
  if (json(path.join(root,'apps/slipi/package.json')).version !== version || !fs.readFileSync(path.join(root,'Cargo.toml'),'utf8').includes(`version = "${version}"`)) fail('Cargo/package versions must match the release tag');
  fs.mkdirSync(output,{recursive:true});
  const stage=path.join(output,`.stage-${randomUUID()}`,'SLIPI_CONTROL'); fs.mkdirSync(stage,{recursive:true});
  const manifest=validateManifest({schema:1,version,repository,files:collect(root)},repository);
  for (const name of Object.keys(manifest.files)) { const to=path.join(stage,name); fs.mkdirSync(path.dirname(to),{recursive:true}); fs.copyFileSync(path.join(root,name),to); }
  writeJson(path.join(stage,MANIFEST),manifest);
  const name=`SLIPI_CONTROL-${version}-source.zip`, zip=path.resolve(output,name);
  archive('Create',stage,zip);
  const bytes=fs.readFileSync(zip);
  const latest={...manifest,archive:{name,url:`https://github.com/${repository}/releases/download/v${version}/${name}`,size:bytes.length,sha256:hash(bytes)}};
  writeJson(path.join(output,'latest-source.json'),latest);
  return {zip,manifest:path.join(output,'latest-source.json'),files:Object.keys(manifest.files).length,sha256:latest.archive.sha256};
}

// Restore a completed update after a failed local build. Refuse to overwrite
// edits made since that update, and keep the failed version as a new backup.
export function rollback(root) {
  const updates=path.join(root,'.slipi-updates');
  const last=json(path.join(updates,'last-result.json'));
  const backup=path.resolve(last.backup);
  const relative=path.relative(updates,backup);
  if (!/^[a-f0-9-]+[\\/]backup$/i.test(relative)) fail('Invalid backup directory');
  const previous=validateManifest(json(path.join(backup,MANIFEST)),config(root).repository);
  const current=validateManifest(json(path.join(root,MANIFEST)),previous.repository);
  const original=json(path.join(backup,'rollback.json'));
  if (!Array.isArray(original)) fail('Invalid rollback journal');
  const transaction=path.join(updates,randomUUID());
  const stage=path.join(transaction,'SLIPI_CONTROL');fs.mkdirSync(stage,{recursive:true});
  for (const [name,info] of Object.entries(previous.files)) {
    const source=original.some(o=>o.name===name && o.existed) ? guarded(backup,name) : guarded(root,name);
    const bytes=fs.readFileSync(source);
    if (hash(bytes)!==info.sha256) fail(`Rollback source changed: ${name}`);
    const to=path.join(stage,name);fs.mkdirSync(path.dirname(to),{recursive:true});fs.writeFileSync(to,bytes);
  }
  writeJson(path.join(stage,MANIFEST),previous);
  const result=applyStaged(root,stage,current,previous,path.join(transaction,'backup'));
  writeJson(path.join(updates,'last-result.json'),result);
  return {...result,rolledBack:true};
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const args=process.argv.slice(2), action=args[0], option=name=>args.includes(name)?args[args.indexOf(name)+1]:undefined;
  const root=path.resolve(args.includes('--root') ? option('--root') : path.join(HERE,'..'));
  try {
    const result=action==='check' ? await check(root) : action==='apply' ? await apply(root) : action==='prepare' ? await prepareUpdate(root,option('--version')) : action==='rollback' ? rollback(root) : action==='pack' ? pack(root,path.resolve(option('--out')),option('--version')) : fail('Use check, apply, prepare, rollback, or pack --out DIR --version X.Y.Z');
    if(action==='prepare' && result.prepared) snapshotBootstrap(root,result.transaction);
    if (action==='check') delete result.remote;
    process.stdout.write(JSON.stringify(result)+'\n');
  } catch (error) { process.stderr.write(String(error.message)+'\n'); process.exitCode=1; }
}
