// DOM-only Qwen adapter. No private endpoints, cookies, framework state or account rotation.
(action, input) => {
  'use strict';
  input = input || {};
  if (location.origin !== 'https://chat.qwen.ai' || window.top !== window)
    throw Error('Qwen Web requires its top-level https://chat.qwen.ai page.');
  const visible = n => !!n && !n.hidden && !!n.getClientRects().length &&
    getComputedStyle(n).visibility !== 'hidden' && getComputedStyle(n).display !== 'none';
  const all = (s,r=document) => [...r.querySelectorAll(s)].filter(visible);
  const first = s => all(s)[0];
  const text = n => String(n?.innerText ?? n?.textContent ?? '').replace(/\u00a0/g,' ').trim();
  const enabled = n => visible(n) && !n.disabled && n.getAttribute('aria-disabled')!=='true' &&
    ![...n.classList].some(c=>c.endsWith('-disabled'));
  const one = (nodes,label) => {
    if(nodes.length!==1) throw Error('Qwen does not expose one available '+label+'. Open the website to inspect it.');
    return nodes[0];
  };
  const normalize = s => String(s||'').replace(/\s+/g,' ').trim();
  // Letters and digits only, so list markers, bare asterisks and spacing that the
  // website renders differently never decide who owns a reply.
  const loose = s => normalize(s).normalize('NFKC').replace(/[^\p{L}\p{N}]+/gu,'').toLowerCase();
  const sameText = (shown, sent) => {
    if (normalize(shown) === normalize(sent)) return true;
    const a = loose(shown), b = loose(sent);
    if (!a || !b) return false;
    if (a === b) return true;
    const edge = 200;
    return Math.min(a.length, b.length) >= edge * 2 && a.slice(0, edge) === b.slice(0, edge) && a.slice(-edge) === b.slice(-edge);
  };
  const safeUrl = s => {if(typeof s!=='string'||!s.trim())return '';try {const u=new URL(s,location.href);return /^https?:$/.test(u.protocol)&&!u.username&&!u.password?u.href:'';}catch{return '';}};
  const labelEscape = s => String(s).replace(/[\[\]\\]/g,'\\$&').replace(/\s+/g,' ');
  const urlEscape = s => s.replace(/[()]/g,c=>'%'+c.charCodeAt(0).toString(16));
  const editor=first('textarea.message-input-textarea'),send=first('button.send-button[aria-label="Send"]'),stop=first('button.stop-button[aria-label="Stop"]');
  const busy=!!stop, path=()=>location.origin+location.pathname;
  const users=all('.chat-user-message-container[data-msg-id]');
  const groups=all('.qwen-chat-message-assistant'),group=groups.at(-1);
  const responses=group?all('.chat-response-message[id^="chat-response-message-"]',group):[];
  const latest=responses.length===1?responses[0]:null;
  const assistantId=latest?.id||'',userId=users.at(-1)?.getAttribute('data-msg-id')||'';
  const key='__monocodeQwenWebTurn';
  if(!window[key])Object.defineProperty(window,key,{value:{prepared:null,sent:new Set(),turn:null,sources:null,thinking:null}});
  const state=window[key],expectedMatches=()=>!input.expectedUrl||input.expectedUrl===path();
  const modelTrigger=()=>all('[role="button"][aria-label^="Models "], [role="button"][aria-label="Select Model"]').at(-1);
  const modelLabel=()=>text(modelTrigger()?.querySelector('.wms-trigger__text'))||(modelTrigger()?.getAttribute('aria-label')||'').replace(/^Models\s+/,'').trim();
  const modelName=n=>text(n.querySelector('.mms-list__name-text, .wms-list__name-text'));
  const modelOptions=()=>all('[role="listbox"][aria-label="Models"] [role="option"]').filter(enabled)
    .filter(n=>['Qwen3.7-Plus','Qwen4-Max-Preview','Qwen3.8-Max'].includes(modelName(n)));
  const modeTrigger=()=>first('[aria-label="Select Mode"]');
  const thinkingTrigger=()=>first('.qwen-thinking-selector .qwen-chat-v2-dropdown-menu-trigger, .mode-selector-drawer-item-select .qwen-chat-v2-dropdown-menu-trigger');
  const efforts=()=>all('[role="menu"][aria-label="Thinking"] .qwen-chat-v2-dropdown-menu-item[role="menuitem"]').filter(n=>['Auto','Thinking','Think','Fast'].includes(text(n)));
  const currentTool=()=>text(first('.mode-select-current-mode'));
  const tools=()=>all('.mode-select-common-item[role="menuitem"], .mode-selector-drawer-list-item[role="button"]')
    .map(n=>({node:n,label:text(n.querySelector('.mode-select-dropdown-item-name, .mode-selector-drawer-list-item-title')||n).split('\n')[0].trim(),enabled:enabled(n),
      selected:!!n.querySelector('.mode-select-dropdown-item-icon-checked, .mode-selector-drawer-list-item-check')||
        (!!currentTool()&&currentTool()===text(n.querySelector('.mode-select-dropdown-item-name, .mode-selector-drawer-list-item-title')||n))}))
    .filter(n=>n.label&&!/^(Upload|Upload attachment|Thinking|Tools|More)$/.test(n.label));
  const controls=()=>({
    modelLabel:modelLabel(),modelMenuAvailable:!!modelTrigger(),modelOptions:[...new Set(modelOptions().map(modelName))],
    thinkingAvailable:false,thinkingEnabled:null,effortMenuAvailable:!!thinkingTrigger()||!!modeTrigger(),
    effortLabel:text(thinkingTrigger()?.querySelector('.qwen-chat-v2-dropdown-menu-select-label'))||'Website mode',
    effortOptions:efforts().map(n=>({label:text(n),selected:n.classList.contains('qwen-chat-v2-dropdown-menu-item-selected'),enabled:enabled(n)})),
    toolsMenuAvailable:!!modeTrigger(),toolOptions:tools().map(({node,...option})=>option),
    toolsEnabled:(()=>{const n=first('.mode-select-tools-right [role="switch"], .mode-selector-drawer-item-switch[role="switch"]');return n?n.getAttribute('aria-checked')==='true':null;})()
  });
  const challenge=!!first('#aliyunCaptcha-window-popup, .aliyunCaptcha-window-popup')||/Access Verification|Verification failed/.test(text(first('[role="dialog"]')));
  const guest=!!first('.header-right-auth-button')||location.pathname==='/c/guest';
  const authenticated=!!editor&&!/^\/(auth|forget)/.test(location.pathname)&&!challenge;
  const alert=all('[role="alert"], .ant-message-error, .ant-message-warning').map(text).join('\n');
  const limit=/usage limit|daily limit|limit reached|too many requests|quota exceeded/i.test(alert);
  const fileScope=editor?.closest('.message-input-container')||editor?.parentElement?.parentElement;
  const attachmentDraft=!!fileScope?.querySelector('.file-card-list .fileitem-btn, [aria-label="Remove file"]');
  const draft=!!editor?.value.trim()||attachmentDraft;
  const owned=()=>{
    const turn=state.turn;
    if(!turn||turn.nonce!==String(input.nonce||'')||!expectedMatches())return false;
    if(turn.boundPath&&turn.boundPath!==path()) {
      // A new Qwen turn first paints at /c/new-chat, then receives its real
      // route. Accept only that one transition on the exact same user node.
      if(turn.boundPath!=='https://chat.qwen.ai/c/new-chat'||!/^\/c\/(guest|[0-9a-f-]{36})$/.test(location.pathname)||!users.includes(turn.boundNode))return false;
      turn.boundPath=path();
    }
    if(!turn.boundUser){
      const candidates=users.filter(n=>!turn.userIds.includes(n.getAttribute('data-msg-id')));
      if(candidates.length!==1)return false;
      const rendered=text(candidates[0].querySelector('.chat-user-message')||candidates[0]);
      if(!sameText(rendered,turn.prompt))return false;
      turn.boundNode=candidates[0];turn.boundUser=candidates[0].getAttribute('data-msg-id');turn.boundPath=path();
    }
    // Qwen replaces an optimistic fid with its server id on the same rendered
    // user node. Preserve that exact DOM identity, never adopt a different node.
    if(turn.boundNode&&users.includes(turn.boundNode))turn.boundUser=turn.boundNode.getAttribute('data-msg-id');
    const bound=users.find(n=>n.getAttribute('data-msg-id')===turn.boundUser);
    if(!bound||!sameText(text(bound.querySelector('.chat-user-message')||bound),turn.prompt))return false;
    return userId===turn.boundUser&&!!latest&&assistantId!==turn.assistantId;
  };
  const isOwned=owned();
  if(isOwned && latest) {
    for(const row of all('.response-agent-thinking-row[aria-expanded="false"], .response-tool-call-row[aria-expanded="false"]',latest))
      if(enabled(row))row.click();
  }
  // Legacy thinking is disclosed in the website's ordinary side panel.
  // Open only this owned response, then read the subsequent rendered panel.
  if(isOwned && state.thinking?.id!==assistantId) {
    const card=all('.qwen-chat-tool-status-card',latest).find(n=>n.querySelector('.qwen-chat-status-card-after'));
    if(card){state.thinking={id:assistantId};card.click();}
  }
  const answers=latest?all('.response-message-content.phase-answer',latest):[];
  const progress=latest?all('.response-tool-call-row-text-shimmer, .qwen-chat-status-card-title-animate',latest):[];
  const complete=isOwned&&!busy&&!progress.length&&!!latest?.querySelector('.qwen-chat-package-comp-new-action-control-icons :is([aria-label="Copy"],[aria-label="Regenerate"],[aria-label="Share"])');
  const readSources=()=>{
    if(!isOwned||!complete)return [];
    if(state.sources?.id!==assistantId)state.sources={id:assistantId,at:Date.now(),opened:false,done:false,links:[]};
    const s=state.sources,citations=all('.qwen-markdown-citation .qwen-chat-markdown-tokens, .qwen-chat-markdown-tokens-hostname',latest);
    if(!citations.length){const footer=first('.qwen-chat-package-comp-source-list');if(footer&&group.contains(footer))citations.push(footer);}
    if(!s.opened&&citations.length){s.opened=true;citations[0].click();return [];}
    const rows=s.opened?all('.web-search-origins .sources-item-wrap, .custom-web-search-origins .sources-item-wrap'):[];
    if(rows.length&&!s.done){
      for(const row of rows.slice(0,100)){
        let destination='';
        const original=window.open;
        try{window.open=url=>{destination=safeUrl(url);return null;};(row.querySelector('.sources-item')||row).click();}
        finally{window.open=original;}
        const title=text(row.querySelector('.content-item-des-title'))||text(row.querySelector('.content-list-item-title'))||text(row).split('\n')[0];
        if(destination&&!s.links.some(x=>x.url===destination))s.links.push({title,url:destination});
      }
      s.done=true;
    }
    if(!citations.length||Date.now()-s.at>4000)s.done=true;
    return s.links;
  };
  let links=[];
  try {links=readSources();} catch {if(state.sources)state.sources.done=true;}
  const tick=String.fromCharCode(96);
  const markdown=n=>{
    if(n.nodeType===Node.TEXT_NODE)return n.textContent||'';
    if(n.nodeType!==Node.ELEMENT_NODE||!visible(n))return '';
    if(n.matches('.qwen-markdown-citation'))return ' '+text(n)+' ';
    if(n.matches('script,style,button,svg,[aria-hidden="true"],[class*="thinking"],.qwen-chat-package-comp-new-action-control-icons'))return '';
    const tag=n.tagName;
    if(tag==='PRE'){
      const c=n.querySelector('code')||n,body=c.textContent||'',language=(c.className||'').match(/language-([\w+-]+)/)?.[1]||'';
      const runs=body.match(new RegExp(tick+'+','g'))||[],fence=tick.repeat(Math.max(3,...runs.map(s=>s.length+1)));
      return '\n\n'+fence+language+'\n'+body+'\n'+fence+'\n\n';
    }
    const inner=[...n.childNodes].map(markdown).join('');
    if(tag==='A'){const u=safeUrl(n.getAttribute('href'));return u?'['+labelEscape(inner||u)+']('+urlEscape(u)+')':inner;}
    if(tag==='VIDEO'||tag==='AUDIO'){
      const u=safeUrl(n.getAttribute('src')||n.querySelector('source')?.getAttribute('src'));
      return u?'['+tag.toLowerCase()+']('+urlEscape(u)+')':'';
    }
    if(tag==='IMG'){const u=safeUrl(n.getAttribute('src'));return u?'!['+labelEscape(n.alt||'Qwen image')+']('+urlEscape(u)+')':'';}
    if(tag==='BR')return '\n';
    if(tag==='CODE')return tick+inner.split(tick).join('\\'+tick)+tick;
    if(tag==='STRONG'||tag==='B')return '**'+inner+'**';
    if(tag==='EM'||tag==='I')return '*'+inner+'*';
    if(/^H[1-6]$/.test(tag))return '\n\n'+'#'.repeat(Number(tag[1]))+' '+inner+'\n\n';
    if(tag==='LI')return '\n- '+inner.trim();
    if(tag==='TR')return '\n'+inner;
    if(tag==='TD'||tag==='TH')return inner+' | ';
    return ['DIV','P','SECTION','UL','OL','TABLE','BLOCKQUOTE'].includes(tag)?'\n\n'+inner+'\n\n':inner;
  };
  const answerMarkdown=answers.map(markdown).join('\n\n').replace(/\n{3,}/g,'\n\n').trim();
  const edits = isOwned ? all('.response-file-diff-card',latest).map(n=>{
    const name=text(n.querySelector('.response-file-diff-card-path'))||'File edit';
    const lines=all('.response-file-diff-card-line',n).map(line=>
      (line.classList.contains('response-file-diff-card-line-added')?'+':line.classList.contains('response-file-diff-card-line-removed')?'-':' ')+
      (line.querySelector('.response-file-diff-card-line-text')?.textContent||line.textContent||'')).join('\n');
    return '\n\n### '+name+'\n\n'+tick.repeat(3)+'diff\n'+lines+'\n'+tick.repeat(3);
  }).join('') : '';
  const mediaMarkdown=isOwned?all('.chat-response-media-render',latest).filter(n=>!n.closest('.response-message-content.phase-answer')).map(markdown).join('\n\n').trim():'';
  const sourceMarkdown=links.length?'\n\n### Sources\n'+links.map(s=>'- ['+labelEscape(s.title||s.url)+']('+urlEscape(s.url)+')').join('\n'):'';
  const activity=()=>{
    if(!isOwned)return [];
    const out=[];
    const panelThinking=state.thinking?.id===assistantId?all('.qwen-chat-thinking-and-sources-content-thinking-container .qwen-markdown'):[];
    for(const [i,n] of [...all('.response-agent-thinking-content',latest),...panelThinking].entries())
      out.push({id:'thinking-'+i,kind:'thinking',name:'Thinking',text:text(n),state:complete?'completed':'running'});
    for(const [i,n] of all('.response-tool-call-row, .qwen-chat-tool-status-card',latest).entries())
      out.push({id:n.id||'tool-'+i,kind:'tool',name:text(n).split('\n')[0]||'Qwen activity',text:text(n),state:complete?'completed':'running'});
    for(const [i,n] of all('.response-file-diff-card',latest).entries())
      out.push({id:'edit-'+i,kind:'tool',name:'File edit',text:text(n),state:complete?'completed':'running'});
    if(links.length)out.push({id:'sources',kind:'tool',name:'Sources',text:links.map(s=>s.title+' — '+s.url).join('\n'),state:'completed'});
    return out;
  };
  const files=()=>{
    if(!isOwned)return [];
    const out=all('a[download]',latest).filter(n=>safeUrl(n.href)||n.href.startsWith('blob:'))
      .map(n=>({name:n.download||text(n),node:n}));
    for(const card of all('.response-present-file-card, .response-file-diff-card',latest)) {
      const download=all('[aria-label="Download"]',card).filter(enabled);
      if(download.length===1)out.push({name:text(card.querySelector('.response-present-file-title, .response-file-diff-card-path'))||'Qwen file',node:download[0]});
    }
    return out;
  };
  const status=()=>({
    url:path(),editor:!!editor,authenticated,guest,loginRequired:!challenge&&/^\/(auth|forget)(?:\/|$)/.test(location.pathname),challenge,limit,alert,busy,controls:controls(),owned:isOwned,
    userOwnership:isOwned?'identity':'count',assistantId,userId,assistantCount:groups.length,userCount:users.length,draft,
    sendReady:authenticated&&!busy&&(!state.prepared||Date.now()>=state.prepared.notBefore)&&enabled(send)&&!fileScope?.querySelector('.fileitem-file-error, .vision-item-container-uploading, .vision-item-container-error')&&!/Parsing|Uploading/.test(text(fileScope)),complete:complete&&(!state.sources||state.sources.done),
    assistantMarkdown:isOwned?(answerMarkdown+edits+(mediaMarkdown?'\n\n'+mediaMarkdown:'')+sourceMarkdown|| (complete?'Qwen completed this response. Open Web chat to view its generated content.':'')):'',assistantText:isOwned?answers.map(text).join('\n\n'):'',
    activity:activity(),sources:links,generatedFileCount:files().length,generatedFiles:files().map(({node,...f})=>f),tokenTexts:[]
  });
  if(action==='status')return status();
  if(challenge)throw Error('Complete the browser verification in the Qwen window.');
  if(!authenticated)throw Error('Sign in to Qwen Web in the account window before sending.');
  if(['open_model_menu','select_model','open_effort_menu','set_effort','open_tools_menu','select_tool','set_tools'].includes(action)){
    if(!expectedMatches())throw Error('Open this Qwen conversation before changing its controls.');
    if(busy||state.prepared)throw Error('Wait for Qwen to finish before changing its controls.');
    if(action==='open_model_menu'){
      if(!modelOptions().length)one(all('[role="button"][aria-label^="Models "], [role="button"][aria-label="Select Model"]').filter(enabled).slice(-1),'model selector').click();
    }else if(action==='select_model'){
      if(modelLabel()!==input.model)one(modelOptions().filter(n=>modelName(n)===input.model),'requested model').click();
    }else if(action==='open_tools_menu'){
      if(!tools().length)one(all('[aria-label="Select Mode"]').filter(enabled),'tool selector').click();
      const more=all('.mode-select-common-item, .qwen-chat-v2-dropdown-menu-item-has-submenu').find(n=>/^More\b/.test(text(n)));
      if(more)more.dispatchEvent(new MouseEvent('mouseover',{bubbles:true}));
    }else if(action==='open_effort_menu'){
      if(!efforts().length){
        const n=thinkingTrigger();
        if(enabled(n))n.click();
        else if(!tools().length)one(all('[aria-label="Select Mode"]').filter(enabled),'mode selector').click();
        else throw Error('Qwen thinking selector is unavailable.');
      }
    }else if(action==='set_effort'){
      one(efforts().filter(n=>text(n)===String(input.effort||'')&&enabled(n)),'requested thinking mode').click();
    }else if(action==='select_tool'){
      const option=one(tools().filter(n=>n.label===input.tool&&n.enabled),'requested tool');
      if(!option.selected)option.node.click();
    }else{
      if(typeof input.enabled!=='boolean')throw Error('Choose whether website tools are enabled.');
      const n=one(all('.mode-select-tools-right [role="switch"], .mode-selector-drawer-item-switch[role="switch"]').filter(enabled),'tools switch');
      if((n.getAttribute('aria-checked')==='true')!==input.enabled)n.click();
    }
    return {controls:controls()};
  }
  if(action==='stop'){if(isOwned&&enabled(stop))stop.click();return {stopped:isOwned&&!!stop};}
  if(action==='prepare'){
    if(busy||limit)throw Error(limit?alert:'Qwen is already responding. Nothing was sent.');
    const prompt=String(input.prompt||''),nonce=String(input.nonce||'');
    if(!prompt.trim()||!nonce||nonce.length>150)throw Error('A prompt and request identity are required.');
    if(state.sent.has(nonce))throw Error('This request was already submitted. Check Qwen before retrying.');
    if(draft&&!(state.prepared?.nonce===nonce&&editor.value===prompt))throw Error('Qwen has an unsent draft. Send or clear it before continuing.');
    const uploads=Array.isArray(input.files)?input.files:[];
    if(uploads.length){
      const field=document.querySelector('#filesUpload');
      if(!(field instanceof HTMLInputElement)||typeof DataTransfer!=='function')throw Error('Qwen attachment upload is unavailable.');
      const transfer=new DataTransfer();
      for(const f of uploads){
        const raw=atob(String(f.data||'').split(',').at(-1));
        transfer.items.add(new File([Uint8Array.from(raw,c=>c.charCodeAt(0))],String(f.name),{type:String(f.mime)}));
      }
      field.files=transfer.files;field.dispatchEvent(new Event('change',{bubbles:true}));
    }
    editor.focus();
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(editor,prompt);
    editor.dispatchEvent(new Event('input',{bubbles:true}));
    editor.dispatchEvent(new Event('change',{bubbles:true}));
    if(editor.value!==prompt)throw Error('Qwen draft did not match the prepared prompt. Nothing was sent.');
    state.prepared={nonce,prompt,notBefore:Date.now()+1200,preparedPath:path(),userIds:users.map(n=>n.getAttribute('data-msg-id')),assistantId,files:uploads.length};
    return {prepared:true,nonce,userCount:users.length,assistantCount:groups.length,assistantId,userId};
  }
  if(action==='submit'){
    const nonce=String(input.nonce||'');
    if(state.sent.has(nonce))return {submitted:true,duplicate:true,nonce};
    const p=state.prepared;
    if(p&&p.preparedPath!==path())throw Error('Qwen navigated to another thread. Nothing was sent.');
    if(!p||p.nonce!==nonce||editor.value!==p.prompt)throw Error('The prepared Qwen draft changed. Nothing was sent.');
    if(busy||!enabled(send)||assistantId!==p.assistantId||users.map(n=>n.getAttribute('data-msg-id')).join()!==p.userIds.join())throw Error('Qwen conversation changed before sending. Nothing was sent.');
    if(fileScope?.querySelector('.fileitem-file-error, .vision-item-container-uploading, .vision-item-container-error'))throw Error('Qwen attachments are not ready. Nothing was sent.');
    if(/Parsing\.\.\.|Uploading|Parsing failed|Upload failed|Invalid File/i.test(text(fileScope)))throw Error('Qwen attachments are not ready. Nothing was sent.');
    if(p.files&&fileScope.querySelectorAll('[aria-label="Remove file"]').length<p.files)throw Error('Wait for Qwen to accept every attachment. Nothing was sent.');
    state.sent.add(nonce);state.turn={...p,boundUser:null,boundPath:null};state.prepared=null;state.sources=null;state.thinking=null;
    // The observed desktop composer has a dedicated Enter handler. Use that
    // ordinary send interaction; mobile explicitly ignores Enter and uses Send.
    if(modelTrigger()?.classList.contains('wms-trigger')) {
      editor.focus();
      editor.dispatchEvent(new KeyboardEvent('keydown',{key:'Enter',code:'Enter',keyCode:13,which:13,bubbles:true,cancelable:true}));
    } else send.click();
    return {submitted:true,nonce};
  }
  if(action==='download_file'){
    if(!isOwned||!complete)throw Error('Wait for this Qwen response to finish before downloading.');
    const f=files()[Number(input.index)];
    if(!f)throw Error('Qwen does not expose that completed download.');
    f.node.click();return {downloadStarted:true};
  }
  throw Error('Unsupported Qwen Web action.');
}
