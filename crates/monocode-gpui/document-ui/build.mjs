import {build} from 'esbuild';
import {readFile,mkdir,writeFile,readdir} from 'node:fs/promises';
import path from 'node:path';
await mkdir('../src/file_editor/document-assets',{recursive:true});
const pdfAssets={};const pdfNotices=[];
for(const directory of ['cmaps','standard_fonts','wasm']){
 for(const name of await readdir(`node_modules/pdfjs-dist/${directory}`)){
  const bytes=await readFile(`node_modules/pdfjs-dist/${directory}/${name}`);
  if(/^LICENSE|^NOTICE/i.test(name))pdfNotices.push(`=== PDF ${directory}/${name} ===\n${bytes.toString('utf8')}`);
  else if(/\.(bcmap|ttf|pfb|woff|woff2|wasm)$/.test(name)&&!name.startsWith('quickjs'))pdfAssets[`${directory}/${name}`]=bytes.toString('base64');
 }
}
const result=await build({entryPoints:['app.mjs'],bundle:true,format:'iife',target:['safari17'],minify:true,outfile:'../src/file_editor/document-assets/app.js',define:{PDF_ASSETS:JSON.stringify(pdfAssets),PDF_WORKER:JSON.stringify(await readFile('node_modules/pdfjs-dist/legacy/build/pdf.worker.mjs','utf8'))},legalComments:'eof',metafile:true});
await writeFile('../src/file_editor/document-assets/style.css',await readFile('style.css'));
const packages=new Set(['node_modules/pdfjs-dist']);
for(const input of Object.keys(result.metafile.inputs)){
  let at=path.dirname(input);
  while(at!=='.'){
    try{await readFile(path.join(at,'package.json'));packages.add(at);break;}catch{}
    at=path.dirname(at);
  }
}
const notices=[];
for(const directory of [...packages].sort()){
  const pkg=JSON.parse(await readFile(path.join(directory,'package.json'),'utf8'));
  const files=(await readdir(directory)).filter(name=>/^(licen[cs]e|copying|notice)(\.|$)/i.test(name));
  if(!files.some(name=>/^(licen[cs]e|copying)(\.|$)/i.test(name)))throw Error(`Missing license text for bundled package ${pkg.name}`);
  notices.push(`=== ${pkg.name} ${pkg.version} (${pkg.license||'see license'}) ===\n`+(await Promise.all(files.map(async name=>`${name}\n${await readFile(path.join(directory,name),'utf8')}`))).join('\n'));
}
await writeFile('../src/file_editor/document-assets/LICENSES.txt',[...notices,...pdfNotices].join('\n\n'));
