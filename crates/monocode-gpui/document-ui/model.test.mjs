import {test} from 'node:test';
import assert from 'node:assert/strict';
import {parseTable,writeTable,setCellSource,exactAnchor} from './model.mjs';
test('CSV round trip preserves BOM, CRLF, embedded newlines, trailing empty fields',()=>{
  const s='\ufeffname,value,\r\n"a,b","one\r\ntwo",\r\n"quote""here",,\r\n';
  assert.equal(writeTable(parseTable(s,',')),s);
  assert.equal(writeTable(parseTable('a\tb\r1\t2','\t')),'a\tb\r1\t2');
});
test('edits quote delimiter, quotes and multiline cells without formula execution',()=>{
 const t=parseTable('a,b\n',','); t.rows[0][1]='=cmd(),"\n';
 const out=writeTable(t);assert.equal(parseTable(out,',').rows[0][1],'=cmd(),"\n');
 assert.throws(()=>parseTable('"unterminated',',')); assert.throws(()=>parseTable('"a"b',','));
});
test('an edited cell preserves lexical quoting and row identity elsewhere',()=>{
 const t=parseTable('"name", value\r\n"a",\"one\"\r\n"b",two\r\n',',');
 t.rows[1][1]='changed';
 assert.equal(writeTable(t),'"name", value\r\n"a",changed\r\n"b",two\r\n');
 [t.rows[1],t.rows[2]]=[t.rows[2],t.rows[1]];
 assert.equal(writeTable(t),'"name", value\r\n"b",two\r\n"a",changed\r\n');
});
test('notebook edits preserve source representation and unknown fields',()=>{
 const cell={source:['hello\n','there'],metadata:{vendor:7},outputs:[1]};setCellSource(cell,'x\ny');assert.deepEqual(cell.source,['x\n','y']);assert.deepEqual(cell.outputs,[1]);
});
test('anchors use UTF8 offsets and refuse ambiguous rendered selections',()=>{
 assert.deepEqual(exactAnchor('é hello','hello','c'),{from:3,to:8,quote:'hello',comment:'c'});
 assert.equal(exactAnchor('same same','same','c'),null);
});
test('adding or retaining an unterminated empty record survives reopening',()=>{
 const table=parseTable('header\nlast',',');table.rows.push(['']);const text=writeTable(table);assert.equal(text,'header\nlast\n""');assert.deepEqual(parseTable(text,',').rows,[['header'],['last'],['']]);
 const retained=parseTable('\nbody',',');retained.rows.pop();assert.equal(writeTable(retained),'""');assert.deepEqual(parseTable(writeTable(retained),',').rows,[['']]);
});

test('mixed record terminators survive edits and reordered records',()=>{
 const source='a,b\r\n1,2\n3,4\r5,6';const t=parseTable(source,',');assert.equal(writeTable(t),source);t.rows[1][1]='changed';assert.equal(writeTable(t),'a,b\r\n1,changed\n3,4\r5,6');
 [t.rows[1],t.rows[2]]=[t.rows[2],t.rows[1]];assert.equal(writeTable(t),'a,b\r\n3,4\r1,changed\n5,6');
});
