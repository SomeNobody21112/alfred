// Answers linux-hands through the native host (host/alfred_browser_host.py):
// each request is {id, op, ...}; each reply is {id, ...result} or {id, error}.

// Off limits to Alfred: private and Tor windows (incognito) and Instagram. Never listed, read,
// typed in, switched to or closed. Brave only shows this extension private tabs if
// "Allow in Private" is on; this holds either way.
const offLimits = (t) => t.incognito || /^https?:\/\/([^/]*\.)?instagram\.com(\/|$)/i.test(t.url || t.pendingUrl || "");

async function allowed(id) {
  if (offLimits(await chrome.tabs.get(id))) throw new Error("that tab is private, sir's orders");
}

// tabId -> Map(frameId -> {cam, mic}), reported by media-main.js.
// shortcut: kept in memory only; the open native port keeps this worker alive.
const media = new Map();

chrome.runtime.onMessage.addListener((m, sender) => {
  if (!m.media || !sender.tab || offLimits(sender.tab)) return;
  const frames = media.get(sender.tab.id) || new Map();
  frames.set(sender.frameId, m.media);
  media.set(sender.tab.id, frames);
});
chrome.tabs.onRemoved.addListener((id) => media.delete(id));
chrome.tabs.onUpdated.addListener((id, change) => {
  if (change.status === "loading" && change.url) media.delete(id);
});

function mediaOf(id) {
  let cam = false, mic = false;
  for (const f of (media.get(id) || new Map()).values()) { cam ||= f.cam; mic ||= f.mic; }
  return { cam, mic };
}

async function focus(id) {
  const t = await chrome.tabs.update(id, { active: true });
  await chrome.windows.update(t.windowId, { focused: true });
}

// Injected into the tab: the newest text of the conversation on screen.
function readPage() {
  const root = document.querySelector("#main") || document.querySelector('[role="main"]') || document.body;
  // shortcut: the last 3000 characters of the main area, newest messages come last on chat sites.
  const text = root.innerText.replace(/\n{2,}/g, "\n").trim();
  return { title: document.title, text: text.slice(-3000) };
}

// Injected into the tab: put `text` in the message box, and send it if asked.
async function typeInto(text, send) {
  const visible = (el) => el.getClientRects().length > 0;
  const boxes = [...document.querySelectorAll('[contenteditable="true"], [contenteditable=""], textarea')].filter(visible);
  // WhatsApp Web: the open chat's own box, never the search box.
  const box = document.querySelector('#main footer [contenteditable="true"]') ||
    (boxes.includes(document.activeElement) ? document.activeElement : boxes[boxes.length - 1]);
  if (!box) return { typed: false, sent: false, detail: "no message box on this page" };
  box.focus();
  const current = () => (box.value ?? box.innerText).trim();
  const probe = text.trim().slice(0, 20);
  // Replace whatever is in the box so the message is exactly the approved text.
  document.execCommand("selectAll");
  document.execCommand("insertText", false, text);
  await new Promise((r) => setTimeout(r, 150));
  if (!current().includes(probe)) return { typed: false, sent: false, detail: "the page did not take the text" };
  if (!send) return { typed: true, sent: false };
  const label = (el) => (el.getAttribute("aria-label") || el.textContent || "").trim();
  const button = [...document.querySelectorAll('button, [role="button"]')]
    .filter(visible).reverse().find((b) => /^send$/i.test(label(b)));
  if (button) button.click();
  else box.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", code: "Enter", keyCode: 13, which: 13, bubbles: true, cancelable: true }));
  await new Promise((r) => setTimeout(r, 700));
  // Chat sites empty the box once a message is sent.
  return { typed: true, sent: !current().includes(probe) };
}

// Brave's Memory Saver puts background tabs to sleep, and a sleeping tab can't run scripts
// ("Cannot access contents of the page"): reload it and give the chat list time to draw.
// Kept under 12 s so the host's 15 s reply limit still holds.
async function wake(tabId) {
  const loaded = new Promise((done) => {
    const on = (id, info) => { if (id === tabId && info.status === "complete") { chrome.tabs.onUpdated.removeListener(on); done(); } };
    chrome.tabs.onUpdated.addListener(on);
    setTimeout(() => { chrome.tabs.onUpdated.removeListener(on); done(); }, 9000);
  });
  await chrome.tabs.reload(tabId);
  await loaded;
  await new Promise((r) => setTimeout(r, 3000));
}

async function run(tabId, func, args = [], world = "ISOLATED") {
  if ((await chrome.tabs.get(tabId)).discarded) await wake(tabId);
  await allowed(tabId); // again right before injecting: the tab may have moved to Instagram meanwhile
  const [r] = await chrome.scripting.executeScript({ target: { tabId }, func, args, world });
  return r.result;
}

