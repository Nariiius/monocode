import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { Window } from "happy-dom";

const script = readFileSync(
  new URL("../crates/monocode-core/src/provider/claude_web_page.js", import.meta.url),
  "utf8",
);

function fixture(url = "https://claude.ai/new", rich = false, options = {}) {
  const window = new Window({ url });
  window.document.body.innerHTML = `<form>${rich
    ? '<div class="ProseMirror" contenteditable="true" role="textbox"></div>'
    : '<textarea data-testid="chat-input"></textarea>'
  }<button aria-label="Send message" type="button">Send</button></form>`;
  window.HTMLElement.prototype.getClientRects = () => [{ width: 300, height: 40 }];
  const editor = window.document.querySelector(rich ? ".ProseMirror" : "textarea");
  let submissions = 0;
  window.document.querySelector("button").addEventListener("click", () => submissions++);
  window.document.execCommand = (command, _, prompt) => {
    assert.equal(command, "insertText");
    editor.textContent = prompt;
    editor.dispatchEvent(new window.InputEvent("input", { bubbles: true }));
    return true;
  };
  // Claude's composer turns one paste of 4096 UTF-8 bytes or more into a
  // "PASTED" attachment card instead of editor text.
  const cards = () => [...window.document.querySelectorAll('[data-testid="file-thumbnail"]')];
  const addCard = () => {
    editor.closest("form").insertAdjacentHTML(
      "beforeend",
      '<div data-testid="file-thumbnail"><span>PASTED</span><span>Pasted text</span><button aria-label="Remove" type="button">x</button></div>',
    );
    const card = cards().at(-1);
    card.querySelector("button").addEventListener("click", () => card.remove());
    return card;
  };
  if (options.pasteLimit) {
    editor.addEventListener("paste", event => {
      const value = event.clipboardData.getData("text/plain");
      event.preventDefault();
      if (Buffer.byteLength(value, "utf8") >= options.pasteLimit) {
        addCard();
        return;
      }
      editor.textContent += value;
      editor.dispatchEvent(new window.InputEvent("input", { bubbles: true }));
    });
  }
  const run = window.eval(`(${script})`);
  return { window, editor, run, submissions: () => submissions, cards, addCard };
}

// A prompt shaped like Monocode's carried context: several kilobytes, so one
// paste would become a PASTED card instead of draft text.
const largePrompt = [
  "<monocode_web_context>",
  "This conversation is carried from Monocode into Claude's website.",
  ...Array.from({ length: 120 }, (_, index) => `- Context line ${index + 1}: keep this paragraph exactly as written.`),
  "</monocode_web_context>",
  "",
  "do it pls",
].join("\n");

test("draft preparation submits once even if the host repeats its call", () => {
  const f = fixture();
  assert.equal(f.run("status").authenticated, true);
  assert.equal(f.run("prepare", { nonce: "turn-1", prompt: "Context\n\nQuestion" }).prepared, true);
  assert.equal(f.submissions(), 0);
  assert.equal(f.run("submit", { nonce: "turn-1" }).submitted, true);
  assert.equal(f.run("submit", { nonce: "turn-1" }).duplicate, true);
  assert.equal(f.submissions(), 1);
  assert.throws(() => f.run("prepare", { nonce: "turn-1", prompt: "Retry" }), /already submitted/);
  f.window.happyDOM.abort();
});

test("a human draft is preserved and editing a prepared draft prevents submission", () => {
  const f = fixture();
  f.editor.value = "My unsent message";
  assert.throws(() => f.run("prepare", { nonce: "turn-1", prompt: "Replacement" }), /unsent draft/);
  assert.equal(f.editor.value, "My unsent message");
  f.editor.value = "";
  f.run("prepare", { nonce: "turn-2", prompt: "Prepared question" });
  f.editor.value = "Human correction";
  assert.throws(() => f.run("submit", { nonce: "turn-2" }), /was edited/);
  assert.equal(f.submissions(), 0);
  f.window.happyDOM.abort();
});

test("origin, sign-in and browser-check gates never fill or click", () => {
  for (const url of ["https://example.com", "https://claude.ai.evil.example/new", "http://claude.ai/new"]) {
    const f = fixture(url);
    assert.throws(() => f.run("prepare", { nonce: "turn-1", prompt: "private" }), /limited to/);
    assert.equal(f.editor.value, "");
    assert.equal(f.submissions(), 0);
    f.window.happyDOM.abort();
  }
  const f = fixture("https://claude.ai/login");
  assert.equal(f.run("status").authenticated, false);
  assert.throws(() => f.run("prepare", { nonce: "turn-1", prompt: "private" }), /Sign in/);
  f.window.document.title = "Just a moment...";
  assert.equal(f.run("status").challenge, true);
  assert.throws(() => f.run("prepare", { nonce: "turn-1", prompt: "private" }), /browser check/);
  assert.equal(f.editor.value, "");
  f.window.happyDOM.abort();
});

test("usage notices stop sending, while quoted limit text in an answer does not", () => {
  const f = fixture();
  f.window.document.body.insertAdjacentHTML("beforeend", '<div data-testid="assistant-message"><div role="alert">Usage limit reached</div></div>');
  assert.equal(f.run("status").limit, false);
  f.window.document.body.insertAdjacentHTML("beforeend", '<div role="alert">Message limit reached. Try again in five hours.</div>');
  assert.equal(f.run("status").limit, true);
  assert.throws(() => f.run("prepare", { nonce: "turn-1", prompt: "Question" }), /limit reached/);
  assert.equal(f.submissions(), 0);
  f.window.happyDOM.abort();
});

test("the rich-text editor uses native editing and nested message nodes count once", () => {
  const f = fixture(undefined, true);
  f.run("prepare", { nonce: "turn-rich", prompt: "Project context\nSecond line" });
  assert.equal(f.editor.textContent, "Project context\nSecond line");
  f.run("submit", { nonce: "turn-rich" });
  assert.equal(f.submissions(), 1);
  f.window.document.body.insertAdjacentHTML("beforeend", '<div data-message-role="assistant"><div data-testid="assistant-message">Visible response</div></div>');
  assert.equal(f.run("status").assistantCount, 1);
  assert.equal(f.run("status").assistantText, "Visible response");
  f.window.happyDOM.abort();
});

