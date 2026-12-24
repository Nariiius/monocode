import {Editor,Node,nodeInputRule} from '@tiptap/core';
import StarterKit from '@tiptap/starter-kit';
import {Markdown} from '@tiptap/markdown';
import {TableKit} from '@tiptap/extension-table';
import {Details,DetailsContent,DetailsSummary} from '@tiptap/extension-details';
import Image from '@tiptap/extension-image';
import * as pdfjs from 'pdfjs-dist/legacy/build/pdf.mjs';
import {parseTable,writeTable,cellSource,setCellSource,exactAnchor} from './model.mjs';

const initial=JSON.parse(document.getElementById('document-data').textContent);
const app=document.getElementById('app');
const newId=()=>Array.from(crypto.getRandomValues(new Uint32Array(4)),n=>n.toString(16).padStart(8,'0')).join('');
let state=initial.state||{},source=initial.text||'',serialize=()=>source,editor;
const WikiLinks=Node.create({name:'wikiLink',inline:true,group:'inline',atom:true,
 addAttributes(){return{target:{default:''}};},
 parseHTML(){return[{tag:'span[data-wiki]',getAttrs:element=>({target:element.dataset.wiki})}];},
 renderHTML({node}){return['span',{'data-wiki':node.attrs.target,class:'wiki-link'},'[['+node.attrs.target+']]'];},
 markdownTokenizer:{name:'wikiLink',level:'inline',start:src=>src.indexOf('[['),tokenize(src){const m=/^\[\[([^\]\n]+)\]\]/.exec(src);if(m)return{type:'wikiLink',raw:m[0],target:m[1]};}},
 parseMarkdown:token=>({type:'wikiLink',attrs:{target:token.target}}),
 renderMarkdown:node=>'[['+node.attrs.target+']]',
 addInputRules(){return[nodeInputRule({find:/\[\[([^\]\n]+)\]\]$/,type:this.type,getAttributes:m=>({target:m[1]})})];}
});
const LocalImage=Image.extend({addNodeView(){return({node})=>{const dom=document.createElement('img');dom.src=initial.assets?.[node.attrs.src]||node.attrs.src;dom.alt=node.attrs.alt||'';return{dom};};}});
// Keep HTML details as one Markdown block: Marked's normal HTML token stops at
// blank lines, which otherwise detaches nested content from its parent toggle.
const MarkdownDetails=Details.extend({
 addAttributes(){return{open:{default:false,parseHTML:e=>e.hasAttribute('open'),renderHTML:({open})=>open?{open:''}:{}}};},
 addNodeView(){
  const parent=this.parent?.();
  if(!parent)return;
  return props=>{
   let lastOpen=props.node.attrs.open;
   const view=parent(props);
   const update=view.update;
   if(update){
    view.update=updatedNode=>{
     if(updatedNode.type!==props.node.type)return false;
     if(updatedNode.attrs.open===lastOpen)return true;
     lastOpen=updatedNode.attrs.open;
     return update(updatedNode);
    };
   }
   return view;
  };
 },
 markdownTokenizer:{name:'details',level:'block',start:src=>src.search(/<details(?:\s|>)/i),tokenize(src,_tokens,lexer){
  const opening=/^<details(?:\s[^>]*)?>/i.exec(src);if(!opening)return;
  let depth=0,end=0;
  for(const match of src.matchAll(/<\/?details\b[^>]*>/gi)){depth+=/^<\//.test(match[0])?-1:1;if(depth===0){end=match.index+match[0].length;break;}}
  if(!end)return;
  const inner=src.slice(opening[0].length,end).replace(/<\/details>$/i,'');
  const summary=/^\s*<summary\b[^>]*>([\s\S]*?)<\/summary>/i.exec(inner);
  return{type:'details',raw:src.slice(0,end),open:/\bopen(?:\s|=|>)/i.test(opening[0]),summary:lexer.inlineTokens(summary?.[1]||'Details'),children:lexer.blockTokens(summary?inner.slice(summary[0].length):inner)};
 }},
 parseMarkdown:(token,h)=>h.createNode('details',{open:token.open},[h.createNode('detailsSummary',{},h.parseInline(token.summary)),h.createNode('detailsContent',{},h.parseChildren(token.children).length?h.parseChildren(token.children):[h.createNode('paragraph')])]),
 renderMarkdown:(node,h)=>`<details${node.attrs?.open?' open':''}>\n<summary>${h.renderChildren(node.content?.[0]?.content||[])}</summary>\n\n${h.renderChildren(node.content?.[1]?.content||[])}\n\n</details>`,
});
const send=(type,props={})=>window.webkit?.messageHandlers.document.postMessage(JSON.stringify({type,...props}));
const el=(tag,props={},...children)=>{const e=document.createElement(tag);for(const[k,v]of Object.entries(props)){if(k.startsWith('on'))e.addEventListener(k.slice(2),v);else if(k==='text')e.textContent=v;else if(k==='class')e.className=v;else if(k==='value')e.value=v;else if(k==='checked')e.checked=v;else e.setAttribute(k,v);}e.append(...children.filter(x=>x!=null));return e;};
const button=(text,fn,{disabled=false}={})=>{const b=el('button',{text,onclick:fn,type:'button'});b.disabled=disabled;return b;};
function ask(text,value){return new Promise(resolve=>{const overlay=el('div',{class:'modal-overlay'}),dialog=el('form',{class:'modal',role:'dialog','aria-modal':'true','aria-label':text}),input=value===undefined?null:el('input',{value,'aria-label':text});const close=v=>{overlay.remove();resolve(v);};dialog.append(el('p',{text}));if(input)dialog.append(input);dialog.append(button('Cancel',()=>close(null)),el('button',{text:'Continue',type:'submit'}));dialog.onsubmit=e=>{e.preventDefault();close(input?input.value:true);};overlay.onkeydown=e=>{if(e.key==='Escape')close(null);};overlay.append(dialog);document.body.append(overlay);(input||dialog.querySelector('button')).focus();});}
const bar=()=>{const b=el('div',{class:'toolbar'});app.append(b);return b;};
const status=el('div',{class:'status',role:'status'});
function message(s,error=false){status.textContent=s;status.classList.toggle('error',error);if(!status.isConnected)app.append(status);}
let preferenceTimer;
function preferences(){clearTimeout(preferenceTimer);preferenceTimer=setTimeout(()=>send('state',{state}),200);}
function changed(candidate){try{const next=candidate===undefined?serialize():candidate;if(new TextEncoder().encode(next).length>2*1024*1024||new TextEncoder().encode(JSON.stringify({type:'changed',text:next})).length>4*1024*1024){start();message('Edit exceeds the document limit. The previous draft is retained.',true);return false;}source=next;send('changed',{text:source});return true;}catch(e){message(e.message,true);return false;}}
function save(){if(document.activeElement?.isContentEditable&&document.activeElement?.closest('td,th'))document.activeElement.blur();send('save',{text:source});}
function reset(){app.replaceChildren();}
window.monocode={receive(value){
 if(value.type==='save')save();
 else if(value.type==='theme'){for(const [key,color]of Object.entries(value.colors))document.documentElement.style.setProperty(key,color);document.documentElement.style.colorScheme=value.scheme;}
 else if(value.type==='message')message(value.message,value.error);
 else if(value.type==='kernel')kernelMessage(value.value);
 else if(value.type==='comparison')comparison(value);
 else if(value.type==='published'){state.published=value.url;preferences();message('Published: '+value.url);}
 else if(value.type==='asset') {if(value.data){editor?.chain().focus().setImage({src:value.data}).run();}}
 else if(value.type==='image-comparison')imageComparison(value);
 else if(value.type==='html'){document.querySelector('iframe').srcdoc=value.html;state.assetRoot=value.root;preferences();}
}};
window.addEventListener('keydown',e=>{if((e.metaKey||e.ctrlKey)&&e.key==='s'){e.preventDefault();save();}});
window.addEventListener('pagehide',()=>send('state',{state}));

function common(b){
 const binary=['pdf','audio','image'].includes(initial.kind);
 const saveButton=button('Save',save);saveButton.disabled=!!initial.readonly||binary;b.append(saveButton);
 const menu=el('details',{},el('summary',{text:'More'}));
 const items=el('div',{class:'popup'});
 const publish=button('Publish artifact…',async()=>{if(await ask('Publish this file as a public GitHub Gist? Anyone with the link can read it.'))send('publish',{text:source});});publish.disabled=binary;if(binary)publish.title='Public Gist publishing supports text artifacts';
 items.append(button('Copy file to clipboard',()=>send('copy-file')),button('Compare Git refs…',()=>refs()),publish,button('Revoke published artifact',async()=>{if(state.published&&await ask('Delete the published Gist?'))send('revoke',{url:state.published});}),button('Open in Neovim',()=>send('neovim')));
 menu.append(items);b.append(menu);
}
async function refs(){
 const from=await ask('Compare from Git ref','HEAD~1');if(from===null)return;
 const to=await ask('Compare to Git ref','HEAD');if(to===null)return;
 send('compare',{from,to});message('Loading comparison…');
}
function comparison(v){
 reset();const b=bar();b.append(button('Back',()=>start()),el('span',{text:v.from+' → '+v.to,class:'muted'}));
 let wrap=!!state.diffWrap,ignore=!!state.ignoreWhitespace,fold=state.foldUnchanged!==false;
 b.append(button('Wrap',()=>{state.diffWrap=!wrap;preferences();comparison(v);}),button('Whitespace',()=>{state.ignoreWhitespace=!ignore;preferences();comparison(v);}),button('Fold unchanged',()=>{state.foldUnchanged=!fold;preferences();comparison(v);}));
 const view=el('div',{class:'split'}),left=el('div'),right=el('div');
 view.append(left,right);app.append(view);
 let old=0,now=0,skip=0;
 for(const line of (ignore?v.linesIgnoringWhitespace||v.lines:v.lines)){
  if(line.tag==='equal'&&fold&&++skip>4){if(skip===5){left.append(button('… show unchanged',()=>{state.foldUnchanged=false;preferences();comparison(v);}));right.append(el('div',{text:'…'}));}old++;now++;continue;}
  if(line.tag!=='equal')skip=0;
  const row=(n,cls,text=line.text)=>el('pre',{class:cls,style:wrap?'white-space:pre-wrap':''},el('span',{class:'gutter',text:n}),document.createTextNode(text));
  if(line.tag==='delete'){left.append(row(++old,'delete'));right.append(row('',''));}
  else if(line.tag==='insert'){left.append(row('',''));right.append(row(++now,'add'));}
  else{left.append(row(++old,''));right.append(row(++now,'',line.newText??line.text));}
 }
 left.onscroll=()=>{if(right.scrollTop!==left.scrollTop)right.scrollTop=left.scrollTop;};right.onscroll=()=>{if(left.scrollTop!==right.scrollTop)left.scrollTop=right.scrollTop;};
}
function merge(){
 const conflicts=initial.conflicts;reset();const b=bar();common(b);b.append(el('span',{text:'Resolve conflicts · changes remain unstaged',class:'muted'}));
 const body=el('div',{class:'scroll'});app.append(body);
 const refresh=()=>{body.replaceChildren();for(const [i,c]of conflicts.entries()){if(c.resolved)continue;const card=el('section',{class:'card'}),actions=el('div',{class:'toolbar'});
  const choose=text=>{const next=source.slice(0,c.start)+text+source.slice(c.end);if(!changed(next))return;const delta=text.length-(c.end-c.start);for(const other of conflicts)if(other.start>c.start){other.start+=delta;other.end+=delta;}c.resolved=true;refresh();};
  const custom=el('textarea',{value:c.ours,'aria-label':'Custom conflict result'});
  actions.append(el('strong',{text:'Conflict '+(i+1)}),button('Use current',()=>choose(c.ours)),button('Use incoming',()=>choose(c.theirs)),button('Use both',()=>choose(c.ours+c.theirs)),button('Use custom',()=>choose(custom.value)));
  if(c.base!=null)actions.append(button('Use base',()=>choose(c.base)));
  const cols=el('div',{class:'columns'});for(const [label,text]of [[c.ours_label||'Current',c.ours],['Base',c.base],[c.theirs_label||'Incoming',c.theirs]])if(text!=null)cols.append(el('section',{},el('h4',{text:label}),el('pre',{text})));
  card.append(actions,cols,el('details',{},el('summary',{text:'Custom result'}),custom));body.append(card);
 }if(conflicts.every(c=>c.resolved))body.append(el('div',{class:'status',text:'All conflicts resolved. Review Source and save when ready.'}));};refresh();
}
function table() {
  let delimiter = state.delimiter || (initial.kind === 'tsv' ? '\t' : ',');
  let table = parseTable(source, delimiter), filter = '', page = 0;
  let sortCol = -1, descending = false, selected, focus, visible = [], observers = [], columnPage=0;
  const readonly = initial.readonly;
  serialize = () => writeTable(table);
  reset(); const b = bar(); if (!readonly) common(b);
  const d = el('select', {'aria-label':'Delimiter', onchange:async()=>{
    const previous=delimiter, next=d.value;
    if (source!==initial.text && !await ask('Reparse the current edits with a different delimiter?')) {d.value=previous;return;}
    try { const parsed=parseTable(source,next); delimiter=next; table=parsed; page=0; selected=focus=null; state.delimiter=next; preferences(); render(); }
    catch(e) {d.value=previous;message(e.message,true);}
  }});
  for (const [value,label] of [[',','Comma'],['\t','Tab'],[';','Semicolon'],['|','Pipe']]) d.append(el('option',{value,text:label}));
  d.value=delimiter; b.append(d);
  const search=el('input',{type:'search',placeholder:'Filter rows',oninput:()=>{filter=search.value.toLowerCase();page=0;render();}}); b.append(search);
  const prev=button('‹',()=>{page=Math.max(0,page-1);render();});
  const next=button('›',()=>{page++;render();}),counter=el('span',{class:'muted'}); b.append(prev,counter,next);
  if(readonly) b.append(el('span',{class:'muted',text:'Large table · read only'}));
  else b.append(
    button('Add row',()=>{table.rows.push(Array(Math.max(1,table.rows[0]?.length||1)).fill(''));changed();render();}),
    button('Add column',()=>{if(!table.rows.length)table.rows.push([]);for(const row of table.rows)row.push('');changed();render();}),
    button('Delete rows',async()=>{const selectedRows=range();if(!selectedRows.length)return;if(await ask(`Delete ${selectedRows.length} selected rows?`)){const remove=new Set(selectedRows.map(v=>v.r));table.rows=table.rows.filter(row=>!remove.has(row));selected=focus=null;changed();render();}}),
    button('Sort file',async()=>{if(sortCol<0)return;if(await ask('Save the displayed sort order to the file?')){const header=table.rows.shift();table.rows.sort((a,b)=>cmp(a[sortCol],b[sortCol])*(descending?-1:1));if(header)table.rows.unshift(header);selected=focus=null;changed();render();}})
  );
  const columnLabel=el('span',{class:'muted'});b.append(button('Columns ‹',()=>{columnPage=Math.max(0,columnPage-1);render();}),columnLabel,button('Columns ›',()=>{columnPage++;render();}));
  const wrap=el('div',{class:'table-wrap'}); app.append(wrap);
  const cmp=(a,b)=>String(a??'').localeCompare(String(b??''),undefined,{numeric:true});
  const columnCount=()=>table.rows.reduce((n,r)=>Math.max(n,r.length),1);
  const displayCell=value=>{const text=String(value??'');return text.length>4096?text.slice(0,4096)+'…':text;};
  function largeCell(row,col,value=row[col]||'') {
    const overlay=el('div',{class:'modal-overlay'}),dialog=el('form',{class:'modal',role:'dialog','aria-modal':'true','aria-label':'Edit large table cell'});
    const input=el('textarea',{value,wrap:'off','aria-label':'Large cell contents',style:'white-space:pre;overflow:auto;max-height:50vh'});
    dialog.append(el('p',{text:'Edit cell · long values use this editor to keep the table responsive.'}),input,button('Cancel',()=>overlay.remove()),el('button',{type:'submit',text:'Apply'}));
    dialog.onsubmit=event=>{event.preventDefault();while(row.length<=col)row.push('');row[col]=input.value;overlay.remove();changed();render();};
    overlay.append(dialog);document.body.append(overlay);input.focus();
  }
  function beforeCellInput(event,row,col,cell) {
    const inserted=event.dataTransfer?.getData('text/plain')??event.data??'';
    if(inserted.length>2*1024*1024){event.preventDefault();message('Edit exceeds the document limit. The previous draft is retained.',true);return;}
    if((cell.textContent.length+inserted.length)>4096){event.preventDefault();let value=cell.textContent;const selection=window.getSelection();try{const prefix=document.createRange();prefix.selectNodeContents(cell);prefix.setEnd(selection.getRangeAt(0).startContainer,selection.getRangeAt(0).startOffset);const from=prefix.toString().length;const length=selection.toString().length;value=value.slice(0,from)+inserted+value.slice(from+length);}catch{value+=inserted;}largeCell(row,col,value);}
  }
  function editCell(cell,row,col) {
    if(readonly)return;
    if((row[col]||'').length>4096){largeCell(row,col);return;}
    cell.textContent=row[col]||'';
    cell.contentEditable='plaintext-only';cell.focus();
    const selection=window.getSelection(),range=document.createRange();range.selectNodeContents(cell);selection.removeAllRanges();selection.addRange(range);
  }
  function commit(cell,row,col) {
    if(!cell.isContentEditable)return;
    cell.contentEditable='false';const value=cell.innerText.replace(/\r\n/g,'\n');
    if(value===(row[col]||''))return;
    while(row.length<=col)row.push('');row[col]=value;changed();
  }
  function render() {
    for(const o of observers)o.disconnect();observers=[];wrap.replaceChildren();
    visible=table.rows.map((r,i)=>({r,i})).slice(1).filter(({r})=>!filter||r.some(c=>c.toLowerCase().includes(filter)));
    if(sortCol>=0)visible.sort((a,b)=>cmp(a.r[sortCol],b.r[sortCol])*(descending?-1:1));
    page=Math.max(0,Math.min(page,Math.ceil(visible.length/100)-1));
    counter.textContent=`${page+1} / ${Math.max(1,Math.ceil(visible.length/100))} · ${table.rows.length} rows`;
    prev.disabled=page===0;next.disabled=(page+1)*100>=visible.length;
    const grid=el('table',{role:'grid'}),head=el('tr',{},el('th',{class:'rownum',text:'#'}));
    const cols=columnCount();columnPage=Math.max(0,Math.min(columnPage,Math.ceil(cols/50)-1));const fromCol=columnPage*50,toCol=Math.min(cols,fromCol+50);columnLabel.textContent=`${fromCol+1}–${toCol} / ${cols} columns`;state.widths??={};
    for(let c=fromCol;c<toCol;c++) {
      const title=el('span',{text:displayCell(table.rows[0]?.[c]),tabindex:'0','aria-label':`Column ${c+1} heading`,ondblclick:()=>editCell(title,table.rows[0],c),onbeforeinput:event=>beforeCellInput(event,table.rows[0],c,title),onblur:()=>{if(table.rows[0])commit(title,table.rows[0],c);}});
      const sort=button(sortCol===c?(descending?'↓':'↑'):'↕',()=>{descending=sortCol===c?!descending:false;sortCol=c;render();});sort.setAttribute('aria-label',`Sort column ${c+1}`);
      const th=el('th',{style:`width:${state.widths[c]||140}px`},title,sort);
      const observer=new ResizeObserver(()=>{const width=Math.round(th.getBoundingClientRect().width);if(width>0&&state.widths[c]!==width){state.widths[c]=width;preferences();}});observer.observe(th);observers.push(observer);head.append(th);
    }
    grid.append(head);
    for(const {r,i} of visible.slice(page*100,(page+1)*100)) {
      const row=el('tr',{},el('td',{class:'rownum',text:i+1}));
      for(let c=fromCol;c<toCol;c++) {
        const cell=el('td',{text:displayCell(r[c]),tabindex:'0','data-row':i,'data-col':c,role:'gridcell',
          onmousedown:e=>{if(e.shiftKey&&selected){focus=[i,c];}else{selected=focus=[i,c];}paintSelection();},
          onmouseenter:e=>{if(e.buttons===1&&selected&&!document.activeElement?.isContentEditable){focus=[i,c];paintSelection();}},
          ondblclick:()=>editCell(cell,r,c),onbeforeinput:event=>beforeCellInput(event,r,c,cell),onblur:()=>commit(cell,r,c),
          onkeydown:e=>{
            if(e.key==='Enter'){e.preventDefault();if(cell.isContentEditable){commit(cell,r,c);cell.focus();}else editCell(cell,r,c);}
            if(e.key==='Escape'){cell.textContent=r[c]||'';cell.contentEditable='false';}
            if(!cell.isContentEditable&&['ArrowUp','ArrowDown','ArrowLeft','ArrowRight','Tab'].includes(e.key)) {
              e.preventDefault();const at=visible.findIndex(v=>v.i===i);const nextRow=Math.max(0,Math.min(visible.length-1,at+(e.key==='ArrowUp'?-1:e.key==='ArrowDown'?1:0)));
              const nextCol=Math.max(0,Math.min(cols-1,c+(e.key==='ArrowLeft'?-1:e.key==='ArrowRight'||e.key==='Tab'?1:0)));
              if(visible[nextRow]){focus=[visible[nextRow].i,nextCol];if(!e.shiftKey)selected=focus;if(nextCol<fromCol||nextCol>=toCol){columnPage=Math.floor(nextCol/50);render();}paintSelection();wrap.querySelector(`[data-row="${focus[0]}"][data-col="${focus[1]}"]`)?.focus();}
            }
          }});
        row.append(cell);
      }
      grid.append(row);
    }
    wrap.append(grid);paintSelection();
  }
  function range(){if(!selected||!focus)return[];const a=visible.findIndex(v=>v.i===selected[0]),z=visible.findIndex(v=>v.i===focus[0]);if(a<0||z<0)return[];return visible.slice(Math.min(a,z),Math.max(a,z)+1);}
  function paintSelection(){const ids=new Set(range().map(v=>v.i));for(const e of wrap.querySelectorAll('td[data-row]'))e.classList.toggle('selected',ids.has(+e.dataset.row)&&+e.dataset.col>=Math.min(selected?.[1]??0,focus?.[1]??0)&&+e.dataset.col<=Math.max(selected?.[1]??0,focus?.[1]??0));}
  wrap.addEventListener('copy',e=>{
    if(document.activeElement?.isContentEditable||!selected)return;e.preventDefault();
    const from=Math.min(selected[1],focus[1]),to=Math.max(selected[1],focus[1]);
    const rows=range().map(({r})=>Array.from({length:to-from+1},(_,c)=>r[c+from]||''));
    e.clipboardData.setData('text/plain',writeTable({rows,delimiter:'\t',ending:'\n'}));
  });
  wrap.addEventListener('paste',e=>{
    if(readonly||document.activeElement?.isContentEditable||!selected)return;e.preventDefault();
    try {const values=parseTable(e.clipboardData.getData('text/plain'),'\t').rows;const start=visible.findIndex(v=>v.i===selected[0]);if(start<0)return;
      const width=values.reduce((n,row)=>Math.max(n,row.length),0);if(width>1000||values.length>10000)throw Error('Paste up to 10,000 rows and 1,000 columns at a time');
      for(let y=0;y<values.length&&start+y<visible.length;y++){const row=visible[start+y].r;for(let x=0;x<values[y].length;x++){while(row.length<=selected[1]+x)row.push('');row[selected[1]+x]=values[y][x];}}
      changed();render();
    }catch(e){message(e.message,true);}
  });
  render();
}

let nb,nbCells=new Map(),kernelStatus;
function notebook(){
 nb=JSON.parse(source);serialize=()=>JSON.stringify(nb,null,/\n( +)"/.exec(initial.text)?.[1]?.length||1)+(initial.text.endsWith('\n')?'\n':'');reset();const b=bar();common(b);
 const trust=el('input',{type:'checkbox',id:'trust'}),python=el('input',{placeholder:'Python executable',value:state.python||initial.python||'python3','aria-label':'Python executable'}),kernel=el('input',{placeholder:'Kernel name',value:state.kernel||nb.metadata?.kernelspec?.name||'python3','aria-label':'Jupyter kernel'});
 b.append(el('label',{},trust,document.createTextNode('Trust execution')),python,kernel);kernelStatus=el('span',{class:'muted',text:'Stopped'});b.append(kernelStatus);
 const command=(cmd,props={})=>{if(cmd==='execute'&&!trust.checked){message('Enable Trust execution to run notebook code.',true);return;}state.python=python.value;state.kernel=kernel.value;preferences();send('kernel',{command:cmd,python:python.value,kernel:kernel.value,...props});};
 b.append(button('Run all',async()=>{if(await ask('Execute all code cells in order in the selected local kernel?'))for(const c of nb.cells)if(c.cell_type==='code')command('execute',{id:id(c),code:cellSource(c)});}),button('Interrupt',()=>command('interrupt')),button('Restart',()=>command('restart')),button('Setup',()=>message('Use an existing Python environment with jupyter_client and ipykernel. In that environment run: python -m pip install jupyter_client ipykernel\nThen register it: python -m ipykernel install --user --name <name>. Select its Python executable and kernel name above.')));
 const body=el('div',{class:'scroll'});app.append(body);nbCells=new Map();const ids=new WeakMap();function id(c){if(!ids.has(c))ids.set(c,newId());return ids.get(c);}
 let page=0;const pageSize=20;
 const render=()=>{body.replaceChildren();for(const c of nb.cells){const ident=id(c),prior=nbCells.get(ident);nbCells.set(ident,{cell:c,output:null,tools:null,clearPending:prior?.clearPending});}for(const [ident,item] of nbCells)if(!nb.cells.includes(item.cell))nbCells.delete(ident);page=Math.max(0,Math.min(page,Math.ceil(nb.cells.length/pageSize)-1));const nav=el('div',{class:'toolbar'});nav.append(button('Previous cells',()=>{page--;render();},{disabled:page===0}),el('span',{class:'muted',text:`Cells ${nb.cells.length?page*pageSize+1:0}–${Math.min(nb.cells.length,(page+1)*pageSize)} of ${nb.cells.length}`}),button('Next cells',()=>{page++;render();},{disabled:(page+1)*pageSize>=nb.cells.length}));body.append(nav);nb.cells.slice(page*pageSize,(page+1)*pageSize).forEach((c,offset)=>{const i=page*pageSize+offset;const ident=id(c),card=el('section',{class:'card'}),tools=el('div',{class:'toolbar'}),type=el('select',{'aria-label':'Cell type',onchange:()=>{c.cell_type=type.value;if(c.cell_type==='code'){c.outputs??=[];c.execution_count??=null;}else{delete c.outputs;delete c.execution_count;}changed();render();}});for(const t of ['code','markdown','raw'])type.append(el('option',{text:t,value:t}));type.value=c.cell_type;
 tools.append(el('span',{class:'muted',text:`${i+1} · ${c.execution_count??''}`}),type);if(c.cell_type==='code')tools.append(button('Run',()=>command('execute',{id:ident,code:cellSource(c)})));
 tools.append(button('↑',()=>{if(i>0){[nb.cells[i-1],nb.cells[i]]=[c,nb.cells[i-1]];changed();render();}}),button('↓',()=>{if(i<nb.cells.length-1){[nb.cells[i+1],nb.cells[i]]=[c,nb.cells[i+1]];changed();render();}}),button('Delete',async()=>{if(await ask('Delete this cell?')){nb.cells.splice(i,1);changed();render();}}));
 const input=el('textarea',{value:cellSource(c),'aria-label':`Cell ${i+1}`,oninput:()=>{setCellSource(c,input.value);changed();}}),output=el('div',{class:'output'});renderOutputs(output,c.outputs||[]);card.append(tools,input,output);body.append(card);nbCells.set(ident,{cell:c,output,tools,clearPending:nbCells.get(ident)?.clearPending});});body.append(button('Add cell',()=>{nb.cells.push({cell_type:'code',metadata:{},source:[],outputs:[],execution_count:null,id:newId()});changed();page=Math.floor((nb.cells.length-1)/pageSize);render();}));if(initial.readonly){for(const control of body.querySelectorAll('.card > .toolbar button,.card > .toolbar select'))control.disabled=true;body.lastElementChild.disabled=true;for(const input of body.querySelectorAll('textarea'))input.readOnly=true;}};render();if(initial.readonly){for(const control of b.querySelectorAll('input,button'))control.disabled=true;message('This notebook exceeds the 2 MB editing limit and is read only.');}
}
function renderOutputs(target,outputs,limit=10){if(!target)return;target.replaceChildren();for(const o of outputs.slice(0,limit)){if(o.output_type==='stream')target.append(el('pre',{text:Array.isArray(o.text)?o.text.join(''):o.text}));else if(o.output_type==='error')target.append(el('pre',{class:'error',text:(o.traceback||[o.ename+': '+o.evalue]).join('\n').replace(/\x1b\[[0-9;]*m/g,'')}));else if(o.data){if(o.data['image/png'])target.append(el('img',{src:'data:image/png;base64,'+(Array.isArray(o.data['image/png'])?o.data['image/png'].join(''):o.data['image/png'])}));else if(o.data['text/html']){const html=Array.isArray(o.data['text/html'])?o.data['text/html'].join(''):o.data['text/html'];const show=button('Show HTML output',()=>{if(document.querySelectorAll('.output iframe').length>=16){message('Close another HTML output before opening more.',true);return;}const frame=el('iframe',{sandbox:'',style:'display:block;width:100%;height:200px',srcdoc:'<meta http-equiv="Content-Security-Policy" content="default-src \'none\'; style-src \'unsafe-inline\'; img-src data:">'+html});show.replaceWith(el('div',{},button('Close HTML output',()=>renderOutputs(target,outputs,limit)),frame));});target.append(show);}else target.append(el('pre',{text:Array.isArray(o.data['text/plain'])?o.data['text/plain'].join(''):o.data['text/plain']||JSON.stringify(o.data)}));}}if(outputs.length>limit)target.append(button(`Show ${Math.min(10,outputs.length-limit)} more outputs`,()=>renderOutputs(target,outputs,limit+10)));}
function kernelMessage(v){
 if(!kernelStatus)return;
 if(v.type==='error'){kernelStatus.textContent='Error';message(v.error,true);return;}
 if(v.type==='ready'){kernelStatus.textContent='Ready · '+v.kernel;return;}
 if(v.type==='stopped'){kernelStatus.textContent='Stopped';return;}
 if(v.type==='environments'){message('Available kernels: '+v.kernels.join(', '));return;}
 const item=nbCells.get(String(v.id));if(!item)return;
 if(v.type==='running'){kernelStatus.textContent='Running cell';item.cell.outputs=[];renderOutputs(item.output,[]);changed();}
 else if(v.type==='finished'){kernelStatus.textContent='Ready';changed();}
 else if(v.type==='output'){
  const c=v.content;
  if(v.kind==='execute_input'){item.cell.execution_count=c.execution_count;if(item.tools)item.tools.firstChild.textContent=`${nb.cells.indexOf(item.cell)+1} · ${c.execution_count}`;}
  else if(v.kind==='clear_output'){if(c.wait)item.clearPending=true;else item.cell.outputs=[];}
  else if(['stream','display_data','execute_result','error'].includes(v.kind)){
   if(item.clearPending){item.cell.outputs=[];item.clearPending=false;}
   const output=v.kind==='stream'?{output_type:'stream',name:c.name,text:c.text}:v.kind==='error'?{output_type:'error',ename:c.ename,evalue:c.evalue,traceback:c.traceback}:{output_type:v.kind,data:c.data,metadata:c.metadata||{},...(v.kind==='execute_result'?{execution_count:c.execution_count}:{})};
   item.cell.outputs.push(output);
  }
  renderOutputs(item.output,item.cell.outputs);changed();
 }
}

function markdown(){
 reset();const b=bar();common(b);let front='',body=source;const m=/^(---\r?\n[\s\S]*?\r?\n---\r?\n)/.exec(source);if(m){front=m[1];body=source.slice(front.length);}
 const frontView=el('details',{class:'frontmatter'},el('summary',{text:'Front matter'}));frontView.open=!!state.frontmatter;
 const frontInput=el('textarea',{value:front,'aria-label':'YAML front matter',oninput:()=>{front=frontInput.value;changed();}});frontView.append(frontInput);frontView.ontoggle=()=>{state.frontmatter=frontView.open;preferences();};
 const scroll=el('div',{class:'scroll'}),mount=el('div');scroll.append(frontView,mount);app.append(scroll);
 editor=new Editor({element:mount,extensions:[StarterKit.configure({trailingNode:false}),Markdown,WikiLinks,TableKit.configure({table:{resizable:false}}),MarkdownDetails.configure({persist:false}),DetailsSummary,DetailsContent,LocalImage.configure({allowBase64:true})],content:body,contentType:'markdown',editorProps:{attributes:{'aria-label':'Markdown document',spellcheck:'false',autocorrect:'off',autocapitalize:'off',autocomplete:'off'},handleKeyDown:(_,e)=>{if(e.key==='/'&&!e.metaKey&&!e.ctrlKey)setTimeout(()=>slash(),0);if(e.key==='[')setTimeout(()=>wiki(),0);return false;},handleDrop:(_,event)=>{const file=event.dataTransfer?.files?.[0];if(file?.type.startsWith('image/')){event.preventDefault();if(file.size>1024*1024){message('Image exceeds the 1 MB inline limit. Add it as a workspace file instead.',true);return true;}const reader=new FileReader();reader.onload=()=>editor.chain().focus().setImage({src:reader.result}).run();reader.readAsDataURL(file);return true;}return false;}},onUpdate({transaction}){if(transaction?.docChanged)changed();}});
 serialize=()=>front+editor.getMarkdown()+(initial.text.endsWith('\n')?'\n':'');
 const run=(name,attrs)=>editor.chain().focus()[name](attrs).run();
 for(const[label,fn]of [['B',()=>run('toggleBold')],['I',()=>run('toggleItalic')],['Heading',()=>run('toggleHeading',{level:2})],['List',()=>run('toggleBulletList')],['Code',()=>run('toggleCodeBlock')],['Table',()=>run('insertTable',{rows:3,cols:3,withHeaderRow:true})],['+ Row',()=>run('addRowAfter')],['− Row',()=>run('deleteRow')],['+ Column',()=>run('addColumnAfter')],['− Column',()=>run('deleteColumn')],['Toggle',()=>run('setDetails')]])b.append(button(label,fn));
 const find=el('input',{type:'search',placeholder:'Find rendered text','aria-label':'Find rendered text',onkeydown:e=>{if(e.key==='Enter')window.find(find.value,false,e.shiftKey);}});b.append(find);
 let outline;
 b.append(button('Outline',()=>{if(outline){outline.remove();outline=null;return;}outline=el('nav',{class:'outline','aria-label':'Heading outline'});for(const h of mount.querySelectorAll('h1,h2,h3,h4,h5,h6'))outline.append(button(h.textContent,()=>h.scrollIntoView({block:'start'})));app.append(outline);}),button('Annotate selection',async()=>{const quote=window.getSelection()?.toString();if(!quote)return;const comment=await ask('Review comment','');if(!comment)return;const anchor=exactAnchor(source,quote,comment);if(!anchor){message('This selection spans Markdown formatting or appears more than once. Select unique plain text or annotate from Source.',true);return;}state.annotations??=[];state.annotations.push(anchor);preferences();showAnnotations();}),button('Annotations',showAnnotations));
 function showAnnotations(){document.getElementById('annotation-panel')?.remove();const panel=el('aside',{id:'annotation-panel',class:'outline'},button('Close',()=>panel.remove()));for(const[a,anchor]of(state.annotations||[]).entries()){const text=new TextDecoder().decode(new TextEncoder().encode(source).slice(anchor.from,anchor.to));panel.append(el('section',{class:'card'},el('q',{text:anchor.quote}),el('p',{text:anchor.comment}),el('small',{class:'muted',text:text===anchor.quote?'Source anchor verified':'Source changed · re-anchor required'}),button('Reveal',()=>{find.value=anchor.quote;window.find(anchor.quote);}),button('Remove',()=>{state.annotations.splice(a,1);preferences();showAnnotations();})));}app.append(panel);}
 function popup(items){document.getElementById('insert-popup')?.remove();const p=el('div',{id:'insert-popup',class:'popup'});const pos=editor.view.coordsAtPos(editor.state.selection.from);p.style.left=Math.min(pos.left,innerWidth-300)+'px';p.style.top=Math.min(pos.bottom,innerHeight-300)+'px';for(const[label,fn]of items)p.append(button(label,()=>{p.remove();fn();}));p.append(button('Cancel',()=>p.remove()));app.append(p);}
 function slash(){const sel=editor.state.selection;if(editor.state.doc.textBetween(Math.max(0,sel.from-1),sel.from)!=='/')return;const execute=fn=>()=>{editor.chain().focus().deleteRange({from:sel.from-1,to:sel.from}).run();fn();};popup([['Heading',execute(()=>run('toggleHeading',{level:2}))],['Bullet list',execute(()=>run('toggleBulletList'))],['Code block',execute(()=>run('toggleCodeBlock'))],['Table',execute(()=>run('insertTable',{rows:3,cols:3,withHeaderRow:true}))],['Nested toggle',execute(()=>run('setDetails'))]]);}
 function wiki(){const sel=editor.state.selection;if(editor.state.doc.textBetween(Math.max(0,sel.from-2),sel.from)!=='[[')return;popup((initial.wiki||[]).slice(0,100).map(path=>[path,()=>editor.chain().focus().deleteRange({from:sel.from-2,to:sel.from}).insertContent({type:'wikiLink',attrs:{target:path.replace(/\.md$/,'')}}).run()]));}
 mount.addEventListener('click',e=>{const wiki=e.target.closest('[data-wiki]');if(wiki){send('open',{path:wiki.dataset.wiki+'.md'});return;}const a=e.target.closest('a');if(a){e.preventDefault();send('open',{path:a.getAttribute('href'),external:e.metaKey});}});
}

async function pdf(){
 reset();const b=bar();const viewer=el('div',{class:'viewer'});app.append(viewer);let zoom=Number.isFinite(state.zoom)?Math.max(.25,Math.min(8,state.zoom)):1,documentPdf,page=Number.isInteger(state.page)?state.page:1,renderSerial=0,activeRender,activeText;
 const worker=new Blob([PDF_WORKER],{type:'text/javascript'});pdfjs.GlobalWorkerOptions.workerSrc=URL.createObjectURL(worker);
 const data=Uint8Array.from(atob(initial.base64),c=>c.charCodeAt(0));
 class BundledPdfData{async fetch({kind,filename}){const directory={cMapUrl:'cmaps',standardFontDataUrl:'standard_fonts',wasmUrl:'wasm'}[kind];const bytes=PDF_ASSETS[`${directory}/${filename}`];if(!bytes)throw Error('Missing bundled PDF resource: '+filename);return Uint8Array.from(atob(bytes),c=>c.charCodeAt(0));}}
 documentPdf=await pdfjs.getDocument({data,isEvalSupported:false,useSystemFonts:true,disableFontFace:false,BinaryDataFactory:BundledPdfData,useWorkerFetch:false,cMapUrl:'bundled/cmaps/',standardFontDataUrl:'bundled/standard_fonts/',wasmUrl:'bundled/wasm/'}).promise;page=Math.max(1,Math.min(documentPdf.numPages,page));
 const pageField=el('input',{type:'number',min:1,max:documentPdf.numPages,value:page,'aria-label':'PDF page',onchange:()=>{page=Math.max(1,Math.min(documentPdf.numPages,Number.parseInt(pageField.value,10)||1));render();}}),label=el('span',{class:'muted'});
 b.append(button('‹',()=>{page=Math.max(1,page-1);render();}),pageField,label,button('›',()=>{page=Math.min(documentPdf.numPages,page+1);render();}),button('−',()=>setZoom(zoom/1.2)),button('+',()=>setZoom(zoom*1.2)),button('Fit',()=>{zoom=1;render();}));
 async function render(){
  const serial=++renderSerial;activeRender?.cancel();activeText?.cancel();viewer.replaceChildren();
  try{
   const p=await documentPdf.getPage(page);if(serial!==renderSerial)return;
   const natural=p.getViewport({scale:1}),scale=Math.max(.1,(viewer.clientWidth-32)/natural.width)*zoom,vp=p.getViewport({scale});
   const box=el('div',{class:'pdf-page',style:`width:${vp.width}px;height:${vp.height}px`}),canvas=el('canvas');
   // Preserve viewing scale while bounding the raster allocation at deep zoom.
   const ratio=Math.min(devicePixelRatio,Math.sqrt(16_000_000/(vp.width*vp.height)));
   canvas.width=Math.max(1,Math.round(vp.width*ratio));canvas.height=Math.max(1,Math.round(vp.height*ratio));box.append(canvas);viewer.append(box);
   activeRender=p.render({canvasContext:canvas.getContext('2d'),viewport:vp,transform:[ratio,0,0,ratio,0,0]});await activeRender.promise;if(serial!==renderSerial)return;
   const layer=el('div',{class:'selection-layer',style:`--scale-factor:${scale};--total-scale-factor:${scale}`});box.append(layer);
   const text=await p.getTextContent();if(serial!==renderSerial)return;
   activeText=new pdfjs.TextLayer({textContentSource:text,container:layer,viewport:vp});await activeText.render();if(serial!==renderSerial)return;
   pageField.value=page;label.textContent=`/ ${documentPdf.numPages} · ${Math.round(zoom*100)}%`;state.zoom=zoom;state.page=page;preferences();
  }catch(e){if(e.name!=='RenderingCancelledException'&&e.name!=='AbortException')message(e.message,true);}
 }

 function setZoom(z,x=viewer.clientWidth/2,y=viewer.clientHeight/2){const old=zoom,left=(viewer.scrollLeft+x)/old,top=(viewer.scrollTop+y)/old;zoom=Math.max(.25,Math.min(8,z));render().then(()=>{viewer.scrollLeft=left*zoom-x;viewer.scrollTop=top*zoom-y;});}
 viewer.addEventListener('wheel',e=>{if(e.ctrlKey||e.metaKey){e.preventDefault();const r=viewer.getBoundingClientRect();setZoom(zoom*Math.exp(-e.deltaY*.003),e.clientX-r.left,e.clientY-r.top);}},{passive:false});let scrollTimer;viewer.onscroll=()=>{clearTimeout(scrollTimer);scrollTimer=setTimeout(()=>{state.scroll=[viewer.scrollLeft,viewer.scrollTop];preferences();},200);};await render();if(state.scroll){viewer.scrollLeft=state.scroll[0];viewer.scrollTop=state.scroll[1];}
}
function safeSvg(markup){
 const parsed=new DOMParser().parseFromString(markup,'image/svg+xml');
 if(parsed.querySelector('parsererror')||parsed.documentElement.localName!=='svg')throw Error('The diagram did not produce a valid SVG');
 for(const node of parsed.querySelectorAll('script,foreignObject,iframe,object,embed,animate,animateTransform,animateMotion,set'))node.remove();
 for(const node of parsed.querySelectorAll('*'))for(const attr of [...node.attributes]){
  const name=attr.localName.toLowerCase();
  if(name.startsWith('on')||((name==='href'||name==='src')&&!attr.value.startsWith('#')))node.removeAttributeNode(attr);
 }
 return document.importNode(parsed.documentElement,true);
}
function graph(){reset();const b=bar();let zoom=state.zoom||1;const viewer=el('div',{class:'viewer'}),body=el('div',{class:'graph'});body.append(safeSvg(initial.svg));viewer.append(body);app.append(viewer);const apply=()=>{body.style.transform=`scale(${zoom})`;state.zoom=zoom;preferences();};b.append(button('−',()=>{zoom=Math.max(.1,zoom/1.2);apply();}),button('+',()=>{zoom=Math.min(8,zoom*1.2);apply();}),button('Fit',()=>{zoom=Math.min(viewer.clientWidth/(body.scrollWidth||1),viewer.clientHeight/(body.scrollHeight||1));apply();}));viewer.onwheel=e=>{if(e.ctrlKey||e.metaKey){e.preventDefault();zoom=Math.max(.1,Math.min(8,zoom*Math.exp(-e.deltaY*.003)));apply();}};let drag;viewer.onpointerdown=e=>{drag=[e.clientX,e.clientY,viewer.scrollLeft,viewer.scrollTop];viewer.setPointerCapture(e.pointerId);};viewer.onpointermove=e=>{if(drag){viewer.scrollLeft=drag[2]-(e.clientX-drag[0]);viewer.scrollTop=drag[3]-(e.clientY-drag[1]);}};viewer.onpointerup=()=>drag=null;apply();}
function html(){reset();const b=bar();b.append(el('span',{class:'muted',text:'Workspace preview · local assets only'}),button('Grant workspace folder…',()=>send('grant-folder')));const frame=el('iframe',{sandbox:'allow-scripts',srcdoc:initial.html,style:'border:0;width:100%;height:calc(100vh - 38px)'});app.append(frame);}
function audio(){reset();const b=bar();b.append(el('span',{class:'muted',text:initial.path}));const a=el('audio',{controls:'',src:`data:${initial.mime};base64,${initial.base64}`,style:'width:calc(100% - 32px);margin:16px'});app.append(a);a.playbackRate=state.rate||1;b.append(button('Speed',()=>{a.playbackRate=a.playbackRate>=2?.5:a.playbackRate+.25;state.rate=a.playbackRate;preferences();}));a.onloadedmetadata=()=>a.currentTime=Math.min(state.time||0,a.duration||0);a.ontimeupdate=()=>{state.time=a.currentTime;preferences();};}
function imageComparison(value){reset();const b=bar();let mode='side',mix=.5;const view=el('div',{class:'image-compare side'}),before=el('img',{src:value.before}),after=el('img',{src:value.after});view.append(before,after);app.append(view);const apply=()=>{view.className='image-compare '+(mode==='side'?'side':'');before.style.clipPath='';after.style.clipPath=mode==='swipe'?`inset(0 0 0 ${mix*100}%)`:'';after.style.opacity=mode==='onion'?mix:1;};for(const name of ['side','swipe','onion'])b.append(button(name,()=>{mode=name;apply();}));b.append(el('input',{type:'range',min:0,max:1,step:.01,value:mix,'aria-label':'Comparison position',oninput:e=>{mix=+e.target.value;apply();}}),button('Back',()=>start()));apply();}
function crop(){reset();const b=bar(),image=new window.Image(),wrap=el('div',{class:'crop'}),canvas=el('canvas'),box=el('div',{class:'crop-box'});wrap.append(canvas,box);app.append(wrap);let rect,origin;
 function paint(){const r=canvas.getBoundingClientRect(),sx=r.width/image.naturalWidth,sy=r.height/image.naturalHeight;box.style.left=rect.x*sx+'px';box.style.top=rect.y*sy+'px';box.style.width=rect.width*sx+'px';box.style.height=rect.height*sy+'px';}
 function pointer(e){const r=canvas.getBoundingClientRect();return{x:Math.max(0,Math.min(image.naturalWidth,Math.round((e.clientX-r.left)*image.naturalWidth/r.width))),y:Math.max(0,Math.min(image.naturalHeight,Math.round((e.clientY-r.top)*image.naturalHeight/r.height)))};}
 canvas.onpointerdown=e=>{origin=pointer(e);canvas.setPointerCapture(e.pointerId);};canvas.onpointermove=e=>{if(!origin)return;const p=pointer(e);rect={x:Math.min(origin.x,p.x),y:Math.min(origin.y,p.y),width:Math.abs(p.x-origin.x),height:Math.abs(p.y-origin.y)};paint();};canvas.onpointerup=()=>origin=null;
 b.append(button('Cancel',()=>send('cancel-crop')),button('Reset',()=>{rect={x:0,y:0,width:image.naturalWidth,height:image.naturalHeight};paint();}),button('Square',()=>{const side=Math.min(image.naturalWidth,image.naturalHeight);rect={x:Math.floor((image.naturalWidth-side)/2),y:Math.floor((image.naturalHeight-side)/2),width:side,height:side};paint();}),button('Use crop',()=>{if(rect?.width&&rect?.height)send('crop',rect);}),el('span',{class:'muted',text:'Drag to select · original image is retained'}));
 image.onload=()=>{canvas.width=image.naturalWidth;canvas.height=image.naturalHeight;canvas.getContext('2d').drawImage(image,0,0);rect={x:0,y:0,width:image.naturalWidth,height:image.naturalHeight};paint();};image.src=initial.image;new ResizeObserver(()=>{if(rect)paint();}).observe(canvas);window.addEventListener('keydown',e=>{if(e.key==='Escape')send('cancel-crop');});
}
function tools(){reset();const b=bar();common(b);if(initial.kind==='image'){app.append(el('div',{class:'image-compare'},el('img',{src:initial.image})));b.append(button('Compare with image…',()=>send('compare-image')));}else{app.append(el('pre',{class:'body',text:source}));}}
function start(){editor?.destroy();editor=null;serialize=()=>source;try{if(initial.conflicts?.length)merge();else if(['csv','tsv'].includes(initial.kind))table();else if(initial.kind==='ipynb')notebook();else if(initial.kind==='markdown')markdown();else if(initial.kind==='pdf')pdf().catch(e=>message(e.message,true));else if(initial.kind==='mermaid')graph();else if(initial.kind==='html')html();else if(initial.kind==='audio')audio();else if(initial.kind==='crop')crop();else tools();}catch(e){message(e.message,true);}}
start();
