import fs from 'node:fs';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {archive,hash} from './source-update.mjs';

export function packWindows(root,exe,output,version) {
  if(!/^\d+\.\d+\.\d+$/.test(version))throw Error('Invalid version');
  const repository=JSON.parse(fs.readFileSync(path.join(root,'update-config.json'))).repository;
  if(JSON.parse(fs.readFileSync(path.join(root,'apps/slipi/package.json'))).version!==version)throw Error('Package version mismatch');
  const bytes=fs.readFileSync(exe),offset=bytes.readUInt32LE(0x3c);
  if(bytes.toString('ascii',0,2)!=='MZ'||offset+6>bytes.length||bytes.readUInt32LE(offset)!==0x4550||bytes.readUInt16LE(offset+4)!==0x8664)throw Error('Expected a real Windows x64 PE executable');
  fs.mkdirSync(output,{recursive:true});
  const stage=fs.mkdtempSync(path.join(output,'.windows-stage-'));
  try {
    fs.writeFileSync(path.join(stage,'SLIPI_CONTROL.exe'),bytes);
    const name=`SLIPI_CONTROL-${version}-windows-x64.zip`,zip=path.join(output,name);
    archive('Create',stage,zip);
    const zipBytes=fs.readFileSync(zip);
    const manifest={schema:1,repository,platform:'windows-x64',version,archive:{name,url:`https://github.com/${repository}/releases/download/v${version}/${name}`,size:zipBytes.length,sha256:hash(zipBytes)},executable:{name:'SLIPI_CONTROL.exe',size:bytes.length,sha256:hash(bytes)}};
    fs.writeFileSync(path.join(output,'latest-windows.json'),JSON.stringify(manifest,null,2)+'\n');
    const standalone=path.join(output,'SLIPI CONTROL.exe');fs.writeFileSync(standalone,bytes);
    // The canonical update archive is unchanged so 0.3.4 clients can install this release.
    // The user-facing download uses the requested display name inside and outside its ZIP.
    fs.renameSync(path.join(stage,'SLIPI_CONTROL.exe'),path.join(stage,'SLIPI CONTROL.exe'));
    const portable=path.join(output,'SLIPI CONTROL.zip');archive('Create',stage,portable);
    return {zip,portable,standalone,manifest:path.join(output,'latest-windows.json'),sha256:manifest.archive.sha256};
  } finally {fs.rmSync(stage,{recursive:true,force:true});}
}
if(process.argv[1]&&path.resolve(process.argv[1])===fileURLToPath(import.meta.url)) {
  const args=process.argv.slice(2),option=name=>args[args.indexOf(name)+1];
  try {console.log(JSON.stringify(packWindows(path.resolve(path.dirname(fileURLToPath(import.meta.url)),'..'),path.resolve(option('--exe')),path.resolve(option('--out')),option('--version'))));}
  catch(error){console.error(error.message);process.exitCode=1;}
}
