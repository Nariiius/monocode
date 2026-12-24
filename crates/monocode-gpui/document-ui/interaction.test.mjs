import {test,before,after} from 'node:test';
import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import {chromium} from '@playwright/test';
let browser;
const js=await readFile(new URL('../src/file_editor/document-assets/app.js',import.meta.url),'utf8');
const css=await readFile(new URL('style.css',import.meta.url),'utf8');
before(async()=>{browser=await chromium.launch({channel:'chrome',headless:true});});
after(async()=>{await browser?.close();});
async function open(data){const page=await browser.newPage();await page.setContent(`<style>:root{--ink:#eee;--muted:#999;--background:#15171a;--stroke:#444;--hover:#fff2;--accent:#38bdf8}${css}</style><main id=app></main><script id=document-data type=application/json>${JSON.stringify(data).replaceAll('<','\\u003c')}</script><script>window.events=[];window.webkit={messageHandlers:{document:{postMessage(s){window.events.push(JSON.parse(s))}}}};</script>`);await page.addScriptTag({content:js});return page;}
test('table edits and range paste serialize the original row behind a filtered view',async()=>{
 const p=await open({kind:'csv',text:'name,value\nfirst,one\nsecond,two\n',state:{}});
 await p.getByPlaceholder('Filter rows').fill('second');const cell=p.locator('td[data-row="2"][data-col="1"]');await cell.dblclick();await cell.fill('two,"quoted"');await p.getByRole('button',{name:'Save',exact:true}).click();const saved=await p.evaluate(()=>events.findLast(e=>e.type==='save').text);assert.equal(saved,'name,value\nfirst,one\nsecond,"two,""quoted"""\n');await p.close();
});
test('Markdown opening preserves source until an edit, then retains front matter and formatted blocks',async()=>{
 const p=await open({kind:'markdown',text:'---\ntitle: Keep me\n---\n# Heading\n\nA paragraph with **bold**.\n\n| A | B |\n| --- | --- |\n| one | two |\n\n[[Related]]\n',state:{},wiki:['Related.md']});
 assert.equal(await p.locator('.ProseMirror h1').textContent(),'Heading');assert.equal(await p.locator('.ProseMirror table').count(),1);assert.equal(await p.locator('[data-wiki]').count(),1);assert.equal(await p.evaluate(()=>events.filter(e=>e.type==='changed').length),0);
 await p.locator('.ProseMirror p').first().click();await p.keyboard.press('End');await p.keyboard.type(' added');await p.getByRole('button',{name:'Save',exact:true}).click();const s=await p.evaluate(()=>events.findLast(e=>e.type==='save').text);assert.ok(s.startsWith('---\ntitle: Keep me\n---\n'));assert.ok(s.includes('**bold**'));assert.ok(s.includes('|'));assert.ok(s.includes('added'),JSON.stringify(s));await p.close();
});
test('Markdown link clicks report whether to use the system browser',async()=>{
 const url='https://example.com/';
 const p=await open({kind:'markdown',text:`[A site](${url})`,state:{}});
 const link=p.getByRole('link',{name:'A site'});
 await link.click();
 await link.click({modifiers:['Meta']});
 assert.deepEqual(await p.evaluate(()=>events.filter(e=>e.type==='open')),[
  {type:'open',path:url,external:false},
  {type:'open',path:url,external:true},
 ]);
 await p.close();
});
test('notebooks require trust and preserve unknown nbformat fields and rich outputs',async()=>{
 const source=JSON.stringify({nbformat:4,nbformat_minor:5,vendor:{keep:true},metadata:{kernelspec:{name:'python3'}},cells:[{id:'existing',cell_type:'code',metadata:{tag:1},source:['x=1\n','x'],execution_count:null,outputs:[]}]});
 const p=await open({kind:'ipynb',text:source,state:{}});await p.getByRole('button',{name:'Run',exact:true}).click();assert.equal(await p.evaluate(()=>events.some(e=>e.type==='kernel')),false);await p.getByLabel('Trust execution').check();await p.getByRole('button',{name:'Run',exact:true}).click();const request=await p.evaluate(()=>events.findLast(e=>e.type==='kernel'));assert.equal(request.code,'x=1\nx');await p.evaluate(id=>{monocode.receive({type:'kernel',value:{type:'running',id}});monocode.receive({type:'kernel',value:{type:'output',id,kind:'execute_result',content:{execution_count:1,data:{'text/plain':'1','custom/type':'retained'},metadata:{}}}});monocode.receive({type:'kernel',value:{type:'finished',id}});},request.id);await p.getByRole('button',{name:'Save',exact:true}).click();const d=JSON.parse(await p.evaluate(()=>events.findLast(e=>e.type==='save').text));assert.equal(d.vendor.keep,true);assert.equal(d.cells[0].id,'existing');assert.equal(d.cells[0].metadata.tag,1);assert.equal(d.cells[0].outputs[0].data['custom/type'],'retained');await p.close();
});
test('resolving a conflict preserves text before Unicode marker ranges',async()=>{
 const text='é😀 before\n<<<<<<< ours\nleft\n||||||| base\nold\n=======\nright\n>>>>>>> theirs\nafter';const start=text.indexOf('<<<<<<<'),end=text.indexOf('after');const p=await open({kind:'merge',text,conflicts:[{start,end,ours:'left\n',base:'old\n',theirs:'right\n',ours_label:'ours',theirs_label:'theirs'}],state:{}});await p.getByRole('button',{name:'Use incoming'}).click();await p.getByRole('button',{name:'Save',exact:true}).click();assert.equal(await p.evaluate(()=>events.findLast(e=>e.type==='save').text),'é😀 before\nright\nafter');await p.close();
});
test('workspace HTML cannot reach the document app bridge',async()=>{
 const p=await open({kind:'html',html:'<body><script>try{parent.webkit.messageHandlers.document.postMessage(\'{"type":"publish"}\')}catch(e){document.body.textContent="isolated"}</script>',state:{}});const frame=p.frameLocator('iframe');await frame.getByText('isolated').waitFor();assert.equal(await p.evaluate(()=>events.some(e=>e.type==='publish')),false);await p.close();
});
test('saving untouched documents keeps their exact source bytes',async()=>{
 for(const [kind,text]of [['markdown','---\ntitle: Test\n---\n## Title\n\n**bold** and [[Link]]\n'],['csv','"Name",value\r\n"one",\"text\"\r\n'],['ipynb','{"nbformat":4,"nbformat_minor":5,"metadata":{},"cells":[]}']]){
  const p=await open({kind,text,state:{}});await p.getByRole('button',{name:'Save',exact:true}).click();assert.equal(await p.evaluate(()=>events.findLast(e=>e.type==='save').text),text);await p.close();
 }
});
test('table range clipboard quotes multiline cells and paste targets displayed sorted rows',async()=>{
 const p=await open({kind:'csv',text:'name,value\nB,"one\ntwo"\nA,plain\n',state:{}});
 await p.getByRole('button',{name:'Sort column 1',exact:true}).click();
 const first=p.locator('td[data-col="1"]').first();await first.click();
 await first.evaluate(node=>{const clipboard=new DataTransfer();clipboard.setData('text/plain','"replaced\nvalue"');node.dispatchEvent(new ClipboardEvent('paste',{bubbles:true,clipboardData:clipboard}));});
 await p.getByRole('button',{name:'Save',exact:true}).click();assert.equal(await p.evaluate(()=>events.findLast(e=>e.type==='save').text),'name,value\nB,"one\ntwo"\nA,"replaced\nvalue"\n');
 const cell=p.locator('td[data-row="1"][data-col="1"]');await cell.click();const copied=await cell.evaluate(node=>{const clipboard=new DataTransfer();node.dispatchEvent(new ClipboardEvent('copy',{bubbles:true,clipboardData:clipboard}));return clipboard.getData('text/plain');});assert.equal(copied,'"one\ntwo"');await p.close();
});
test('Mermaid SVG removes executable DOM before insertion',async()=>{
 const p=await open({kind:'mermaid',svg:'<svg xmlns="http://www.w3.org/2000/svg" onload="window.bad=true"><script>window.bad=true</script><foreignObject><div>html</div></foreignObject><text x="0" y="20">Safe</text><a href="javascript:window.bad=true">x</a></svg>',state:{}});
 assert.equal(await p.locator('.graph script,.graph foreignObject,.graph [onload],.graph [href]').count(),0);assert.equal(await p.evaluate(()=>window.bad),undefined);assert.equal(await p.locator('.graph text').textContent(),'Safe');await p.close();
});
test('nested Markdown details keep their contents and nesting after editing',async()=>{
 const text='<details open>\n<summary>Outer</summary>\n\nBody **bold**\n\n<details open>\n<summary>Inner</summary>\n\nNested text\n\n</details>\n\n</details>\n';
 const p=await open({kind:'markdown',text,state:{}});
 assert.equal(await p.locator('.ProseMirror [data-type="details"] [data-type="details"]').count(),1);
 await p.locator('.ProseMirror p').filter({hasText:'Nested text'}).click();await p.keyboard.type('extra ');
 await p.getByRole('button',{name:'Save',exact:true}).click();const saved=await p.evaluate(()=>events.findLast(e=>e.type==='save').text);assert.ok(saved.includes('<summary>Inner</summary>'));assert.ok(saved.includes('extra'));assert.equal((saved.match(/<details/g)||[]).length,2);await p.close();
 const again=await open({kind:'markdown',text:saved,state:{}});assert.equal(await again.locator('.ProseMirror [data-type="details"] [data-type="details"]').count(),1);await again.close();
});
test('PDF renders selectable text and restores valid page and zoom settings',async()=>{
 const objects=['<< /Type /Catalog /Pages 2 0 R >>','<< /Type /Pages /Kids [3 0 R] /Count 1 >>','<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>','<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>'];
 const content='BT /F1 18 Tf 30 250 Td (Selectable PDF text) Tj ET';objects.push(`<< /Length ${content.length} >>\nstream\n${content}\nendstream`);
 let pdf='%PDF-1.4\n',offsets=[0];for(const [i,value]of objects.entries()){offsets.push(pdf.length);pdf+=`${i+1} 0 obj\n${value}\nendobj\n`;}
 const xref=pdf.length;pdf+=`xref\n0 ${objects.length+1}\n0000000000 65535 f \n`+offsets.slice(1).map(n=>`${String(n).padStart(10,'0')} 00000 n \n`).join('')+`trailer\n<< /Size ${objects.length+1} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF`;
 const p=await open({kind:'pdf',base64:Buffer.from(pdf).toString('base64'),state:{page:1,zoom:1.2}});
 await p.locator('.selection-layer span').filter({hasText:'Selectable PDF text'}).waitFor();assert.equal(await p.getByLabel('PDF page').inputValue(),'1');assert.ok(await p.locator('.toolbar').textContent().then(s=>s.includes('120%')));
 await p.getByRole('button',{name:'+',exact:true}).click();await p.waitForFunction(()=>document.querySelector('.toolbar').textContent.includes('144%'));await p.close();
});
test('oversized CSV and merge edits restore their previous draft',async()=>{
 const table=await open({kind:'csv',text:'name,value\none,original\n',state:{}});
 const cell=table.locator('td[data-row="1"][data-col="1"]');await cell.dblclick();await cell.evaluate(node=>{const text='x'.repeat(2*1024*1024+1);if(node.dispatchEvent(new InputEvent('beforeinput',{bubbles:true,cancelable:true,inputType:'insertText',data:text})))node.textContent=text;node.blur();});
 await table.getByText('Edit exceeds the document limit. The previous draft is retained.').waitFor();
 assert.equal(await table.locator('td[data-row="1"][data-col="1"]').textContent(),'original');await table.getByRole('button',{name:'Save',exact:true}).click();assert.equal(await table.evaluate(()=>events.findLast(e=>e.type==='save').text),'name,value\none,original\n');await table.close();
 const text='<<<<<<< ours\na\n=======\nb\n>>>>>>> theirs\n';
 const merge=await open({kind:'merge',text,conflicts:[{start:0,end:text.length,ours:'a\n',theirs:'b\n',ours_label:'ours',theirs_label:'theirs'}],state:{}});
 await merge.locator('details summary').filter({hasText:'Custom result'}).click();await merge.getByLabel('Custom conflict result').fill('x'.repeat(2*1024*1024+1));await merge.getByRole('button',{name:'Use custom'}).click();
 await merge.getByText('Edit exceeds the document limit. The previous draft is retained.').waitFor();assert.equal(await merge.getByRole('button',{name:'Use incoming'}).count(),1);await merge.getByRole('button',{name:'Save',exact:true}).click();assert.equal(await merge.evaluate(()=>events.findLast(e=>e.type==='save').text),text);await merge.close();
});
test('oversized notebook output retains source and ignores later output from the replaced view',async()=>{
 const text=JSON.stringify({nbformat:4,nbformat_minor:5,metadata:{},cells:[{id:'code',cell_type:'code',metadata:{},source:['1'],execution_count:null,outputs:[]}]});
 const page=await open({kind:'ipynb',text,state:{}});await page.getByLabel('Trust execution').check();await page.getByRole('button',{name:'Run',exact:true}).click();const id=await page.evaluate(()=>events.findLast(e=>e.type==='kernel').id);
 await page.evaluate(id=>{monocode.receive({type:'kernel',value:{type:'output',id,kind:'stream',content:{name:'stdout',text:'x'.repeat(2*1024*1024+1)}}});monocode.receive({type:'kernel',value:{type:'output',id,kind:'stream',content:{name:'stdout',text:'late output'}}});},id);
 await page.getByText('Edit exceeds the document limit. The previous draft is retained.').waitFor();await page.getByRole('button',{name:'Save',exact:true}).click();assert.equal(await page.evaluate(()=>events.findLast(e=>e.type==='save').text),text);assert.equal(await page.getByText('late output',{exact:true}).count(),0);await page.close();
});

