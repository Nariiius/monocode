import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { Window } from "happy-dom";

const source = readFileSync(new URL("../crates/monocode-core/src/provider/qwen_web_page.js", import.meta.url), "utf8");
const ORIGIN = "https://chat.qwen.ai";
const CHAT = `${ORIGIN}/c/2f7bd890-413a-4c53-a3e7-8fb887897598`;
const MODELS = ["Qwen3.7-Plus", "Qwen4-Max-Preview", "Qwen3.8-Max"];

// Structure follows the signed-in v0.3.40 DOM and its public frontend components.
// The layout stub replaces happy-dom's zero-sized layout, including hidden ancestors.
function fixture(url = ORIGIN) {
  const window = new Window({ url });
  window.HTMLElement.prototype.getClientRects = function () {
    for (let node = this; node; node = node.parentElement) {
      if (node.hidden || node.style?.display === "none" || node.style?.visibility === "hidden") return [];
    }
    return [{ width: 300, height: 40 }];
  };
  window.document.body.innerHTML = `
    <header><div role="button" aria-label="Models Qwen3.7-Plus"></div></header>
    <section id="messages"></section>
    <div class="message-input-container">
      <div class="message-input-column-file"></div>
      <div class="message-input-container-area">
        <div class="mode-select"><div role="button" aria-label="Select Mode"></div><input id="filesUpload" type="file"></div>
        <textarea class="message-input-textarea" placeholder="How can I help you today?"></textarea>
        <button type="button" class="send-button" aria-label="Send">Send</button>
      </div>
    </div>`;
  const doc = window.document;
  let submitted = 0;
  doc.querySelector('[aria-label="Send"]').addEventListener("click", () => submitted++);
  const run = window.eval(`(${source})`);
  return {
    window, doc, run, editor: doc.querySelector("textarea"), submitted: () => submitted,
    close: () => window.happyDOM.abort(),
    add: html => doc.querySelector("#messages").insertAdjacentHTML("beforeend", html),
  };
}
function user(id, content) {
  return `<div class="qwen-chat-message qwen-chat-message-user"><div class="chat-user-message-container" data-msg-id="${id}"><div class="chat-user-message">${content}</div></div></div>`;
}
function assistant(id, content, { complete = true, activity = "", files = "" } = {}) {
  return `<div class="qwen-chat-message qwen-chat-message-assistant"><div id="chat-response-message-${id}" class="chat-response-message"><div class="response-message-content phase-answer"><div class="qwen-markdown">${content}</div></div>${activity}${files}${complete ? '<div class="response-message-footer-actions qwen-chat-package-comp-new-action-control-icons"><div role="button" aria-label="Copy">Copy</div><div role="button" aria-label="Regenerate">Regenerate</div></div>' : ""}</div></div>`;
}
function submit(f, prompt = "Our exact question", nonce = "owned") {
  f.run("prepare", { nonce, prompt });
  f.run("submit", { nonce });
  f.editor.value = "";
  return nonce;
}
function ownReply(f, content = "Answer", options = {}) {
  const nonce = submit(f);
  f.window.location.href = CHAT;
  f.add(user("user-owned", "Our exact question"));
  f.add(assistant("assistant-owned", content, options));
  return { nonce, expectedUrl: CHAT };
}
function models(f, names = MODELS) {
  f.doc.body.insertAdjacentHTML("beforeend", `<div role="listbox" aria-label="Models" class="mms-list">${names.map((name, i) => `<div class="mms-list__item${i === 0 ? " mms-list__item--selected" : ""}" role="option" aria-selected="${i === 0}"><div class="mms-list__name"><div class="mms-list__name-text">${name}</div><div class="mms-list__desc">Description is not part of the model name</div></div></div>`).join("")}</div>`);
}
function modeOptions(f, choices, selected = choices[0], mobile = false) {
  f.doc.body.insertAdjacentHTML("beforeend", `<div class="${mobile ? "mode-selector-drawer-item-select" : "qwen-thinking-selector"}"><div class="qwen-chat-v2-dropdown-menu-trigger" aria-label="Thinking"><span class="qwen-chat-v2-dropdown-menu-select-label">${selected}</span></div></div><div role="menu" aria-label="Thinking">${choices.map(name => `<div role="menuitem" class="qwen-chat-v2-dropdown-menu-item${name === selected ? " qwen-chat-v2-dropdown-menu-item-selected" : ""}">${name}</div>`).join("")}</div>`);
}

