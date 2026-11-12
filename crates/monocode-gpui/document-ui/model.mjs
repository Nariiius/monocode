// Pure document transformations. Rows retain their lexical fields so editing
// one cell does not rewrite quoting or spacing elsewhere in the file.
export function parseTable(source, delimiter) {
  if (typeof delimiter !== 'string' || delimiter.length !== 1 || /["\r\n]/.test(delimiter)) throw Error('Choose a single valid delimiter');
  const bom = source.startsWith('\ufeff');
  const crlf = source.includes('\r\n'), cr = !crlf && source.includes('\r');
  const ending = crlf ? '\r\n' : cr ? '\r' : '\n';
  const text = bom ? source.slice(1) : source;
  const rows = [], lexical = new WeakMap(), terminators = new WeakMap();
  let row = [], raw = [], cell = '', start = 0, quoted = false, afterQuote = false, fields=0;
  function field(end) { if(++fields>500000)throw Error('Table exceeds the 500,000 cell preview limit');row.push(cell); raw.push({value:cell,text:text.slice(start,end)}); cell = ''; afterQuote = false; }
  function finish(terminator = '') { rows.push(row); lexical.set(row,raw); terminators.set(row,terminator); row = []; raw = []; }
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (quoted) {
      if (c === '"') { if (text[i+1] === '"') { cell += '"'; i++; } else { quoted = false; afterQuote = true; } }
      else cell += c;
      continue;
    }
    if (c === '"' && cell === '' && !afterQuote) { quoted = true; continue; }
    if (c === delimiter) { field(i); start=i+1; continue; }
    if (c === '\r' || c === '\n') {
      field(i); const terminator=c==='\r'&&text[i+1]==='\n'?'\r\n':c; if (terminator==='\r\n') i++;
      finish(terminator); start=i+1; continue;
    }
    if (afterQuote) throw Error('Unexpected characters after a quoted field');
    if (c === '"') throw Error('Quote in an unquoted field');
    cell += c;
  }
  if (quoted) throw Error('Unclosed quoted field');
  const finalNewline = /[\r\n]$/.test(text);
  if (row.length || cell || (text && !finalNewline)) { field(text.length); finish(); }
  return { rows, delimiter, bom, ending, finalNewline, lexical, terminators, originalDelimiter:delimiter };
}
export function writeTable(table) {
  const quote = value => {
    const s=String(value ?? '');
    return s.includes(table.delimiter)||/["\r\n]/.test(s) ? '"'+s.replaceAll('"','""')+'"' : s;
  };
  const rowText = row => {
    const raw=table.delimiter===table.originalDelimiter ? table.lexical?.get(row) : null;
    return row.map((value,i)=>raw?.[i]?.value===value ? raw[i].text : quote(value)).join(table.delimiter);
  };
  return (table.bom?'\ufeff':'')+table.rows.map((row,index)=>{
    const text=rowText(row);
    // A final unquoted empty record is indistinguishable from the previous
    // row's terminator. Quote it so reopening keeps the user's added row.
    const last=index===table.rows.length-1, value=last&&!table.finalNewline&&row.length===1&&text===''?'""':text;
    return value+(!last||table.finalNewline?(table.terminators?.get(row)||table.ending):'');
  }).join('');
}
export function cellSource(cell) { return Array.isArray(cell.source) ? cell.source.join('') : (cell.source || ''); }
export function setCellSource(cell, text) { cell.source = Array.isArray(cell.source) ? text.match(/[^\n]*\n|[^\n]+$/g)||[] : text; }
export function utf8Offset(text, at) {return new TextEncoder().encode(text.slice(0,at)).length;}
export function exactAnchor(source, quote, comment) {
  const at=source.indexOf(quote); if(at<0 || source.indexOf(quote,at+1)>=0) return null;
  return {from:utf8Offset(source,at),to:utf8Offset(source,at+quote.length),quote,comment};
}
