// DOM-only adapter. No cookies, authentication fields, private HTTP endpoints,
// model APIs, challenge solving, or automatic account rotation.
(action, input) => {
  'use strict';
  input = input ?? {};
  if (location.protocol !== 'https:' || location.hostname !== 'claude.ai' || location.port) {
    throw Error('Claude Web automation is limited to https://claude.ai. Complete sign-in in the visible window.');
  }
  if (window.top !== window) throw Error('Claude Web requires its top-level page.');
  const visible = element => element && !element.hidden && element.getClientRects().length > 0;
  const first = selectors => [...document.querySelectorAll(selectors)].find(visible);
  const all = selectors => [...document.querySelectorAll(selectors)].filter(visible);
  const text = element => String(element?.innerText ?? element?.textContent ?? '').replace(/\u00a0/g, ' ').trim();
  const stateKey = '__monocodeClaudeWebTurn';
  const state = window[stateKey] || (Object.defineProperty(window, stateKey, {value: {prepared: null, submissions: new Set(), lastSubmitted: null}, configurable: false}), window[stateKey]);
  const editor = first('[contenteditable="true"][role="textbox"], .ProseMirror[contenteditable="true"], textarea[placeholder*="Claude"], textarea[data-testid="chat-input"]');
  const composerForm = editor?.closest('form');
  // Claude's current uploader is a sibling of ChatComposer, not a form child.
  const composerScope = (() => {
    for (let node = editor?.parentElement; node && node !== document.body; node = node.parentElement) {
      if (node.querySelector('input[type="file"]')) return node;
    }
    return composerForm || editor?.closest('[data-cds="ChatComposer"]');
  })();
  const previewSelector = '[data-testid="attachment-preview"], [data-testid="file-thumbnail"], [data-testid="image-attachment"], [data-testid="file-attachment"], [data-testid="file-upload-preview"]';
  const previews = () => [...(composerScope?.querySelectorAll(previewSelector) ?? [])].filter(visible);
  // Claude converts one paste of 4096 UTF-8 bytes or more into a "PASTED"
  // attachment card instead of editor text. Cards produced by Monocode's own
  // insertion are tracked here so they never read as someone else's draft.
  const ownedCards = () => state.pastedCards ?? [];
  const isPastedCard = node => [node, ...node.querySelectorAll('*')].some(part => /^PASTED$/i.test(text(part)));
  const foreignPreviews = () => previews().filter(node => !ownedCards().includes(node));
  const attachmentDraft = () => !!composerScope && (
    foreignPreviews().length > 0 ||
    [...composerScope.querySelectorAll('input[type="file"]')].some(field => field.files?.length > 0)
  );
  const uploadReady = pending => {
    if (!pending?.files?.length) return !attachmentDraft();
    const shown = foreignPreviews();
    const uploading = composerScope?.querySelector('[role="progressbar"], [aria-busy="true"], [data-state="uploading"]');
    return !uploading && shown.length === pending.files.length &&
      pending.files.every(file => shown.some(node => text(node).includes(file.name) ||
        [node, ...node.querySelectorAll('[title], [aria-label], img[alt]')].some(child =>
          [child.title, child.getAttribute('aria-label'), child.getAttribute('alt')].includes(file.name))));
  };
  // ProseMirror represents each pasted plain-text line as a paragraph. WebKit's
  // innerText inserts two newlines between those paragraphs; textContent inserts
  // none. Read document line boundaries without changing literal whitespace.
  const documentText = root => {
    const block = node => node.nodeType === 1 && /^(P|DIV|PRE|H[1-6]|BLOCKQUOTE|LI|UL|OL)$/.test(node.tagName);
    const read = node => {
      if (node.nodeType === 3) return node.nodeValue || '';
      if (node.nodeType !== 1) return '';
      if (node.tagName === 'BR') return node.classList.contains('ProseMirror-trailingBreak') ? '' : '\n';
      let result = '', previousBlock = false, first = true;
      for (const child of node.childNodes) {
        const isBlock = block(child);
        if (!first && (previousBlock || isBlock)) result += '\n';
        result += read(child);
        previousBlock = isBlock;
        first = false;
      }
      return result;
    };
    return root ? read(root).replace(/\u00a0/g, ' ').trim() : '';
  };
  const draftCandidates = () => editor instanceof HTMLTextAreaElement ? [editor.value.trim()] : [text(editor), documentText(editor)];
  const draftMatches = prompt => draftCandidates().includes(prompt.trim());
  const stop = first('button[data-testid="stop-button"], button[aria-label="Stop response"], button[aria-label="Stop Response"], button[aria-label="Stop generating"], button[aria-label="Stop"]');
  const busy = !!stop || !!first('[data-is-streaming="true"]');
  const challenge = !!first('iframe[src*="challenges.cloudflare.com"], #challenge-running, #challenge-stage') || /^(just a moment|checking your browser)/i.test(document.title);
  const signIn = first('a[href="/login"], a[href^="/login?"], a[href="https://claude.ai/login"], button[data-testid="login-button"]');
  const loginRequired = !!signIn || /^\/(login|signup|verify)(\/|$)/.test(location.pathname);
  const authenticated = !!editor && !challenge && !loginRequired;
  const outermost = nodes => nodes.filter(node => !nodes.some(other => other !== node && other.contains(node)));
  const users = outermost(all('[data-testid="user-message"], [data-message-role="user"]'));
  let assistants = all('[data-testid="assistant-message"], [data-message-role="assistant"]');
  if (!assistants.length) assistants = all('.font-claude-response');
  // Nested selector matches represent one message, not several responses.
  assistants = outermost(assistants);
  const latest = assistants.at(-1);
  const turnIdentity = node => node?.closest('[data-turn-key], [data-message-id], [data-testid-message-id]');
  const messageId = node => {
    if (!node) return '';
    const stable = node.getAttribute('data-turn-key') || node.getAttribute('data-message-id') || node.getAttribute('data-testid-message-id');
    const container = turnIdentity(node);
    const ownUuid = (node.id || '').match(/(?:^|_)([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})(?:-hub-reply)?$/i)?.[1];
    const id = stable || ownUuid || container?.getAttribute('data-turn-key') || container?.getAttribute('data-message-id') || container?.getAttribute('data-testid-message-id') || node.id || '';
    // React's accessibility prefix changes on remount; the enclosing turn UUID
    // survives even when the rendered response body has no attributes of its own.
    return id.match(/(?:^|_)([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})(?:-hub-reply)?$/i)?.[1] || id;
  };
  const activitySelector = '[data-testid="thinking-block"], [data-testid="thinking-message"], [data-thinking="true"], [data-testid="tool-use"], [data-tool-use-id], [data-tool-name], [data-testid="tool-result"], [data-cds="TurnStatus"]';
  const modelButton = () => first('button[data-testid="model-selector-dropdown"], button[data-testid="model-selector"], button[aria-label="Select model"], button[aria-label="Choose model"], button[aria-label="Model selector"]');
  const thinkingControl = () => all('[role="switch"], [role="menuitemcheckbox"], button[aria-pressed], input[type="checkbox"]')
    .find(node => /^(?:extended )?thinking(?: mode)?$|^extended$/i.test(String(node.getAttribute('aria-label') || node.getAttribute('data-testid') || text(node)).trim()));
  const checked = node => {
    if (!node) return null;
    const state = node.getAttribute('aria-checked') ?? node.getAttribute('aria-pressed');
    return state === 'true' ? true : state === 'false' ? false : node instanceof HTMLInputElement ? node.checked : null;
  };
  const modelMenu = () => {
    const button = modelButton();
    if (!button || button.getAttribute('aria-expanded') !== 'true') return null;
    const linked = document.getElementById(button.getAttribute('aria-controls') || '');
    if (linked && visible(linked)) return linked;
    const menus = all('[role="menu"], [role="listbox"]');
    return menus.length === 1 ? menus[0] : null;
  };
  const enabled = node => visible(node) && !node.disabled && node.getAttribute('aria-disabled') !== 'true';
  const optionLabel = node => {
    const leaf = (node?.hasAttribute('data-model-id') || node?.hasAttribute('data-effort-id')) ? [...node.querySelectorAll('span')].find(span =>
      !span.children.length && !span.closest('[data-cds="Icon"], [data-cds="Badge"]') && text(span)) : null;
    return String(node?.getAttribute('data-model-name') || text(leaf || node)).replace(/\s+/g, ' ').trim();
  };
  const modelOptions = () => {
    const menu = modelMenu();
    if (!menu) return [];
    return [...menu.querySelectorAll('[role="menuitemradio"][data-model-id], [role="option"], [data-testid^="model-option-"], [role="menuitem"]')]
      .filter(node => enabled(node) && node.tagName !== 'A' && !node.hasAttribute('aria-haspopup') &&
        !node.matches('[role="menuitemcheckbox"], [role="switch"]') &&
        (!node.hasAttribute('data-model-id') || node.getAttribute('role') === 'menuitemradio') &&
        !/^(?:Effort|Thinking|More models|Upgrade)(?:\s|$)/i.test(optionLabel(node)));
  };
  const modelLabel = () => {
    const button = modelButton();
    return String(button?.getAttribute('data-model-name') || text(button?.querySelector('.truncate') || button)).replace(/\s+/g, ' ').trim().slice(0, 100);
  };
  const effortTrigger = () => [...(modelMenu()?.querySelectorAll('[role="menuitem"][aria-haspopup="menu"]') || [])]
    .find(node => /^(?:Effort|Thinking)$/i.test(text(node.firstElementChild) || text(node))); 
  const effortOptions = () => {
    const trigger = effortTrigger();
    const linked = document.getElementById(trigger?.getAttribute('aria-controls') || '');
    const groups = all('[role="radiogroup"][aria-label="Thinking effort"], [role="group"][aria-label="Thinking effort"], [role="radiogroup"][aria-label="Reasoning effort"]');
    if (linked && visible(linked)) groups.push(linked);
    return [...new Set(groups.flatMap(group => [...group.querySelectorAll('[role="radio"], [role="menuitemradio"]')]))].filter(enabled);
  };
  const controls = () => ({
    modelLabel: modelLabel(), modelMenuAvailable: !!modelButton(),
    modelOptions: modelOptions().map(optionLabel).filter(Boolean).slice(0, 40),
    thinkingAvailable: !!thinkingControl(), thinkingEnabled: checked(thinkingControl()),
    effortMenuAvailable: !!effortTrigger(),
    effortLabel: text(modelButton()?.querySelector('.text-muted')).replace(/\s+/g, ' ').trim(),
    effortOptions: effortOptions().map(node => ({label:optionLabel(node), selected:checked(node) === true})),
  });
  const responseText = (element, omitActivity = true) => {
    const content = node => {
      if (node.nodeType === 3) return node.nodeValue || '';
      if (node.nodeType !== 1) return '';
      const tag = node.tagName;
      if (omitActivity && node !== element && node.matches(activitySelector)) return '';
      if (node.hidden || node.getAttribute('aria-hidden') === 'true' || node.classList.contains('sr-only') || node.getAttribute('role') === 'toolbar' || ['BUTTON', 'SCRIPT', 'STYLE', 'SVG', 'TEXTAREA', 'TIME'].includes(tag)) return '';
      if (tag === 'PRE') {
        const body = node.querySelector('code') || node;
        const code = body.textContent || '';
        const language = [...body.classList].find(name => name.startsWith('language-'))?.slice(9).replace(/[^\w+-]/g, '') || '';
        const runs = code.match(/`+/g) || [];
        const fence = '`'.repeat(Math.max(3, ...runs.map(run => run.length + 1)));
        return '\n\n' + fence + language + '\n' + code.replace(/\n$/, '') + '\n' + fence + '\n\n';
      }
      if (tag === 'TABLE') {
        const rows=[...node.querySelectorAll('tr')].map(row=>[...row.children].filter(cell=>['TD','TH'].includes(cell.tagName)).map(cell=>[...cell.childNodes].map(content).join('').trim().replace(/\n+/g,' ').replace(/\|/g,'\\|')));
        if (!rows.length) return '';
        const width=Math.max(...rows.map(row=>row.length));
        const lines=rows.map(row=>'| '+Array.from({length:width},(_,i)=>row[i]||'').join(' | ')+' |');
        lines.splice(1,0,'| '+Array(width).fill('---').join(' | ')+' |');
        return '\n\n'+lines.join('\n')+'\n\n';
      }
      if (tag === 'BR') return '\n';
      const inner = [...node.childNodes].map(content).join('');
      if (tag === 'A') {
        const href=node.getAttribute('href') || '';
        if (/^https?:\/\//i.test(href)) return '['+inner.replace(/[\[\]]/g,'\\$&').trim()+']('+href.replace(/[()\s]/g,c=>encodeURIComponent(c))+')';
      }
      if (['STRONG','B'].includes(tag)) return '**'+inner+'**';
      if (['EM','I'].includes(tag)) return '*'+inner+'*';
      if (tag === 'CODE') return '`' + inner.replace(/`/g, '\\`') + '`';
      if (/^H[1-6]$/.test(tag)) return '\n\n' + '#'.repeat(Number(tag[1])) + ' ' + inner + '\n\n';
      if (tag === 'LI') return '\n- ' + inner.trim();
      if (tag === 'TH' || tag === 'TD') return inner + ' | ';
      if (tag === 'TR') return '\n' + inner;
      if (['P', 'DIV', 'SECTION', 'UL', 'OL', 'BLOCKQUOTE', 'TABLE'].includes(tag)) return '\n\n' + inner + '\n\n';
      return inner;
    };
    return element ? content(element).replace(/\n{3,}/g, '\n\n').replace(/\u00a0/g, ' ').trim() : '';
  };
  const activity = () => {
    if (!latest) return [];
    const nodes = outermost([...latest.querySelectorAll(activitySelector)].filter(visible));
    const legacy = nodes.filter(node=>!node.matches('[data-cds="TurnStatus"]'));
    const modern=[];
    for (const group of nodes.filter(node=>node.matches('[data-cds="TurnStatus"]'))) {
      // Open only our response's ordinary visible disclosure. This exposes the
      // same search/working summaries available by clicking the website.
      if (input.nonce && ownsResponse(String(input.nonce), input.expectedUrl)) {
        const toggle=group.querySelector('[data-cds-row-toggle][aria-expanded="false"]');
        if(toggle && !toggle.disabled && toggle.getAttribute('aria-disabled')!=='true') toggle.click();
      }
      const steps=[...group.querySelectorAll('[data-cds="TurnStatusStep"]')].filter(visible);
      for (const step of steps) {
        const label=text(step.querySelector('[data-morph-key] [dir="auto"]') || step.querySelector('[data-morph-key]'));
        const row=step.querySelector('[data-cds-row-title]');
        const query=row?.getAttribute('data-cds-row-title') || '';
        const tool=/^(?:search(?:ed|ing)?|fetch(?:ed|ing)?|read(?:ing)?|brows(?:ed|ing)?|r(?:an|unning)|us(?:ed|ing))\b/i.test(label);
        const flag=step.getAttribute('data-state') || group.getAttribute('data-state');
        const state=/^(done|complete|completed|success)$/i.test(flag)||!busy?'completed':/^(error|failed)$/i.test(flag)?'failed':'running';
        modern.push({id:step.getAttribute('data-step-key') || step.id || 'website-step-'+modern.length,kind:tool?'tool':'thinking',name:/search/i.test(label)?'Web search':label,text:query || responseText(step,false) || label,state});
      }
      if (!steps.length) {
        const label=text(group.querySelector('[data-morph-key] [dir="auto"]') || group.querySelector('[data-morph-key]'));
        if(label) modern.push({id:group.getAttribute('data-item-key')||'website-status',kind:'thinking',name:'Thinking',text:label,state:busy?'running':'completed'});
      }
    }
    return modern.concat(legacy.slice(0, 100).map((node, index) => {
      const thinking = node.matches('[data-testid="thinking-block"], [data-testid="thinking-message"], [data-thinking="true"]');
      const flag = node.getAttribute('data-status') || node.getAttribute('data-state') || '';
      const failed = /^(error|failed)$/i.test(flag);
      const running = /^(running|pending|in_progress|streaming)$/i.test(flag);
      const complete = !running && (/^(complete|completed|done|success|error|failed)$/i.test(flag) || !busy || index < nodes.length - 1 || !!responseText(latest));
      return {
        id: node.getAttribute('data-tool-use-id') || node.getAttribute('data-message-id') || node.id || `${thinking ? 'thinking' : 'tool'}-${index}`,
        kind: thinking ? 'thinking' : 'tool',
        name: thinking ? 'Thinking' : String(node.getAttribute('data-tool-name') || node.getAttribute('aria-label') || node.querySelector('summary')?.textContent || 'Claude Web activity').trim().slice(0, 200),
        text: responseText(node, false).slice(0, 65536),
        state: failed ? 'failed' : complete ? 'completed' : 'running',
      };
    }));
  };
  const sendButton = () => {
    const form = editor?.closest('form');
    const scope = form || document;
    const selectors = 'button[data-testid="send-button"], button[aria-label="Send message"], button[aria-label="Send Message"], button[aria-label="Send"]' + (form ? ', button[type="submit"]' : '');
    return [...scope.querySelectorAll(selectors)].find(button => visible(button) && !button.disabled && button.getAttribute('aria-disabled') !== 'true');
  };
  const completionScope = latest ? turnIdentity(latest) || latest : null;
  const explicitlyComplete = !busy && !!latest && (
    latest.getAttribute('data-is-streaming') === 'false' ||
    latest.getAttribute('data-is-complete') === 'true' ||
    [...completionScope.querySelectorAll('button[data-testid="action-bar-copy"], button[aria-label="Copy response"], button[aria-label="Copy message"], button[aria-label="Retry"], button[aria-label="Regenerate"]')].some(button => visible(button) && !button.closest('[data-testid="user-message"], [data-message-role="user"]') && (latest.contains(button) || !!(latest.compareDocumentPosition(button) & Node.DOCUMENT_POSITION_FOLLOWING)))
  );
  const alerts = all('[role="alert"], [data-testid="usage-limit"], [data-testid="error-message"]')
    .filter(node => !node.closest('[data-testid="assistant-message"], [data-message-role="assistant"], .font-claude-response'));
  const alert = alerts.map(text).filter(Boolean).join('\n').slice(0, 2000);
  const limit = /(?:usage|message|rate) limit|limit (?:reached|exceeded)|out of (?:messages|usage)|try again (?:at|in)|more messages (?:at|in)/i.test(alert);
  const historyUnchanged = pending =>
    users.length === pending.userCount && assistants.length === pending.assistantCount &&
    messageId(users.at(-1)) === (pending.lastUserId ?? '') &&
    messageId(latest) === (pending.assistantId ?? '');
  // A PASTED card is what Claude's composer keeps after a single large paste.
  // Only an empty composer holding nothing but such cards can belong to a
  // Monocode insertion that was interrupted before it became draft text.
  const stalePastedDraft = () => {
    const pending = state.prepared;
    if (!pending?.prompt || pending.editor !== editor) return false;
    // Only a paste of 4096 bytes or more becomes a card, so a shorter prepared
    // prompt cannot own one.
    if (utf8Length(pending.prompt) < 4096) return false;
    if (draftCandidates().some(candidate => candidate.length > 0)) return false;
    const cards = previews();
    return cards.length > 0 && cards.every(isPastedCard) &&
      [...(composerScope?.querySelectorAll('input[type="file"]') ?? [])].every(field => !field.files?.length);
  };
  const recoverableDraft = () => {
    const pending = state.prepared;
    return !!pending && pending.editor === editor && !state.submissions.has(pending.nonce) &&
      !pending.files?.length && (attachmentDraft() ? stalePastedDraft() : draftMatches(pending.prompt)) &&
      historyUnchanged(pending);
  };
  const utf8Length = value => {
    let bytes = 0;
    for (const character of value) {
      const code = character.codePointAt(0);
      bytes += code < 0x80 ? 1 : code < 0x800 ? 2 : code < 0x10000 ? 3 : 4;
    }
    return bytes;
  };
  // One paste of 4096 bytes or more becomes a PASTED card instead of draft
  // text, so a long prompt is pasted in pieces that stay under that threshold.
  // Pieces end on a newline when one is reasonably close, keeping the pasted
  // document line structure identical to a single paste.
  const PASTE_LIMIT = 3000;
  const pasteChunks = value => {
    const chunks = [];
    let rest = value;
    while (utf8Length(rest) > PASTE_LIMIT) {
      let bytes = 0, cut = 0;
      for (const character of rest) {
        const code = character.codePointAt(0);
        const width = code < 0x80 ? 1 : code < 0x800 ? 2 : code < 0x10000 ? 3 : 4;
        if (bytes + width > PASTE_LIMIT) break;
        bytes += width;
        cut += character.length;
      }
      const slice = rest.slice(0, cut);
      const newline = slice.lastIndexOf('\n');
      const take = newline > 0 && newline >= cut / 2 ? newline + 1 : cut;
      chunks.push(rest.slice(0, take));
      rest = rest.slice(take);
    }
    if (rest) chunks.push(rest);
    return chunks;
  };
  const selectComposer = collapse => {
    const range = document.createRange();
    range.selectNodeContents(editor);
    if (collapse) range.collapse(false);
    const selection = window.getSelection();
    selection.removeAllRanges();
    selection.addRange(range);
  };
  const pasteText = value => {
    if (typeof DataTransfer !== 'function' || typeof ClipboardEvent !== 'function') return false;
    const data = new DataTransfer();
    data.setData('text/plain', value);
    const paste = new ClipboardEvent('paste', {bubbles: true, cancelable: true, clipboardData: data});
    editor.dispatchEvent(paste);
    return paste.defaultPrevented;
  };
  const removeCards = cards => {
    for (const card of cards) {
      const remove = [...card.querySelectorAll('button[aria-label^="Remove"]')].find(visible);
      if (remove) remove.click(); else card.remove();
    }
  };
  const clearComposerText = () => {
    if (!editor) return;
    if (editor instanceof HTMLTextAreaElement) {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set.call(editor, '');
      editor.dispatchEvent(new InputEvent('input', {bubbles: true, inputType: 'deleteContentBackward', data: null}));
      return;
    }
    selectComposer(false);
    let cleared = false;
    try { cleared = document.execCommand('delete'); } catch {}
    if (!cleared && draftCandidates().some(candidate => candidate.length > 0)) {
      editor.textContent = '';
      editor.dispatchEvent(new InputEvent('input', {bubbles: true, inputType: 'deleteContentBackward', data: null}));
    }
  };
  // Undo only what this call inserted: the cards it created and the text it
  // typed. A failed prepare must never leave a draft that blocks later sends.
  const restoreComposer = nonce => {
    const cards = ownedCards();
    if (cards.length) {
      removeCards(cards);
      state.pastedCards = [];
    }
    clearComposerText();
    if (state.prepared && state.prepared.nonce === nonce) state.prepared = null;
  };
  const insertPrompt = prompt => {
    if (editor instanceof HTMLTextAreaElement) {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set.call(editor, prompt);
      editor.dispatchEvent(new InputEvent('input', {bubbles: true, inputType: 'insertText', data: prompt}));
      return draftMatches(prompt);
    }
    const known = previews();
    const chunks = pasteChunks(prompt);
    for (let index = 0; index < chunks.length; index++) {
      const prefix = chunks.slice(0, index).join('');
      const expected = prefix + chunks[index];
      // The first piece replaces any content; later pieces follow the caret
      // the editor placed after the previous insert, like normal typing.
      if (index === 0) selectComposer(false);
      const handled = pasteText(chunks[index]);
      if (draftMatches(expected)) continue;
      const created = previews().filter(node => !known.includes(node));
      if (created.length) {
        // The composer still turned a piece into a PASTED card. Discard it and
        // insert the whole prompt through the editor command instead.
        state.pastedCards = ownedCards().concat(created);
        removeCards(created);
        state.pastedCards = ownedCards().filter(node => !created.includes(node));
        if (created.some(card => card.isConnected)) return false;
        clearComposerText();
        if (draftCandidates().some(candidate => candidate.length > 0)) return false;
        selectComposer(false);
        return !!document.execCommand('insertText', false, prompt) && draftMatches(prompt);
      }
      // The editor ignored the paste (no handler and no change): only then fall
      // back to its own insert command, and never insert the same piece twice.
      if (handled || !draftCandidates().some(candidate => candidate === prefix)) return false;
      if (!document.execCommand('insertText', false, chunks[index])) return false;
      if (!draftMatches(expected)) return false;
    }
    return draftMatches(prompt);
  };
  const ownsResponse = (nonce, expectedUrl) => {
    const accepted=state.lastSubmitted;
    const pathMatches=accepted && (accepted.path===location.pathname || ((accepted.path==='/new'||accepted.path==='/') && /^\/chat\/[0-9a-f-]{36}\/?$/i.test(location.pathname)));
    if(accepted?.nonce!==nonce || !state.submissions.has(nonce) || !pathMatches || (expectedUrl && expectedUrl!==location.origin+location.pathname))return false;
    const user=users.at(-1),id=messageId(user);
    const body = user?.cloneNode(true);
    if (accepted.files?.length) {
      body?.querySelectorAll('[data-testid="attachment-preview"], [data-testid="file-thumbnail"], [data-testid="image-attachment"], [data-testid="file-attachment"], [data-testid="file-upload-preview"]').forEach(node => node.remove());
    }
    const candidates=[text(body),documentText(body),responseText(body,false)];
    const plain = value => value.replace(/\s+/gu,' ').trim();
    // Letters and digits only. Bullets, bare asterisks, trailing spaces and other
    // punctuation that the website renders differently never change identity.
    const loose = value => value.normalize('NFKC').replace(/[^\p{L}\p{N}]+/gu, '').toLowerCase();
    const sameText = (shown, sent) => {
      if (plain(shown) === plain(sent)) return true;
      const a = loose(shown), b = loose(sent);
      if (!a || !b) return false;
      if (a === b) return true;
      // Long pastes may be re-flowed in the middle. The caller has already proved
      // this is the one new user message, so require both ends to agree.
      const edge = 200;
      return Math.min(a.length, b.length) >= edge * 2 && a.slice(0, edge) === b.slice(0, edge) && a.slice(-edge) === b.slice(-edge);
    };
    // The website renders submitted Markdown, unlike the editable plain-text
    // draft verified before clicking Send. Compare the full rendered text too.
    const expected = [accepted.prompt, accepted.renderedPrompt, accepted.renderedInlinePrompt].filter(value => typeof value === 'string' && value.trim());
    if (!candidates.some(value => expected.some(prompt => sameText(value, prompt)))) return false;
    if(accepted.userIds && accepted.userIds.length===accepted.userCount && id) {
      if(accepted.userIds.includes(id) || (accepted.boundUserId && accepted.boundUserId!==id))return false;
      accepted.boundUserId=id;
      return true;
    }
    return users.length===accepted.userCount+1;
  };
  const accepted = state.lastSubmitted;
  // The normal Stop control appearing and then disappearing is a completion
  // signal only after our exact submitted user message appears. An old copy
  // button or a quiet page alone never completes a new request.
  if (action === 'status' && accepted && ownsResponse(accepted.nonce) && busy) accepted.wasBusy = true;
  const newAssistant = accepted && (accepted.assistantId && messageId(latest) ? messageId(latest)!==accepted.assistantId : assistants.length>accepted.assistantCount);
  const completedTransition = !busy && accepted?.wasBusy && ownsResponse(accepted.nonce) && newAssistant;
  // Only file controls rendered in the owned assistant message qualify.
  // Ordinary links and file names in prose are never treated as file bytes.
  const generatedFiles = () => outermost([...(latest?.querySelectorAll(
    '[data-testid="file-card-block"], [data-file-row-card], [data-cds="MessageAttachmentsFile"], [data-testid="file-thumbnail"], [data-testid="file-attachment"], a[download]'
  ) || [])].filter(visible));
  if (action === 'download_file') {
    if (!authenticated || busy || !ownsResponse(String(input.nonce), input.expectedUrl) ||
        messageId(latest) !== input.assistantId || !newAssistant) throw Error('The generated file no longer belongs to this response.');
    const files = generatedFiles();
    const card = files[input.index];
    if (!card || !Number.isInteger(input.index)) throw Error('The generated file is no longer available.');
    // Claude's file cards expose a direct Download control ("Download <name>").
    // Its wrapper is collapsed until hover, so click the button itself.
    const downloadControl = [...card.querySelectorAll('button[aria-label], a[aria-label], [role="button"][aria-label]')]
      .find(node => /^download\b/i.test(node.getAttribute('aria-label') || ''));
    if (downloadControl) {
      downloadControl.click();
      return {downloadStarted:true};
    }
    const directSelector = 'a[download], a[href*="/files/"], a[href^="blob:"]';
    const link = card.matches(directSelector) ? card : card.querySelector(directSelector);
    if (link) {
      const url = new URL(link.href, location.href);
      if (!(url.origin === location.origin || (url.protocol === 'blob:' && url.origin === location.origin))) throw Error('The file download points outside Claude.');
      link.setAttribute('download', link.getAttribute('download') || '');
      link.click();
      return {downloadStarted:true};
    }
    const key = String(input.nonce) + ':' + input.index;
    const previewScopes = () => all('[role="dialog"], [data-testid="file-preview"], [data-testid="artifact-panel"], [data-cds="ArtifactPanel"]');
    const previewSignature = () => previewScopes().map(text).join('\n');
    if (state.openedFile !== key) {
      const control = card.matches('button, a[href], [role="button"]') ? card : (card.querySelector('button, [role="button"], [data-cds="CardLink"]') || card);
      if (!control) throw Error('Claude exposes no download control for this file.');
      state.openedFile = key;
      state.previousFilePreview = previewSignature();
      control.click();
      return {opening:true};
    }
    const scopes = previewScopes();
    const label = text(card.querySelector('bdi, [data-cds="CardLink"]') || card).split('\n')[0].trim();
    if (scopes.length && state.previousFilePreview && previewSignature() === state.previousFilePreview &&
        !scopes.some(scope => [...scope.querySelectorAll('h1,h2,h3,[role="heading"]')].some(heading => text(heading) === label))) return {opening:true};
    if (!scopes.length) scopes.push(document);
    const controls = [...new Set(scopes.flatMap(scope => [...scope.querySelectorAll('button, a[download], [role="menuitem"]')]))]
      .filter(node => enabled(node) && /^(download|download file)$/i.test(node.getAttribute('aria-label') || text(node)));
    if (controls.length !== 1) return {opening:true};
    controls[0].click();
    return {downloadStarted:true};
  }
  const tokenMessages = () => { let characters = 0; return [...users, ...assistants]
    .sort((a, b) => a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING ? -1 : 1)
    .map(node => {
      const role = users.includes(node) ? 'user' : 'assistant';
      const read = output => {
        const copy = node.cloneNode(true);
        const excluded = output ? '[data-testid="tool-result"], [data-tool-result-id]' : '[data-testid="thinking-block"], [data-testid="thinking-message"], [data-thinking="true"]';
        copy.querySelectorAll(excluded).forEach(part => part.remove());
        return responseText(copy, false);
      };
      const message = {role, context: read(false), output: role === 'assistant' ? read(true) : ''};
      characters += message.context.length + message.output.length;
      if (characters > 256 * 1024) throw Error('Local usage observation exceeds its size budget');
      return message;
    }); };
  const status = () => ({
    url: location.href, authenticated, loginRequired, editor: !!editor, busy, challenge, alert, limit,
    owned: input.nonce ? ownsResponse(String(input.nonce), input.expectedUrl) : null,
    assistantText: responseText(latest),
    assistantMarkdown: responseText(latest),
    activity: activity(), controls: controls(),
    generatedFileCount: generatedFiles().length,
    // Meter extraction is optional: an unusual/large page must never prevent
    // the owned answer from reaching the native transcript.
    tokenMessages: input.includeUsage && !busy ? (() => { try { return tokenMessages(); } catch { return undefined; } })() : undefined,
    tokenTexts: input.includeTokens && !busy ? [...users, ...assistants].map(node => responseText(node)).filter(Boolean) : undefined,
    assistantId: messageId(latest),
    userId: messageId(users.at(-1)),
    userOwnership: input.nonce && ownsResponse(String(input.nonce), input.expectedUrl) && state.lastSubmitted?.boundUserId ? 'identity' : 'count',
    assistantCount: assistants.length,
    userCount: users.length,
    recoverableDraft: recoverableDraft(),
    draft: attachmentDraft() || draftCandidates().some(candidate => candidate.length > 0),
    sendReady: authenticated && !busy && uploadReady(state.prepared) && !!editor && !!sendButton(),
    complete: explicitlyComplete || !!completedTransition,
  });
  if (action === 'usage_snapshot') {
    if (busy || !ownsResponse(String(input.nonce || ''), input.expectedUrl)) return {unavailable: true};
    try { return {url: location.origin + location.pathname, assistantId: messageId(latest), tokenMessages: tokenMessages()}; }
    catch { return {unavailable: true}; }
  }
  if (action === 'status') return status();
  if (challenge) throw Error('Complete the browser check in the visible Claude Web window.');
  if (!authenticated) throw Error('Sign in to Claude in the visible Claude Web window before sending.');
  if (action === 'open_model_menu' || action === 'select_model' || action === 'set_thinking' || action === 'set_effort' || action === 'open_effort_menu') {
    if (input.expectedUrl && input.expectedUrl !== location.origin + location.pathname) throw Error('Open this conversation in Claude Web before changing its controls.');
    if (busy) throw Error('Wait for Claude to finish before changing its model or thinking controls.');
    if (action === 'open_model_menu') {
      const button = modelButton();
      if (!button || button.disabled || button.getAttribute('aria-disabled') === 'true') throw Error('The website model selector is unavailable. Open the visible Claude composer to choose a model.');
      if (button.getAttribute('aria-expanded') !== 'true') button.click();
    } else if (action === 'open_effort_menu') {
      const trigger = effortTrigger();
      if (!trigger || !enabled(trigger)) throw Error('The website does not expose a thinking effort menu.');
      if (trigger.getAttribute('aria-expanded') !== 'true' && !trigger.hasAttribute('data-popup-open')) trigger.click();
    } else if (action === 'select_model') {
      const requested = String(input.model || '').trim();
      if (!requested) throw Error('Choose a model reported by the website.');
      if (modelLabel() !== requested) {
        const matches = modelOptions().filter(node => optionLabel(node) === requested);
        if (matches.length !== 1) throw Error('The requested model is not uniquely available in the visible website menu. Open the selector and choose a reported option.');
        matches[0].click();
      }
    } else if (action === 'set_effort') {
      const matches = effortOptions().filter(node => optionLabel(node) === String(input.effort || ''));
      if (matches.length !== 1) throw Error('This thinking level is not uniquely available in the website controls.');
      if (checked(matches[0]) !== true) matches[0].click();
    } else {
      if (typeof input.enabled !== 'boolean') throw Error('Thinking must be enabled or disabled explicitly.');
      const toggle = thinkingControl();
      const current = checked(toggle);
      if (!toggle || toggle.disabled || toggle.getAttribute('aria-disabled') === 'true' || current === null) throw Error('This website model does not expose an available Thinking toggle. Open its model menu to inspect the supported options.');
      if (current !== input.enabled) toggle.click();
    }
    return {controls: controls()};
  }
  if (action === 'stop') {
    const nonce = String(input.nonce ?? '');
    const owned = ownsResponse(nonce, input.expectedUrl);
    if (stop && owned) stop.click();
    return {stopped: !!stop && !!owned};
  }
  if (action === 'prepare') {
    if (busy) throw Error('Claude is already responding in this account. Wait for it to finish.');
    if (limit) throw Error(alert || 'Claude Web usage limit reached.');
    if (attachmentDraft()) {
      // A previous Monocode insertion was converted into a PASTED card. Only
      // that card, and only in an otherwise empty composer, is discarded.
      if (!stalePastedDraft()) throw Error('The web composer contains an attachment draft. Send it directly in the visible window or clear it before sending from Monocode.');
      const cards = previews();
      state.pastedCards = ownedCards().concat(cards);
      removeCards(cards);
      state.pastedCards = ownedCards().filter(node => !cards.includes(node));
      if (attachmentDraft()) throw Error('The web composer contains an attachment draft. Send it directly in the visible window or clear it before sending from Monocode.');
    }
    const prompt = String(input.prompt ?? '');
    const nonce = String(input.nonce ?? '');
    if (!prompt.trim() || !nonce || nonce.length > 150) throw Error('A prompt and request identity are required.');
    if (state.submissions.has(nonce)) throw Error('This request was already submitted. Check the existing response before retrying.');
    const existing = draftCandidates().some(candidate => candidate.length > 0);
    if (existing && !recoverableDraft()) {
      throw Error('The web composer contains an unsent draft. Send or clear it in the visible window first.');
    }
    const files = input.files ?? [];
    if (!Array.isArray(files) || files.length > 20) throw Error('Invalid attachment list. Nothing was sent.');
    if (existing && !files.length && recoverableDraft() && draftMatches(prompt)) {
      state.prepared = {...state.prepared, nonce, prompt};
      return {prepared:true, nonce, userCount:users.length, assistantCount:assistants.length, assistantId:messageId(latest), userId:messageId(users.at(-1))};
    }
    let field = null, transfer = null;
    if (files.length) {
      const local = [...(composerScope?.querySelectorAll('input[type="file"]') ?? [])];
      const candidates = local.length ? local : [...document.querySelectorAll('input[type="file"]')];
      const available = candidates.filter(node => !node.disabled && (!node.form || node.form === composerForm));
      if (available.length !== 1 || (!available[0].multiple && files.length > 1))
        throw Error('Claude Web file upload control is unavailable for these files. Nothing was sent.');
      field = available[0];
      if (field.files?.length) throw Error('The web uploader contains an attachment draft. Nothing was sent.');
      transfer = new DataTransfer();
      for (const file of files) {
        if (typeof file.name !== 'string' || !file.name || typeof file.mime !== 'string' || typeof file.data !== 'string')
          throw Error('Invalid attachment data. Nothing was sent.');
        const bytes = Uint8Array.from(atob(file.data), c => c.charCodeAt(0));
        transfer.items.add(new File([bytes], file.name, {type: file.mime}));
      }
    }
    state.prepared = {nonce, prompt, renderedPrompt:typeof input.renderedPrompt==='string'?input.renderedPrompt:null, renderedInlinePrompt:typeof input.renderedInlinePrompt==='string'?input.renderedInlinePrompt:null, editor, userCount: users.length, assistantCount: assistants.length, assistantId:messageId(latest), userIds:users.map(messageId).filter(Boolean), lastUserId:messageId(users.at(-1))};
    editor.focus();
    let inserted = false;
    try {
      inserted = insertPrompt(prompt);
    } catch (error) {
      restoreComposer(nonce);
      throw error;
    }
    if (!inserted) {
      restoreComposer(nonce);
      throw Error('The Claude web draft did not match the prepared prompt. The message was not sent.');
    }
    state.prepared = {nonce, prompt, renderedPrompt:typeof input.renderedPrompt==='string'?input.renderedPrompt:null, renderedInlinePrompt:typeof input.renderedInlinePrompt==='string'?input.renderedInlinePrompt:null, editor, userCount: users.length, assistantCount: assistants.length, assistantId:messageId(latest), userIds:users.map(messageId).filter(Boolean), lastUserId:messageId(users.at(-1))};
    if (files.length) {
      state.prepared.files = files.map(({name, mime}) => ({name, mime}));
      field.files = transfer.files;
      field.dispatchEvent(new Event('change', {bubbles: true}));
    }
    return {prepared: true, nonce, userCount: users.length, assistantCount: assistants.length, assistantId:messageId(latest), userId:messageId(users.at(-1))};
  }
  if (action === 'submit') {
    const nonce = String(input.nonce ?? '');
    if (state.submissions.has(nonce)) return {submitted: true, duplicate: true, nonce};
    const pending = state.prepared;
    if (!pending || pending.nonce !== nonce || pending.editor !== editor) throw Error('The prepared Claude Web draft changed. No message was sent.');
    if (!uploadReady(pending)) throw Error('The web attachments changed or are still uploading. No message was sent.');
    const stableHistory=pending.userIds?.length===pending.userCount && users.every(node=>messageId(node)) && assistants.every(node=>messageId(node)) && (pending.userCount===0||pending.lastUserId) && (pending.assistantCount===0||pending.assistantId);
    if (busy || (stableHistory ? messageId(users.at(-1))!==pending.lastUserId || messageId(latest)!==pending.assistantId : users.length !== pending.userCount || assistants.length !== pending.assistantCount)) {
      throw Error('The Claude web conversation changed before submission. Check it before retrying.');
    }
    if (!draftMatches(pending.prompt)) throw Error('The Claude web draft was edited. No message was sent.');
    if (limit) throw Error(alert || 'Claude Web usage limit reached.');
    const send = sendButton();
    if (!send) throw Error('Claude Web send control is unavailable. The draft is still in the visible window.');
    // Record acceptance before clicking. A callback failure or a repeated host
    // call must never send the same prepared message twice.
    state.submissions.add(nonce);
    state.lastSubmitted = {nonce, files: pending.files, prompt: pending.prompt, renderedPrompt:pending.renderedPrompt, renderedInlinePrompt:pending.renderedInlinePrompt, userCount: pending.userCount, assistantCount: pending.assistantCount, assistantId:pending.assistantId, path: location.pathname, wasBusy: false, userIds:pending.userIds};
    state.prepared = null;
    send.click();
    return {submitted: true, nonce, userCount: pending.userCount, assistantCount: pending.assistantCount};
  }
  throw Error('Unsupported Claude Web action.');
}