test("normal draft submission is recorded once, even after duplicate host calls", () => {
  const f = fixture();
  assert.equal(f.run("status").authenticated, true);
  f.run("prepare", { nonce: "one", prompt: "Context\n\nQuestion" });
  assert.equal(f.editor.value, "Context\n\nQuestion");
  assert.equal(f.submitted(), 0);
  assert.equal(f.run("submit", { nonce: "one" }).submitted, true);
  assert.equal(f.run("submit", { nonce: "one" }).duplicate, true);
  assert.equal(f.submitted(), 1);
  assert.throws(() => f.run("prepare", { nonce: "one", prompt: "Replay" }), /already submitted/i);
  f.close();
});

test("human drafts and post-preparation edits are preserved without submission", () => {
  const f = fixture();
  f.editor.value = "Human unsent draft";
  assert.throws(() => f.run("prepare", { nonce: "one", prompt: "Replacement" }), /unsent draft/i);
  assert.equal(f.editor.value, "Human unsent draft");
  f.editor.value = "";
  f.run("prepare", { nonce: "two", prompt: "Prepared" });
  f.editor.value = "Human correction";
  assert.throws(() => f.run("submit", { nonce: "two" }), /draft changed|edited/i);
  assert.equal(f.editor.value, "Human correction");
  assert.equal(f.submitted(), 0);
  f.close();
});

test("origin, sign-in and verification gates never fill or click", () => {
  for (const url of ["https://chat.qwen.ai.evil.example", "http://chat.qwen.ai", "https://example.com"]) {
    const f = fixture(url);
    assert.throws(() => f.run("prepare", { nonce: "one", prompt: "Private" }), /top-level/i);
    assert.equal(f.editor.value, "");
    assert.equal(f.submitted(), 0);
    f.close();
  }
  const login = fixture(`${ORIGIN}/auth?action=signin`);
  assert.equal(login.run("status").authenticated, false);
  assert.throws(() => login.run("prepare", { nonce: "one", prompt: "Private" }), /Sign in/i);
  login.close();
  const challenge = fixture();
  challenge.doc.body.insertAdjacentHTML("beforeend", '<div id="aliyunCaptcha-window-popup">Access Verification</div>');
  assert.throws(() => challenge.run("prepare", { nonce: "one", prompt: "Private" }), /browser verification/i);
  assert.equal(challenge.editor.value, "");
  challenge.close();
});

test("a changed conversation between prepare and submit cannot send a stale request", () => {
  const f = fixture();
  f.run("prepare", { nonce: "one", prompt: "Our question" });
  f.add(user("human-turn", "A different question"));
  assert.throws(() => f.run("submit", { nonce: "one" }), /conversation changed/i);
  assert.equal(f.submitted(), 0);
  f.close();
});

test("navigation between prepare and submit does not submit into another thread", () => {
  const f = fixture(CHAT);
  f.run("prepare", { nonce: "one", prompt: "For this thread" });
  f.window.location.href = `${ORIGIN}/c/87d47ee2-41e3-488f-ad26-a48fce056f12`;
  assert.throws(() => f.run("submit", { nonce: "one" }), /conversation changed|navigat|page|thread/i);
  assert.equal(f.submitted(), 0);
  f.close();
});

test("turn identity survives virtualization without reading an old response", () => {
  const f = fixture(CHAT);
  f.add(user("old-user", "Old question"));
  f.add(assistant("old-assistant", "Old response"));
  const nonce = submit(f);
  f.doc.querySelector("#messages").innerHTML = user("new-user", "Our exact question") + assistant("new-assistant", "Fresh reply");
  const value = f.run("status", { nonce, expectedUrl: CHAT });
  assert.equal(value.owned, true);
  assert.equal(value.userOwnership, "identity");
  assert.equal(value.assistantId, "chat-response-message-new-assistant");
  assert.equal(value.assistantMarkdown, "Fresh reply");
  assert.equal(value.complete, true);
  f.close();
});

test("foreign nonce, unexpected thread and later human turns never expose another answer", () => {
  const f = fixture();
  const turn = ownReply(f, "Owned answer");
  assert.equal(f.run("status", { nonce: "foreign", expectedUrl: CHAT }).owned, false);
  assert.equal(f.run("status", { ...turn, expectedUrl: `${ORIGIN}/c/other` }).assistantMarkdown, "");
  assert.equal(f.run("status", turn).owned, true);
  f.add(user("later-user", "Another person's request"));
  f.add(assistant("later-assistant", "Their answer"));
  assert.equal(f.run("status", turn).owned, false);
  assert.equal(f.run("status", turn).assistantMarkdown, "");
  f.close();
});

test("a new user message merely containing our prompt does not establish ownership", () => {
  const f = fixture();
  const nonce = submit(f, "Our exact question");
  f.window.location.href = CHAT;
  f.add(user("other-user", "Human prefix: Our exact question — different instruction"));
  f.add(assistant("other-assistant", "Not ours"));
  assert.equal(f.run("status", { nonce, expectedUrl: CHAT }).owned, false);
  f.close();
});