// WhatsApp Web through WPPConnect's wa-js (vendor/, Apache-2.0): it reads WhatsApp's own chat
// list, so a name finds the chat even when it isn't on screen. Injected only into WhatsApp.
const WA_JS = "vendor/wppconnect-wa.js";

async function waTab(tabId) {
  const t = await chrome.tabs.get(tabId);
  if (new URL(t.url || "about:blank").host !== "web.whatsapp.com") throw new Error("that tab isn't WhatsApp Web");
  if (!(await run(tabId, () => !!window.WPP, [], "MAIN"))) {
    await chrome.scripting.executeScript({ target: { tabId }, world: "MAIN", files: [WA_JS] });
  }
}

// The functions below run inside WhatsApp's page (MAIN world): each must stand alone.
async function waChats() {
  const WPP = window.WPP;
  if (!WPP.isFullReady) await new Promise((done) => { WPP.onFullReady(done); setTimeout(done, 8000); });
  if (!WPP.isFullReady) return { error: "WhatsApp Web hasn't finished loading (or isn't logged in)" };
  const mine = [WPP.conn.getMyUserId(), WPP.conn.getMyUserLid()].filter(Boolean).map((w) => w._serialized);
  const out = new Map();
  for (const c of await WPP.chat.list()) {
    const id = c.id._serialized;
    out.set(id, { id, title: c.formattedTitle || c.name || c.contact?.name || c.contact?.pushname || "", chat: true, me: mine.includes(id) });
  }
  for (const c of await WPP.contact.list({ onlyMyContacts: true })) {
    const id = c.id._serialized;
    if (!out.has(id)) out.set(id, { id, title: c.name || c.formattedName || c.pushname || "", chat: false, me: mine.includes(id) });
  }
  if (mine[0] && ![...out.values()].some((c) => c.me)) out.set(mine[0], { id: mine[0], title: "You", chat: false, me: true });
  return { chats: [...out.values()].filter((c) => c.title) };
}

async function waOpen(id) {
  const WPP = window.WPP;
  const target = (await WPP.chat.find(id)).id._serialized; // a contact's chat may have another id
  await WPP.chat.openChatBottom(target);
  const active = () => WPP.chat.getActiveChat()?.id?._serialized || null;
  for (let i = 0; i < 40 && !(active() === target && document.querySelector('#main footer [contenteditable="true"]')); i++) {
    await new Promise((r) => setTimeout(r, 100));
  }
  return { active: active(), opened: active() === target };
}

function waActive() {
  return window.WPP?.chat.getActiveChat()?.id?._serialized || null;
}

async function handle(r) {
  switch (r.op) {
    case "version": return { version: chrome.runtime.getManifest().version };
    case "reload": setTimeout(() => chrome.runtime.reload(), 200); return { ok: true };
    case "tabs": {
      const win = await chrome.windows.getLastFocused().catch(() => null);
      const tabs = (await chrome.tabs.query({})).filter((t) => !offLimits(t));
      return {
        tabs: tabs.map((t) => ({
          id: t.id, index: t.index, window: t.windowId,
          focused_window: !!win && t.windowId === win.id, active: t.active,
          title: t.title || "", url: t.url || "", audible: !!t.audible, ...mediaOf(t.id),
        })),
      };
    }
  }
  await allowed(r.tab);
  switch (r.op) {
    case "close": await chrome.tabs.remove(r.tab); return { ok: true };
    case "focus": await focus(r.tab); return { ok: true };
    case "read": return run(r.tab, readPage);
    case "type":
      await focus(r.tab);
      // WhatsApp: still the chat sir chose (he may have clicked elsewhere while Allow was up).
      if (r.chat && (await run(r.tab, waActive, [], "MAIN")) !== r.chat) throw new Error("that chat is no longer open");
      return run(r.tab, typeInto, [r.text, !!r.send]);
    case "wa_chats": await waTab(r.tab); return run(r.tab, waChats, [], "MAIN");
    case "wa_open": await waTab(r.tab); await focus(r.tab); return run(r.tab, waOpen, [r.chat], "MAIN");
  }
  throw new Error(`unknown op ${r.op}`);
}

function connect() {
  const port = chrome.runtime.connectNative("com.alfred.browser");
  port.onMessage.addListener(async (req) => {
    let res;
    try { res = await handle(req); } catch (e) { res = { error: String(e && e.message || e) }; }
    port.postMessage({ id: req.id, ...res });
  });
  port.onDisconnect.addListener(() => {
    void chrome.runtime.lastError; // host missing or exited: retry quietly
    setTimeout(connect, 5000);
  });
}
chrome.runtime.onStartup.addListener(() => {}); // wake this worker when Brave starts
connect();