test("a large carried prompt is pasted in pieces so Claude keeps it as draft text", () => {
  const f = fixture(undefined, true, { pasteLimit: 4096 });
  assert.ok(Buffer.byteLength(largePrompt, "utf8") > 4096);
  assert.equal(f.run("status").draft, false);
  assert.equal(f.run("prepare", { nonce: "large", prompt: largePrompt }).prepared, true);
  assert.equal(f.cards().length, 0);
  assert.equal(f.editor.textContent, largePrompt);
  assert.equal(f.run("status").draft, true);
  assert.equal(f.run("submit", { nonce: "large" }).submitted, true);
  assert.equal(f.submissions(), 1);
  f.window.happyDOM.abort();
});

test("a paste that still becomes a PASTED card is undone and typed instead", () => {
  const f = fixture(undefined, true, { pasteLimit: 128 });
  assert.equal(f.run("prepare", { nonce: "card", prompt: largePrompt }).prepared, true);
  assert.equal(f.cards().length, 0);
  assert.equal(f.editor.textContent, largePrompt);
  assert.equal(f.run("submit", { nonce: "card" }).submitted, true);
  assert.equal(f.submissions(), 1);
  f.window.happyDOM.abort();
});

test("a PASTED card left by an interrupted prepare is cleared before the next send", () => {
  const f = fixture(undefined, true, { pasteLimit: 4096 });
  f.run("status");
  f.window.__monocodeClaudeWebTurn.prepared = {
    nonce: "interrupted", prompt: largePrompt, editor: f.editor,
    userCount: 0, assistantCount: 0, assistantId: "", lastUserId: "", userIds: [],
  };
  f.addCard();
  assert.equal(f.run("status").draft, true);
  assert.equal(f.run("status").recoverableDraft, true);
  assert.equal(f.run("prepare", { nonce: "next", prompt: "Short question" }).prepared, true);
  assert.equal(f.cards().length, 0);
  assert.equal(f.editor.textContent, "Short question");
  assert.equal(f.run("submit", { nonce: "next" }).submitted, true);
  f.window.happyDOM.abort();
});

test("a human's own PASTED card still blocks sending and is preserved", () => {
  const f = fixture(undefined, true, { pasteLimit: 4096 });
  f.addCard();
  assert.equal(f.run("status").draft, true);
  assert.equal(f.run("status").recoverableDraft, false);
  assert.throws(() => f.run("prepare", { nonce: "human", prompt: "Question" }), /attachment draft/);
  assert.equal(f.cards().length, 1);
  assert.equal(f.editor.textContent, "");
  assert.equal(f.submissions(), 0);
  f.window.happyDOM.abort();
});

test("a failed insertion leaves no draft or card behind", () => {
  const f = fixture(undefined, true, { pasteLimit: 128 });
  const exec = f.window.document.execCommand;
  f.window.document.execCommand = () => false;
  assert.throws(() => f.run("prepare", { nonce: "fail", prompt: largePrompt }), /did not match/);
  assert.equal(f.cards().length, 0);
  assert.equal(f.editor.textContent, "");
  assert.equal(f.run("status").draft, false);
  assert.equal(f.run("status").recoverableDraft, false);
  f.window.document.execCommand = exec;
  assert.equal(f.run("prepare", { nonce: "retry", prompt: "Question" }).prepared, true);
  assert.equal(f.run("submit", { nonce: "retry" }).submitted, true);
  f.window.happyDOM.abort();
});

test("a concurrent response or new web message prevents stale submission", () => {
  const f = fixture();
  f.run("prepare", { nonce: "turn-1", prompt: "Question" });
  f.window.document.body.insertAdjacentHTML("beforeend", '<div data-testid="user-message">Another request</div>');
  assert.throws(() => f.run("submit", { nonce: "turn-1" }), /conversation changed/);
  assert.equal(f.submissions(), 0);
  f.window.document.body.insertAdjacentHTML("beforeend", '<button aria-label="Stop response">Stop</button>');
  assert.equal(f.run("status").busy, true);
  assert.throws(() => f.run("prepare", { nonce: "turn-2", prompt: "Question" }), /already responding/);
  f.window.happyDOM.abort();
});

test("only our accepted nonce can stop its matching live response", () => {
  const f = fixture();
  const doc = f.window.document;
  let stopped = 0;
  f.run("prepare", { nonce: "owned", prompt: "Our exact question" });
  f.run("submit", { nonce: "owned" });
  doc.body.insertAdjacentHTML("beforeend", '<div data-message-role="user"><div data-testid="user-message">Our exact question</div></div><button aria-label="Stop response">Stop</button>');
  doc.querySelector('[aria-label="Stop response"]').addEventListener("click", () => stopped++);
  assert.equal(f.run("status").userCount, 1);
  assert.equal(f.run("stop", { nonce: "unrelated" }).stopped, false);
  assert.equal(f.run("stop", { nonce: "owned", expectedUrl: "https://claude.ai/chat/other" }).stopped, false);
  assert.equal(f.run("stop", { nonce: "owned" }).stopped, true);
  assert.equal(stopped, 1);
  doc.querySelector('[data-testid="user-message"]').textContent = "A different human question";
  assert.equal(f.run("stop", { nonce: "owned" }).stopped, false);
  assert.equal(stopped, 1);
  f.window.happyDOM.abort();
});

test("completion follows the matching response Stop transition, never idle text alone", () => {
  const f = fixture();
  const doc = f.window.document;
  f.run("prepare", { nonce: "owned", prompt: "Our question" });
  f.run("submit", { nonce: "owned" });
  doc.body.insertAdjacentHTML("beforeend", '<div data-testid="user-message">Our question</div><div data-testid="assistant-message">Partial response</div>');
  assert.equal(f.run("status").complete, false);
  doc.body.insertAdjacentHTML("beforeend", '<button aria-label="Stop response">Stop</button>');
  assert.equal(f.run("status").busy, true);
  assert.equal(f.run("status").complete, false);
  doc.querySelector('[aria-label="Stop response"]').remove();
  assert.equal(f.run("status").complete, true);
  doc.querySelector('[data-testid="user-message"]').textContent = "Another question";
  assert.equal(f.run("status").complete, false);
  f.window.happyDOM.abort();
});