test("editing the bound website prompt revokes response ownership", () => {
  const f = fixture();
  const turn = ownReply(f);
  assert.equal(f.run("status", turn).owned, true);
  f.doc.querySelector(".chat-user-message").textContent = "Human replaced this message";
  assert.equal(f.run("status", turn).owned, false);
  f.close();
});

test("multiple comparison responses are ambiguous rather than combined into one answer", () => {
  const f = fixture();
  const turn = ownReply(f);
  const group = f.doc.querySelector(".qwen-chat-message-assistant");
  group.insertAdjacentHTML("beforeend", '<div class="chat-response-message" id="chat-response-message-comparison"><div class="response-message-content phase-answer">Other model</div></div>');
  const value = f.run("status", turn);
  assert.equal(value.owned, false);
  assert.equal(value.assistantMarkdown, "");
  f.close();
});

test("final Markdown preserves answer structure while thinking and progress remain separate", () => {
  const f = fixture();
  const turn = ownReply(f, '<h2>Result</h2><p>Use <strong>this</strong> <a href="https://example.com/page">reference</a>.</p><pre><code class="language-rust">fn main() {\n    println!("hi");\n}</code></pre>', {
    activity: '<div class="response-agent-thinking"><pre class="response-agent-thinking-content">Rendered reasoning</pre></div><div class="response-tool-call-row"><span>Read project file</span></div>',
  });
  const value = f.run("status", turn);
  assert.match(value.assistantMarkdown, /## Result/);
  assert.match(value.assistantMarkdown, /\*\*this\*\*/);
  assert.match(value.assistantMarkdown, /\[reference\]\(https:\/\/example.com\/page\)/);
  assert.match(value.assistantMarkdown, /```rust\nfn main/);
  assert.doesNotMatch(value.assistantMarkdown, /Rendered reasoning|Read project file/);
  assert.equal(value.activity.some(item => item.kind === "thinking" && item.text === "Rendered reasoning"), true);
  assert.equal(value.activity.some(item => item.kind === "tool" && item.name === "Read project file"), true);
  f.close();
});

test("an active rendered tool keeps a partial answer running even with a Copy control", () => {
  const f = fixture();
  const turn = ownReply(f, "A partial answer is available", {
    activity: '<div class="response-tool-call-row"><span class="response-tool-call-row-text-shimmer">Searching the web</span></div>',
  });
  const value = f.run("status", turn);
  assert.equal(value.complete, false);
  assert.equal(value.activity.find(item => item.kind === "tool").state, "running");
  f.doc.querySelector(".response-tool-call-row-text-shimmer").classList.remove("response-tool-call-row-text-shimmer");
  assert.equal(f.run("status", turn).complete, true);
  f.close();
});

test("Stop is limited to the owned submitted turn", () => {
  const f = fixture();
  const turn = ownReply(f, "Working", { complete: false });
  const button = f.doc.createElement("button");
  button.className = "stop-button";
  button.setAttribute("aria-label", "Stop");
  let stops = 0;
  button.addEventListener("click", () => stops++);
  f.doc.body.append(button);
  assert.equal(f.run("stop", { nonce: "foreign", expectedUrl: CHAT }).stopped, false);
  assert.equal(f.run("stop", turn).stopped, true);
  assert.equal(stops, 1);
  f.close();
});

test("only the three requested live models are offered and disabled choices cannot be selected", () => {
  const f = fixture();
  models(f, [...MODELS, "Upgrade", "Unrequested model"]);
  let choices = 0;
  const options = f.doc.querySelectorAll('[role="option"]');
  options[1].setAttribute("aria-disabled", "true");
  options[2].addEventListener("click", () => choices++);
  assert.deepEqual(Array.from(f.run("status").controls.modelOptions), [MODELS[0], MODELS[2]]);
  assert.throws(() => f.run("select_model", { model: MODELS[1] }), /requested model/i);
  assert.throws(() => f.run("select_model", { model: "Unrequested model" }), /requested model/i);
  f.run("select_model", { model: MODELS[2] });
  assert.equal(choices, 1);
  assert.equal(f.submitted(), 0);
  f.close();
});

test("missing model controls do not invent availability or send messages", () => {
  const f = fixture();
  f.doc.querySelector("header").remove();
  assert.equal(f.run("status").controls.modelMenuAvailable, false);
  assert.deepEqual(Array.from(f.run("status").controls.modelOptions), []);
  assert.throws(() => f.run("open_model_menu"), /model selector/i);
  assert.equal(f.submitted(), 0);
  f.close();
});

test("thinking modes and selection reflect the currently rendered model-specific choices", () => {
  const f = fixture();
  modeOptions(f, ["Auto", "Thinking", "Fast"], "Fast");
  const options = f.run("status").controls.effortOptions;
  assert.deepEqual(Array.from(options, item => item.label), ["Auto", "Thinking", "Fast"]);
  assert.equal(options.find(item => item.label === "Fast").selected, true);
  let selected = 0;
  const thinking = Array.from(f.doc.querySelectorAll('[role="menuitem"]')).find(n => n.textContent === "Thinking");
  thinking.addEventListener("click", () => selected++);
  f.run("set_effort", { effort: "Thinking" });
  assert.equal(selected, 1);
  thinking.remove();
  assert.deepEqual(Array.from(f.run("status").controls.effortOptions, item => item.label), ["Auto", "Fast"]);
  assert.throws(() => f.run("set_effort", { effort: "Thinking" }), /requested thinking mode/i);
  assert.equal(f.submitted(), 0);
  f.close();
});

test("disabled thinking choices cannot be selected and hidden menus are ignored", () => {
  const f = fixture();
  modeOptions(f, ["Thinking", "Fast"], "Thinking");
  const fast = Array.from(f.doc.querySelectorAll('[role="menuitem"]')).find(n => n.textContent === "Fast");
  fast.setAttribute("aria-disabled", "true");
  assert.equal(f.run("status").controls.effortOptions.find(item => item.label === "Fast").enabled, false);
  assert.throws(() => f.run("set_effort", { effort: "Fast" }), /requested thinking mode/i);
  f.doc.querySelector('[role="menu"]').hidden = true;
  assert.equal(f.run("status").controls.effortOptions.length, 0);
  f.close();
});

test("ordinary source disclosure yields exact destinations and restores window.open without navigating", () => {
  const f = fixture();
  const turn = ownReply(f, '<p>Verified fact <span class="qwen-markdown-citation"><div class="qwen-chat-markdown-tokens"><div class="qwen-chat-markdown-tokens-hostname">example.com</div></div></span>.</p>');
  let disclosures = 0;
  const citation = f.doc.querySelector(".qwen-chat-markdown-tokens");
  citation.addEventListener("click", () => {
    disclosures++;
    if (f.doc.querySelector(".web-search-origins")) return;
    f.doc.body.insertAdjacentHTML("beforeend", '<div class="web-search-origins"><div class="content-list"><div class="sources-item-wrap"><div class="sources-item content-list-item"><div class="content-item-des-title">Source title</div></div></div></div></div>');
    f.doc.querySelector(".sources-item-wrap").addEventListener("click", () => f.window.open("https://example.com/exact-article?q=1", "_blank"));
  });
  let navigations = 0;
  const originalOpen = () => { navigations++; };
  f.window.open = originalOpen;
  assert.equal(f.run("status", turn).complete, false);
  const value = f.run("status", turn);
  assert.equal(disclosures, 1);
  assert.equal(value.complete, true);
  assert.equal(value.sources[0].url, "https://example.com/exact-article?q=1");
  assert.match(value.assistantMarkdown, /\[Source title\]\(https:\/\/example.com\/exact-article\?q=1\)/);
  assert.equal(f.window.open, originalOpen);
  assert.equal(navigations, 0);
  assert.equal(f.window.location.href, CHAT);
  f.close();
});

test("source rows reject credential and executable URLs and never invent a URL from hostname", () => {
  const f = fixture();
  const turn = ownReply(f, '<span class="qwen-markdown-citation"><div class="qwen-chat-markdown-tokens">example.com</div></span>');
  const destinations = ["javascript:alert(1)", "https://user:secret@example.com/private", "https://safe.example/public"];
  f.doc.querySelector(".qwen-chat-markdown-tokens").addEventListener("click", () => {
    f.doc.body.insertAdjacentHTML("beforeend", `<div class="web-search-origins">${destinations.map((_, i) => `<div class="sources-item-wrap"><div class="content-item-des-title">Source ${i}</div></div>`).join("")}</div>`);
    Array.from(f.doc.querySelectorAll(".sources-item-wrap")).forEach((node, index) => node.addEventListener("click", () => f.window.open(destinations[index])));
  });
  f.run("status", turn);
  const links = f.run("status", turn).sources;
  assert.deepEqual(Array.from(links, s => s.url), ["https://safe.example/public"]);
  f.close();
});

test("foreign turns cannot disclose sources or trigger downloads", () => {
  const f = fixture();
  const turn = ownReply(f, '<span class="qwen-markdown-citation"><div class="qwen-chat-markdown-tokens">example.com</div></span>', { files: '<a href="blob:https://chat.qwen.ai/one" download="report.txt">Download</a>' });
  let clicks = 0;
  f.doc.querySelector(".qwen-chat-markdown-tokens").addEventListener("click", () => clicks++);
  f.doc.querySelector("a[download]").addEventListener("click", event => { event.preventDefault(); clicks++; });
  const foreign = { ...turn, nonce: "foreign" };
  assert.equal(f.run("status", foreign).sources.length, 0);
  assert.equal(f.run("status", foreign).generatedFiles.length, 0);
  assert.throws(() => f.run("download_file", { ...foreign, index: 0 }), /this Qwen response/i);
  assert.equal(clicks, 0);
  f.close();
});

test("only completed owned download controls can be activated", () => {
  const f = fixture();
  const turn = ownReply(f, "Generated report", { files: '<a href="blob:https://chat.qwen.ai/one" download="report.txt">Download</a>' });
  let downloads = 0;
  f.doc.querySelector("a[download]").addEventListener("click", event => { event.preventDefault(); downloads++; });
  assert.equal(f.run("status", turn).generatedFiles[0].name, "report.txt");
  assert.equal(f.run("download_file", { ...turn, index: 0 }).downloadStarted, true);
  assert.equal(downloads, 1);
  assert.throws(() => f.run("download_file", { ...turn, index: 4 }), /completed download/i);
  f.close();
});

function mobileTools(f, names, selected = "", disabled = []) {
  f.doc.body.insertAdjacentHTML("beforeend", `<div class="mode-selector-drawer"><div class="mode-selector-drawer-container">${names.map(name => `<div class="mode-selector-drawer-list-item${disabled.includes(name) ? " mode-selector-drawer-list-item-disabled" : ""}" role="button" tabindex="0" aria-disabled="${disabled.includes(name)}"><span class="mode-selector-drawer-list-item-icon"></span><div class="mode-selector-drawer-list-item-title">${name}</div>${name === selected ? '<span class="mode-selector-drawer-list-item-check" aria-hidden="true"></span>' : ""}</div>`).join("")}</div></div>`);
}
function uploadFile(f, status = "Ready") {
  const field = f.doc.querySelector("#filesUpload");
  field.addEventListener("change", () => {
    f.doc.querySelector(".message-input-column-file").innerHTML = `<div class="file-card-list">${Array.from(field.files, file => `<div class="fileitem-btn"><div class="fileitem-file-name"><div class="fileitem-file-name-text">${file.name}</div></div><div class="fileitem-file-size">${status}</div><button aria-label="Remove file">Remove</button></div>`).join("")}</div>`;
  });
  const files = [{ name: "notes.txt", mime: "text/plain", data: "VGVzdCBhdHRhY2htZW50" }];
  f.run("prepare", { nonce: "upload", prompt: "Read this attachment", files });
  return field;
}

test("Thinking portal excludes unrelated menu labels and supports the observed mobile trigger", () => {
  const f = fixture();
  modeOptions(f, ["Auto", "Thinking", "Fast"], "Auto", true);
  f.doc.body.insertAdjacentHTML("beforeend", '<div role="menu" aria-label="Unrelated"><div role="menuitem" class="qwen-chat-v2-dropdown-menu-item">Fast</div></div>');
  const controls = f.run("status").controls;
  assert.equal(controls.effortLabel, "Auto");
  assert.equal(controls.effortOptions.length, 3);
  f.doc.querySelector('[role="menu"][aria-label="Thinking"]').remove();
  let opened = 0;
  f.doc.querySelector(".mode-selector-drawer-item-select .qwen-chat-v2-dropdown-menu-trigger").addEventListener("click", () => opened++);
  f.run("open_effort_menu");
  assert.equal(opened, 1);
  assert.equal(f.run("status").controls.effortOptions.length, 0);
  assert.equal(f.submitted(), 0);
  f.close();
});

test("mobile tools report real labels and selected state, and do not click an already selected mode", () => {
  const f = fixture();
  const names = ["Upload attachment", "Agent Mode", "Web Dev", "Create Image", "Create Video", "Web search", "Deep Research", "Slides", "Artifacts", "Learn", "Travel Planner"];
  mobileTools(f, names, "Web search", ["Create Video"]);
  const controls = f.run("status").controls;
  assert.deepEqual(Array.from(controls.toolOptions, item => item.label), names.slice(1));
  assert.equal(controls.toolOptions.find(item => item.label === "Web search").selected, true);
  assert.equal(controls.toolOptions.find(item => item.label === "Create Video").enabled, false);
  let selections = 0;
  const search = Array.from(f.doc.querySelectorAll(".mode-selector-drawer-list-item")).find(n => n.textContent === "Web search");
  search.addEventListener("click", () => selections++);
  f.run("select_tool", { tool: "Web search" });
  assert.equal(selections, 0);
  const artifacts = Array.from(f.doc.querySelectorAll(".mode-selector-drawer-list-item")).find(n => n.textContent === "Artifacts");
  artifacts.addEventListener("click", () => selections++);
  f.run("select_tool", { tool: "Artifacts" });
  assert.equal(selections, 1);
  assert.throws(() => f.run("select_tool", { tool: "Create Video" }), /requested tool/i);
  assert.throws(() => f.run("select_tool", { tool: "Unavailable mode" }), /requested tool/i);
  assert.equal(f.submitted(), 0);
  f.close();
});

test("desktop tools use the visible label instead of descriptions and reflect checked icons", () => {
  const f = fixture();
  f.doc.body.insertAdjacentHTML("beforeend", '<div role="menu"><div role="menuitem" class="qwen-chat-v2-dropdown-menu-item mode-select-common-item"><div class="mode-select-dropdown-item-wrapper"><div class="mode-select-dropdown-item"><div class="mode-select-dropdown-item-content"><span class="mode-select-dropdown-item-name">Agent Mode</span><span class="mode-select-dropdown-item-description">Plans the work and gets it done</span></div><span class="mode-select-dropdown-item-icon-checked"></span></div></div></div></div>');
  const options = f.run("status").controls.toolOptions;
  assert.equal(options.length, 1);
  assert.equal(options[0].label, "Agent Mode");
  assert.equal(options[0].selected, true);
  f.close();
});

test("website Tools master switch changes only when requested state differs", () => {
  const f = fixture();
  f.doc.body.insertAdjacentHTML("beforeend", '<div class="mode-select-tools-right"><button role="switch" aria-checked="true">Tools</button></div>');
  const toggle = f.doc.querySelector('[role="switch"]');
  let changes = 0;
  toggle.addEventListener("click", () => {
    changes++;
    toggle.setAttribute("aria-checked", toggle.getAttribute("aria-checked") === "true" ? "false" : "true");
  });
  assert.equal(f.run("status").controls.toolsEnabled, true);
  f.run("set_tools", { enabled: true });
  assert.equal(changes, 0);
  f.run("set_tools", { enabled: false });
  assert.equal(changes, 1);
  assert.equal(f.run("status").controls.toolsEnabled, false);
  assert.throws(() => f.run("set_tools", { enabled: "false" }), /whether website tools/i);
  toggle.disabled = true;
  assert.throws(() => f.run("set_tools", { enabled: true }), /tools switch/i);
  assert.equal(f.submitted(), 0);
  f.close();
});

test("a human attachment draft is preserved before preparing another message", () => {
  const f = fixture();
  f.doc.querySelector(".message-input-column-file").innerHTML = '<div class="file-card-list"><div class="fileitem-btn">human-notes.txt<button aria-label="Remove file">Remove</button></div></div>';
  assert.equal(f.run("status").draft, true);
  assert.throws(() => f.run("prepare", { nonce: "one", prompt: "Replace" }), /unsent draft/i);
  assert.equal(f.doc.querySelector(".fileitem-btn").textContent, "human-notes.txtRemove");
  assert.equal(f.editor.value, "");
  assert.equal(f.submitted(), 0);
  f.close();
});

test("uploaded attachment parsing must finish before the prepared message can send", () => {
  const f = fixture();
  const field = uploadFile(f, "Parsing...");
  assert.equal(field.files[0].name, "notes.txt");
  assert.equal(f.run("status").sendReady, false);
  assert.throws(() => f.run("submit", { nonce: "upload" }), /attachments are not ready/i);
  assert.equal(f.submitted(), 0);
  f.doc.querySelector(".fileitem-file-size").textContent = "15 B";
  const clock = f.window.Date.now;
  f.window.Date.now = () => clock() + 1500;
  assert.equal(f.run("status").sendReady, true);
  f.window.Date.now = clock;
  assert.equal(f.run("submit", { nonce: "upload" }).submitted, true);
  assert.equal(f.submitted(), 1);
  f.close();
});

test("attachment errors and media upload progress cannot send even when Send is enabled", () => {
  for (const state of ['<span class="fileitem-file-error">Parsing failed</span>', '<span class="fileitem-file-error">Upload failed</span>', '<div class="vision-item-container vision-item-container-uploading"></div>', '<div class="vision-item-container vision-item-container-error"></div>']) {
    const f = fixture();
    uploadFile(f);
    f.doc.querySelector(".message-input-column-file").insertAdjacentHTML("beforeend", state);
    assert.equal(f.doc.querySelector('[aria-label="Send"]').disabled, false);
    assert.equal(f.run("status").sendReady, false);
    assert.throws(() => f.run("submit", { nonce: "upload" }), /attachments are not ready/i);
    assert.equal(f.submitted(), 0);
    f.close();
  }
});

test("every requested attachment needs a rendered accepted card before submission", () => {
  const f = fixture();
  uploadFile(f);
  f.doc.querySelector(".file-card-list").remove();
  assert.throws(() => f.run("submit", { nonce: "upload" }), /accept every attachment/i);
  assert.equal(f.submitted(), 0);
  f.close();
});

test("generated diff and present-file cards expose their owned download count and buttons", () => {
  const f = fixture();
  const files = '<div class="response-file-diff-card"><div class="response-file-diff-card-path">src/example.rs</div><button aria-label="Copy">Copy file</button><button aria-label="Download">Download file</button></div><div class="response-present-file-card"><p class="response-present-file-title">report.pdf</p><div class="response-present-file-actions"><button aria-label="Download">Download report</button></div></div>';
  const turn = ownReply(f, "Generated files", { files });
  let downloads = 0;
  f.doc.querySelectorAll('[aria-label="Download"]').forEach(node => node.addEventListener("click", () => downloads++));
  const value = f.run("status", turn);
  assert.equal(value.generatedFileCount, 2);
  assert.deepEqual(Array.from(value.generatedFiles, item => item.name), ["src/example.rs", "report.pdf"]);
  f.run("download_file", { ...turn, index: 0 });
  f.run("download_file", { ...turn, index: 1 });
  assert.equal(downloads, 2);
  assert.equal(f.run("status", { ...turn, nonce: "foreign" }).generatedFileCount, 0);
  f.close();
});

test("rendered file edits retain additions, removals and indentation without executing locally", () => {
  const f = fixture();
  const files = '<div class="response-file-diff-card"><div class="response-file-diff-card-path">src/example.rs</div><div class="response-file-diff-card-body"><div class="response-file-diff-card-line response-file-diff-card-line-removed"><span class="response-file-diff-card-line-no" aria-hidden="true">10</span><span class="response-file-diff-card-line-sign" aria-hidden="true">-</span><span class="response-file-diff-card-line-text">    return 1;</span></div><div class="response-file-diff-card-line response-file-diff-card-line-added"><span class="response-file-diff-card-line-no" aria-hidden="true">10</span><span class="response-file-diff-card-line-sign" aria-hidden="true">+</span><span class="response-file-diff-card-line-text">    return 42;</span></div></div></div>';
  const turn = ownReply(f, "Updated the generated file", { files });
  const value = f.run("status", turn);
  assert.match(value.assistantMarkdown, /### src\/example\.rs/);
  assert.match(value.assistantMarkdown, /```diff\n-    return 1;\n\+    return 42;\n```/);
  assert.equal(value.activity.some(item => item.name === "File edit"), true);
  assert.equal(f.submitted(), 1);
  f.close();
});

test("ambiguous or disabled generated-file download buttons are not activated", () => {
  const f = fixture();
  const turn = ownReply(f, "Files", { files: '<div class="response-present-file-card"><p class="response-present-file-title">ambiguous.pdf</p><button aria-label="Download">First</button><button aria-label="Download">Second</button></div><div class="response-present-file-card"><p class="response-present-file-title">disabled.pdf</p><button aria-label="Download" disabled>Disabled</button></div>' });
  assert.equal(f.run("status", turn).generatedFileCount, 0);
  assert.throws(() => f.run("download_file", { ...turn, index: 0 }), /completed download/i);
  f.close();
});


test("guest composer sends and reads replies without pretending its URL is durable", () => {
  const f = fixture();
  f.doc.body.insertAdjacentHTML("beforeend", '<button class="header-right-auth-button">Log in</button>');
  assert.equal(f.run("status").guest, true);
  assert.equal(f.run("status").loginRequired, false);
  const nonce = submit(f);
  f.window.location.href = ORIGIN + "/c/guest";
  f.add(user("guest-user", "Our exact question"));
  f.add(assistant("guest-assistant", "Guest reply"));
  const status = f.run("status", {nonce});
  assert.equal(status.complete, true);
  assert.equal(status.assistantMarkdown, "Guest reply");
  f.close();
});

test("desktop model picker reads the visible model and selects its exact option", () => {
  const f = fixture();
  f.doc.querySelector("header").innerHTML = '<div role="button" aria-label="Select Model" class="wms-trigger"><span class="wms-trigger__text">Qwen3.8-Max</span></div>';
  models(f);
  for (const n of f.doc.querySelectorAll(".mms-list__name-text")) n.className = "wms-list__name-text";
  assert.equal(f.run("status").controls.modelLabel, "Qwen3.8-Max");
  assert.deepEqual([...f.run("status").controls.modelOptions], MODELS);
  let selected = false;
  f.doc.querySelector('[role="option"]').addEventListener("click", () => selected = true);
  f.run("select_model", { model: MODELS[0] });
  assert.equal(selected, true);
  f.close();
});

test("code or file Copy controls cannot mark a still-forming answer complete", () => {
  const f = fixture();
  const input = ownReply(f, "Partial", { complete: false, files: '<div class="response-file-diff-card"><button aria-label="Copy">Copy file</button></div>' });
  assert.equal(f.run("status", input).complete, false);
  f.close();
});

test("mobile master Tools switch reports and changes the rendered state", () => {
  const f = fixture();
  f.doc.body.insertAdjacentHTML("beforeend", '<button role="switch" class="mode-selector-drawer-item-switch" aria-checked="true"></button>');
  const toggle = f.doc.querySelector('[role="switch"]');
  toggle.addEventListener("click", () => toggle.setAttribute("aria-checked", "false"));
  assert.equal(f.run("status").controls.toolsEnabled, true);
  f.run("set_tools", { enabled: false });
  assert.equal(f.run("status").controls.toolsEnabled, false);
  f.close();
});

test("owned legacy thinking disclosure projects only the subsequently rendered panel", () => {
  const f = fixture();
  const input = ownReply(f, "Answer", { activity: '<div class="qwen-chat-tool-status-card"><span class="qwen-chat-status-card-after"></span>Thinking completed</div>' });
  let opened = 0;
  f.doc.querySelector(".qwen-chat-tool-status-card").addEventListener("click", () => {
    opened++;
    f.doc.body.insertAdjacentHTML("beforeend", '<div class="qwen-chat-thinking-and-sources-content-thinking-container"><div class="qwen-markdown">Visible thinking summary</div></div>');
  });
  assert.equal(f.run("status", input).activity.some(n => n.kind === "thinking" && n.text === "Visible thinking summary"), true);
  f.run("status", input);
  assert.equal(opened, 1);
  f.close();
});

test("standalone generated media and content-only cards finish without losing their result", () => {
  const f = fixture();
  const input = ownReply(f, "", {files:'<div class="chat-response-media-render"><img src="https://cdn.example.com/generated.png" alt="Generated image"></div>'});
  assert.match(f.run("status", input).assistantMarkdown, /!\[Generated image\]\(https:\/\/cdn.example.com\/generated.png\)/);
  f.doc.querySelector(".chat-response-media-render").remove();
  assert.match(f.run("status", input).assistantMarkdown, /Open Web chat/);
  f.close();
});

test("optimistic user ID promotion preserves the exact submitted DOM node", () => {
  const f = fixture();
  const input = ownReply(f, "Starting", {complete:false});
  assert.equal(f.run("status", input).owned, true);
  f.doc.querySelector('.chat-user-message-container').setAttribute('data-msg-id', 'server-user-id');
  assert.equal(f.run("status", input).owned, true);
  f.doc.querySelector('.chat-user-message-container').remove();
  f.add(user('different-node', 'Our exact question'));
  assert.equal(f.run("status", input).owned, false);
  f.close();
});

test("preparing focuses Qwen before dispatching the controlled input events", () => {
  const f = fixture();
  const observations = [];
  for (const event of ["input", "change"]) f.editor.addEventListener(event, () => observations.push([event, f.doc.activeElement === f.editor, f.editor.value]));
  f.run("prepare", {nonce:"focus",prompt:"Focused question"});
  assert.deepEqual(observations, [["input",true,"Focused question"],["change",true,"Focused question"]]);
  f.close();
});

test("new-chat route commits on the same user node without losing response ownership", () => {
  const f = fixture();
  const nonce = submit(f);
  f.window.location.href = ORIGIN + '/c/new-chat';
  f.add(user('optimistic', 'Our exact question'));
  f.add(assistant('reply', 'Answer', {complete:false}));
  assert.equal(f.run('status', {nonce}).owned, true);
  f.window.location.href = ORIGIN + '/c/guest';
  f.doc.querySelector('.chat-user-message-container').setAttribute('data-msg-id','server-id');
  assert.equal(f.run('status', {nonce}).owned, true);
  f.window.location.href = CHAT;
  assert.equal(f.run('status', {nonce}).owned, false);
  f.close();
});

test("desktop uses its Enter send handler exactly once; mobile retains the Send button", () => {
  const f = fixture();
  f.doc.querySelector('header').innerHTML='<div role="button" aria-label="Select Model" class="wms-trigger"><span class="wms-trigger__text">Qwen3.7-Plus</span></div>';
  let enters=0;
  f.editor.addEventListener('keydown', e => {if(e.key==='Enter')enters++;});
  f.run('prepare',{nonce:'desktop',prompt:'Desktop question'});
  f.run('submit',{nonce:'desktop'});
  f.run('submit',{nonce:'desktop'});
  assert.equal(enters,1);
  assert.equal(f.submitted(),0);
  f.close();
});

test("host waits for the focused composer to settle before enabling submission", () => {
  const f = fixture();
  f.run('prepare',{nonce:'settle',prompt:'Question'});
  assert.equal(f.run('status').sendReady,false);
  const clock=f.window.Date.now;
  f.window.Date.now=()=>clock()+1500;
  assert.equal(f.run('status').sendReady,true);
  f.window.Date.now=clock;
  f.close();
});