test('large table values and wide rows use bounded visible DOM while copy keeps full values',async()=>{
 const long='x'.repeat(10000),text='name,value\none,'+long+'\n';const page=await open({kind:'csv',text,state:{}});const cell=page.locator('td[data-row="1"][data-col="1"]');assert.ok((await cell.textContent()).length<4100);await cell.click();const copied=await cell.evaluate(node=>{const clipboard=new DataTransfer();node.dispatchEvent(new ClipboardEvent('copy',{bubbles:true,clipboardData:clipboard}));return clipboard.getData('text/plain');});assert.equal(copied,long);await cell.dblclick();await page.getByLabel('Large cell contents').fill('small');await page.getByRole('button',{name:'Apply',exact:true}).click();assert.equal(await page.locator('td[data-row="1"][data-col="1"]').textContent(),'small');await page.close();
 const wide=await open({kind:'csv',text:Array(120).fill('header').join(',')+'\n'+Array(120).fill('value').join(',')+'\n',state:{}});assert.equal(await wide.locator('td[data-row]').count(),50);await wide.getByRole('button',{name:'Columns ›'}).click();assert.equal(await wide.locator('td[data-row]').count(),50);await wide.close();
});

test('notebook paging bounds mounted cells and retains offscreen execution output',async()=>{
 const cells=Array.from({length:45},(_,i)=>({cell_type:'code',metadata:{index:i},source:[`print(${i})`],outputs:[],execution_count:null}));
 const p=await open({kind:'ipynb',text:JSON.stringify({nbformat:4,nbformat_minor:5,metadata:{},cells}),state:{}});
 assert.equal(await p.locator('.card').count(),20);assert.equal(await p.getByRole('button',{name:'Previous cells',exact:true}).isDisabled(),true);
 await p.getByLabel('Trust execution').check();await p.getByRole('button',{name:'Run',exact:true}).first().click();const request=await p.evaluate(()=>events.findLast(e=>e.type==='kernel'));
 await p.getByRole('button',{name:'Next cells',exact:true}).click();assert.equal(await p.locator('.card').count(),20);
 await p.evaluate(id=>monocode.receive({type:'kernel',value:{type:'output',id,kind:'stream',content:{name:'stdout',text:'offscreen retained'}}}),request.id);
 await p.getByRole('button',{name:'Save',exact:true}).click();const saved=JSON.parse(await p.evaluate(()=>events.findLast(e=>e.type==='save').text));assert.equal(saved.cells[0].outputs[0].text,'offscreen retained');
 await p.getByRole('button',{name:'Next cells',exact:true}).click();assert.equal(await p.locator('.card').count(),5);assert.equal(await p.getByRole('button',{name:'Next cells',exact:true}).isDisabled(),true);await p.close();
});
test('notebook rich output mounts only on request and limits active HTML frames',async()=>{
 const outputs=Array.from({length:18},()=>({output_type:'display_data',data:{'text/html':'<p>Result</p>'},metadata:{}}));
 const cells=Array.from({length:2},()=>({cell_type:'code',metadata:{},source:[],outputs,execution_count:null}));const p=await open({kind:'ipynb',text:JSON.stringify({nbformat:4,nbformat_minor:5,metadata:{},cells}),state:{}});
 assert.equal(await p.locator('.output iframe').count(),0);assert.equal(await p.getByRole('button',{name:'Show HTML output',exact:true}).count(),20);
 for(let i=0;i<16;i++)await p.getByRole('button',{name:'Show HTML output',exact:true}).first().click();assert.equal(await p.locator('.output iframe').count(),16);
 await p.getByRole('button',{name:'Show HTML output',exact:true}).first().click();assert.equal(await p.locator('.output iframe').count(),16);await p.getByRole('button',{name:'Close HTML output',exact:true}).first().click();assert.ok(await p.locator('.output iframe').count()<16,await p.evaluate(()=>JSON.stringify({frames:document.querySelectorAll('.output iframe').length,buttons:[...document.querySelectorAll('.output')].map(n=>n.querySelectorAll('button').length),errors:document.body.innerText.slice(-500)})));await p.close();
});
test('markdown preview does not emit edits on non-editing interactions',async()=>{
 const cases=[
  ['bullet list','# Plan\n\n- first\n- second\n'],
  ['task list','# Tasks\n\n- [ ] first\n- [x] second\n'],
  ['heading','# Top\n\n## Sub\n'],
  ['fenced code','# Code\n\n```js\nconsole.log(1);\n```\n'],
  ['blockquote','# Quote\n\n> quoted line\n'],
  ['horizontal rule','# Rule\n\nBody\n\n---\n'],
  ['front matter + list','---\ntitle: Plan\n---\n\n# Plan\n\n- first\n'],
 ];
 for(const[label,text]of cases){
  const p=await open({kind:'markdown',text,state:{}});
  const attrs=await p.locator('.ProseMirror').evaluate(el=>({spellcheck:el.getAttribute('spellcheck'),autocorrect:el.getAttribute('autocorrect'),autocapitalize:el.getAttribute('autocapitalize'),autocomplete:el.getAttribute('autocomplete')}));
  assert.deepEqual(attrs,{spellcheck:'false',autocorrect:'off',autocapitalize:'off',autocomplete:'off'},label);
  await p.locator('.ProseMirror').click();
  await p.locator('.ProseMirror').evaluate(el=>{const range=document.createRange();range.selectNodeContents(el);const sel=window.getSelection();sel.removeAllRanges();sel.addRange(range);el.blur();});
  await p.waitForTimeout(40);
  assert.deepEqual(await p.evaluate(()=>events.filter(e=>e.type==='changed')),[],label);
  await p.close();
 }
 const details=await open({kind:'markdown',text:'<details>\n<summary>More</summary>\n\nHidden body\n\n</details>\n',state:{}});
 await details.locator('.ProseMirror [data-type="details"] button').first().click();
 assert.equal(await details.getByText('Hidden body').isVisible(),true);
 assert.deepEqual(await details.evaluate(()=>events.filter(e=>e.type==='changed')),[],'details toggle');
 await details.locator('.ProseMirror p').filter({hasText:'Hidden body'}).click();
 await details.keyboard.press('End');
 await details.keyboard.type(' edited');
 assert.equal(await details.getByText('Hidden body edited').isVisible(),true);
 assert.ok(await details.evaluate(()=>events.some(e=>e.type==='changed')),'editing inside expanded details');
 await details.close();
 const table=await open({kind:'markdown',text:'# T\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n',state:{}});
 const box=await table.locator('.ProseMirror th').first().boundingBox();
 await table.mouse.move(box.x+box.width-1,box.y+box.height/2);
 await table.mouse.down();
 await table.mouse.move(box.x+box.width+30,box.y+box.height/2,{steps:4});
 await table.mouse.up();
 await table.locator('.ProseMirror').evaluate(el=>el.blur());
 await table.waitForTimeout(40);
 assert.deepEqual(await table.evaluate(()=>events.filter(e=>e.type==='changed')),[],'table drag');
 await table.close();
});
test('markdown preview still emits edits on real user input',async()=>{
 const p=await open({kind:'markdown',text:'# Plan\n\n- first\n- second\n',state:{}});
 await p.locator('.ProseMirror p').filter({hasText:'second'}).click();
 await p.keyboard.press('End');
 await p.keyboard.type(' item');
 await p.getByRole('button',{name:'Save',exact:true}).click();
 assert.ok(await p.evaluate(()=>events.some(e=>e.type==='changed')));
 const saved=await p.evaluate(()=>events.findLast(e=>e.type==='save').text);
 assert.ok(saved.includes('- first'));
 assert.ok(saved.includes('second item'));
 await p.close();
});