test("completed controls are scoped to the latest answer and code survives Markdown extraction", () => {
  const f = fixture();
  const doc = f.window.document;
  doc.body.insertAdjacentHTML("beforeend", '<div data-testid="assistant-message"><p>Old answer</p><button aria-label="Copy response">Copy</button></div><div data-testid="assistant-message"><h2>Result</h2><p>Run this:</p><pre><code class="language-rust">let value = 42;\nprintln!("{value}");</code></pre></div>');
  assert.equal(f.run("status").complete, false);
  const latest = doc.querySelectorAll('[data-testid="assistant-message"]')[1];
  latest.insertAdjacentHTML("beforeend", '<button aria-label="Copy response">Copy</button>');
  const status = f.run("status");
  assert.equal(status.complete, true);
  assert.match(status.assistantMarkdown, /## Result/);
  assert.match(status.assistantMarkdown, /```rust\nlet value = 42;\nprintln!\("\{value\}"\);\n```/);
  assert.doesNotMatch(status.assistantMarkdown, /Copy/);
  f.window.happyDOM.abort();
});

test("status exposes drafts and waits for the real enabled Send control", () => {
  const f = fixture();
  assert.equal(f.run("status").draft, false);
  f.editor.value = "A human draft";
  assert.equal(f.run("status").draft, true);
  const button = f.window.document.querySelector("button");
  button.disabled = true;
  assert.equal(f.run("status").sendReady, false);
  button.disabled = false;
  assert.equal(f.run("status").sendReady, true);
  f.window.happyDOM.abort();
});

test("pending web attachments are drafts and are never discarded by a native send", () => {
  const f = fixture();
  const doc = f.window.document;
  doc.querySelector("form").insertAdjacentHTML("beforeend", '<div data-testid="attachment-preview">photo.png</div>');
  assert.equal(f.editor.value, "");
  assert.equal(f.run("status").draft, true);
  assert.equal(f.run("status").sendReady, false);
  assert.throws(() => f.run("prepare", { nonce: "t1", prompt: "A new question" }), /attachment draft/);
  doc.querySelector('[data-testid="attachment-preview"]').remove();
  f.run("prepare", { nonce: "t2", prompt: "Prepared" });
  doc.querySelector("form").insertAdjacentHTML("beforeend", '<div data-testid="file-attachment">data.csv</div>');
  assert.throws(() => f.run("submit", { nonce: "t2" }), /attachments changed/);
  assert.equal(f.submissions(), 0);
  assert.equal(f.editor.value, "Prepared");
  f.window.happyDOM.abort();
});

test("model and thinking controls use only visible website options and never submit", () => {
  const f = fixture();
  const doc = f.window.document;
  doc.querySelector('form').insertAdjacentHTML('afterbegin', '<button type="button" data-testid="model-selector-dropdown" aria-expanded="false">Sonnet observed</button><button type="button" role="switch" aria-label="Thinking" aria-checked="false">Thinking</button>');
  const model = doc.querySelector('[data-testid="model-selector-dropdown"]');
  model.addEventListener('click', () => {
    model.setAttribute('aria-expanded', 'true');
    if (!doc.querySelector('[role="menu"]')) doc.body.insertAdjacentHTML('beforeend', '<div role="menu"><button role="menuitem">Sonnet observed</button><button role="menuitem">Opus observed</button></div>');
    for (const option of doc.querySelectorAll('[role="menuitem"]')) option.onclick = () => {
      model.textContent = option.textContent;
      model.setAttribute('aria-expanded', 'false');
      doc.querySelector('[role="menu"]').remove();
    };
  });
  const thinking = doc.querySelector('[role="switch"]');
  let toggles = 0;
  thinking.onclick = () => { toggles++; thinking.setAttribute('aria-checked', thinking.getAttribute('aria-checked') === 'true' ? 'false' : 'true'); };
  let controls = f.run('status').controls;
  assert.equal(controls.modelLabel, 'Sonnet observed');
  assert.equal(controls.thinkingEnabled, false);
  f.editor.value = 'Keep my human draft';
  f.run('open_model_menu');
  controls = f.run('status').controls;
  assert.deepEqual([...controls.modelOptions], ['Sonnet observed', 'Opus observed']);
  assert.throws(() => f.run('select_model', {model: 'An invented model'}), /not uniquely available/);
  f.run('select_model', {model: 'Opus observed'});
  assert.equal(f.run('status').controls.modelLabel, 'Opus observed');
  f.run('set_thinking', {enabled: true});
  f.run('set_thinking', {enabled: true});
  assert.equal(toggles, 1, 'setting a desired value is idempotent');
  assert.equal(f.run('status').controls.thinkingEnabled, true);
  assert.equal(f.editor.value, 'Keep my human draft');
  assert.equal(f.submissions(), 0);
  doc.body.insertAdjacentHTML('beforeend', '<button aria-label="Stop response">Stop</button>');
  assert.throws(() => f.run('open_model_menu'), /Wait for Claude/);
  assert.throws(() => f.run('set_thinking', {enabled: false}), /Wait for Claude/);
  f.window.happyDOM.abort();
});

test("missing or disabled web controls do not invent models or thinking access", () => {
  const f = fixture();
  assert.equal(f.run('status').controls.modelMenuAvailable, false);
  assert.equal(f.run('status').controls.thinkingEnabled, null);
  assert.throws(() => f.run('open_model_menu'), /selector is unavailable/);
  assert.throws(() => f.run('set_thinking', {enabled: true}), /does not expose/);
  f.window.document.body.insertAdjacentHTML('beforeend', '<button role="switch" aria-label="Extended thinking" aria-checked="true" disabled>Extended thinking</button>');
  assert.throws(() => f.run('set_thinking', {enabled: false}), /does not expose/);
  assert.equal(f.submissions(), 0);
  f.window.happyDOM.abort();
});

test("reported thinking and tool activity are distinct from the final Markdown answer", () => {
  const f = fixture();
  const doc = f.window.document;
  doc.body.insertAdjacentHTML('beforeend', '<div data-testid="assistant-message" data-message-id="answer"><section data-testid="thinking-block" data-status="completed"><p>Visible disclosed reasoning</p></section><section data-testid="tool-use" data-tool-use-id="web-search-1" data-tool-name="Web search" data-status="running"><p>Searching official documentation</p></section></div><button aria-label="Stop response">Stop</button>');
  let snapshot = f.run('status');
  assert.equal(snapshot.assistantMarkdown, '');
  assert.equal(snapshot.activity.length, 2);
  assert.equal(snapshot.activity[0].kind, 'thinking');
  assert.equal(snapshot.activity[0].text, 'Visible disclosed reasoning');
  assert.equal(snapshot.activity[1].kind, 'tool');
  assert.equal(snapshot.activity[1].state, 'running');
  assert.equal(snapshot.activity[1].id, 'web-search-1');
  const tool = doc.querySelector('[data-tool-use-id]');
  tool.setAttribute('data-status', 'failed');
  tool.textContent = 'Search could not finish';
  doc.querySelector('[data-testid="assistant-message"]').insertAdjacentHTML('beforeend', '<p>The answer:</p><pre><code class="language-rust">let value = 1;</code></pre>');
  snapshot = f.run('status');
  assert.equal(snapshot.activity[1].state, 'failed');
  assert.match(snapshot.assistantMarkdown, /```rust\nlet value = 1;\n```/);
  assert.doesNotMatch(snapshot.assistantMarkdown, /reasoning|Searching|Search could not/);
  assert.equal(f.submissions(), 0);
  f.window.happyDOM.abort();
});


test("response ownership and model menu scoping reject foreign conversations and popovers", () => {
  const f = fixture(); const doc = f.window.document;
  f.run('prepare', {nonce:'owned-turn', prompt:'My prompt'}); f.run('submit',{nonce:'owned-turn'});
  doc.body.insertAdjacentHTML('beforeend','<div data-testid="user-message">My prompt</div>');
  assert.equal(f.run('status',{nonce:'owned-turn'}).owned,true);
  assert.equal(f.run('status',{nonce:'another-turn'}).owned,false);
  assert.equal(f.run('status',{nonce:'owned-turn',expectedUrl:'https://claude.ai/chat/00000000-0000-4000-8000-000000000001'}).owned,false);
  doc.body.insertAdjacentHTML('beforeend','<div data-testid="user-message">A manual question</div>');
  assert.equal(f.run('status',{nonce:'owned-turn'}).owned,false);
  doc.querySelector('form').insertAdjacentHTML('afterbegin','<button type="button" data-testid="model-selector-dropdown" aria-expanded="false">Observed model</button>');
  doc.body.insertAdjacentHTML('beforeend','<div role="menu"><button role="menuitem">Delete conversation</button></div>');
  assert.deepEqual([...f.run('status').controls.modelOptions],[]);
  assert.throws(()=>f.run('select_model',{model:'Delete conversation'}),/not uniquely available/);
  doc.querySelector('[data-testid="model-selector-dropdown"]').setAttribute('aria-expanded','true');
  doc.body.insertAdjacentHTML('beforeend','<div role="menu"><button role="menuitem">Observed model</button></div>');
  assert.deepEqual([...f.run('status').controls.modelOptions],[]);
  assert.equal(f.submissions(),1);
  f.window.happyDOM.abort();
});


test("an explicitly running tool stays running while answer text is already visible", () => {
  const f=fixture();f.window.document.body.insertAdjacentHTML('beforeend','<div data-testid="assistant-message"><section data-tool-use-id="ongoing" data-tool-name="Search" data-status="running">Still searching</section><p>An interim answer</p></div><button aria-label="Stop response">Stop</button>');
  const status=f.run('status');assert.equal(status.activity[0].state,'running');assert.equal(status.assistantMarkdown,'An interim answer');
  f.window.happyDOM.abort();
});

test('real ProseMirror paragraph lines round-trip without collapsing blanks or code indentation', () => {
  const f=fixture(undefined,true);let pastes=0;
  Object.defineProperty(f.editor,'innerText',{get(){return [...this.children].map(p=>p.textContent).join('\n\n')}});
  f.editor.addEventListener('paste',event=>{
    event.preventDefault();pastes++;
    f.editor.replaceChildren(...event.clipboardData.getData('text/plain').split('\n').map(line=>{
      const p=f.window.document.createElement('p');
      if(line)p.textContent=line;
      else p.innerHTML='<br class="ProseMirror-trailingBreak">';
      return p;
    }));
  });
  const prompt='<context>\nInstructions\n</context>\n\nExample:\n    indented code\nnext line';
  assert.equal(f.run('prepare',{nonce:'paragraphs',prompt}).prepared,true);
  assert.notEqual(f.editor.innerText,prompt);
  assert.equal(f.run('prepare',{nonce:'paragraphs',prompt}).prepared,true);
  assert.equal(pastes,1,'repeated preparation must not paste twice');
  const before=f.editor.innerHTML;
  f.editor.querySelector('p').textContent += ' human edit';
  assert.throws(()=>f.run('prepare',{nonce:'different',prompt:prompt+' changed'}),/unsent draft/);
  assert.notEqual(f.editor.innerHTML,before,'a human edit must be preserved');
  f.editor.innerHTML=before;
  f.run('submit',{nonce:'paragraphs'});
  assert.equal(f.submissions(),1);
  const user=f.window.document.createElement('div');user.dataset.testid='user-message';
  user.innerHTML=f.editor.innerHTML;f.window.document.body.append(user);
  assert.equal(f.run('status',{nonce:'paragraphs'}).owned,true);
  user.children[4].remove();
  assert.equal(f.run('status',{nonce:'paragraphs'}).owned,false,'missing submitted content must not pass ownership');
  f.window.happyDOM.abort();
});

test('paragraph textContent cannot hide a deleted line break before sending',()=>{
  const f=fixture(undefined,true);
  f.run('prepare',{nonce:'newlines',prompt:'First\nSecond'});
  f.editor.innerHTML='<p>FirstSecond</p>';
  assert.throws(()=>f.run('submit',{nonce:'newlines'}),/was edited/);
  assert.equal(f.submissions(),0);f.window.happyDOM.abort();
});

test('live message accessibility headings, action bars and relative timestamps stay out of the answer',()=>{
  const f=fixture();f.window.document.body.insertAdjacentHTML('beforeend','<div data-testid="assistant-message"><h3 class="sr-only select-none">Claude responded: Greeting</h3><div class="standard-markdown"><p>A greeting.</p></div><div role="toolbar" data-testid="message-actions"><time>just now</time><button aria-label="Copy response">Copy</button></div></div>');
  assert.equal(f.run('status').assistantMarkdown,'A greeting.');
  f.window.happyDOM.abort();
});

test('virtualized history uses submitted user identity even when message counts stay unchanged',()=>{
 const f=fixture();const d=f.window.document;
 d.body.insertAdjacentHTML('beforeend','<div data-testid="user-message" id="old-user">Earlier question</div><div data-testid="assistant-message" id="old-answer">Earlier answer</div>');
 assert.equal(f.run('prepare',{nonce:'virtual',prompt:'Research question'}).assistantId,'old-answer');f.run('submit',{nonce:'virtual'});
 d.querySelector('#old-user').remove();d.querySelector('#old-answer').remove();
 d.body.insertAdjacentHTML('beforeend','<div data-testid="user-message" id="new-user">Research question</div><div data-testid="assistant-message" id="new-answer" data-is-streaming="false"><p>Full research answer.</p></div>');
 let s=f.run('status',{nonce:'virtual'});assert.equal(s.owned,true);assert.equal(s.userOwnership,'identity');assert.equal(s.userCount,1);assert.equal(s.assistantCount,1);assert.equal(s.assistantId,'new-answer');
 d.querySelector('#new-user').id='other-user';assert.equal(f.run('status',{nonce:'virtual'}).owned,false);
 f.window.happyDOM.abort();
});

test('current website disclosures expose search and thinking separately with table and source links intact',()=>{
 const f=fixture();const d=f.window.document;f.run('prepare',{nonce:'research',prompt:'Research'});f.run('submit',{nonce:'research'});
 d.body.insertAdjacentHTML('beforeend','<div data-testid="user-message" id="research-user">Research</div><div data-testid="assistant-message" id="research-answer" data-is-streaming="false"><div data-cds="TurnStatus" data-item-key="group" data-state="done"><div data-morph-key="done|Searched the web"><span dir="auto">Searched the web</span></div><button data-cds-row-toggle aria-expanded="false">Expand</button></div><div data-cds="Prose"><h3>Research result</h3><table><thead><tr><th>Item</th><th>Date</th></tr></thead><tbody><tr><td>Festival</td><td>Sunday</td></tr></tbody></table><p><a href="https://example.org/source">Official source</a></p></div></div>');
 const group=d.querySelector('[data-cds="TurnStatus"]');let opens=0;group.querySelector('button').onclick=()=>{opens++;group.querySelector('button').setAttribute('aria-expanded','true');group.insertAdjacentHTML('beforeend','<div data-cds="TurnStatusStep" data-step-key="search" data-state="done"><div data-cds-row-title="Singapore dates"><span data-morph-key="done|Searched the web"><span dir="auto">Searched the web</span></span></div></div><div data-cds="TurnStatusStep" data-step-key="thought" data-state="done"><span data-morph-key="done|Comparing official dates"><span dir="auto">Comparing official dates</span></span></div>');};
 const s=f.run('status',{nonce:'research'});assert.equal(opens,1);assert.equal(s.activity.length,2);assert.equal(s.activity[0].kind,'tool');assert.equal(s.activity[0].name,'Web search');assert.equal(s.activity[0].text,'Singapore dates');assert.equal(s.activity[1].kind,'thinking');
 assert.match(s.assistantMarkdown,/\| Item \| Date \|\n\| --- \| --- \|/);assert.match(s.assistantMarkdown,/\[Official source\]\(https:\/\/example.org\/source\)/);assert.doesNotMatch(s.assistantMarkdown,/Searched|Comparing official/);
 f.run('status',{nonce:'research'});assert.equal(opens,1);f.window.happyDOM.abort();
});


test('rendered Markdown attachments match the full submitted content, never an edited message',()=>{
 const f=fixture();const d=f.window.document;
 const prompt='Read **all** of `report.md`.\n\n- Item one\n- Item two';
 f.run('prepare',{nonce:'rendered',prompt,renderedPrompt:'Read all of report.md. Item one Item two'});f.run('submit',{nonce:'rendered'});
 d.body.insertAdjacentHTML('beforeend','<div data-testid="user-message" id="new-user"><p>Read <strong>all</strong> of <code>report.md</code>.</p><ul><li>Item one</li><li>Item two</li></ul></div><div data-testid="assistant-message" id="new-reply">Answer</div>');
 assert.equal(f.run('status',{nonce:'rendered'}).owned,true);
 d.querySelector('li').textContent='Edited item';assert.equal(f.run('status',{nonce:'rendered'}).owned,false);
 f.window.happyDOM.abort();
});
test('virtualized response completes after the owned Stop transition with flat counts and remounted React IDs',()=>{
 const f=fixture();const d=f.window.document;
 const old='00000000-0000-4000-8000-000000000001',current='00000000-0000-4000-8000-000000000002';
 d.body.insertAdjacentHTML('beforeend',`<div data-testid="user-message" id="_r_1_${old}">Old</div><div data-testid="assistant-message" id="_r_1_${old}-hub-reply">Old answer</div>`);
 f.run('prepare',{nonce:'remount',prompt:'Next'});f.run('submit',{nonce:'remount'});
 d.querySelector('[data-testid="user-message"]').remove();d.querySelector('[data-testid="assistant-message"]').remove();
 d.body.insertAdjacentHTML('beforeend',`<div data-testid="user-message" id="_r_2_${current}">Next</div><div data-testid="assistant-message" id="_r_2_${current}-hub-reply">New answer</div><button aria-label="Stop response">Stop</button>`);
 assert.equal(f.run('status',{nonce:'remount'}).owned,true);
 d.querySelector('[data-testid="user-message"]').id='_r_3_'+current;
 d.querySelector('[aria-label="Stop response"]').remove();
 const status=f.run('status',{nonce:'remount'});assert.equal(status.complete,true);assert.equal(status.owned,true);assert.equal(status.assistantId,current);
 f.window.happyDOM.abort();
});

test('inline-rendered context keeps literal list markers and still rejects edited or foreign replies', () => {
 const f=fixture(); const d=f.window.document;
 const prompt='<monocode_web_context>\n- Files: use ```file:src/main.rs or ```src/main.rs.\n- Commands: use ```bash blocks.\n</monocode_web_context>\n\nReply with CONNECTOR_OK';
 const renderedInlinePrompt='<monocode_web_context> - Files: use file:src/main.rs or src/main.rs. - Commands: use ```bash blocks. </monocode_web_context> Reply with CONNECTOR_OK';
 f.run('prepare',{nonce:'inline-context',prompt,renderedInlinePrompt});
 f.run('submit',{nonce:'inline-context'});
 f.window.location.href='https://claude.ai/chat/52bf4993-a570-4b23-9779-310c1b2aa001';
 d.body.insertAdjacentHTML('beforeend','<div data-testid="user-message" id="context-user"><p>&lt;monocode_web_context&gt;<br>- Files: use <code>file:src/main.rs or </code>src/main.rs.<br>- Commands: use ```bash blocks.<br>&lt;/monocode_web_context&gt;</p><p>Reply with CONNECTOR_OK</p></div><div data-testid="assistant-message" id="context-answer" data-is-streaming="false">CONNECTOR_OK</div>');
 const result=f.run('status',{nonce:'inline-context'});
 assert.equal(result.owned,true); assert.equal(result.complete,true); assert.equal(result.assistantText,'CONNECTOR_OK');
 assert.equal(f.run('status',{nonce:'different-request'}).owned,false);
 assert.equal(f.run('status',{nonce:'inline-context',expectedUrl:'https://claude.ai/chat/00000000-0000-4000-8000-000000000000'}).owned,false);
 d.querySelector('code').textContent='file:src/other.rs or ';
 assert.equal(f.run('status',{nonce:'inline-context'}).owned,false);
 f.window.happyDOM.abort();
});

test('rendered user code, links and list markers reconstruct the exact submitted attachment',()=>{
 const f=fixture();const d=f.window.document;
 const prompt='## Source\n\nKeep **literal stars** and `revision-1`.\n\n- [Official source](https://example.org/source)\n- Another item';
 f.run('prepare',{nonce:'user-source',prompt});f.run('submit',{nonce:'user-source'});
 d.body.insertAdjacentHTML('beforeend','<div data-testid="user-message" id="user-source"><p>## Source</p><p>Keep **literal stars** and <code>revision-1</code>.</p><ul><li><a href="https://example.org/source">Official source</a></li><li>Another item</li></ul></div>');
 assert.equal(f.run('status',{nonce:'user-source'}).owned,true);
 d.querySelector('code').textContent='revision-2';assert.equal(f.run('status',{nonce:'user-source'}).owned,false);
 f.window.happyDOM.abort();
});


test("free account model choices and advertised thinking levels preserve drafts", () => {
  const f = fixture();
  const doc = f.window.document;
  doc.body.insertAdjacentHTML('beforeend', `<button data-testid="model-selector" aria-expanded="true" aria-controls="models">Sonnet</button>
    <div id="models" role="menu"><button role="menuitem">Haiku</button><button role="menuitem">Sonnet</button><button role="menuitem" aria-disabled="true">Upgrade to Opus</button>
    <div role="radiogroup" aria-label="Thinking effort"><button role="radio" aria-checked="true">Low</button><button role="radio" aria-checked="false">High</button></div></div>`);
  f.editor.value = 'My unsent question';
  assert.deepEqual([...f.run('status').controls.modelOptions], ['Haiku', 'Sonnet']);
  const high = doc.querySelectorAll('[role="radio"]')[1];
  let clicks = 0;
  high.onclick = () => { clicks++; high.setAttribute('aria-checked', 'true'); };
  f.run('set_effort', {effort:'High'});
  f.run('set_effort', {effort:'High'});
  assert.equal(clicks, 1);
  assert.throws(() => f.run('set_effort', {effort:'Max'}), /not uniquely available/);
  assert.throws(() => f.run('select_model', {model:'Haiku',expectedUrl:'https://claude.ai/chat/another'}), /Open this conversation/);
  assert.equal(f.editor.value, 'My unsent question');
  assert.equal(f.submissions(), 0);
  f.window.happyDOM.abort();
});


test('current Claude menu separates selectable model radios, effort levels and upgrade links', () => {
  const f = fixture();
  f.window.document.body.insertAdjacentHTML('beforeend', readFileSync(new URL('./fixtures/claude-model-controls.html', import.meta.url), 'utf8'));
  f.editor.value = 'Keep this draft';
  const controls = f.run('status').controls;
  assert.equal(controls.modelLabel, 'Sonnet 5.5');
  assert.deepEqual([...controls.modelOptions], ['Sonnet 5.5', 'Haiku 5.5']);
  assert.deepEqual([...controls.effortOptions].map(o => [o.label,o.selected]), [['Low',false],['Medium',true],['High',false],['Extra',false],['Max',false]]);
  let selected = '';
  f.window.document.querySelector('[data-effort-id="high"]').onclick = () => selected = 'high';
  f.run('set_effort', {effort:'High'});
  assert.equal(selected, 'high');
  f.window.document.querySelector('[data-model-id="claude-haiku-5-5"]').onclick = () => selected = 'haiku';
  f.run('select_model', {model:'Haiku 5.5'});
  assert.equal(selected, 'haiku');
  assert.throws(() => f.run('select_model', {model:'Fable 5.1'}), /not uniquely available/);
  assert.equal(f.editor.value, 'Keep this draft');
  assert.equal(f.submissions(), 0);
  f.window.happyDOM.abort();
});

test('token estimate text is opt-in and excludes visible thinking disclosures', () => {
  const f = fixture();
  f.window.document.body.insertAdjacentHTML('beforeend', '<div data-testid="user-message">A user question</div><div data-testid="assistant-message"><div data-testid="thinking-block">Thinking summary</div><p>An answer</p></div>');
  assert.equal(f.run('status').tokenTexts, undefined);
  assert.deepEqual([...f.run('status', {includeTokens:true}).tokenTexts], ['A user question', 'An answer']);
  f.window.happyDOM.abort();
});


test("native files upload as bytes and wait for previews before a single send", async () => {
  const f = fixture();
  const doc = f.window.document;
  doc.querySelector("form").insertAdjacentHTML("beforeend", '<input type="file" multiple hidden>');
  const field = doc.querySelector('input[type="file"]');
  let changes = 0;
  field.addEventListener("change", () => changes++);
  const bytes = Buffer.from([0, 1, 2, 255]);
  const files = [{name: "data.pdf", mime: "application/pdf", data: bytes.toString("base64")}];
  assert.equal(f.run("prepare", {nonce: "upload", prompt: "Read the file", files}).prepared, true);
  assert.equal(changes, 1);
  assert.equal(field.files[0].name, "data.pdf");
  assert.equal(field.files[0].type, "application/pdf");
  assert.deepEqual(Buffer.from(await field.files[0].arrayBuffer()), bytes);
  assert.equal(f.editor.value, "Read the file");
  assert.equal(f.run("status").sendReady, false);
  assert.throws(() => f.run("submit", {nonce: "upload"}), /still uploading/);
  doc.querySelector("form").insertAdjacentHTML("beforeend", '<div data-testid="file-attachment">data.pdf</div><div role="progressbar"></div>');
  assert.equal(f.run("status").sendReady, false);
  doc.querySelector('[role="progressbar"]').remove();
  assert.equal(f.run("status").sendReady, true);
  doc.querySelector('[data-testid="file-attachment"]').textContent = "other.pdf";
  assert.throws(() => f.run("submit", {nonce: "upload"}), /attachments changed/);
  doc.querySelector('[data-testid="file-attachment"]').textContent = "data.pdf";
  assert.equal(f.run("submit", {nonce: "upload"}).submitted, true);
  assert.equal(f.run("submit", {nonce: "upload"}).duplicate, true);
  assert.equal(f.submissions(), 1);
  doc.querySelector("form").insertAdjacentHTML("beforebegin", '<div data-testid="user-message" data-message-id="uploaded-user"><div data-testid="file-attachment">data.pdf</div><p>Read the file</p></div>');
  assert.equal(f.run("status", {nonce: "upload"}).owned, true);
  f.window.happyDOM.abort();
});

test("missing upload control fails before changing the website draft", () => {
  const f = fixture();
  assert.throws(() => f.run("prepare", {nonce: "upload", prompt: "Question", files: [{name:"Test",mime:"text/plain",data:"aGVsbG8="}]}), /upload control is unavailable/);
  assert.equal(f.submissions(), 0);
  assert.equal(f.editor.value, "");
  assert.equal(f.run("status").draft, false);
  f.window.happyDOM.abort();
});

test("a portal-mounted uploader outside the form receives files", () => {
  const f = fixture();
  f.window.document.body.insertAdjacentHTML("beforeend", '<input type="file" multiple hidden>');
  f.run("prepare", {nonce:"portal",prompt:"Question",files:[{name:"Test",mime:"text/plain",data:"aGVsbG8="}]});
  assert.equal(f.window.document.querySelector('input[type="file"]').files[0].name,"Test");
  assert.equal(f.editor.value,"Question");
  f.window.happyDOM.abort();
});

test("a legacy connector-owned failed draft can be replaced, but human edits and changed history cannot", () => {
  const f = fixture();
  f.run("prepare", {nonce:"failed",prompt:"Previous failed question"});
  assert.equal(f.run("status").recoverableDraft,true);
  f.run("prepare", {nonce:"retry",prompt:"New question"});
  assert.equal(f.editor.value,"New question");
  f.editor.value = "Human edit";
  assert.equal(f.run("status").recoverableDraft,false);
  assert.throws(()=>f.run("prepare",{nonce:"next",prompt:"Replacement"}),/unsent draft/);
  assert.equal(f.editor.value,"Human edit");
  f.editor.value = "New question";
  f.window.document.body.insertAdjacentHTML("beforeend",'<div data-testid="user-message">New website turn</div>');
  assert.equal(f.run("status").recoverableDraft,false);
  assert.throws(()=>f.run("prepare",{nonce:"next",prompt:"Replacement"}),/unsent draft/);
  f.window.happyDOM.abort();
});

test("ambiguous uploaders and malformed bytes do not leave a blocking text draft", () => {
  for (const markup of ['<input type="file"><input type="file">', '<input type="file">']) {
    const f = fixture();
    f.window.document.body.insertAdjacentHTML("beforeend",markup);
    assert.throws(()=>f.run("prepare",{nonce:"bad",prompt:"Question",files:[{name:"Test",mime:"text/plain",data:"@invalid-base64"}]}));
    assert.equal(f.editor.value,"");
    assert.equal(f.run("status").draft,false);
    f.window.happyDOM.abort();
  }
});

test("observed Claude composer has no form and keeps the uploader beside ChatComposer", () => {
  const f = fixture();
  const doc = f.window.document;
  const form = doc.querySelector("form");
  const children = [...form.childNodes];
  const scope = doc.createElement("div");
  scope.setAttribute("data-cds-dock-group","");
  scope.innerHTML = '<input id="chat-input-file-upload-onpage" data-testid="file-upload" aria-label="Upload files" type="file" multiple hidden><div data-composer-card-holder><div data-cds="ChatComposer"></div></div>';
  form.replaceWith(scope);
  scope.querySelector('[data-cds="ChatComposer"]').append(...children);
  assert.equal(f.editor.closest("form"),null);
  f.run("prepare",{nonce:"actual-dom",prompt:"Read both files",files:[
    {name:"Test",mime:"text/plain",data:"dGVzdA=="},
    {name:"sample.md",mime:"text/plain",data:"bWFya2Rvd24="}
  ]});
  assert.equal(scope.querySelector('input[type="file"]').files.length,2);
  assert.equal(f.run("status").sendReady,false);
  scope.querySelector('[data-cds="ChatComposer"]').insertAdjacentHTML("afterbegin",'<div data-cds-composer-attachments><div data-cds="MessageAttachmentsFile" data-testid="file-thumbnail"><span data-cds="CardLink"><span class="sr-only">Test</span></span><bdi>Test</bdi></div><div data-testid="file-thumbnail"><bdi>sample.md</bdi></div></div>');
  assert.equal(f.run("status").sendReady,true);
  scope.querySelectorAll('[data-testid="file-thumbnail"]')[1].remove();
  assert.equal(f.run("status").sendReady,false);
  assert.throws(()=>f.run("submit",{nonce:"actual-dom"}),/attachments changed/);
  f.window.happyDOM.abort();
});

function generatedFileFixture(html) {
  const f = fixture();
  f.run('prepare', {nonce:'files', prompt:'Make a file'});
  f.run('submit', {nonce:'files'});
  f.window.document.body.insertAdjacentHTML('beforeend', `<div data-testid="user-message" data-message-id="user">Make a file</div><div data-testid="assistant-message" data-message-id="answer" data-is-complete="true">Here is the file.${html}</div>`);
  f.window.location.href = 'https://claude.ai/chat/52bf4993-a570-4b23-9779-310c1b2aa001';
  f.input = {nonce:'files', assistantId:'answer', expectedUrl:f.window.location.origin+f.window.location.pathname, index:0};
  return f;
}

test('generated downloads use only owned file controls, never file names or ordinary links', () => {
  const f = generatedFileFixture('<p>report.md <a href="/files/article">Article</a></p><div data-cds="MessageAttachmentsFile"><a download="report.md" href="/files/report">Report</a></div>');
  let clicked = 0;
  f.window.document.querySelector('a[download]').onclick = e => { e.preventDefault(); clicked++; };
  assert.equal(f.run('status', f.input).generatedFileCount, 1);
  for (const change of [{nonce:'foreign'}, {assistantId:'old'}, {expectedUrl:'https://claude.ai/new'}]) {
    assert.throws(() => f.run('download_file', {...f.input, ...change}), /no longer belongs/);
  }
  assert.equal(clicked, 0);
  assert.equal(f.run('download_file', f.input).downloadStarted, true);
  assert.equal(clicked, 1);
  f.window.document.querySelector('[data-testid="user-message"]').textContent = 'Edited question';
  assert.throws(() => f.run('download_file', f.input), /no longer belongs/);
  f.window.happyDOM.abort();
});

test('observed file cards count as generated files and download directly from their hidden control', () => {
  const f = generatedFileFixture('<div data-testid="file-card-stack"><div data-transcript-stays-put=""><div data-cds="Card" data-testid="file-card-block" data-file-row-card=""><div data-cds-card-body=""><div><div><span data-cds="CardLink" role="button" tabindex="0" data-testid="file-card-open" aria-label="View Test file">Test file</span></div><div><span>Document</span><span>MD</span></div></div><div class="pointer-events-none w-0 overflow-hidden opacity-0"><div><button type="button" data-cds="Button" aria-label="Download Test file">Download</button></div></div></div></div></div></div>');
  const card = f.window.document.querySelector('[data-testid="file-card-block"]');
  let opened = 0, downloaded = 0;
  f.window.document.querySelector('[data-testid="file-card-open"]').onclick = () => opened++;
  card.querySelector('button').onclick = () => downloaded++;
  assert.equal(f.run('status', f.input).generatedFileCount, 1);
  assert.equal(f.run('download_file', f.input).downloadStarted, true);
  assert.equal(downloaded, 1);
  assert.equal(opened, 0);
  f.window.happyDOM.abort();
});

test('generated file cards open a preview before using its unique download action', () => {
  const f = generatedFileFixture('<button data-testid="file-thumbnail">Test file</button>');
  let opened = 0, downloaded = 0;
  f.window.document.querySelector('[data-testid="file-thumbnail"]').onclick = () => {
    opened++;
    f.window.document.body.insertAdjacentHTML('beforeend','<div role="dialog"><h2>Test file</h2><button aria-label="Download file">Download</button></div>');
    f.window.document.querySelector('[aria-label="Download file"]').onclick = () => downloaded++;
  };
  assert.equal(f.run('download_file',f.input).opening,true);
  assert.equal(opened,1);
  assert.equal(downloaded,0);
  assert.equal(f.run('download_file',f.input).downloadStarted,true);
  assert.equal(opened,1);
  assert.equal(downloaded,1);
  f.window.happyDOM.abort();
});

test('external generated-file links, ambiguous controls and active generation are rejected', () => {
  const f = generatedFileFixture('<a download href="https://example.com/report.md">Report</a>');
  assert.throws(() => f.run('download_file',f.input), /outside Claude/);
  f.window.document.body.insertAdjacentHTML('beforeend','<button aria-label="Stop response">Stop</button>');
  assert.throws(() => f.run('download_file',f.input), /no longer belongs/);
  f.window.happyDOM.abort();
  const g = generatedFileFixture('<button data-testid="file-thumbnail">File</button>');
  g.run('download_file',g.input);
  g.window.document.body.insertAdjacentHTML('beforeend','<div role="dialog"><button>Download</button><button>Download</button></div>');
  assert.equal(g.run('download_file',g.input).opening,true);
  g.window.happyDOM.abort();
});

test('a second file waits for its preview rather than downloading the previous file again', () => {
  const f = generatedFileFixture('<button data-testid="file-thumbnail">First</button><button data-testid="file-thumbnail">Second</button>');
  let downloaded = 0;
  const cards = f.window.document.querySelectorAll('[data-testid="file-thumbnail"]');
  cards[0].onclick = () => {
    f.window.document.body.insertAdjacentHTML('beforeend','<div role="dialog"><h2>First</h2><button>Download</button></div>');
    f.window.document.querySelector('[role="dialog"] button').onclick = () => downloaded++;
  };
  f.run('download_file', f.input);
  f.run('download_file', f.input);
  assert.equal(downloaded,1);
  const second = {...f.input,index:1};
  assert.equal(f.run('download_file',second).opening,true);
  assert.equal(f.run('download_file',second).opening,true);
  assert.equal(downloaded,1);
  f.window.document.querySelector('[role="dialog"] h2').textContent = 'Second';
  assert.equal(f.run('download_file',second).downloadStarted,true);
  assert.equal(downloaded,2);
  f.window.happyDOM.abort();
});

test("local usage keeps message order, thinking output and tool input separate", () => {
  const { window, run } = fixture();
  window.document.body.insertAdjacentHTML("beforeend", `
    <div data-testid="user-message">First question</div>
    <div data-testid="assistant-message">First answer
      <div data-testid="thinking-block">Visible reasoning</div>
      <div data-testid="tool-result">Read file result</div>
    </div>
    <div data-testid="user-message">Second question</div>
    <div data-testid="assistant-message">Second answer</div>`);
  const messages = run("status", {includeUsage:true}).tokenMessages;
  assert.deepEqual(Array.from(messages, m => m.role), ["user", "assistant", "user", "assistant"]);
  assert.ok(messages[1].context.includes("Read file result"));
  assert.ok(!messages[1].context.includes("Visible reasoning"));
  assert.ok(messages[1].output.includes("Visible reasoning"));
  assert.ok(!messages[1].output.includes("Read file result"));
  assert.equal(run("status", {}).tokenMessages, undefined);
  assert.equal(window.document.querySelector("textarea").value, "");
});


test("virtualized fast replies use enclosing turn IDs and sibling completion controls", () => {
  const {window, run} = fixture("https://claude.ai/chat/52bf4993-a570-4b23-9779-310c1b2aa001");
  const old = "11111111-1111-4111-8111-111111111111";
  const next = "22222222-2222-4222-8222-222222222222";
  const turn = (id, prompt, reply) => `<section data-turn-key="${id}"><div data-testid="user-message">${prompt}</div><div class="font-claude-response"><p>${reply}</p></div><div role="toolbar"><button data-testid="action-bar-copy">Copy</button></div></section>`;
  window.document.body.insertAdjacentHTML("beforeend", turn(old,"Earlier question","Earlier answer"));
  const before = run("prepare", {nonce:"fast",prompt:"hi"});
  assert.equal(before.assistantId, old);
  assert.equal(before.userId, old);
  run("submit", {nonce:"fast"});
  // Claude drops an old rendered turn; visible counts stay exactly the same.
  window.document.querySelector("section").remove();
  window.document.body.insertAdjacentHTML("beforeend",turn(next,"hi","Hello from the website"));
  const result = run("status", {nonce:"fast",includeTokens:true});
  assert.equal(result.assistantCount, before.assistantCount);
  assert.equal(result.userCount, before.userCount);
  assert.equal(result.userId, next);
  assert.equal(result.assistantId, next);
  assert.equal(result.owned, true);
  assert.equal(result.userOwnership, "identity");
  assert.equal(result.complete, true);
  assert.equal(result.assistantMarkdown, "Hello from the website");
  assert.equal(result.tokenMessages, undefined);
});

test("optional usage extraction cannot break ordinary answer reading", () => {
  const {window, run} = fixture();
  window.document.body.insertAdjacentHTML("beforeend",'<div data-testid="assistant-message"><p>Readable answer</p><button data-testid="action-bar-copy">Copy</button></div>');
  const message = window.document.querySelector('[data-testid="assistant-message"]');
  message.cloneNode = () => { throw Error("metadata clone failed"); };
  const result = run("status", {includeTokens:true,includeUsage:true});
  assert.equal(result.assistantMarkdown, "Readable answer");
  assert.equal(result.complete, true);
  assert.equal(result.tokenMessages, undefined);
});
