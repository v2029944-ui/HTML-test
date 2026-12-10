'use strict';
const fs=require('node:fs'),path=require('node:path');
const {buildUnified,referenceStyles,desktopScripts}=require('./unified-build.cjs');
const {prunePresentation}=require('./desktop-presentation.cjs');
const styles=['sql-row-scroll','unified','app-status',...referenceStyles];
function prepareHtml(source){return buildUnified(source).html;}
function prepare(options={}){
 const distribution=path.join(__dirname,'web');
 const base=options.base||path.resolve(__dirname,'..'),output=options.output||distribution;
 const source=fs.readFileSync(path.join(base,'index.html'),'utf8'),unified=buildUnified(source);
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
 assets.set('tauri-unified-original.js',prunePresentation(assets,'tauri-unified-original.js'));
 const designAssets=path.join(__dirname,'assets','figma');
 for(const asset of fs.readdirSync(designAssets,{withFileTypes:true})){
  if(asset.isFile())assets.set('assets/figma/'+asset.name,fs.readFileSync(path.join(designAssets,asset.name)));
 }
 // Tauri packages the whole distribution directory. Rebuild that managed
 // directory from the current assets after all inputs have been read.
 const isDistribution=path.resolve(output)===distribution;
 if(isDistribution)fs.rmSync(output,{recursive:true,force:true});
 fs.mkdirSync(output,{recursive:true});
 if(!isDistribution){
  const retired=/^(?:startup\.html|native-workspace\.html|tauri-(?:native-[\w-]+|startup(?:-preference)?|folder-importer|appearance)\.js|tauri-(?:classic|native-skin)\.css)$/;
  for(const entry of fs.readdirSync(output,{withFileTypes:true}))if(entry.isFile()&&retired.test(entry.name)&&!assets.has(entry.name))fs.unlinkSync(path.join(output,entry.name));
 }
 for(const [name,contents]of assets){
  const destination=path.join(output,name);
  fs.mkdirSync(path.dirname(destination),{recursive:true});
  fs.writeFileSync(destination,contents);
 }
 return {sourceBytes:Buffer.byteLength(source,'utf8'),target:output};
}
if(require.main===module){const result=prepare();process.stdout.write('Prepared canonical SQLite interface ('+result.sourceBytes+' bytes)\n');}
module.exports={prepareHtml,prepare};
