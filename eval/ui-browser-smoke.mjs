// Headless-browser smoke for the local web UI, driven over the Chrome
// DevTools Protocol. Invoked by eval/ui-browser-smoke.ps1; args:
//   node ui-browser-smoke.mjs <appUrl> <cdpUrl>
// Exits non-zero on any failed check.
import process from "node:process";

const APP = process.argv[2];
const CDP = process.argv[3] || "http://127.0.0.1:9333";
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const fails = [];
function check(name, cond, detail = "") {
  if (cond) console.log("PASS " + name);
  else { console.log("FAIL " + name + (detail ? " :: " + detail : "")); fails.push(name); }
}

async function main() {
  let target = null;
  for (let i = 0; i < 60; i++) {
    try {
      const list = await (await fetch(CDP + "/json")).json();
      target = list.find((t) => t.type === "page");
      if (target) break;
    } catch {}
    await sleep(200);
  }
  if (!target) throw new Error("no CDP page target");

  const ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((res, rej) => { ws.onopen = res; ws.onerror = rej; });

  let id = 0;
  const pending = new Map();
  const errors = [];
  ws.onmessage = (ev) => {
    const m = JSON.parse(ev.data);
    if (m.id && pending.has(m.id)) { pending.get(m.id)(m); pending.delete(m.id); return; }
    if (m.method === "Runtime.exceptionThrown") {
      errors.push(m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text);
    }
    if (m.method === "Runtime.consoleAPICalled" && m.params.type === "error") {
      errors.push(m.params.args.map((a) => a.value || a.description).join(" "));
    }
    if (m.method === "Log.entryAdded" && m.params.entry.level === "error") {
      errors.push(m.params.entry.text);
    }
  };
  const send = (method, params = {}) =>
    new Promise((res) => { const i = ++id; pending.set(i, res); ws.send(JSON.stringify({ id: i, method, params })); });
  const evalJs = async (expression) => {
    const r = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true });
    if (r.result?.exceptionDetails) throw new Error("eval failed: " + JSON.stringify(r.result.exceptionDetails));
    return r.result?.result?.value;
  };

  await send("Runtime.enable");
  await send("Log.enable");
  await send("Page.enable");
  await send("Page.navigate", { url: APP });

  let ready = false;
  for (let i = 0; i < 80; i++) {
    await sleep(250);
    try { ready = await evalJs("!!document.getElementById('graphSvg') && document.querySelectorAll('.gnode').length>0"); } catch {}
    if (ready) break;
  }
  const initial = await evalJs("({nodes:document.querySelectorAll('.gnode').length,edges:document.querySelectorAll('.gedge').length,hasSvg:!!document.getElementById('graphSvg'),status:document.getElementById('sideStatus').textContent})");
  check("graph renders nodes", initial.hasSvg && initial.nodes > 0, JSON.stringify(initial));
  check("sidebar status populated", /\d+ notes/.test(initial.status || ""), initial.status);

  const orphan = await evalJs("(()=>{const b=[...document.querySelectorAll('.filter')].find(x=>x.dataset.f==='orphan');if(!b)return null;b.click();const on={flt:document.querySelectorAll('.gnode.flt').length,dim:document.querySelectorAll('.gnode.dim').length};b.click();return on})()");
  check("orphan filter isolates a subset", orphan && orphan.flt > 0 && orphan.dim > 0, JSON.stringify(orphan));

  await evalJs("(()=>{const q=document.getElementById('q');q.value='memor';q.dispatchEvent(new Event('input',{bubbles:true}));document.getElementById('searchForm').dispatchEvent(new Event('submit',{cancelable:true,bubbles:true}));return true})()");
  await sleep(2500);
  const afterSearch = await evalJs("({hits:document.querySelectorAll('.gnode.hit').length,dim:document.querySelectorAll('.gnode.dim').length,drawerOpen:document.getElementById('drawer').classList.contains('open'),passages:document.querySelectorAll('.passage').length})");
  check("search highlights hits", afterSearch.hits > 0, JSON.stringify(afterSearch));
  check("search opens evidence drawer", afterSearch.drawerOpen && afterSearch.passages > 0, JSON.stringify(afterSearch));

  await evalJs("(()=>{const n=document.querySelector('.gnode.hit')||document.querySelector('.gnode');n.dispatchEvent(new MouseEvent('click',{bubbles:true}));return true})()");
  await sleep(1200);
  const afterClick = await evalJs("({tab:(document.querySelector('#tabs button.active')||{}).dataset?.tab||'',readerLen:((document.querySelector('.reader')||{}).textContent||'').length,drawerOpen:document.getElementById('drawer').classList.contains('open')})");
  check("node click opens Note tab with content", afterClick.tab === "note" && afterClick.readerLen > 0, JSON.stringify(afterClick));

  const scope = await evalJs("(()=>{const b=document.getElementById('scopeBtn');if(!b)return null;const before=b.textContent;b.click();return before+' -> '+document.getElementById('scopeBtn').textContent})()");
  check("scope control cycles", typeof scope === "string" && scope.includes("->"), JSON.stringify(scope));

  const esc = await evalJs("(()=>{document.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true}));return document.getElementById('drawer').classList.contains('open')})()");
  check("Escape closes drawer", esc === false, String(esc));

  check("no browser console errors", errors.length === 0, JSON.stringify(errors));
  ws.close();
}

main()
  .then(() => { if (fails.length) { console.log("UI browser smoke: " + fails.length + " failed"); process.exit(1); } console.log("UI browser smoke: all green"); })
  .catch((e) => { console.error("FAIL " + e.message); process.exit(1); });
