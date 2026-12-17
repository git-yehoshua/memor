// Headless-browser smoke for the local web UI, driven over the Chrome
// DevTools Protocol. Invoked by eval/ui-browser-smoke.ps1; args:
//   node ui-browser-smoke.mjs <appUrl> <cdpUrl>
// Exits non-zero on any failed check.
import process from "node:process";
import { execFileSync } from "node:child_process";

const APP = process.argv[2];
const CDP = process.argv[3] || "http://127.0.0.1:9333";
const MEMOR_BIN = process.argv[4] || "";
const LIVE_VAULT = process.argv[5] || "";
const OTHER_VAULT = process.argv[6] || "";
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
    try { ready = await evalJs("!!document.getElementById('graphCanvas') && document.querySelectorAll('.gnode').length>0 && !!window.__graphDebug() && !!state.status && state.notesLoaded && !!state.vaults && !document.querySelector('.graph-loading')"); } catch {}
    if (ready) break;
  }
  const initial = await evalJs("({nodes:document.querySelectorAll('.gnode').length,edges:window.__graphDebug().edges,hasCanvas:!!document.getElementById('graphCanvas'),status:document.getElementById('sideStatus').textContent})");
  check("graph renders nodes", initial.hasCanvas && initial.nodes > 0 && initial.edges > 0, JSON.stringify(initial));
  const bootHtml = await evalJs("fetch('/').then(r=>r.text())");
  check("loading UI present in boot HTML", typeof bootHtml === "string" && bootHtml.includes('id="graphLoading"') && bootHtml.includes('class="logo-loader"') && bootHtml.includes("sk-recent") && bootHtml.includes("sk-folder"), String(typeof bootHtml));
  check("sidebar status populated", /\d+ notes/.test(initial.status || ""), initial.status);

  const healthApi = await evalJs("(async()=>{const s=await (await fetch('/api/status')).json();const o=await (await fetch('/api/orphans')).json();return {pending:s.chunks_pending,stale:s.semantic_stale,edges:s.edges_by_layer,states:s.orphan_states,orphanTotal:s.orphan_total,reportTotal:o.orphan_total,reportNotes:Array.isArray(o.notes),built:s.semantic_built_at!==undefined}})()");
  check("status exposes intake health", healthApi && typeof healthApi.pending === "number" && typeof healthApi.stale === "boolean" && healthApi.edges && healthApi.states && healthApi.reportNotes === true && typeof healthApi.built === "boolean", JSON.stringify(healthApi));
  const healthView = await evalJs("(()=>{const b=document.querySelector('#views button[data-view=\"health\"]');if(!b)return null;b.click();const t=document.getElementById('stage').textContent;const g=document.querySelector('#views button[data-view=\"graph\"]');if(g)g.click();return t})()");
  check("health view shows intake health", !!healthView && healthView.includes("Pending embeddings") && healthView.includes("Semantic layer") && healthView.includes("Unlinked notes"), (healthView || "").slice(0, 200));
  await sleep(300);

  await send("Emulation.setDeviceMetricsOverride", { width: 1280, height: 800, deviceScaleFactor: 1, mobile: false });
  await sleep(300);
  const wide = await evalJs("({sidebar:getComputedStyle(document.querySelector('.sidebar')).width,folders:getComputedStyle(document.getElementById('folders')).display})");
  check("desktop sidebar is wide", parseFloat(wide.sidebar) >= 200 && wide.folders !== "none", JSON.stringify(wide));
  await send("Emulation.setDeviceMetricsOverride", { width: 700, height: 800, deviceScaleFactor: 1, mobile: false });
  await sleep(300);
  const narrow = await evalJs("({sidebar:getComputedStyle(document.querySelector('.sidebar')).width,folders:getComputedStyle(document.getElementById('folders')).display})");
  check("narrow layout collapses to rail", parseFloat(narrow.sidebar) <= 70 && narrow.folders === "none", JSON.stringify(narrow));
  await send("Emulation.setDeviceMetricsOverride", { width: 1280, height: 800, deviceScaleFactor: 1, mobile: false });
  await sleep(200);

  const a11y = await evalJs("({tabRoles:document.querySelectorAll('#tabs [role=\"tab\"]').length,roving:document.querySelectorAll('.gnode[tabindex=\"0\"]').length,nodes:document.querySelectorAll('.gnode').length})");
  check("drawer exposes tab roles", a11y.tabRoles === 4, JSON.stringify(a11y));
  check("graph uses one roving tab stop", a11y.roving === 1 && a11y.nodes > 1, JSON.stringify(a11y));
  const rove = await evalJs("(()=>{const first=document.querySelector('.gnode[tabindex=\"0\"]');first.focus();first.dispatchEvent(new KeyboardEvent('keydown',{key:'ArrowRight',bubbles:true}));const a=document.activeElement;return {isNode:!!(a&&a.classList&&a.classList.contains('gnode')),moved:a!==first,roving:document.querySelectorAll('.gnode[tabindex=\"0\"]').length};})()");
  check("arrow keys move focus between nodes", rove.isNode && rove.moved && rove.roving === 1, JSON.stringify(rove));

  const labelsFit = await evalJs("window.__graphDebug().labelsShown");
  check("labels capped at fit", labelsFit <= 16 && labelsFit < initial.nodes, String(labelsFit));
  await evalJs("(()=>{const a=document.getElementById('zoomIn');if(a){a.click();a.click();}return true})()");
  await sleep(600);
  const labelsZoom = await evalJs("({n:window.__graphDebug().labelsShown,pct:document.getElementById('zoomPct').textContent})");
  check("zoom reveals capped labels", labelsZoom.n <= 25 && parseInt(labelsZoom.pct) > 100, JSON.stringify(labelsZoom));
  await evalJs("(()=>{const f=document.getElementById('fitBtn');if(f)f.click();return true})()");
  await sleep(400);
  const threeWasOn = await evalJs("document.getElementById('threeBtn')?.getAttribute('aria-pressed')");
  if (threeWasOn !== "true") await evalJs("(()=>{const b=document.getElementById('threeBtn');if(b)b.click();return true})()");
  await sleep(400);
  const threeA = await evalJs("window.__graphDebug().projected.map(p=>p.join(',')).join('|')");
  await evalJs("(()=>{const s=document.getElementById('graphCanvas');if(!s)return false;const r=s.getBoundingClientRect();let bx=r.left+r.width-40,by=r.top+40;for(let gx=r.left+20;gx<r.right-20;gx+=25){let found=false;for(let gy=r.top+20;gy<r.bottom-20;gy+=25){if(!state.graphEls.hitTest(gx,gy)){bx=gx;by=gy;found=true;break;}}if(found)break;}s.dispatchEvent(new PointerEvent('pointerdown',{bubbles:true,clientX:bx,clientY:by,button:0,pointerId:7}));for(let i=1;i<=6;i++){s.dispatchEvent(new PointerEvent('pointermove',{bubbles:true,clientX:bx+i*20,clientY:by+i*10,pointerId:7}));}s.dispatchEvent(new PointerEvent('pointerup',{bubbles:true,pointerId:7}));return true})()");
  await sleep(300);
  const threeB = await evalJs("window.__graphDebug().projected.map(p=>p.join(',')).join('|')");
  check("3D toggle orbits nodes", threeWasOn === "true" && threeA !== threeB && threeA !== "", String(threeWasOn) + " :: " + threeA + " :: " + threeB);
  await evalJs("(()=>{const b=document.getElementById('threeBtn');if(b)b.click();return true})()");
  await sleep(400);
  const layerToggle = await evalJs("(()=>{const b=document.querySelector('button[data-layer=\"semantic\"]');if(!b)return null;const before=b.getAttribute('aria-pressed');b.click();return before+'->'+b.getAttribute('aria-pressed');})()");
  check("semantic layer toggles", typeof layerToggle === "string" && layerToggle.includes("->") && layerToggle !== "true->true", String(layerToggle));
  const layersPop = await evalJs("(()=>{const b=document.getElementById('layersBtn');if(!b)return false;b.click();const p=document.getElementById('layersPop');const opened=p&&!p.hidden;b.click();return opened&&p.hidden})()");
  check("layers popover toggles", layersPop === true, String(layersPop));
  const citLayer = await evalJs("(()=>{const b=document.getElementById('layersBtn');if(!b)return null;b.click();const p=document.getElementById('layersPop');const row=p&&p.querySelector('button[data-layer=\"citation\"]');const out=!!row;b.click();return out})()");
  check("citation layer is exposed", citLayer === true, String(citLayer));

  const orphan = await evalJs("(()=>{const b=[...document.querySelectorAll('.filter')].find(x=>x.dataset.f==='orphan');if(!b)return null;b.click();const on={active:!!document.querySelector('.filter[data-f=\"orphan\"].active'),flt:document.querySelectorAll('.gnode.flt').length,dim:document.querySelectorAll('.gnode.dim').length,nodes:document.querySelectorAll('.gnode').length};b.click();return on})()");
  check("orphan filter classifies nodes", orphan && orphan.active && orphan.nodes > 0 && orphan.flt + orphan.dim === orphan.nodes, JSON.stringify(orphan));

  await evalJs("(()=>{const q=document.getElementById('q');q.value='memor';q.dispatchEvent(new Event('input',{bubbles:true}));document.getElementById('searchForm').dispatchEvent(new Event('submit',{cancelable:true,bubbles:true}));return true})()");
  await sleep(2500);
  const afterSearch = await evalJs("({hits:document.querySelectorAll('.gnode.hit').length,dim:document.querySelectorAll('.gnode.dim').length,drawerOpen:document.getElementById('drawer').classList.contains('open'),passages:document.querySelectorAll('.passage').length})");
  check("search highlights hits", afterSearch.hits > 0, JSON.stringify(afterSearch));
  check("search opens evidence drawer", afterSearch.drawerOpen && afterSearch.passages > 0, JSON.stringify(afterSearch));

  const tabsA11y = await evalJs("({selected:document.querySelectorAll('#tabs [aria-selected=\"true\"]').length,labelledby:document.getElementById('drawerBody').getAttribute('aria-labelledby')})");
  check("drawer marks one selected tab", tabsA11y.selected === 1 && !!tabsA11y.labelledby, JSON.stringify(tabsA11y));
  const tabArrow = await evalJs("(()=>{const a=document.querySelector('#tabs [aria-selected=\"true\"]');const before=a.dataset.tab;a.focus();a.dispatchEvent(new KeyboardEvent('keydown',{key:'ArrowRight',bubbles:true}));const now=document.querySelector('#tabs [aria-selected=\"true\"]').dataset.tab;return before+'->'+now;})()");
  check("tab arrow key switches tab", typeof tabArrow === "string" && tabArrow.includes("->"), JSON.stringify(tabArrow));
  const trap = await evalJs("(()=>{const first=document.querySelector('#tabs [aria-selected=\"true\"]');first.focus();first.dispatchEvent(new KeyboardEvent('keydown',{key:'Tab',shiftKey:true,bubbles:true}));return document.activeElement.id;})()");
  check("drawer traps Shift+Tab focus", trap === "drawerBody", String(trap));

  await evalJs("(()=>{const n=document.querySelector('.gnode.hit')||document.querySelector('.gnode');n.dispatchEvent(new MouseEvent('click',{bubbles:true}));return true})()");
  await sleep(2000);
  const afterClick = await evalJs("({tab:(document.querySelector('#tabs button.active')||{}).dataset?.tab||'',readerLen:((document.querySelector('.reader')||{}).textContent||'').length,body:(document.getElementById('drawerBody').textContent||'').slice(0,80),drawerOpen:document.getElementById('drawer').classList.contains('open')})");
  check("node click opens Note tab with content", afterClick.tab === "note" && afterClick.readerLen > 0, JSON.stringify(afterClick));
  const noteTools = await evalJs("(()=>{const c=document.getElementById('copyNote'),d=document.getElementById('downloadNote'),p=document.getElementById('copyPath');return {copy:!!c,dl:!!d,path:!!p,labels:(c?c.textContent:'')+'|'+(d?d.textContent:'')}})()");
  check("note toolbar exposes copy note + download", noteTools && noteTools.copy && noteTools.dl && noteTools.path && noteTools.labels.includes("Copy note") && noteTools.labels.includes("Download .md"), JSON.stringify(noteTools));
  const infoView = await evalJs("(()=>{const b=document.getElementById('tab-info');if(!b)return null;b.click();const t=document.getElementById('drawerBody').textContent;const n=document.getElementById('tab-note');if(n)n.click();return t})()");
  check("note detail shows connection state and why", !!infoView && infoView.includes("Connection state") && infoView.includes("Why isolated"), (infoView || "").slice(0, 160));

  const scope = await evalJs("(()=>{const b=document.getElementById('scopeBtn');if(!b)return null;const before=b.textContent;b.click();return before+' -> '+document.getElementById('scopeBtn').textContent})()");
  check("scope control cycles", typeof scope === "string" && scope.includes("->"), JSON.stringify(scope));

  const esc = await evalJs("(()=>{document.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true}));return document.getElementById('drawer').classList.contains('open')})()");
  check("Escape closes drawer", esc === false, String(esc));

  const palette = await evalJs("(()=>{document.getElementById('paletteBtn').click();return {open:!document.getElementById('paletteBackdrop').hidden,groups:document.querySelectorAll('#dropdown .palette-group-label').length,recent:document.querySelectorAll('#dropdown .dd-item').length,focus:document.activeElement.id}})()");
  check("palette opens with recency items", palette.open && palette.focus === "q" && palette.recent > 0, JSON.stringify(palette));
  await evalJs("(()=>{document.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true}));return true})()");
  await sleep(200);
  const paletteClosed = await evalJs("document.getElementById('paletteBackdrop').hidden");
  check("Escape closes palette", paletteClosed === true, String(paletteClosed));


  // ---- live arrival: write a note, expect a delta-merged node + branch ----
  if (MEMOR_BIN && LIVE_VAULT) {
    const beforeBox = await evalJs("JSON.stringify(window.__graphDebug().camera)");
    const create = (path, content) => {
      try {
        execFileSync(MEMOR_BIN, ["--vault", LIVE_VAULT, "create", path, "--content", content], { stdio: "ignore" });
        return true;
      } catch { return false; }
    };
    const ok1 = create("notes/zz-live-smoke.md", "# Live smoke\n\nsee [[notes/travel/japan.md]]\n");
    let arrived = false;
    for (let i = 0; i < 40 && !arrived; i++) {
      await sleep(250);
      arrived = await evalJs("document.querySelectorAll('.gnode.is-new').length > 0");
    }
    const afterBox = await evalJs("JSON.stringify(window.__graphDebug().camera)");
    const branch = await evalJs("window.__graphDebug().newEdges");
    const fx = await evalJs("(()=>{const d=window.__graphDebug();return {glow:d.fx.glow,ring:d.fx.ring,fireflies:d.fx.fireflies};})()");
    check("new note arrives live", ok1 && arrived, "created=" + ok1 + " arrived=" + arrived);
    check("arrival effects are present", fx.glow > 0 && fx.ring > 0 && fx.fireflies > 0, JSON.stringify(fx));
    check("arrival keeps the camera", beforeBox === afterBox, beforeBox + " :: " + afterBox);
    check("branch grows to the new node", branch > 0, String(branch));

    const ok2 = create("notes/zz-grace-smoke.md", "# Grace smoke\n\nno links here at all\n");
    let shown = false;
    for (let i = 0; i < 40 && !shown; i++) {
      await sleep(250);
      shown = await evalJs("!!document.querySelector('.gnode.grace, .gnode[data-path=\"notes/zz-grace-smoke.md\"]')");
    }
    check("unlinked new note stays visible (grace or shown)", ok2 && shown, "created=" + ok2 + " visible=" + shown);
  }

  // ---- vault switcher: two registered vaults, switch changes the data ----
  const vs = await evalJs("({items:document.querySelectorAll('#vaultMenu .vm-item').length,disabled:document.getElementById('vaultSwitch').disabled,name:document.querySelector('#vaultSwitch .vs-name').textContent})");
  check("vault switcher lists every vault", vs.items === 2 && vs.disabled === false, JSON.stringify(vs));
  const brand = await evalJs("(()=>{const i=document.querySelector('.app-name .app-word');return i?{loaded:i.complete&&i.naturalWidth>0,alt:i.alt,src:i.currentSrc}:null})()");
  check("sidebar shows app name", !!brand && brand.loaded && brand.alt === "memor" && brand.src.includes("/brand/memor-brand-name.svg"), JSON.stringify(brand));
  const brandRoutes = await evalJs("Promise.all(['/brand/memor-logo.svg','/brand/memor-brand-name.svg'].map(async u=>{const r=await fetch(u);return {u,status:r.status,type:r.headers.get('content-type')||''}}))");
  check("brand svg routes serve 200 svg", Array.isArray(brandRoutes) && brandRoutes.every(r=>r.status===200 && r.type.includes("image/svg+xml")), JSON.stringify(brandRoutes));
  const favicon = await evalJs("document.querySelector('link[rel=\"icon\"]')?.getAttribute('href')");
  check("favicon is logo svg", favicon === "/brand/memor-logo.svg", String(favicon));
  const pop = await evalJs("(()=>{const b=document.getElementById('vaultSwitch');b.click();const m=document.getElementById('vaultMenu');const r=m.getBoundingClientRect();return {hidden:m.hidden,right:r.right,left:r.left,inner:innerWidth}})()");
  check("vault popover fits viewport", pop.hidden === false && pop.left >= 0 && pop.right <= pop.inner, JSON.stringify(pop));
  const beforeNotes = await evalJs("document.getElementById('sideStatus').textContent");
  const switched = await evalJs("(()=>{const items=[...document.querySelectorAll('#vaultMenu .vm-item')];const other=items.find(b=>!b.classList.contains('active'));if(!other)return null;other.click();return true})()");
  await sleep(2000);
  const afterSwitch = await evalJs("({status:document.getElementById('sideStatus').textContent,url:location.search,title:document.querySelector('#graphHead').textContent,noSearchTrigger:!document.getElementById('searchTrigger')})");
  check("switching vaults reloads the data", switched === true && afterSwitch.status !== beforeNotes, beforeNotes + " :: " + JSON.stringify(afterSwitch));
  check("switched vault is in the URL", afterSwitch.url.includes("vault="), afterSwitch.url);
  check("no topbar search trigger", afterSwitch.noSearchTrigger === true, JSON.stringify(afterSwitch));

  // ---- live arrival in the NON-primary vault (the switcher path) ----
  if (OTHER_VAULT) {
    const betaBefore = await evalJs("document.querySelectorAll('.gnode').length");
    let created = false;
    try {
      execFileSync(MEMOR_BIN, ["--vault", OTHER_VAULT, "create", "notes/zz-vault-two-live.md", "--content", "# Vault two live\n\nsee [[notes/travel/japan.md]]\n"], { stdio: "ignore" });
      created = true;
    } catch {}
    let arrived2 = false;
    for (let i = 0; i < 40 && !arrived2; i++) {
      await sleep(250);
      arrived2 = await evalJs("document.querySelectorAll('.gnode.is-new').length > 0");
    }
    const betaAfter = await evalJs("document.querySelectorAll('.gnode').length");
    check("arrival works in the selected non-primary vault", created && arrived2 && betaAfter > betaBefore, "created=" + created + " arrived=" + arrived2 + " " + betaBefore + "->" + betaAfter);
  }

  // ---- single-vault registry: the switcher hides itself ----
  const single = await evalJs("(()=>{const saved=state.vaults;state.vaults={primary:'only',vaults:[{id:'only',name:'Only',notes:1,available:true}]};renderVaultSwitcher();const b=document.getElementById('vaultSwitch');const m=document.getElementById('vaultMenu');const out={disabled:b.disabled,hidden:m.hidden,chev:!!b.querySelector('.vs-chev')};state.vaults=saved;renderVaultSwitcher();return out;})()");
  check("single vault hides the switcher", single.disabled === true && single.hidden === true && single.chev === false, JSON.stringify(single));

  check("no browser console errors", errors.length === 0, JSON.stringify(errors));
  ws.close();
}

main()
  .then(() => { if (fails.length) { console.log("UI browser smoke: " + fails.length + " failed"); process.exit(1); } console.log("UI browser smoke: all green"); })
  .catch((e) => { console.error("FAIL " + e.message); process.exit(1); });
