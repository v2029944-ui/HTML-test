'use strict';
const fs=require('node:fs'),path=require('node:path');
const {buildUnified,referenceStyles,desktopScripts}=require('./unified-build.cjs');
const styles=['sql-row-scroll','unified','app-status',...referenceStyles];
function prepareHtml(source){return buildUnified(source).html;}
function prepare(options={}){
 const base=options.base||path.resolve(__dirname,'..'),output=options.output||path.join(__dirname,'web');
 const source=fs.readFileSync(path.join(base,'index.html'),'utf8'),unified=buildUnified(source);
 // This is a generated distribution directory. Remove retired application routes
 // and controllers so a previous build cannot leave a second interface reachable.
 fs.mkdirSync(output,{recursive:true});
 const assets=new Map([['index.html',unified.html],['tauri-unified-original.js',unified.script],...unified.fonts]);
 for(const name of desktopScripts){
  if(name!=='unified-original')assets.set('tauri-'+name+'.js',fs.readFileSync(path.join(__dirname,name+'.js')));
 }
 for(const name of styles){
  const css=fs.readFileSync(path.join(__dirname,name+'.css'));
  assets.set('tauri-'+name+'.css',name==='reference-shell'
   ?Buffer.concat([css,fs.readFileSync(path.join(__dirname,'reference-shell-controls.css'))])
   :css);
 }
 // These are loaded after the native folder controls have been created.
 for(const name of ['native-folder-auto-import','native-folder-status'])assets.set(name+'.js',fs.readFileSync(path.join(__dirname,name+'.js')));
 const retired=/^(?:startup\.html|native-workspace\.html|tauri-(?:native-[\w-]+|startup(?:-preference)?|folder-importer|appearance)\.js|tauri-(?:classic|native-skin)\.css)$/;
 for(const entry of fs.readdirSync(output,{withFileTypes:true}))if(entry.isFile()&&retired.test(entry.name)&&!assets.has(entry.name))fs.unlinkSync(path.join(output,entry.name));
 for(const [name,contents]of assets){
  const destination=path.join(output,name);
  fs.mkdirSync(path.dirname(destination),{recursive:true});
  fs.writeFileSync(destination,contents);
 }
 const designAssets=path.join(__dirname,'assets','figma');
 const designOutput=path.join(output,'assets','figma');
 fs.mkdirSync(designOutput,{recursive:true});
 for(const asset of fs.readdirSync(designAssets,{withFileTypes:true})){
  if(asset.isFile())fs.copyFileSync(path.join(designAssets,asset.name),path.join(designOutput,asset.name));
 }
 return {sourceBytes:Buffer.byteLength(source,'utf8'),target:output};
}
if(require.main===module){const result=prepare();process.stdout.write('Prepared canonical SQLite interface ('+result.sourceBytes+' bytes)\n');}
module.exports={prepareHtml,prepare};
