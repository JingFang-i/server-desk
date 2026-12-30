// 在 apps/desktop 中运行，需 Playwright 1.45+ 和 Chromium。
// NODE_PATH="$(npm root -g)" node scripts/check_desktop_ui.mjs
// Vite 产物仅保留在内存。浏览器的全部请求由本脚本处理，不访问桌面应用或网络。
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { extname } from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "vite";

const { chromium } = createRequire(import.meta.url)("playwright");
const origin = "https://desktop.invalid";

async function serveInMemory(context) {
  const bundle = await build({
    root: fileURLToPath(new URL("../", import.meta.url)),
    logLevel: "error",
    build: { write: false, copyPublicDir: false },
  });
  const files = new Map(bundle.output.map(file => [file.fileName, file]));
  const types = {
    ".html": "text/html", ".js": "text/javascript", ".css": "text/css",
    ".svg": "image/svg+xml", ".png": "image/png", ".woff2": "font/woff2",
    ".mp3": "audio/mpeg", ".wav": "audio/wav",
  };
  await context.route("**/*", route => {
    const url = new URL(route.request().url());
    const file = files.get(decodeURIComponent(url.pathname.slice(1)) || "index.html");
    if (url.origin !== origin || !file) return route.abort();
    return route.fulfill({
      contentType: types[extname(file.fileName)] || "application/octet-stream",
      body: file.type === "chunk" ? file.code : Buffer.from(file.source),
    });
  });
}

// 只模拟原生接口。两个窗口各自挂载生产组件，任务起止和锁定消息由前端实际发送。
function installTauri({ label, mode = "classic", deferNear = false, chime = null, legacyChime, platform }) {
  if (platform) Object.defineProperty(navigator, "platform", { value: platform });
  if (legacyChime) localStorage.setItem("serverdesk.alertChime.v2", legacyChime);
  const servers = ["A", "B"].map(id => ({
    id, name: "测试节点 " + id, host: id.toLowerCase() + ".invalid", port: 22, username: "demo",
    auth: { type: "password", password: "" }, tags: [], allowAi: false,
    createdAt: new Date().toISOString(), updatedAt: new Date().toISOString(),
  }));
  const handlers = new Map(), listeners = new Map(), requests = new Map();
  let next = 0, unlocked = true, approvals = [];
  const alerts = {
    failure: "off", disconnect: "off", quiet: { enabled: false, start: "22:00", end: "08:00" },
    custom: { approval: false, failure: false, disconnect: false },
  };
  let review = {
    enabled: true, baseUrl: "https://review.invalid", model: "测试模型", protocol: "anthropic",
    systemPrompt: "", defaultSystemPrompt: "", promptVersion: "v5", timeoutMs: 4000, maxTokens: 120,
    retryTruncated: true, serviceFailures: 0, breakerRemainingSecs: 0, failurePolicy: "escalate",
    denyMode: "escalate", sendServerContext: false, hasKey: true, keyUnreadable: false,
  };
  function reviewInfo() {
    const masked = window.fixture.keyUnreadable
      ? { keyUnreadable: true, baseUrl: "", model: "", systemPrompt: "", promptVersion: "" } : {};
    return { ...review, ...window.fixture.health, ...masked };
  }
  // 从经典模式开始，保留原来的空闲收起与回执验证。
  let preferences = { mode, opacity: 100, alwaysOnTop: true, autoCompact: true };
  let enabled = true, panelOpen = false;
  function receive(event, payload) {
    if (event === "vault-locked") unlocked = false;
    if (event === "vault-unlocked") unlocked = true;
    if (event === "float-enabled") {
      enabled = payload;
      if (!enabled) window.fixture.status = null;
    }
    if (event === "float-preferences") preferences = payload;
    if (event === "float-panel") panelOpen = payload;
    for (const [id, args] of listeners) {
      if (args.event === event) handlers.get(args.handler)?.({ id, event, payload });
    }
  }
  async function broadcast(event, payload) {
    receive(event, payload);
    await window.toFloat(event, payload);
  }
  function auditRows(scope) {
    return (window.fixture.audit ?? []).filter(row =>
      (!scope.changesOnly || row.action === "sftp_write")
      && (!scope.requestId || row.requestId === scope.requestId)
      && (!scope.serverId || row.serverId === scope.serverId)
      && ["source", "session", "action"].every(k => !scope[k] || scope[k] === "all" || row[k] === scope[k]));
  }
  window.fixture = {
    receive, requests, delivered: [], resizing: [], status: null, rejectPet: false,
    decisions: [], grants: [], layouts: [], layoutFailures: {}, detailReads: 0, passwordAttempts: 0, clearAttempts: [],
    queue(list) {
      approvals = list.map((item, i) => ({
        revision: 0, serverName: "测试节点 " + i, command: "测试请求 " + i,
        expiresAt: new Date(Date.now() + 70000 + i * 10000).toISOString(), ...item,
      }));
      receive("approvals-updated");
    },
    alerts, interrupted: false, deferSummary: false,
    chimeCalls: [], petSounds: [], rejectChimeSave: false, rejectPreview: false,
    expandFailures: 0, rejectCompact: false, statusAttempts: 0, rejectNextStatus: false, deferVault: false,
    approval(show, extra = {}) {
      approvals = show ? [{ id: "pending", revision: 0, serverName: "测试节点", command: "测试请求",
        expiresAt: new Date(Date.now() + 90000).toISOString(), ...extra }] : [];
      receive("approvals-updated");
    },
  };
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
  window.__TAURI_INTERNALS__ = {
    metadata: { currentWindow: { label }, currentWebview: { label } },
    transformCallback(fn) { handlers.set(++next, fn); return next; },
    unregisterCallback(id) { handlers.delete(id); },
    async invoke(command, args = {}) {
      switch (command) {
        case "plugin:event|listen": listeners.set(++next, args); return next;
        case "plugin:event|unlisten": listeners.delete(args.eventId); return;
        case "plugin:event|emit_to":
          if (args.target.label === "activity-float") {
            await window.toFloat(args.event, args.payload);
            if (args.payload?.phase === "done") window.fixture.delivered.push(args.payload.id);
          }
          return;
        case "vault_status":
          if (window.fixture.deferVault) {
            window.fixture.deferVault = false;
            return new Promise((resolve, reject) => {
              window.fixture.finishVault = value => {
                delete window.fixture.finishVault;
                if (value === null) reject(new Error("保险库查询失败"));
                else resolve({ unlocked: value });
              };
            });
          }
          return { initialized: true, unlocked, autoLockMinutes: 15, keychainAutoUnlock: false };
        case "vault_lock": receive("vault-locked"); return;
        case "vault_unlock": unlocked = true; return;
        case "vault_change_password":
          window.fixture.passwordAttempts++;
          if (args.currentPassword !== "示例旧口令123") throw "当前主密码不正确";
          if (args.newPassword !== "示例新口令456") throw "无效输入";
          return;
        case "list_servers": return { servers: structuredClone(servers), errors: [] };
        case "health_overview":
          if (window.fixture.rejectOverview) throw new Error("模拟读取失败");
          return structuredClone(window.fixture.overview);
        case "health_check":
        case "health_set_watch":
        case "health_diagnose":
          return window.fixture.inspect(command, args);
        case "ssh_status": return servers
          .filter(s => !window.fixture.disconnected?.includes(s.id))
          .map(s => ({
            serverId: s.id, status: s.id === "A" && window.fixture.interrupted ? "interrupted" : "connected",
          }));
        case "ssh_disconnect":
          window.fixture.disconnected = [...(window.fixture.disconnected ?? []), args.serverId];
          return null;
        case "ssh_connect":
          window.fixture.disconnected = (window.fixture.disconnected ?? []).filter(id => id !== args.serverId);
          return null;
        case "ssh_exec":
          return new Promise(resolve => requests.set(args.serverId, { id: args.taskId, resolve }));
        case "audit_failures": return 0;
        case "audit_sessions": return [];
        case "history_preview": {
          const rows = auditRows(args.scope);
          return { throughId: Math.max(0, ...rows.map(r => r.id)), count: rows.length,
            changes: rows.filter(r => r.action === "sftp_write").length, selectionHash: "模拟预览摘要" };
        }
        case "clear_history": {
          window.fixture.clearAttempts.push(args);
          if (window.fixture.clearFailed) throw new Error("预览已过期");
          const rows = window.fixture.audit;
          const matched = new Set(auditRows(args.scope));
          const keep = rows.filter(r => r.id > args.expected.throughId || !matched.has(r));
          window.fixture.audit = keep;
          return rows.length - keep.length;
        }
        case "file_backups_list": return window.fixture.files ?? [];
        case "audit_page": {
          const entries = auditRows(args);
          return { entries, total: entries.length, page: 1, pageSize: args.pageSize };
        }
        case "approval_notification_permission": return "granted";
        case "get_alert_preferences": return structuredClone(alerts);
        case "set_quiet_hours": alerts.quiet = structuredClone(args.quiet); return;
        case "set_routine_chime": alerts[args.kind] = args.chime; return;
        case "play_routine_sound":
          window.fixture.chimeCalls.push(["试听", args.kind, alerts[args.kind]]);
          return;
        case "import_alert_chime":
          window.fixture.importedBytes = atob(args.pcm).length;
          alerts.custom[args.kind] = true;
          if (args.kind === "approval") chime = "custom";
          else alerts[args.kind] = "custom";
          return;
        case "remove_alert_chime":
          alerts.custom[args.kind] = false;
          if (args.kind === "approval" && chime === "custom") chime = "bell";
          else if (alerts[args.kind] === "custom") alerts[args.kind] = "off";
          return;
        case "get_alert_chime":
          window.fixture.chimeCalls.push(["读取", chime]);
          return chime;
        case "set_alert_chime":
          if (window.fixture.rejectChimeSave) throw new Error("无法保存");
          chime = args.chime;
          window.fixture.chimeCalls.push(["保存", chime]);
          return;
        case "play_pelican_sound":
          window.fixture.petSounds.push(args.sound);
          if (window.fixture.rejectPetSound) throw new Error("没有可用的音频设备");
          return;
        case "play_alert_sound":
          window.fixture.chimeCalls.push(["试听", chime]);
          if (typeof window.fixture.rejectPreview === "string") throw window.fixture.rejectPreview;
          if (window.fixture.rejectPreview) throw new Error("无法播放");
          return;
        case "approval_notification_test":
          window.fixture.chimeCalls.push(["测试", chime]);
          return "测试通知已受理";
        case "approvals_pending": {
          if (window.fixture.approvalReadFailed) throw new Error("模拟审批队列读取失败");
          const rows = label === "main" && unlocked && !window.fixture.onlyApprovalTimes
            ? approvals : approvals.map(({ id, expiresAt }) => ({ id, expiresAt }));
          if (window.fixture.deferApprovals) {
            window.fixture.deferApprovals = false;
            await new Promise(resolve => { window.fixture.finishApprovals = resolve; });
          }
          return structuredClone(rows);
        }
        case "pelican_approvals": {
          window.fixture.detailReads++;
          const rows = structuredClone(approvals);
          if (window.fixture.deferSummary) {
            window.fixture.deferSummary = false;
            return new Promise(resolve => { window.fixture.finishSummary = () => resolve(rows); });
          }
          return rows;
        }
        case "command_grants": return structuredClone(window.fixture.grants);
        case "revoke_command_grant":
          if (!window.fixture.grants.some(g => g.id === args.id)) throw "授权记录已变化，请刷新列表后重新核对";
          window.fixture.grants = window.fixture.grants.filter(g => g.id !== args.id);
          receive("command-grants-updated");
          return;
        case "approval_decide":
        case "pelican_decide": {
          const item = approvals.find(it => it.id === args.id);
          if (!unlocked || !item || Date.parse(item.expiresAt) <= Date.now()) throw new Error("请求已过期");
          if (item.revision !== args.revision) throw "审批内容已更新，请重新核对";
          if (args.alwaysAllow) {
            if (!args.approve || !item.rememberCount || item.preview?.truncated) throw "不支持长期授权";
            window.fixture.grants.push({ id: "grant-" + item.id, serverName: item.serverName,
              serverGroup: "测试分组", serverAddress: "ops@demo.invalid:22",
              command: item.command, createdAt: new Date().toISOString() });
          }
          window.fixture.decisions.push(args);
          approvals = approvals.filter(it => it !== item);
          receive("approvals-updated");
          return;
        }
        case "float_layout":
          window.fixture.layouts.push(args.layout);
          if (window.fixture.layoutFailures[args.layout] > 0) {
            const pet = document.querySelector(".is-pet > .desktop-pet");
            if (args.layout === "notice" && pet) window.fixture.noticeVisibility = getComputedStyle(pet).visibility;
            window.fixture.layoutFailures[args.layout]--;
            throw new Error("暂时无法确定显示器");
          }
          return window.resizeFloat?.(args);
        case "show_main_window": return window.toMain(args.page);
        case "plugin:window|is_focused": return document.hasFocus();
        case "guard_info": return { deny: [], approval: [], whitelist: [], strictGroups: [] };
        case "ai_review_info":
          if (window.fixture.reviewInfoFailed) throw new Error("模拟审查状态读取失败");
          return reviewInfo();
        case "ai_review_recent":
          if (window.fixture.reviewReadFailed) throw new Error("模拟审查记录读取失败");
          return window.fixture.reviews?.slice(0, args.limit) ?? [];
        case "ai_review_by_request":
          return (window.fixture.reviewsByRequest?.[args.requestId]) ?? [];
        case "ai_review_test":
          window.fixture.testConfig = args.config;
          if (window.fixture.deferReviewTest) {
            window.fixture.deferReviewTest = false;
            await new Promise(resolve => { window.fixture.finishReviewTest = resolve; });
          }
          return window.fixture.testReview;
        case "ai_review_save":
          window.fixture.lowRiskChange = [args.config.lowRiskManualApproval, args.lowRiskAcknowledged];
          window.fixture.dangerOnlyChange = [args.config.approvalThreshold, args.dangerOnlyAcknowledged];
          if (window.fixture.rejectReviewSave) throw new Error("模拟审批设置保存失败");
          window.fixture.savedReview = args.config;
          window.fixture.keyChange = [args.savedAction, args.clearKey, !!args.apiKey];
          if (window.fixture.deferReviewSave) {
            window.fixture.deferReviewSave = false;
            await new Promise(resolve => { window.fixture.finishReviewSave = resolve; });
          }
          if (args.savedAction === "disable") review.enabled = false;
          else if (args.savedAction === "clearUnreadable") {
            window.fixture.keyUnreadable = false;
            review.hasKey = false;
          } else {
            review = { ...review, ...args.config, hasKey: !args.clearKey && (!!args.apiKey || review.hasKey) };
          }
          return reviewInfo();
        case "get_float_enabled": return enabled;
        case "get_float_preferences": return preferences;
        case "set_float_enabled": return broadcast("float-enabled", args.enabled);
        case "set_float_preferences":
          if (args.mode === "pet" && window.fixture.rejectPet) throw new Error("调整鼠标穿透失败");
          if (args.mode && args.mode !== preferences.mode) await window.toFloat("float-panel", false);
          await broadcast("float-preferences", { ...preferences, ...args });
          return preferences;
        case "set_pelican_status":
          window.fixture.statusAttempts++;
          if (window.fixture.rejectNextStatus) {
            window.fixture.rejectNextStatus = false;
            throw new Error("状态上报失败");
          }
          window.fixture.status = args;
          return;
        case "float_panel_open": return panelOpen;
        case "float_pet_near":
          if (deferNear) return new Promise(resolve => { window.fixture.finishNear = resolve; });
          return false;
        case "toggle_float_panel": return window.toFloat("float-panel", true);
        case "dismiss_float_panel": return receive("float-panel", false);
        case "float_parking":
          window.fixture.resizing.push(args.mode);
          if (args.mode === "compact" && window.fixture.rejectCompact) throw new Error("窗口缩小失败");
          if (args.mode === "expand" && window.fixture.expandFailures > 0) {
            window.fixture.expandFailures--;
            throw new Error("无法确定显示器");
          }
          return args.mode === "compact";
        default: return null;
      }
    },
  };
}

async function checkStatus(pelican, mood, count) {
  await pelican.waitForFunction(([mood, count]) =>
    window.fixture.status?.mood === mood && window.fixture.status.count === count, [mood, count]);
  assert.deepEqual(await pelican.evaluate(() => window.fixture.status), { mood, count },
    "托盘上报仅可包含状态和数量");
}

// 用实际窗口尺寸验证整辆车，避免 SVG 仍挂载但轮胎被窄视口裁掉。
async function checkBicycle(page, riding = false) {
  const bike = page.locator(".ride");
  await bike.waitFor();
  assert.equal(await bike.locator(".coast").count(), riding ? 1 : 0, "停车时应收起港口");
  assert.equal(await bike.locator(".parked-leg").count(), riding ? 0 : 1, "停车时应单脚撑地");
  const tires = await bike.locator(".wheel circle:first-child").evaluateAll(circles => circles.map(circle => {
    const box = circle.getBoundingClientRect();
    const { a, b } = circle.getScreenCTM();
    const border = Math.hypot(a, b) * Number(circle.getAttribute("stroke-width")) / 2;
    return box.width > 0 && box.left >= border && box.top >= border
      && box.right + border <= innerWidth && box.bottom + border <= innerHeight;
  }));
  assert.deepEqual(tires, [true, true], "两个车轮必须完整显示");
  const spinning = await bike.locator(".wheel, .crank, .pedal").evaluateAll(parts =>
    parts.filter(part => getComputedStyle(part).animationName !== "none").length);
  assert.equal(spinning, 0, "开启减少动态效果后，车轮和脚踏应静止");
  if (riding) {
    await page.emulateMedia({ reducedMotion: "no-preference" });
    await page.waitForFunction(() => [...document.querySelectorAll(".wheel, .crank, .pedal")]
      .filter(part => getComputedStyle(part).animationName !== "none").length === 5);
    await page.emulateMedia({ reducedMotion: "reduce" });
  }
}

async function checkLinuxPetAudio(context) {
  const pet = await context.newPage();
  await pet.setViewportSize({ width: 132, height: 112 });
  await pet.addInitScript(installTauri, { label: "activity-float", platform: "Linux x86_64" });
  await pet.goto(origin);
  await pet.locator(".bell-hit").waitFor();
  assert.equal(await pet.locator("audio").count(), 0, "Linux 首次绘制不能加载 WebKit 音频");
  assert.deepEqual(await pet.evaluate(() => window.fixture.petSounds), []);
  await pet.evaluate(() => { window.fixture.rejectPetSound = true; });
  await pet.locator(".bell-hit").click();
  await pet.evaluate(() => { window.fixture.rejectPetSound = false; });
  await pet.locator(".pelican-call").click();
  await pet.locator(".bell-hit").click();
  assert.deepEqual(await pet.evaluate(() => window.fixture.petSounds), ["bell", "call", "bell"]);
  assert.deepEqual(await pet.evaluate(() => window.fixture.chimeCalls), [], "车铃不能读取或改动审批音效");
  await checkBicycle(pet);
  await pet.close();
  console.log("通过 · Linux 鹈鹕不预加载媒体，播放失败后仍可互动且保留完整自行车");
}

async function checkCompact(pelican) {
  async function idle() {
    await pelican.mouse.move(300, 300);
    // Chromium 无头窗口覆盖整个视口，移出边界时不保证投递 mouseleave。
    await pelican.locator(".float-root").dispatchEvent("mouseleave");
    await pelican.clock.fastForward(31000);
    await pelican.locator(".is-compact .parking-tab").waitFor();
  }
  await pelican.setViewportSize({ width: 132, height: 112 });
  await checkBicycle(pelican);
  for (const part of ["bell", "cargo"]) {
    const hit = await pelican.locator(`.${part}-drawing`).evaluate(el => {
      const box = el.getBoundingClientRect();
      return document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2)?.className;
    });
    assert.equal(hit, part + "-hit", "车铃和货架的热区应跟随实物");
  }
  await idle();
  await pelican.setViewportSize({ width: 48, height: 52 });
  await checkBicycle(pelican);
  console.log("通过 · 经典窗待机可点车铃和货架，收起到屏幕边缘也保留完整自行车");
  await pelican.locator(".parking-tab").hover();
  await pelican.locator(".rider").waitFor();
  await pelican.setViewportSize({ width: 216, height: 156 });
  await idle();
  await pelican.evaluate(() => window.fixture.approval(true));
  await pelican.getByRole("button", { name: /1 条待审批/ }).first().waitFor();
  await pelican.locator(".is-answering .ask").waitFor();
  assert.deepEqual(await pelican.evaluate(() => window.fixture.resizing),
    ["compact", "expand", "compact", "expand"]);
  await pelican.evaluate(() => window.fixture.approval(false));
  await pelican.locator(".is-answering").waitFor({ state: "detached" });
  console.log("通过 · 空闲收起，鼠标移入和审批到达均可展开");

  await idle();
  await pelican.evaluate(() => {
    window.fixture.expandFailures = 3;
    window.fixture.approval(true);
  });
  await pelican.waitForFunction(() => window.fixture.resizing.length >= 6);
  assert.equal(await pelican.evaluate(() => window.fixture.resizing.length), 6, "窗口展开失败后不应循环重试");
  await pelican.evaluate(() => { window.fixture.expandFailures = 0; });
  await pelican.locator(".parking-tab").hover();
  await pelican.locator(".ask").waitFor();
  await pelican.evaluate(() => window.fixture.approval(false));
  await checkStatus(pelican, "connected", 2);
  console.log("通过 · 展开失败不会循环请求，鼠标再次移入可恢复");

  await pelican.mouse.move(300, 300);
  await pelican.locator(".float-root").dispatchEvent("mouseleave");
  const before = await pelican.evaluate(() => {
    window.fixture.rejectCompact = true;
    return window.fixture.resizing.length;
  });
  await pelican.clock.fastForward(31000);
  await pelican.clock.runFor(3000);
  assert.deepEqual(await pelican.evaluate(index => window.fixture.resizing.slice(index), before),
    ["compact"], "空闲收起失败后不应每秒重复请求");
  await pelican.evaluate(() => { window.fixture.rejectCompact = false; });
  await pelican.locator(".rider").waitFor();
  console.log("通过 · 收起失败保留完整窗口，等待下次空闲再尝试");
}

async function checkReceipts(main, pelican) {
  const nav = name => main.locator("nav").getByRole("button", { name, exact: true }).click();
  const command = main.getByLabel("命令", { exact: true });
  async function start(id) {
    const name = "测试节点 " + id;
    const node = main.locator(".tree-identity").filter({ hasText: name });
    const title = main.locator(".detail-name").filter({ hasText: name });
    await node.waitFor();
    if (!await title.isVisible()) await node.click();
    await title.waitFor();
    await main.getByRole("button", { name: "执行命令", exact: true }).click();
    await main.locator(".target-line").filter({ hasText: name }).waitFor();
    await command.press("Enter");
    await main.waitForFunction(id => window.fixture.requests.has(id), id);
  }
  async function close() {
    await main.keyboard.press("Escape");
    await command.waitFor({ state: "detached" });
  }
  async function finish(server, status) {
    const taskId = await main.evaluate(({ server, status }) => {
      const { id, resolve } = window.fixture.requests.get(server);
      window.fixture.requests.delete(server);
      resolve({ status, stdout: "模拟输出-" + server, stderr: "", timedOut: false, truncated: false });
      return id;
    }, { server, status });
    // 等到主窗口的真实回执已转发，避免用固定等待或在回执到达前误判。
    await main.waitForFunction(id => window.fixture.delivered.includes(id), taskId);
  }

  await start("A");
  await checkStatus(pelican, "terminal", 1);
  await close();
  await start("B");
  await checkStatus(pelican, "terminal", 2);
  await finish("A", "success");
  assert.equal(await main.locator(".execout").count(), 0, "A 的输出串入了 B");
  assert(await command.isDisabled(), "A 的回执提前解除了 B 的执行状态");
  await finish("B", "unknown");
  await main.locator(".execout").getByText("远端结果未知").waitFor();
  assert.match(await main.locator(".execout").innerText(), /模拟输出-B/);
  await pelican.locator(".status-title").filter({ hasText: "远端结果未知" }).waitFor();
  await checkStatus(pelican, "failure", 1);
  await pelican.locator(".status-detail .server").filter({ hasText: "测试节点 B" }).waitFor();
  await close();
  await nav("任务中心");
  const tasks = main.locator(".tasks-page .task");
  await tasks.filter({ hasText: "测试节点 B" }).getByText("远端结果未知").waitFor();
  await tasks.filter({ hasText: "测试节点 A" }).getByText("已完成").waitFor();
  assert.equal(await tasks.count(), 2);
  await pelican.locator(".alert-dismiss").click();
  await pelican.locator(".alert-dismiss").waitFor({ state: "detached" });
  await checkStatus(pelican, "connected", 2);
  console.log("通过 · A 的延迟回执不影响 B，未知结果同步到任务中心和鹈鹕，点击红叹号可消除");

  await nav("服务器");
  await start("A");
  await close();
  await pelican.locator(".is-running .server").filter({ hasText: "测试节点 A" }).waitFor();
  await main.locator(".nav-lock").click();
  await pelican.getByText("保险库已锁定").waitFor();
  await checkStatus(pelican, "locked", 0);
  await main.getByLabel("主密码", { exact: true }).fill("fixture-only");
  await main.getByRole("button", { name: "解锁保险库" }).click();
  await pelican.locator(".status-title").filter({ hasText: "2 台已连接" }).waitFor();
  await checkStatus(pelican, "connected", 2);
  await finish("A", "unknown");
  await nav("任务中心");
  await main.getByText("暂无新任务").waitFor();
  assert.equal(await tasks.count(), 0);
  await pelican.locator(".rider").hover();
  await pelican.getByRole("button", { name: "近期活动" }).click();
  await pelican.getByText("暂无活动").waitFor();
  assert.equal(await pelican.locator(".history-list details").count(), 0);
  console.log("通过 · 重新解锁后，旧任务的迟到回执未重现");
}

async function checkModes(main, pelican) {
  await main.locator("nav").getByRole("button", { name: "设置", exact: true }).click();
  const settings = main.locator("#sec-float");
  const button = name => settings.getByRole("button", { name });
  const toggle = settings.getByRole("switch", { name: "启用鹈鹕显示" });
  const launcher = main.getByRole("button", { name: "唤出鹈鹕" });
  const details = button("查看鹈鹕动态");
  const desktopPet = pelican.locator(".desktop-pet");
  const panel = pelican.locator(".is-panel .rider");

  await settings.locator('[aria-pressed="true"]').filter({ hasText: "经典悬浮窗" }).waitFor();
  await button("系统托盘").click();
  await pelican.locator('[data-mode="tray"]').waitFor();
  assert.equal(await settings.getByRole("slider").count(), 0);
  await pelican.evaluate(() => window.fixture.approval(true));
  await checkStatus(pelican, "approval", 1);
  assert.equal(await pelican.locator(".rider, .history, .desktop-pet").count(), 0, "审批不应展开托盘面板");
  await details.click();
  await pelican.bringToFront();
  const queue = pelican.locator(".is-panel .pelican-approvals");
  await queue.waitFor();
  await pelican.evaluate(() => window.fixture.receive("tauri://focus"));
  await queue.locator(".approval-command").filter({ hasText: "测试请求" }).waitFor();
  await pelican.clock.fastForward(72000);
  await checkStatus(pelican, "urgent", 1);
  await queue.locator(".urgent time").waitFor();
  await pelican.keyboard.press("Escape");
  await queue.waitFor({ state: "detached" });
  await pelican.evaluate(() => window.fixture.approval(false));
  await checkStatus(pelican, "connected", 2);
  console.log("通过 · 收起时仍上报审批，设置页可展开，临期提示和 Esc 收起生效");

  await main.evaluate(() => { window.fixture.rejectPet = true; });
  await button("透明桌宠").click();
  await main.getByText(/无法启用透明桌宠/).waitFor();
  assert.equal(await button("系统托盘").getAttribute("aria-pressed"), "true");
  assert.equal(await desktopPet.count(), 0);
  await main.evaluate(() => { window.fixture.rejectPet = false; });
  await button("透明桌宠").click();
  await desktopPet.waitFor();
  await settings.getByRole("slider").press("Home");
  await pelican.waitForFunction(() => document.querySelector(".float-root").style.getPropertyValue("--opacity") === "0.2");
  await pelican.evaluate(() => window.fixture.receive("float-pet-near", true));
  await pelican.waitForFunction(() => getComputedStyle(document.querySelector(".desktop-pet")).opacity === "0");
  await pelican.evaluate(() => window.fixture.receive("float-pet-near", false));
  await pelican.waitForFunction(() => getComputedStyle(document.querySelector(".desktop-pet")).opacity === "1");
  await launcher.click();
  await panel.waitFor();
  await pelican.getByRole("button", { name: "收起面板" }).click();
  await desktopPet.waitFor();
  console.log("通过 · 切换失败保留托盘，桌宠响应透明度与鼠标靠近事件，工作区可唤出完整面板");

  await toggle.click();
  await launcher.waitFor({ state: "detached" });
  await desktopPet.waitFor({ state: "detached" });
  await button("经典悬浮窗").click();
  await pelican.locator('[data-mode="classic"]').waitFor();
  assert(await details.isDisabled());
  assert.equal(await pelican.locator(".rider").count(), 0);
  await toggle.click();
  await pelican.locator(".rider").waitFor();
  await launcher.waitFor();
  assert.equal(await settings.getByRole("slider").inputValue(), "20");
  await button("恢复默认显示").click();
  await pelican.waitForFunction(() => document.querySelector(".float-root").style.getPropertyValue("--opacity") === "1");
  console.log("通过 · 关闭时可切换显示模式，重新启用后保留偏好并可恢复默认显示");
}

async function checkChimes(main, pelican) {
  const calls = () => main.evaluate(() => window.fixture.chimeCalls);
  const area = main.locator("#sec-alerts");
  const row = kind => area.locator(`[data-alert-kind="${kind}"]`);
  const select = row("approval").locator(".n-select");
  const pick = async (label, kind = "approval") => {
    // 不同选择框的退出动画可能重叠，等上一组菜单完全收起。
    await main.locator(".n-base-select-option:visible").first().waitFor({ state: "hidden" });
    await row(kind).locator(".n-select").click();
    await main.locator(".n-base-select-option:visible").filter({ hasText: label }).click();
  };
  await select.getByText("街机金币").waitFor();
  assert.deepEqual(await calls(), [["读取", null], ["保存", "coin"]]);
  assert.deepEqual(await pelican.evaluate(() => window.fixture.chimeCalls), []);
  await pick("科幻通讯");
  await select.getByText("科幻通讯").waitFor();
  await row("approval").getByRole("button", { name: "试听", exact: true }).click();
  await area.getByRole("button", { name: "发送测试通知" }).click();
  await area.getByText("测试通知已受理").waitFor();
  assert.deepEqual((await calls()).slice(2),
    [["保存", "scifi"], ["试听", "scifi"], ["试听", "scifi"], ["测试", "scifi"]]);
  console.log("通过 · 只由主窗口迁移旧音色，切换、试听和测试通知共用所选音色");

  await main.evaluate(() => { window.fixture.rejectChimeSave = true; });
  await pick("水下气泡");
  await main.getByText(/审批提示音未保存/).waitFor();
  await select.getByText("科幻通讯").waitFor();
  await main.evaluate(() => {
    window.fixture.rejectChimeSave = false;
    window.fixture.rejectPreview = true;
  });
  await pick("胜利号角");
  await main.getByText(/提示音已保存，但试听失败/).waitFor();
  await select.getByText("胜利号角").waitFor();
  assert.deepEqual((await calls()).slice(6), [["保存", "tada"], ["试听", "tada"]]);
  console.log("通过 · 保存失败保留旧选项，试听失败不改回原音色");

  await main.evaluate(() => {
    window.fixture.rejectPreview = "提示音缺少播放组件，请安装 libpulse0、paplay、pw-play 或 aplay";
  });
  await pick("街机金币");
  await main.getByText(/提示音已保存，但缺少播放组件，请安装 libpulse0/).waitFor();
  await select.getByText("街机金币").waitFor();
  console.log("通过 · Linux 缺少播放组件时展示处理建议，已保存的提示音不回退");

  await main.evaluate(() => { window.fixture.rejectPreview = false; });
  await pick("经典叮咚", "failure");
  await pick("水下气泡", "disconnect");
  assert.deepEqual((await calls()).slice(-2), [["试听", "failure", "dingdong"], ["试听", "disconnect", "bubble"]]);
  await area.getByRole("switch", { name: "启用免打扰" }).click();
  await area.getByLabel("免打扰开始时间").fill("23:30");
  await area.getByLabel("免打扰结束时间").fill("07:15");
  await area.getByText(/跨天生效/).waitFor();
  assert.deepEqual(await main.evaluate(() => window.fixture.alerts.quiet),
    { enabled: true, start: "23:30", end: "07:15" });
  await row("approval").locator("input[type=file]").setInputFiles(
    fileURLToPath(new URL("../src/assets/bicycle-bell.wav", import.meta.url)));
  await select.getByText("自定义音效").waitFor();
  const bytes = await main.evaluate(() => window.fixture.importedBytes);
  assert(bytes > 0 && bytes <= 22050 * 2 * 8);
  assert.deepEqual((await calls()).at(-1), ["试听", "custom"]);
  await area.getByRole("button", { name: "移除审批音效" }).click();
  await main.getByRole("button", { name: "移除", exact: true }).click();
  await select.getByText("自行车铃（默认）").waitFor();
  await row("failure").getByText("经典叮咚").waitFor();
  await row("disconnect").getByText("水下气泡").waitFor();
  console.log("通过 · 三类提醒独立选音，跨天免打扰、离线导入、试听和移除生效");
}

async function checkLowRisk(context) {
  const main = await context.newPage();
  await main.addInitScript(installTauri, { label: "main" });
  await main.goto(origin);
  await main.locator("nav").getByRole("button", { name: "设置" }).click();
  const area = main.locator("#sec-review");
  const toggle = area.getByRole("switch", { name: "低风险仍需人工审批" });
  const enabled = area.getByRole("switch", { name: "启用 AI 审查" });
  const save = area.getByRole("button", { name: "保存 AI 审查配置" });
  const confirm = main.getByRole("button", { name: "我已了解风险，确认关闭" });
  const sent = () => main.evaluate(() => window.fixture.lowRiskChange);
  await toggle.waitFor();
  assert.equal(await toggle.getAttribute("aria-checked"), "true", "旧配置必须保留人工审批");
  await toggle.click();
  await main.getByText("风险提示", { exact: true }).waitFor();
  await main.getByText("免责声明", { exact: true }).waitFor();
  assert.equal(await toggle.getAttribute("aria-checked"), "true", "确认前不改变草稿");
  await main.getByRole("button", { name: "取消", exact: true }).click();
  await confirm.waitFor({ state: "hidden" });
  assert.equal(await sent(), undefined);
  assert.equal(await toggle.getAttribute("aria-checked"), "true");

  await toggle.click();
  await confirm.click();
  assert.equal(await toggle.getAttribute("aria-checked"), "false");
  assert.equal(await sent(), undefined, "仅确认风险不会立即保存");
  await main.evaluate(() => { window.fixture.rejectReviewSave = true; });
  await save.click();
  await main.getByText(/模拟审批设置保存失败/).waitFor();
  assert.deepEqual(await sent(), [false, true]);
  assert.equal(await toggle.getAttribute("aria-checked"), "true", "失败后恢复实际设置");
  await main.evaluate(() => { window.fixture.rejectReviewSave = false; });
  await save.click();
  assert.deepEqual(await sent(), [true, false], "保存失败后不得沿用旧确认");

  await toggle.click();
  await confirm.click();
  await area.getByRole("button", { name: "打开调试面板" }).click();
  await main.getByRole("button", { name: "运行调试" }).click();
  await main.waitForFunction(() => window.fixture.testConfig?.lowRiskManualApproval === false);
  await main.keyboard.press("Escape");
  await save.click();
  assert.deepEqual(await sent(), [false, true]);
  await save.click();
  assert.deepEqual(await sent(), [false, false], "再次保存同一策略时不重复声明用户确认");
  await enabled.click();
  await save.click();
  await enabled.click();
  assert.equal(await toggle.getAttribute("aria-checked"), "true", "重新启用前不能自动恢复免审");
  await toggle.click();
  await confirm.waitFor();
  await main.keyboard.press("Escape");
  await confirm.waitFor({ state: "hidden" });
  assert.equal(await toggle.getAttribute("aria-checked"), "true");
  await main.close();
  console.log("通过 · 低风险免审须确认风险和免责声明，取消、保存失败和重新启用不会意外放行");
}

async function checkReview(main) {
  const area = main.locator("#sec-review");
  const health = area.getByRole("region", { name: "审查健康" });
  const refresh = health.getByRole("button", { name: "刷新审查健康" });
  await health.getByText("暂无正式审查记录").waitFor();
  const stats = health.getByRole("region", { name: "人工审批原因" });
  assert.equal(await stats.count(), 0, "旧版未提供统计时不应误报零次审批");
  await main.evaluate(() => { window.fixture.health = { approvalStats: { total: 0, reasons: [] } }; });
  await refresh.click();
  await stats.getByText("暂无人工审批请求").waitFor();
  await main.evaluate(() => {
    window.fixture.health.approvalStats = { total: 1, reasons: [{ label: "写入文件", count: 1 }] };
  });
  await refresh.click();
  await stats.getByText("写入文件").waitFor();
  await health.getByText("暂无正式审查记录").waitFor();
  await main.evaluate(() => {
    window.fixture.reviewReadFailed = true;
    window.fixture.health.approvalStats = { total: 2, reasons: [{ label: "严格分组", count: 2 }] };
  });
  await refresh.click();
  await health.getByRole("alert").waitFor();
  await stats.getByText("严格分组").waitFor();
  await main.evaluate(() => {
    window.fixture.reviewReadFailed = false;
    window.fixture.health.approvalStats = null;
  });
  await refresh.click();
  await stats.getByText(/暂时无法读取审批原因/).waitFor();
  assert.equal(await stats.locator("li").count(), 0);
  await main.evaluate(() => {
    const ts = new Date().toISOString();
    const entry = { ts, tool: "mcp_exec_command", staticVerdict: "allow", finalVerdict: "approval",
      aiVerdict: "error", error: "", latencyMs: 0, attempts: 0, cached: false };
    window.fixture.health = { serviceFailures: 3, breakerRemainingSecs: 60, approvalStats: {
      total: 10, reasons: [{ label: "静态规则 · mount", count: 4 }, { label: "疑似凭据", count: 2 },
        { label: "AI 建议人工确认", count: 2 }, { label: "严格分组", count: 1 }, { label: "审查超时", count: 1 }],
    } };
    window.fixture.reviews = [
      { ...entry, id: 6, error: "empty_output", reason: "模型未返回可用正文", attempts: 1, latencyMs: 600, tokensIn: 72, tokensOut: 120 },
      { ...entry, id: 5, error: "breaker" },
      { ...entry, id: 4, error: "call_failed", latencyMs: 300 },
      { ...entry, id: 3, aiVerdict: "review", attempts: 2, budgetRetried: true, tokenBudget: 512, latencyMs: 900 },
      { ...entry, id: 2, aiVerdict: "skipped", error: "credential_input" },
      { ...entry, id: 1, aiVerdict: "review", cached: true },
    ];
    window.fixture.testReview = { ...entry, errorCode: "timeout", error: "已超时", attempts: 1, ok: false };
    window.fixture.audit = [
      { id: 1, ts, requestId: "review-demo", source: "ai", action: "ai_review", outcome: "ai_review:degraded:empty_output" },
      { id: 2, ts, requestId: "review-demo", source: "ai", action: "ai_review", outcome: "ok:ai_review:skipped:credential_input" },
      { id: 3, ts, requestId: "review-demo", source: "ai", action: "ai_review", outcome: "ai_review:degraded:call_ended" },
      { id: 4, ts, requestId: "review-demo", source: "ai", action: "ai_review", outcome: "ok:ai_review:review:low_risk_auto" },
      { id: 5, ts, requestId: "review-demo", source: "ai", action: "ai_review", outcome: "ok:ai_review:cached:review:low_risk_auto" },
    ];
  });
  await refresh.click();
  await health.getByText(/已熔断/).waitFor();
  await stats.getByText("最近 10 次").waitFor();
  assert.deepEqual(await stats.locator("li span").allInnerTexts(), [
    "静态规则 · mount", "4 次", "疑似凭据", "2 次", "AI 建议人工确认", "2 次", "严格分组", "1 次",
  ]);
  await stats.getByRole("button", { name: "查看全部 5 类" }).click();
  await stats.getByText("审查超时").waitFor();
  assert.deepEqual(await health.locator("dd").allInnerTexts(), ["33% 1 / 3", "600 ms", "1", "1"]);
  await health.getByText("模型未返回可用正文").waitFor();
  await health.locator("summary").click();
  await health.getByText(/已提高预算重试/).waitFor();
  await health.getByText("输入 72 · 输出 120 token").waitFor();
  await health.getByText("模型调用失败").waitFor();
  const viewport = main.viewportSize();
  await main.setViewportSize({ width: 840, height: 700 });
  for (const panel of [health, stats, area.locator(".budget")]) {
    assert(await panel.evaluate(el => el.scrollWidth <= el.clientWidth), "小窗下审查面板出现横向溢出");
  }
  await main.setViewportSize(viewport);
  await health.getByText(/仅看降级/).click();
  assert.equal(await health.locator("article").count(), 3);
  assert.equal(await stats.locator("li").count(), 5);
  await stats.getByRole("button", { name: "收起" }).click();
  assert.equal(await stats.locator("li").count(), 4);
  await health.locator("summary").click();
  await main.evaluate(() => { window.fixture.reviewInfoFailed = true; });
  await refresh.click();
  await health.getByText("服务状态读取失败").waitFor();
  await stats.getByText(/暂时无法读取审批原因/).waitFor();
  assert.equal(await health.locator("dd").count(), 4, "服务状态读取失败时仍可查阅已加载记录");
  await main.evaluate(() => { window.fixture.reviewInfoFailed = false; });
  console.log("通过 · 人工审批原因独立统计，兼容旧版、空记录、读取失败和小窗口");

  const save = area.getByRole("button", { name: "保存 AI 审查配置" });
  assert.equal(await area.getByLabel("审查超时", { exact: true }).inputValue(), "4000");
  await main.evaluate(() => {
    window.fixture.reviews = ["provider_timeout", "connect_timeout", "queue_timeout", "deadline_elapsed", "read_timeout"]
      .map((error, id) => ({ ...window.fixture.reviews[0], id: id + 1, error, reason: "" }));
  });
  await refresh.click();
  await health.getByText("最近降级 · 服务端超时").waitFor();
  await health.getByText(/检查模型服务或网关的超时设置/).waitFor();
  await health.locator("summary").click();
  for (const label of ["连接超时", "排队超时", "发送前超时", "读取响应超时"]) {
    await health.locator("article").getByText(label, { exact: true }).waitFor();
  }
  await health.locator("summary").click();
  await area.getByRole("button", { name: "延长至 30 秒" }).click();
  assert.equal(await area.getByLabel("审查超时", { exact: true }).inputValue(), "30000");
  await area.getByRole("button", { name: "延长至 45 秒" }).click();
  assert.equal(await area.getByLabel("审查超时", { exact: true }).inputValue(), "45000");
  assert.equal(await area.getByLabel("输出 token 预算", { exact: true }).inputValue(), "120");
  assert.equal(await area.getByRole("button", { name: /延长至/ }).count(), 0);
  assert.equal(await main.evaluate(() => window.fixture.testConfig), undefined, "延长超时不能自动送审");
  assert(await save.isDisabled(), "超时变化应要求验证");
  await area.getByRole("button", { name: "应用建议值" }).click();
  assert(await save.isDisabled());
  await main.evaluate(() => { window.fixture.health = {}; });
  await refresh.click();
  await health.getByText("未熔断").waitFor();
  assert.equal(await area.getByLabel("审查超时", { exact: true }).inputValue(), "15000");
  assert.equal(await area.getByLabel("输出 token 预算", { exact: true }).inputValue(), "1024");
  await area.getByRole("button", { name: "打开调试面板" }).click();
  const run = main.getByRole("button", { name: "验证配置" });
  await run.click();
  await main.locator(".result").getByText("timeout").waitFor();
  assert.equal(await main.evaluate(() => window.fixture.testConfig.retryTruncated), true);
  const debug = main.locator(".debug-body");
  await debug.getByRole("button", { name: "延长至 30 秒" }).click();
  assert.equal(await debug.locator(".result").count(), 0, "变更超时应撤掉旧调试结论");
  assert.equal(await main.evaluate(() => window.fixture.testConfig.timeoutMs), 15000, "延长后应等待主动重试");
  await main.evaluate(() => { window.fixture.testReview.errorCode = "response_timeout"; });
  await run.click();
  await debug.getByText("等待响应超时", { exact: true }).waitFor();
  await debug.getByText(/检查模型是否正在加载或排队/).waitFor();
  await debug.getByRole("button", { name: "延长至 45 秒" }).click();
  await debug.getByText("已达 45 秒上限").waitFor();
  assert.equal(await main.evaluate(() => window.fixture.testConfig.timeoutMs), 30000);
  console.log("通过 · 区分超时阶段，设置与调试仅延长等待上限，保留输出预算且不自动请求");
  await main.evaluate(() => {
    window.fixture.testReview = { ...window.fixture.testReview, ok: true, aiVerdict: "allow", finalVerdict: "allow",
      attempts: 2, budgetRetried: true, error: "", errorCode: "", tokenBudget: 2048 };
  });
  await run.click();
  await main.locator(".result").getByText(/已提高预算重试/).waitFor();
  await main.keyboard.press("Escape");
  assert.equal(await main.evaluate(() => window.fixture.savedReview), undefined);
  await refresh.click();
  await health.getByText("未熔断").waitFor();
  await save.click();
  assert.equal(await main.evaluate(() => window.fixture.savedReview.timeoutMs), 45000);
  assert.equal(await main.evaluate(() => window.fixture.savedReview.maxTokens), 1024);
  await area.getByRole("switch", { name: "输出截断时重试" }).click();
  assert(await save.isDisabled(), "切换重试策略后应重新验证");
  await area.getByRole("button", { name: "打开调试面板" }).click();
  await main.locator(".debug-body summary").click();
  const retry = main.locator(".debug-body").getByRole("switch", { name: "输出截断时重试" });
  assert.equal(await retry.getAttribute("aria-checked"), "false");
  await main.evaluate(() => { window.fixture.deferReviewTest = true; });
  await run.click();
  await main.waitForFunction(() => window.fixture.finishReviewTest);
  await retry.click();
  await main.evaluate(() => window.fixture.finishReviewTest());
  await main.locator(".debug-body .n-button--loading").waitFor({ state: "detached" });
  assert.equal(await main.locator(".debug-body .result").count(), 0, "旧草稿的验证结果不能覆盖新输入");
  await main.keyboard.press("Escape");
  assert.equal(await area.getByRole("switch", { name: "输出截断时重试" }).getAttribute("aria-checked"), "true");
  console.log("通过 · 新旧审查记录、熔断与模型统计口径，刷新不覆盖草稿，调试呈现错误码与重试");

  await main.locator("nav").getByRole("button", { name: "审计日志" }).click();
  await main.locator(".audit-page").getByText("AI 审查 · 低风险自动放行", { exact: true }).waitFor();
  await main.locator(".audit-page").getByText("审查缓存 · 低风险自动放行", { exact: true }).waitFor();
  const failed = main.locator(".audit-page tr").filter({ hasText: "审查降级 · 模型正文为空" });
  await failed.getByRole("button", { name: "详情" }).click();
  await main.locator(".detail-grid").getByText("ai_review:degraded:empty_output").waitFor();
  await main.getByRole("button", { name: "查看本次任务" }).click();
  await main.locator(".tasks-page").getByText("未送审 · 疑似含凭据").waitFor();
  await main.locator(".tasks-page").getByText("审查降级 · 模型正文为空").waitFor();
  await main.locator(".tasks-page").getByText("审查降级 · 原调用已结束").waitFor();
  await main.evaluate(() => { window.fixture.audit = []; });
  console.log("通过 · 审计详情保留原始审查状态，任务中心显示降级与跳过原因");

  await main.evaluate(() => { window.fixture.keyUnreadable = true; });
  await main.locator("nav").getByRole("button", { name: "设置" }).click();
  await area.getByText(/无法读取审查 Key/).waitFor();
  const enable = area.getByRole("switch", { name: "启用 AI 审查" });
  const clear = area.getByRole("switch", { name: "清除已保存的 API Key" });
  const key = area.locator("input[aria-label='API Key']");
  const model = area.getByLabel("模型名称", { exact: true });
  assert.equal(await area.getByRole("button", { name: "打开调试面板" }).count(), 0);
  await enable.click();
  await save.click();
  assert.deepEqual(await main.evaluate(() => window.fixture.keyChange), ["disable", false, false]);
  await enable.waitFor({ state: "detached" });
  assert(await save.isDisabled());
  await clear.click();
  await save.click();
  assert.deepEqual(await main.evaluate(() => window.fixture.keyChange), ["clearUnreadable", true, false]);
  assert.equal(await model.inputValue(), "测试模型");
  assert.equal(await area.getByLabel("BaseUrl", { exact: true }).inputValue(), "https://review.invalid");
  console.log("通过 · 密钥不可读时先关闭，再明确清除，重新展示已保存的配置");

  await key.fill("fixture-only");
  await save.click();
  await clear.click();
  await main.evaluate(() => { window.fixture.deferReviewSave = true; });
  await save.click();
  await main.waitForFunction(() => window.fixture.finishReviewSave);
  await model.fill("修改中的草稿");
  await main.evaluate(() => window.fixture.finishReviewSave());
  await clear.waitFor({ state: "detached" });
  assert(await key.isEnabled(), "已清除密钥后，密钥输入框应恢复可用");
  assert.equal(await model.inputValue(), "修改中的草稿");
  const budget = area.getByLabel("输出 token 预算", { exact: true });
  await budget.fill("512.5");
  await budget.blur();
  const timeout = area.getByLabel("审查超时", { exact: true });
  await timeout.fill("2000.5");
  await timeout.blur();
  const inputs = [Number(await budget.inputValue()), Number(await timeout.inputValue())];
  assert(inputs.every(value => Number.isInteger(value) && value > 0), "超时与预算必须为正整数");
  await save.click();
  assert.deepEqual(await main.evaluate(() => [window.fixture.savedReview.maxTokens, window.fixture.savedReview.timeoutMs]), inputs);
  console.log("通过 · 清除密钥时保留并发编辑的草稿，超时与输出预算只提交整数");
}

async function checkShortcuts(main, pelican) {
  await pelican.bringToFront();
  await pelican.evaluate(() => {
    window.fixture.deferSummary = true;
    window.fixture.approval(true, { approvalReason: "静态规则 · curl" });
  });
  await pelican.locator(".ask").click();
  await pelican.waitForFunction(() => window.fixture.finishSummary !== undefined);
  await pelican.evaluate(() => {
    window.dispatchEvent(new Event("blur"));
    window.fixture.finishSummary();
  });
  await pelican.locator(".ask").waitFor();
  assert.equal(await pelican.locator(".approval-command").count(), 0);
  await pelican.locator(".ask").click();
  await pelican.evaluate(() => window.dispatchEvent(new Event("focus")));
  const item = pelican.getByRole("button", { name: "查看审批", exact: true });
  await pelican.locator(".approval-command").filter({ hasText: "测试请求" }).waitFor();
  await pelican.getByText("静态规则 · curl").waitFor();
  await main.evaluate(() => window.fixture.approval(true, {
    approvalReason: "静态规则 · curl",
    aiNote: { verdict: "allow", risk: "low", reason: "示例查询", cached: false },
  }));
  await item.click();
  const card = main.locator(".nexus-approval-portal .approval-item.is-target:focus").filter({ hasText: "测试请求" });
  await card.getByText("静态规则 · curl").waitFor();
  await card.getByText("AI 未发现额外风险").waitFor();
  await card.getByText(/本机规则要求审批，低风险自动执行设置不适用/).waitFor();
  assert(await card.getByRole("button", { name: "批准执行" }).isEnabled());
  await main.evaluate(() => window.fixture.approval(true, {
    id: "pending", approvalReason: "AI 建议人工确认",
    aiNote: { verdict: "review", risk: "medium", reason: "示例写入", cached: false },
  }));
  await card.getByText("示例写入").waitFor();
  assert.equal(await card.getByText("AI 建议人工确认").count(), 1, "原因与模型判定相同时不应重复标签");
  console.log("通过 · AI 核心中枢审批浮窗区分规则与模型意见，聚焦的鹈鹕气泡也显示审批原因");
  await main.evaluate(() => window.fixture.approval(false));
  await pelican.bringToFront();
  await pelican.locator(".ask").click();
  await pelican.locator(".approval-command").waitFor();
  await item.click();
  await main.locator(".missing-target").waitFor();
  await pelican.evaluate(() => window.fixture.approval(false));
  console.log("通过 · 失焦丢弃迟到摘要，快捷审批定位请求卡，过期请求不改投其他审批");

  for (const view of [main, pelican]) {
    await view.evaluate(() => {
      window.fixture.interrupted = true;
      window.fixture.receive("connection-health");
    });
  }
  await pelican.locator(".status-button").filter({ hasText: "1 台连接中断" }).click();
  await main.locator(".tree-identity").filter({ hasText: "测试节点 A" }).waitFor();
  await main.locator(".tree-identity").filter({ hasText: "测试节点 B" }).waitFor({ state: "detached" });
  for (const view of [main, pelican]) {
    await view.evaluate(() => {
      window.fixture.interrupted = false;
      window.fixture.receive("connection-health");
    });
  }
  await checkStatus(pelican, "connected", 2);
  console.log("通过 · 中断提示定位异常服务器，恢复后鹈鹕回到已连接状态");
}

async function checkNativeChime(context) {
  const main = await context.newPage();
  await main.clock.install();
  await main.addInitScript(installTauri, { label: "main", chime: "bubble", legacyChime: "coin" });
  await main.goto(origin);
  await main.waitForFunction(() => window.fixture.chimeCalls.length > 0);
  // 切到非服务器页以验证右上角 ApprovalAlert 通知（在服务器页审批直接从 AI 核心中枢光球冒出）。
  await main.locator("nav").getByRole("button", { name: "任务中心" }).click();
  await main.locator(".tasks-page").waitFor();
  await main.evaluate(() => window.fixture.approval(true, {
    approvalReason: "静态规则 · mount",
    aiNote: { verdict: "pending", risk: null, reason: "模型审查中", cached: false },
  }));
  await main.getByText("「测试节点」请求执行：测试请求").waitFor();
  await main.getByText("静态规则 · mount").waitFor();
  await main.getByText("等待 AI 审查意见").waitFor();
  await main.evaluate(() => window.fixture.approval(true, {
    approvalReason: "静态规则 · mount",
    aiNote: { verdict: "allow", risk: "low", reason: "示例查询", cached: false },
  }));
  await main.getByText("AI 未发现额外风险").waitFor();
  assert.equal(await main.getByText("静态规则 · mount").count(), 1);
  await main.evaluate(() => {
    window.fixture.deferApprovals = true;
    window.fixture.receive("approvals-updated");
  });
  await main.waitForFunction(() => window.fixture.finishApprovals !== undefined);
  await main.evaluate(() => window.fixture.approval(true, { id: "next", approvalReason: "写入文件", command: "其他请求" }));
  await main.getByText("写入文件").waitFor();
  await main.evaluate(() => window.fixture.finishApprovals());
  await main.getByText("静态规则 · mount").waitFor({ state: "detached", timeout: 2500 });
  assert.equal(await main.getByText("示例查询").count(), 0);
  await main.evaluate(() => window.fixture.approval(false));
  await main.getByText("写入文件").waitFor({ state: "detached", timeout: 2500 });
  console.log("通过 · 完成或撤销后移除对应审批提醒，旧快照不会恢复审批详情");
  await main.clock.fastForward(31000);
  assert.deepEqual(await main.evaluate(() => window.fixture.chimeCalls), [["读取", "bubble"]]);
  await main.evaluate(() => window.fixture.approval(true, { id: "another", approvalReason: "读取文件" }));
  await main.getByText("读取文件").waitFor();
  await main.evaluate(() => window.fixture.receive("vault-locked"));
  await main.getByText("解锁保险库后可查看待审批操作。").waitFor();
  assert.equal(await main.getByText("读取文件").count(), 0);
  console.log("通过 · 审批提醒保留真实触发原因，迟到模型意见不覆盖，锁屏后隐藏详情");
  await main.close();
  console.log("通过 · 已存音色优先，审批弹卡和轮询不会再次请求播放");
}

async function checkApprovalFailures(context) {
  const main = await context.newPage();
  await main.addInitScript(installTauri, { label: "main", chime: "off" });
  await main.goto(origin);
  assert.equal(await main.locator("nav").getByRole("button", { name: "审批中心" }).count(), 0, "左侧导航不应再显示审批中心");
  await main.locator(".nexus-plaque").click();
  const area = main.locator(".nexus-approval-portal.approvals-page");
  await area.getByText("暂无待审批请求").waitFor();
  const retry = area.getByRole("button", { name: "刷新" });
  const approve = area.getByRole("button", { name: "批准执行" });
  const failure = area.getByText("暂时无法刷新审批");
  await main.evaluate(() => window.fixture.approval(true, { approvalReason: "静态规则 · curl" }));
  await area.getByText("静态规则 · curl").waitFor();
  await main.evaluate(() => {
    window.fixture.approvalReadFailed = true;
    window.fixture.receive("approvals-updated");
  });
  await failure.waitFor();
  assert.equal(await approve.count(), 0, "队列查询失败时不得批准旧快照中的操作");
  assert.equal(await area.getByText("静态规则 · curl").count(), 0);
  await retry.click();
  await failure.waitFor();
  await area.getByText("正在读取审批…").waitFor({ state: "hidden", timeout: 2000 });
  await main.evaluate(() => {
    window.fixture.approvalReadFailed = false;
    window.fixture.onlyApprovalTimes = true;
  });
  await retry.click();
  await failure.waitFor();
  await area.getByText("正在读取审批…").waitFor({ state: "hidden", timeout: 2000 });
  assert.equal(await approve.count(), 0, "锁定摘要不能作为可审批的完整操作预览");
  await main.evaluate(() => { window.fixture.onlyApprovalTimes = false; });
  await retry.click();
  await area.getByText("静态规则 · curl").waitFor();
  assert(await approve.isEnabled(), "完整快照恢复后应能处理当前请求");
  // 模型已在后台返回，但更新事件还没交给审批页。旧的点击不能批准新版内容。
  await main.evaluate(() => {
    window.fixture.deferApprovals = true;
    window.fixture.approval(true, { revision: 1, aiNote: { verdict: "deny", risk: "high", reason: "刚返回的意见" } });
  });
  await main.waitForFunction(() => typeof window.fixture.finishApprovals === "function");
  await approve.click();
  await area.getByText("刚返回的意见").waitFor();
  await area.getByText("审批内容已更新，请重新核对").waitFor();
  await main.evaluate(() => window.fixture.finishApprovals());
  assert.equal(await main.evaluate(() => window.fixture.decisions.length), 0);
  await area.getByRole("button", { name: "拒绝" }).click();
  await area.waitFor({ state: "detached" });
  assert.deepEqual(await main.evaluate(() => window.fixture.decisions), [{ id: "pending", approve: false, revision: 1 }]);
  const click = name => area.getByRole("button", { name, exact: true }).click();
  await main.evaluate(() => window.fixture.approval(true, { id: "repeat", command: "df -h", rememberCount: 1 }));
  await click("总是允许");
  await area.getByText(/为 1 台服务器保存授权/).waitFor();
  await main.evaluate(() => window.fixture.approval(true, { id: "repeat", command: "df -h", revision: 1, rememberCount: 1 }));
  await area.getByText("确认总是允许").waitFor({ state: "detached" });
  await click("总是允许");
  await click("取消");
  assert.equal(await main.evaluate(() => window.fixture.decisions.length), 1);
  await click("总是允许");
  await click("确认总是允许");
  await area.waitFor({ state: "detached" });
  assert.deepEqual(await main.evaluate(() => window.fixture.decisions.at(-1)),
    { id: "repeat", revision: 1, approve: true, alwaysAllow: true });
  await main.locator(".nexus-plaque").click();
  await area.getByText("暂无待审批请求").waitFor();
  await click("长期授权");
  const grants = main.locator(".command-grants");
  await grants.getByText("df -h").waitFor();
  await grants.getByText("测试节点 · 测试分组 · ops@demo.invalid:22").waitFor();
  const query = grants.getByPlaceholder("搜索服务器、分组、账号或命令");
  await query.fill("不存在的命令");
  await grants.getByText("无匹配授权").waitFor();
  await query.fill("测试分组");
  // 另一窗口替换授权后，旧撤销操作不能误报成功或删除新记录。
  await grants.getByRole("button", { name: "撤销" }).click();
  await main.evaluate(() => { window.fixture.grants[0].id = "new-grant"; });
  await main.getByRole("button", { name: "确认撤销" }).click();
  await main.getByText("授权记录已变化，请重新核对列表").waitFor();
  assert.equal(await main.getByText("已撤销长期授权").count(), 0);
  assert.equal(await main.evaluate(() => window.fixture.grants[0].id), "new-grant");
  await query.fill("ops@demo");
  await grants.getByRole("button", { name: "撤销" }).click();
  await main.getByRole("button", { name: "确认撤销" }).click();
  await query.fill("");
  await grants.getByText("暂无长期授权").waitFor();
  assert.equal(await main.evaluate(() => window.fixture.grants.length), 0);
  console.log("通过 · 审批中心的长期授权绑定版本、支持取消、搜索及逐条撤销");
  await main.close();
  console.log("通过 · 审批中心与气泡一样，拒绝提交过时意见并保留新版待审批项");
  console.log("通过 · 队列读取失败或只有锁定摘要时隐藏旧审批，连续失败后仍可重试恢复");
}

// 仅替换运维中心的原生命令，所有主机与采样值均为虚构数据。
function setupHealth(ids) {
  const state = window.fixture;
  const metrics = { load: 37, memory: 62, disk: 96, inodes: 41, failed: 0, swap: 0 };
  const sample = {
    id: 12, at: Date.now(), source: "manual", level: "critical", change: "worse",
    metrics, requestId: null, issue: null, signals: [{
      key: "disk", level: "critical", title: "根分区空间紧张", evidence: "96%，较上次 +9 个百分点",
      next: "先核对根分区剩余容量，再比较日志与应用数据目录的占用，确认增长来源。",
    }],
  };
  const earlier = { ...sample, id: 11, at: sample.at - 900000, level: "warning", metrics: { ...metrics, disk: 87 } };
  const failed = { ...sample, id: 13, level: "unknown", change: "unverified", issue: "未收到有效采样",
    signals: [], metrics: Object.fromEntries(Object.keys(metrics).map(key => [key, null])) };
  const partial = { ...failed, id: 14, level: "partial", metrics: { ...failed.metrics, load: 25 } };
  const normal = { ...sample, id: 15, level: "healthy", change: "recovered", signals: [], metrics: { ...metrics, disk: 50 } };
  const rows = [
    ["订单数据库", [earlier, sample]], ["接口网关", [earlier, failed]], ["任务调度", [partial]],
    ["只允许人工操作", []], ["隔离节点", []],
    ["消息队列", [{ ...sample, at: sample.at - 1800000 }, { ...normal, at: sample.at - 1200000 }]],
  ].map(([name, history], index) => ({
    id: ids[index], name, history, latest: history.at(-1) ?? null, group: index < 2 ? "生产环境" : "备用环境",
    allowAi: index !== 3, strict: index === 4, watch: false, running: false,
  }));
  state.overview = { enabled: true, modelReady: true, intervalMinutes: 15, servers: rows };
  state.operations = [];
  state.inspect = async (command, args) => {
    state.operations.push([command, args]);
    if (command === "health_set_watch") {
      for (const row of rows) row.watch = args.servers.includes(row.id);
    } else if (command === "health_check") {
      if (state.rejectCheck) throw new Error("模拟巡检失败");
      if (state.deferCheck) await new Promise(resolve => { state.finishCheck = resolve; });
      for (const row of rows.filter(row => args.servers.includes(row.id))) {
        row.latest = { ...(state.recover ? normal : row.latest), id: row.latest.id + 100, at: Date.now() };
        row.history.push(row.latest);
      }
    } else {
      if (state.deferDiagnosis) await new Promise(resolve => { state.finishDiagnosis = resolve; });
      return { summary: "模型建议核对容量", steps: ["只读检查磁盘"], verification: "复查剩余空间" };
    }
  };
  Object.defineProperty(navigator, "clipboard", { value: { async writeText(text) { state.copied = text; } } });
}

async function checkHealth(context) {
  const main = await context.newPage();
  const external = [];
  main.on("request", request => {
    if (new URL(request.url()).origin !== origin) external.push(request.resourceType());
  });
  const ids = [1, 2, 3, 4, 5, 6].map(n => "10000000-0000-4000-8000-00000000000" + n);
  await main.setViewportSize({ width: 900, height: 600 });
  await main.addInitScript(installTauri, { label: "main", chime: "off" });
  await main.goto(origin);
  await main.evaluate(setupHealth, ids);
  await main.locator("nav").getByRole("button", { name: "运维中心" }).click();
  const area = main.locator(".health-page");
  const detail = area.locator(".health-detail");
  const rows = area.locator("button.health-server");
  const select = text => rows.filter({ hasText: text }).click();
  const filter = text => area.locator(".health-filter").filter({ hasText: text }).click();
  const button = name => main.getByRole("button", { name, exact: true });
  const operations = () => main.evaluate(() => window.fixture.operations);
  await detail.getByText("根分区空间紧张").waitFor();
  assert.equal(await rows.count(), 6);
  assert.equal(await rows.first().getAttribute("aria-pressed"), "true");
  assert(await area.evaluate(el => el.scrollWidth <= el.clientWidth && document.documentElement.scrollWidth <= innerWidth));
  await button("刷新巡检记录").click();
  await button("复制排查任务").click();
  const copied = await main.evaluate(() => window.fixture.copied);
  assert(copied.includes("inspect_health") && copied.includes(ids[0]) && copied.includes("96%"));
  assert(copied.includes('"baseline_id":12'), "交给 AI 复查的请求必须绑定当前样本");
  assert.doesNotMatch(copied, /订单数据库|生产环境|增长来源/);
  await button("AI 研判").click();
  await button("确认发送").waitFor();
  await button("取消").click();
  await button("确认发送").waitFor({ state: "hidden" });
  assert.deepEqual(await operations(), [], "打开页面只能读取本地记录");
  assert.deepEqual(external, [], "打开页面和复制任务不向外部发出请求");
  await main.evaluate(() => { window.fixture.deferDiagnosis = true; });
  await button("AI 研判").click();
  await button("确认发送").click();
  await main.waitForFunction(() => !!window.fixture.finishDiagnosis);
  assert.deepEqual(await operations(), [["health_diagnose", { serverId: ids[0], sampleId: 12 }]]);
  await select("任务调度");
  await detail.getByText("数据不完整").waitFor();
  await main.evaluate(() => {
    window.fixture.deferDiagnosis = false;
    window.fixture.finishDiagnosis();
  });
  await select("订单数据库");
  assert.equal(await area.locator(".health-diagnosis").count(), 0, "迟到的模型研判不可串到其他主机或回填旧详情");
  await button("AI 研判").click();
  await button("确认发送").click();
  await detail.locator(".health-diagnosis").getByText("模型建议核对容量").waitFor();
  await select("消息队列");
  await detail.getByText(/请先复查再判断当前状态/).waitFor();
  console.log("通过 · 小窗口可巡检，打开与刷新只读本地数据，复制排查任务不含名称，AI 研判需明示确认");

  await filter("受限");
  assert.equal(await rows.count(), 2);
  assert(await button("一键巡检").isDisabled());
  for (const name of ["隔离节点", "只允许人工操作"]) {
    await select(name);
    assert.equal(await button("单机复查").count(), 0);
    assert.equal(await button("AI 研判").count(), 0);
  }
  await button("值守设置").click();
  const options = main.locator(".watch .choices .n-checkbox");
  await options.first().waitFor();
  assert.equal(await options.count(), 4);
  assert.equal(await options.filter({ hasText: /隔离节点|只允许人工操作/ }).count(), 0);
  await options.filter({ hasText: "订单数据库" }).click();
  await main.evaluate(() => {
    window.fixture.overview.servers[0].allowAi = false;
    window.fixture.receive("health-updated");
  });
  await main.getByText(/值守范围已变化/).waitFor();
  assert(await button("保存值守").isDisabled());
  await button("取消").click();
  await main.evaluate(() => { window.fixture.overview.servers[0].allowAi = true; });
  await button("刷新巡检记录").click();
  await button("值守设置").click();
  await options.filter({ hasText: "订单数据库" }).click();
  await button("保存值守").click();
  await button("保存值守").waitFor({ state: "hidden" });
  assert.deepEqual((await operations()).at(-1), ["health_set_watch", { servers: [ids[0]], intervalMinutes: 15 }]);
  await filter("待核实");
  assert.equal(await rows.count(), 2);
  await select("接口网关");
  await detail.getByText(/本次未验证恢复/).waitFor();
  assert.equal(await button("AI 研判").count(), 0, "无指标时不可发送研判");
  await button("复制排查任务").click();
  const missing = await main.evaluate(() => window.fixture.copied);
  assert(missing.includes(ids[1]) && !missing.includes("baseline_id"), "失败的采样不能作为验证基线");
  await select("任务调度");
  await detail.getByText("数据不完整").waitFor();
  await filter("全部");
  await button("一键巡检").click();
  await area.getByText(/本轮更新 4\/4 台/).waitFor();
  const [command, batch] = (await operations()).at(-1);
  assert.equal(command, "health_check");
  assert.deepEqual(batch.servers.sort(), [ids[0], ids[1], ids[2], ids[5]]);
  console.log("通过 · 值守和巡检均排除未授权与严格分组主机，采集失败或缺测不算恢复");

  await area.locator(".health-group").click();
  await main.locator(".n-base-select-option").filter({ hasText: "生产环境" }).click();
  assert.equal(await rows.count(), 2);
  await area.getByPlaceholder("搜索主机").fill("接口");
  await button("一键巡检").click();
  await area.getByText(/本轮更新 1\/1 台/).waitFor();
  assert.deepEqual((await operations()).at(-1), ["health_check", { servers: [ids[1]] }]);
  await area.getByPlaceholder("搜索主机").fill("");
  await filter("异常");
  await main.evaluate(() => { window.fixture.deferCheck = true; });
  await button("单机复查").click();
  await main.waitForFunction(() => !!window.fixture.finishCheck);
  await filter("待核实");
  await select("接口网关");
  await main.evaluate(() => {
    window.fixture.deferCheck = false;
    window.fixture.finishCheck();
  });
  await area.getByText(/本轮更新 1\/1 台.*1 台异常/).waitFor();
  assert.equal(await rows.filter({ hasText: "接口网关" }).getAttribute("aria-pressed"), "true",
    "单机复查返回时，不能抢走用户在另一个筛选下选中的主机");
  await filter("异常");
  await main.evaluate(() => { window.fixture.rejectCheck = true; });
  await button("复查异常").click();
  await main.getByText(/部分主机未取得新记录/).waitFor();
  assert.deepEqual((await operations()).at(-1), ["health_check", { servers: [ids[0]] }]);
  await main.evaluate(() => {
    window.fixture.rejectCheck = false;
    window.fixture.recover = true;
  });
  await button("单机复查").click();
  await detail.getByText(/根盘 96% → 50%/).waitFor();
  assert.deepEqual((await operations()).at(-1), ["health_check", { servers: [ids[0]] }]);
  console.log("通过 · 按分组与搜索范围巡检，异常复查失败可重试，恢复展示前后数值");

  await main.evaluate(() => {
    window.fixture.rejectOverview = true;
    window.fixture.receive("health-updated");
  });
  await area.getByText("暂时无法读取巡检记录").waitFor();
  assert.equal(await rows.count(), 0);
  assert.equal(await detail.count(), 0);
  await main.evaluate(() => {
    window.fixture.rejectOverview = false;
    window.fixture.overview.enabled = false;
  });
  await button("重试").click();
  await area.getByText(/AI 接入已关闭/).waitFor();
  assert(await button("一键巡检").isDisabled());
  await select("订单数据库");
  assert(await button("单机复查").isDisabled());
  await main.evaluate(() => { window.fixture.overview.enabled = true; });
  await button("刷新巡检记录").click();
  await button("AI 研判").click();
  await button("确认发送").waitFor();
  await main.evaluate(() => window.fixture.receive("vault-locked"));
  await main.getByLabel("主密码", { exact: true }).waitFor();
  assert.equal(await area.count(), 0);
  assert.equal(await main.getByText("订单数据库", { exact: true }).count(), 0);
  assert.equal(await button("确认发送").count(), 0);
  await main.close();
  console.log("通过 · 读取失败移除旧快照，AI 关闭不可发起巡检，锁屏销毁主机详情与发送确认");
}

async function checkReopen(pelican) {
  const first = { phase: "start", tool: "ssh_exec", id: "before", server: "核验测试节点", detail: "示例详情" };
  await pelican.evaluate(item => {
    window.fixture.statusAttempts = 0;
    window.fixture.rejectNextStatus = true;
    window.fixture.receive("tool-activity", item);
  }, first);
  await pelican.waitForFunction(() => window.fixture.statusAttempts === 1);
  await pelican.clock.runFor(10500);
  await checkStatus(pelican, "terminal", 1);
  assert.equal(await pelican.evaluate(() => window.fixture.statusAttempts), 2);
  console.log("通过 · 托盘状态写入失败后在下一轮巡检重发一次");

  await pelican.evaluate(() => window.fixture.receive("float-enabled", false));
  await pelican.locator(".rider").waitFor({ state: "detached" });
  await pelican.evaluate(item => {
    window.fixture.receive("tool-activity", { ...item, id: "during" });
    window.fixture.deferVault = true;
    window.fixture.receive("float-enabled", true);
  }, first);
  await pelican.locator(".verifying").waitFor();
  assert.equal(await pelican.locator(".rider, .history").count(), 0);
  assert.equal(await pelican.evaluate(() => window.fixture.status), null);
  await pelican.evaluate(() => window.fixture.finishVault(true));
  await checkStatus(pelican, "terminal", 2);
  await pelican.locator(".server").filter({ hasText: first.server }).waitFor();
  console.log("通过 · 重启显示前先核验，保持同次解锁中停用前和停用期间的任务");

  await pelican.evaluate(() => {
    window.fixture.receive("float-preferences", { mode: "tray", opacity: 100, alwaysOnTop: true, autoCompact: true });
  });
  await pelican.locator(".rider").waitFor({ state: "detached" });
  for (const result of [false, null]) {
    await pelican.evaluate(() => {
      window.fixture.deferVault = true;
      window.fixture.receive("float-panel", true);
    });
    await pelican.locator(".verifying").waitFor();
    assert.equal(await pelican.locator(".rider, .history, .history-open").count(), 0, "核验中仍可查看或打开旧活动");
    await pelican.evaluate(value => window.fixture.finishVault(value), result);
    await pelican.getByText("保险库已锁定").waitFor();
    await checkStatus(pelican, "locked", 0);
    await pelican.evaluate(() => window.fixture.receive("vault-unlocked"));
    await checkStatus(pelican, "connected", 2);
    await pelican.getByRole("button", { name: "近期活动" }).click();
    await pelican.getByText("暂无活动").waitFor();
    await pelican.keyboard.press("Escape");
    await pelican.locator(".history").waitFor({ state: "detached" });
    if (result === false) {
      await pelican.evaluate(item => window.fixture.receive("tool-activity", item), first);
      await checkStatus(pelican, "terminal", 1);
    }
  }
  console.log("通过 · 托盘面板核验期间不泄露旧活动，过期或查询失败均清除详情");
}

async function checkPetSnapshot(context) {
  const pet = await context.newPage();
  await pet.addInitScript(installTauri, { label: "activity-float", mode: "pet", deferNear: true });
  await pet.goto(origin);
  await pet.locator(".desktop-pet").waitFor();
  await pet.evaluate(() => window.fixture.finishNear(true));
  await pet.locator(".desktop-pet.is-near").waitFor({ state: "attached" });
  await pet.reload();
  await pet.locator(".desktop-pet").waitFor();
  await pet.evaluate(() => {
    window.fixture.receive("float-pet-near", true);
    window.fixture.finishNear(false);
  });
  await pet.locator(".desktop-pet.is-near").waitFor({ state: "attached" });
  await pet.close();
  console.log("通过 · 开机时读取鼠标靠近状态，晚到的旧快照不能覆盖实时事件");
}


// 只替换工作台的原生命令。验证页面是否忠实呈现范围、授权、证据和审批状态。
function setupWorkbench(v) {
  const f = window.fixture;
  const now = Date.now();
  const a = "10000000-0000-4000-8000-000000000001", b = "10000000-0000-4000-8000-000000000002";
  const s = "aaaaaaaa-0000-4000-8000-000000000001", t = "aaaaaaaa-0000-4000-8000-000000000002";
  const check = { at: now, state: "stopped", unit: "inactive", listening: false, restarts: 0 };
  const sample = { disk: 91, memory: 56, load: 80, inodes: 40, swap: 1, failed: 0 };
  const incident = { id:"case1", serverId:a, serviceId:s, symptom:"service", severity:"critical", startedAt:now-47000,
    lastAt:now, resolvedAt:null, acknowledgedAt:null, unverified:false, observations:2, peak:null,value:null,
    lesson:null, memory:{previous:1,reviewed:1,lastLesson:{cause:"deployment",treatment:"revertedRelease"}},
    events:[{at:now-47000,kind:"detected",value:null,requestId:"desktop-ops-1"}] };
  const receipt = { id:"receipt", requestId:"desktop-ops-3",serverId:a,serviceId:s,at:now,phase:"rolledBack",
    timeline:[{at:now-30000,phase:"starting",check},{at:now-15000,phase:"rollingBack",check:null},{at:now,phase:"rolledBack",check}] };
  const definition = {serverId:a, application:"下单系统", label:"订单接口", unit:"orders.service",port:8030,allowRecovery:true,requires:[]};
  const data = v ?? {
    enabled:true,modelReady:true,excluded:1,hosts:[
      {id:a,name:"接口一号",group:"生产组",watch:true,revision:"r1"},
      {id:b,name:"入口一号",group:"生产组",watch:true,revision:"r2"}],
    version:4,services:[
      {id:s,config:definition,latest:check},
      {id:t,config:{...definition,serverId:b,label:"入口网关",allowRecovery:false,unit:"front.service",port:8031,requires:[s]},
        latest:{...check,state:"available",unit:"active",listening:true}}],
    relations:[{serviceId:s,upstreamAlerts:[],affected:[t],uncertain:false},{serviceId:t,upstreamAlerts:[s],affected:[],uncertain:false}],
    forecasts:[{serverId:a,symptom:"disk",observedAt:now,spanMinutes:90,points:7,current:91,gain:6,minutesToCritical:60}],
    clusters:[],cases:[incident],reports:[{
      serverId:a,requestId:"desktop-ops-1",source:"manual",at:now,focus:"services",metrics:sample,previous:{...sample,disk:85},
      previousAt:now-900000,change:"new",issue:null,planner:"model",hypothesis:"空间增长，先核实剩余容量。",verification:"若余量足够，请核实退出原因。",
      synthesis:"model",findings:[
        {kind:"capacity",title:"根分区容量风险",support:"observed",evidence:"使用率 91%",verify:"核对增长路径。"},
        {kind:"upstream",title:"上游异常",support:"correlated",evidence:"还有一项上游异常。",verify:"先处理依赖。"}],
      evidence:[{probe:"storage",reason:"验证剩余空间",finding:"根分区尚有余量",at:now,numbers:{spaceMiB:4096},noteworthy:false}],
      services:[{id:s,check,affected:1,upstreamAlerts:0,uncertain:false}],
      response:[{symptom:"service",incidentId:"case1",serviceId:s,situation:"应用服务异常",next:"核对上次部署。",verify:"确认端口状态。",fallback:"恢复到原状态。"}],
      summary:"有 1 项事件未恢复，优先核对应用服务异常",partial:false,
    }],receipts:[receipt],active:[],watchTicket:"fixture-ticket",intervalMinutes:15,duty:false,dutyModel:false,providerChanged:false,
  };
  f.desk=data;
  f.deskCalls=[];
  Object.defineProperty(navigator,"clipboard",{ configurable:true,value:{ writeText:async text=>{ f.copied=text; } } });
  const original=window.__TAURI_INTERNALS__.invoke;
  window.__TAURI_INTERNALS__.invoke=async (command,args={})=>{
    if (command==="take_notification_page") {
      const target=f.landing;
      f.landing=null;
      return target || null;
    }
    if (command==="workbench_attention") return data.cases.filter(i=>!i.acknowledgedAt&&!i.resolvedAt).length;
    if (!command.startsWith("workbench_")) return original(command,args);
    if (command==="workbench_overview" || command==="workbench_history") return structuredClone(data);
    f.deskCalls.push([command,structuredClone(args)]);
    if (command==="workbench_run") {
      if (f.holdDesk) await new Promise(resolve=>{f.resumeDesk=resolve;});
      return {status:"success",reports:structuredClone(data.reports),skipped:[]};
    }
    if (command==="workbench_annotate") {
      const item=data.cases.find(i=>i.id===args.incidentId);
      if (args.lesson) item.lesson=args.lesson; else item.acknowledgedAt=Date.now();
      f.receive("workbench-updated");
    }
    if (command==="workbench_duty") { data.duty=!!args.ticket; data.dutyModel=args.useModel; }
    if (command==="workbench_save_service") {
      const item=data.services.find(i=>i.id===args.serviceId);
      if (item) item.config=args.config;
      data.version+=1;
      return args.serviceId;
    }
    if (command==="workbench_preview") return {
      ...args,planId:f.blockPlan?null:"plan-1",expiresAt:Date.now()+300000,before:check,
      blockers:f.blockPlan?["预演发现端口冲突"]:[],steps:["审批后重新核对端口","连续验证","如未监听则有条件回退"],impact:"业务影响提示",affected:1,
    };
    if (command==="workbench_apply") return receipt;
  };
}

async function checkWorkbench(context) {
  const page=await context.newPage();
  await page.setViewportSize({width:900,height:600});
  await page.addInitScript(installTauri,{label:"main",chime:"off"});
  await page.goto(origin);
  await page.evaluate(setupWorkbench,null);
  const button=name=>page.getByRole("button",{name,exact:true});
  const desk=page.locator(".ops-workspace");
  const calls=()=>page.evaluate(()=>window.fixture.deskCalls);
  await page.locator("#main-nav").getByRole("button",{name:"AI 工作台"}).click();
  await desk.locator(".goal-composer").waitFor();
  await page.locator("#main-nav").getByRole("button",{name:/AI 工作台，1 项未确认/}).waitFor();
  assert.deepEqual(await calls(),[],"打开工作台不应自动连接");
  const input=desk.locator(".prompt-field input");
  await desk.getByText("AI 已复核排序").waitFor();
  await desk.getByText("关联线索").waitFor();
  await desk.getByText(/线性估算/).waitFor();
  await desk.locator(".ops-forecast .ops-link").click();
  await button("开始排查 · 1 台").waitFor();
  await input.fill("检查一台未知主机的磁盘");
  await input.press("Enter");
  assert.deepEqual(await calls(),[],"没有识别范围不能用回车沿用旧主机");
  await input.fill("检查接口一号的磁盘和内存");
  await desk.getByText(/四项深查会/).waitFor();
  await input.dispatchEvent("keydown",{key:"Enter",code:"Enter",isComposing:true,bubbles:true});
  assert.deepEqual(await calls(),[],"中文输入确认不能下发排查");
  await input.fill("排查生产组的磁盘空间");
  await button("开始排查 · 2 台").waitFor();
  assert.deepEqual(await calls(),[],"仅输入目标不会自动执行");
  await button("开始排查 · 2 台").click();
  await page.waitForFunction(()=>window.fixture.deskCalls.length===1);
  const [cmd,args]=(await calls())[0];
  assert.equal(cmd,"workbench_run");
  assert.deepEqual(args, {servers:["10000000-0000-4000-8000-000000000001","10000000-0000-4000-8000-000000000002"],focus:"storage",useModel:false});
  await input.fill("请重启接口一号");
  assert(await desk.getByRole("button",{name:/开始排查/}).isDisabled());
  await input.press("Enter");
  assert.equal((await calls()).length,1);
  await input.fill("看看接口一号的内存");
  await desk.getByText("AI 排序",{exact:true}).click();
  await button("开始排查 · 1 台").click();
  await page.waitForFunction(()=>window.fixture.deskCalls.length===2);
  assert.equal((await calls())[1][1].focus,"memory");
  assert.equal((await calls())[1][1].useModel,true);
  await desk.locator("summary").click();
  await desk.getByText("剩余空间 4,096 MiB").waitFor();
  await button("交接摘要").click();
  const copied=await page.evaluate(()=>window.fixture.copied);
  assert(copied.includes("91%") && copied.includes("核对增长路径") && !copied.includes("接口一号") && !copied.includes("orders.service"));
  await desk.locator(".ops-attention button.ops-record").first().click();
  await desk.getByText("最近的人工结论",{exact:false}).waitFor();
  await button("标记知悉").click();
  await page.waitForFunction(()=>window.fixture.desk.cases[0].acknowledgedAt!=null);
  await page.locator("#main-nav").getByRole("button",{name:"AI 工作台",exact:true}).waitFor();
  await page.evaluate(()=>{
    const f=window.fixture;f.desk.cases[0].resolvedAt=Date.now();f.receive("workbench-updated");
  });
  await button("已恢复").click();
  await button("保存复盘").click();
  await page.waitForFunction(()=>window.fixture.desk.cases[0].lesson!=null);
  await button("应用拓扑").click();
  await desk.locator(".service-node").nth(1).click();
  await desk.getByText("优先核实",{exact:true}).waitFor();
  await desk.locator(".service-node").first().click();
  await button("编辑").click();
  await page.getByPlaceholder("例如 orders.service").fill("other.service");
  assert.equal(await page.getByRole("checkbox",{name:/启动与条件回退/}).getAttribute("aria-checked"),"false","切换目标应清空修复许可");
  await page.evaluate(()=>{
    window.fixture.desk.hosts[0].revision="modified";
    window.fixture.receive("workbench-updated");
  });
  await page.getByText(/资产或拓扑已经更新/).waitFor();
  assert(await button("确认更换并保存").isDisabled(),"过期编辑不能绑定新的资产");
  await button("取消").click();
  await page.evaluate(()=>{window.fixture.blockPlan=true;});
  await button("修复预演").click();
  await page.getByText("预演发现端口冲突").waitFor();
  assert(await button("提交人工审批").isDisabled());
  await page.evaluate(()=>{window.fixture.blockPlan=false;});
  await button("重新预演").click();
  await button("提交人工审批").click();
  await desk.locator(".receipt").waitFor();
  const applied=(await calls()).filter(([name])=>name==="workbench_apply");
  assert.equal(applied.length,1);
  assert.deepEqual(Object.keys(applied[0][1]).sort(),["planId","serverId","serviceId"]);
  await button("只读复核").click();
  await desk.locator(".goal-composer").waitFor();
  assert.equal((await calls()).at(-1)[1].focus,"verify");
  await button("增强值守").click();
  await button("开启增强值守").click();
  await button("增强值守中").waitFor();
  assert.deepEqual((await calls()).at(-1),["workbench_duty",{ticket:"fixture-ticket",useModel:false}]);
  const count=(await calls()).length;
  await page.evaluate(()=>window.fixture.receive("navigate","desk-incidents"));
  await desk.locator(".ops-chip.chosen").filter({hasText:"全部"}).waitFor();
  await button("智能排查").click();
  await page.evaluate(()=>{ window.fixture.landing="health";window.fixture.receive("notification-open"); });
  await desk.locator(".ops-chip.chosen").filter({hasText:"全部"}).waitFor();
  assert.equal((await calls()).length,count,"从通知和托盘查看事件不得触发新操作");
  assert(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
  await page.close();
  console.log("通过 · 工作台自然语言范围、拒绝直接变更、模型同意、事件复盘、服务许可、审批预演与值守");
}

async function checkAccountAndHistory(context) {
  const main = await context.newPage();
  await main.setViewportSize({ width: 950, height: 650 });
  await main.addInitScript(installTauri, { label: "main" });
  await main.goto(origin);
  const nav = name => main.locator("nav").getByRole("button", { name, exact: true }).click();
  const button = name => main.getByRole("button", { name, exact: true });
  const field = name => main.getByLabel(name, { exact: true });
  await main.getByRole("button", { name: "列表视图", exact: true }).click();
  for (const i of [0, 1]) {
    const node = main.locator(".tree-server").nth(i);
    await node.hover();
    const delta = await node.evaluate(el => {
      const mid = el => {
        const { x, y, width, height } = el.getBoundingClientRect();
        return [x + width / 2, y + height / 2];
      };
      const grip = mid(el.querySelector(".tree-grip"));
      const icon = mid(el.querySelector(".tree-grip svg"));
      return Math.max(Math.abs(grip[0] - icon[0]), Math.abs(mid(el)[1] - icon[1]),
        Math.abs(mid(el.querySelector(".tree-copy-btn"))[1] - icon[1]));
    });
    assert(delta < 1, "拖动图标应与服务器行、复制按钮居中对齐");
  }
  await nav("设置");
  await button("修改主密码").click();
  const old = field("当前主密码"), next = field("新主密码"), repeat = field("确认新主密码");
  await old.fill("错误的模拟口令");
  await next.fill("七七七七七七七");
  await button("确认修改").click();
  await main.getByRole("alert").filter({ hasText: "至少 8 位" }).waitFor();
  await next.fill("示例新口令456");
  await repeat.fill("两次不同的输入");
  await button("确认修改").click();
  await main.getByRole("alert").filter({ hasText: "不一致" }).waitFor();
  assert.equal(await main.evaluate(() => window.fixture.passwordAttempts), 0);
  await repeat.fill("示例新口令456");
  await button("确认修改").click();
  await main.getByRole("alert").filter({ hasText: "当前主密码不正确" }).waitFor();
  assert.equal(await old.inputValue(), "");
  await old.fill("示例旧口令123");
  await repeat.press("Enter");
  await main.locator(".password-form").waitFor({ state: "detached" });
  await button("修改主密码").click();
  assert.deepEqual(await main.locator(".password-form input").evaluateAll(xs => xs.map(x => x.value.length)), [0, 0, 0]);
  await button("取消").click();
  await main.locator(".password-form").waitFor({ state: "detached" });
  await main.getByLabel("供应商预设", { exact: true }).click();
  await main.getByText("本地 Ollama（零出网）", { exact: true }).last().click();
  assert.equal(await field("审查超时").inputValue(), "4000", "更换供应商不应改写自定义预算");
  assert.equal(await field("输出 token 预算").inputValue(), "120");
  await button("应用建议值").click();
  assert.equal(await field("审查超时").inputValue(), "15000");
  assert.equal(await field("输出 token 预算").inputValue(), "1024");
  console.log("通过 · 拖动图标水平垂直居中，改密校验和表单清空，预设保留手动预算");

  await main.evaluate(() => {
    const base = { ts: new Date().toISOString(), serverId: "A", serverName: "测试节点 A", source: "manual",
      outcome: "ok", ok: true, resultStatus: "success", session: "", requestId: "" };
    window.fixture.audit = [{ ...base, id: 1, action: "ssh_test", detail: "一次测试" },
      { ...base, id: 2, action: "sftp_write", detail: "一次写入" }];
    window.fixture.files = [{ ...base, id: "file-test", path: "/demo/test.conf", sizeBytes: 128, encrypted: true }];
  });
  await nav("审计日志");
  await button("清理审计日志").click();
  const prompt = main.locator(".cleanup-info");
  await prompt.getByText(/其中 1 条/).waitFor();
  await prompt.getByText("取消").click();
  await prompt.waitFor({ state: "detached" });
  assert.equal(await main.evaluate(() => window.fixture.clearAttempts.length), 0);
  await nav("变更记录");
  await button("清理变更记录").click();
  await prompt.getByText("1 条变更事件").waitFor();
  await main.evaluate(() => { window.fixture.clearFailed = true; });
  await button("确认清理").click();
  await prompt.getByRole("alert").waitFor();
  await main.evaluate(() => { window.fixture.clearFailed = false; });
  await button("重新核对").click();
  await button("确认清理").click();
  await main.getByText("暂无变更事件").waitFor();
  await main.getByText("/demo/test.conf").waitFor();
  assert(await button("清理变更记录").isDisabled());
  await nav("审计日志");
  await main.getByText("一次测试").waitFor();
  await button("清理审计日志").click();
  await prompt.getByText("1 条审计日志").waitFor();
  await button("确认清理").click();
  await prompt.waitFor({ state: "detached" });
  assert.deepEqual(await main.evaluate(() => window.fixture.clearAttempts.map(a => a.scope.changesOnly)), [true, true, false]);
  assert(await main.evaluate(() => window.fixture.clearAttempts.every(a => a.expected.selectionHash === "模拟预览摘要")));
  assert.equal(await main.evaluate(() => window.fixture.audit.length), 0);
  console.log("通过 · 清理取消、失败后重新预览、变更与审计相互刷新、文件备份保留");
  await main.evaluate(() => {
    const base = { ts: new Date().toISOString(), serverId: "A", serverName: "测试节点 A", source: "ai",
      outcome: "ok", ok: true, resultStatus: "success", session: "", action: "mcp_exec_command" };
    window.fixture.audit = [{ ...base, id: 3, requestId: "other", detail: "不匹配的记录" },
      { ...base, id: 4, requestId: "selected", detail: "选中的记录" }];
  });
  await main.locator(".audit-page").getByRole("button", { name: "刷新", exact: true }).click();
  await main.getByText("共 2 条记录").waitFor();
  await button("更多筛选").click();
  await field("按请求编号筛选").fill(" selected ");
  assert(await button("清理审计日志").isDisabled(), "筛选尚未查询时不能清理上一次加载的范围");
  await button("查询").click();
  await main.getByText("共 1 条记录").waitFor();
  await button("清理审计日志").click();
  await prompt.getByText("1 条审计日志").waitFor();
  await main.evaluate(() => window.fixture.audit.push({ ...window.fixture.audit[1], id: 5, detail: "预览后新增" }));
  await button("确认清理").click();
  await prompt.waitFor({ state: "detached" });
  await main.getByText("预览后新增").waitFor();
  assert.deepEqual(await main.evaluate(() => window.fixture.audit.map(row => row.id)), [3, 5]);
  assert.equal(await main.evaluate(() => window.fixture.clearAttempts.at(-1).scope.requestId), "selected");
  await main.close();
  console.log("通过 · 仅清理已查询的请求范围，其他请求与预览后到达的同请求日志均保留");
}

async function checkBubbles(context) {
  const pet = await context.newPage();
  await pet.clock.install();
  await pet.setViewportSize({ width: 72, height: 64 });
  await pet.exposeFunction("resizeFloat", async ({ layout }) => {
    const [width, height] = { home: [72, 64], scene: [140, 78], notice: [212, 92], review: [372, 298] }[layout];
    await pet.setViewportSize({ width, height });
  });
  await pet.addInitScript(installTauri, { label: "activity-float", mode: "pet" });
  await pet.goto(origin);
  const button = name => pet.getByRole("button", { name, exact: true });
  const cmd = pet.locator(".approval-command");
  const ask = pet.locator(".ask");
  await pet.locator(".is-pet .desktop-pet").waitFor();
  await checkBicycle(pet);
  // 模拟 GTK 已扩窗、布局回执还没到的过渡帧。
  await pet.setViewportSize({ width: 372, height: 298 });
  const resting = await pet.locator(".is-pet > .desktop-pet").boundingBox();
  assert.deepEqual(resting, { x: 300, y: 234, width: 72, height: 64 });
  await pet.setViewportSize({ width: 72, height: 64 });
  for (const [tool, sky] of [["ssh_connect", "morning"], ["sftp_upload", "sunset"], ["ssh_exec", "moonlight"]]) {
    const event = { id: tool, tool, server: "测试节点", manual: true };
    await pet.evaluate(item => window.fixture.receive("tool-activity", { ...item, phase: "start" }), event);
    await pet.locator(`.coast[data-sky="${sky}"]`).waitFor({ state: "attached" });
    await pet.waitForFunction(() => innerWidth === 140 && innerHeight === 78);
    await checkBicycle(pet, true);
    await pet.evaluate(item => window.fixture.receive("tool-activity", { ...item, phase: "done",
      ok: item.tool !== "ssh_exec", status: item.tool === "ssh_exec" ? "failed" : "success" }), event);
    await pet.locator(tool === "ssh_exec" ? ".weather .rain" : ".weather .stars").first().waitFor({ state: "attached" });
    await pet.clock.fastForward(7000);
    await pet.locator(".coast, .weather").waitFor({ state: "detached" });
    await pet.waitForFunction(() => innerWidth === 72 && innerHeight === 64);
    await checkBicycle(pet);
  }
  console.log("通过 · 连接、上传、执行自动切换天空，成功和异常场景播放后回到透明待机");
  await pet.evaluate(() => {
    window.fixture.receive("float-pet-near", true);
    window.fixture.queue([{ id: "one", command: "第一项" }, { id: "two", command: "第二项" }]);
  });
  await ask.waitFor();
  await checkBicycle(pet);
  assert.equal(await pet.evaluate(() => window.fixture.detailReads), 0, "非交互状态不得读取命令");
  await ask.click();
  await cmd.filter({ hasText: "第一项" }).waitFor();
  await checkBicycle(pet);
  assert.equal(await pet.locator(".targets").count(), 0, "标题已显示的单个目标无需重复");
  await button("批准").click();
  await button("确认批准").waitFor();
  assert.equal(await pet.evaluate(() => window.fixture.decisions.length), 0);
  await pet.evaluate(() => window.fixture.queue([{ id: "one", revision: 1, command: "第一项",
    aiNote: { verdict: "deny", risk: "high", reason: "示例更新", cached: false } }, { id: "two", command: "第二项" }]));
  await pet.getByText("示例更新").waitFor();
  assert.equal(await button("确认批准").count(), 0, "新意见应撤回旧确认");
  await button("下一条审批").click();
  await cmd.filter({ hasText: "第二项" }).waitFor();
  await button("批准").dblclick();
  assert.equal(await pet.evaluate(() => window.fixture.decisions.length), 0, "连击不得直接批准");
  if (!await button("确认批准").count()) await button("批准").click();
  await button("确认批准").click();
  await cmd.filter({ hasText: "第一项" }).waitFor();
  await button("拒绝").click();
  await pet.locator(".is-pet .desktop-pet").waitFor();
  assert.deepEqual(await pet.evaluate(() => window.fixture.decisions), [
    { id: "two", approve: true, revision: 0 }, { id: "one", approve: false, revision: 1 },
  ]);
  await pet.waitForFunction(() => innerWidth === 72 && innerHeight === 64);
  console.log("通过 · 透明桌宠切入气泡，审批绑定请求与最新意见，防连击，处理后回到原尺寸");

  await pet.evaluate(() => window.fixture.approval(true, {
    command: "逐行核对示例\n".repeat(16), preview: { targets: ["测试 1", "测试 2"], changes: "新增内容", truncated: false },
  }));
  await ask.click();
  await cmd.waitFor();
  assert(await button("批准").isDisabled());
  await pet.locator(".approval-body").evaluate(el => { el.scrollTop = el.scrollHeight; });
  await button("批准").click();
  await pet.evaluate(() => window.fixture.receive("vault-locked"));
  await pet.locator(".pelican-approvals").waitFor({ state: "detached" });
  assert(!await pet.locator("body").innerText().then(text => text.includes("逐行核对示例")));
  await pet.evaluate(() => {
    window.fixture.approval(true, { preview: { targets: ["测试节点"], changes: null, truncated: true } });
    window.fixture.receive("vault-unlocked");
  });
  await ask.click();
  await button("去核对").waitFor();
  assert.equal(await button("批准").count(), 0);
  await pet.evaluate(() => window.fixture.approval(false));
  await pet.locator(".is-pet .desktop-pet").waitFor();
  const longName = "测试节点-" + "很长的名称".repeat(5);
  await pet.evaluate(serverName => window.fixture.approval(true, { serverName, expiresAt: new Date(Date.now() + 9000).toISOString() }), longName);
  await ask.click();
  await pet.locator(".targets").getByText(longName, { exact: true }).waitFor();
  await button("批准").click();
  await button("确认批准").waitFor();
  await pet.clock.fastForward(11000);
  await pet.locator(".is-pet .desktop-pet").waitFor();
  assert.equal(await button("确认批准").count(), 0);
  assert.equal(await pet.evaluate(() => window.fixture.decisions.length), 2);
  await pet.evaluate(() => window.fixture.queue([{ id: "a" }, { id: "b" }, { id: "c" }]));
  await ask.click();
  await button("批准").click();
  await button("确认批准").dblclick({ delay: 45 });
  assert.equal(await pet.evaluate(() => window.fixture.decisions.length), 3, "连击确认不能误拒下一项");
  await cmd.filter({ hasText: "测试请求 1" }).waitFor();
  await button("拒绝").dblclick({ delay: 45 });
  assert.equal(await pet.evaluate(() => window.fixture.decisions.length), 4, "连击拒绝不能波及下一项");
  await cmd.filter({ hasText: "测试请求 2" }).waitFor();
  await button("拒绝").click();
  await pet.locator(".is-pet .desktop-pet").waitFor();
  console.log("通过 · 气泡中最后一步的连击不会对下一条请求提交决定");
  await pet.evaluate(() => window.fixture.approval(true, { id: "always", command: "uptime", rememberCount: 1 }));
  await ask.click();
  await button("总是允许").click();
  await pet.getByText(/记住 1 台/).waitFor();
  assert.equal(await pet.evaluate(() => window.fixture.grants.length), 0);
  // 对话框尾巴有意伸出边框。只检查实际操作区是否装得下。
  assert(await pet.locator(".speech footer").evaluate(el => {
    const frame = el.parentElement.getBoundingClientRect();
    const box = el.getBoundingClientRect();
    return el.scrollWidth <= el.clientWidth && box.bottom <= frame.bottom && box.right <= frame.right;
  }));
  await button("确认总是允许").click();
  await pet.locator(".is-pet .desktop-pet").waitFor();
  assert.deepEqual(await pet.evaluate(() => window.fixture.decisions.at(-1)),
    { id: "always", approve: true, revision: 0, alwaysAllow: true });
  console.log("通过 · 鹈鹕确认总是允许时显示目标数量，确认后回到透明桌宠");
  await pet.evaluate(() => {
    window.fixture.layoutFailures.notice = 1;
    window.fixture.approval(true);
  });
  await pet.waitForFunction(() => window.fixture.layoutFailures.notice === 0);
  assert.equal(await pet.evaluate(() => window.fixture.noticeVisibility), "hidden",
    "等待气泡展开时不能在原地多画一辆自行车");
  await pet.clock.runFor(2500);
  assert.deepEqual(await pet.evaluate(() => window.fixture.layouts.slice(-2)), ["notice", "notice"],
    "显示器暂时不可用后应当重试提示布局");
  // 页面时钟不控制 Playwright 异步调整的浏览器窗口，等待尺寸回执后出现的按钮。
  await ask.waitFor();
  assert.equal(await pet.evaluate(() => innerWidth), 212);
  await ask.click();
  await cmd.waitFor();
  await pet.evaluate(() => {
    window.fixture.layoutFailures.notice = 1;
    window.dispatchEvent(new Event("blur"));
  });
  await pet.clock.runFor(2500);
  await ask.waitFor();
  assert.equal(await cmd.count(), 0, "恢复提示不能自动恢复正文");
  assert.equal(await pet.evaluate(() => innerWidth), 212);
  await button("暂时收起提醒").click();
  await pet.waitForFunction(() => innerWidth === 72);
  await pet.locator(".is-pet > .desktop-pet .count").waitFor();
  await pet.evaluate(() => {
    window.fixture.layoutFailures.notice = 3;
    window.fixture.approval(true, { id: "next" });
  });
  await pet.waitForFunction(() => window.fixture.layoutFailures.notice === 2);
  await pet.evaluate(() => window.fixture.receive("vault-locked"));
  await pet.clock.runFor(3500);
  assert.equal(await pet.evaluate(() => window.fixture.layoutFailures.notice), 2, "锁屏后不得重试旧气泡");
  assert.equal(await ask.count(), 0);
  await pet.evaluate(() => {
    window.fixture.layoutFailures.notice = 10;
    window.fixture.receive("vault-unlocked");
  });
  await pet.waitForFunction(() => window.fixture.layoutFailures.notice === 9);
  await pet.clock.runFor(5500);
  assert.equal(await pet.evaluate(() => window.fixture.layoutFailures.notice), 7, "持续失败时最多重试两次");
  await pet.locator(".is-pet > .desktop-pet .count").waitFor();
  console.log("通过 · 短暂无法缩放时恢复提醒，失焦不恢复命令，锁定撤销后续重试");
  await pet.close();
  console.log("通过 · 长命令与变更滚动核对，长目标完整展示，锁定或超时清空，截断预览无法直接批准");
}

async function checkDangerOnlyAndPipeline(context) {
  const main = await context.newPage();
  await main.addInitScript(installTauri, { label: "main" });
  await main.goto(origin);
  await main.locator("nav").getByRole("button", { name: "设置" }).click();
  const area = main.locator("#sec-review");
  const dangerSwitch = area.getByRole("switch", { name: "仅高危命令转人工审批" });
  const enabledSwitch = area.getByRole("switch", { name: "启用 AI 审查" });
  const save = area.getByRole("button", { name: "保存 AI 审查配置" });
  const confirm = main.getByRole("button", { name: "我已了解风险，确认开启" });
  await dangerSwitch.waitFor();
  assert.equal(await dangerSwitch.getAttribute("aria-checked"), "false");
  await dangerSwitch.click();
  await main.getByText("权限边界说明", { exact: true }).waitFor();
  await main.getByRole("button", { name: "取消", exact: true }).click();
  await confirm.waitFor({ state: "hidden" });
  assert.equal(await dangerSwitch.getAttribute("aria-checked"), "false");
  await dangerSwitch.click();
  await confirm.click();
  assert.equal(await dangerSwitch.getAttribute("aria-checked"), "true");
  await save.click();
  assert.deepEqual(await main.evaluate(() => window.fixture.dangerOnlyChange), ["dangerous_only", true]);
  await enabledSwitch.click();
  await save.click();
  await enabledSwitch.click();
  assert.equal(await dangerSwitch.getAttribute("aria-checked"), "false", "重新启用 AI 审查后应恢复保守默认");

  // 任务中心 5 阶段流水线与 AI 审查过程可视化
  await main.evaluate(() => {
    const id = "vis-demo-1";
    const ts = new Date().toISOString();
    window.fixture.receive("tool-activity", {
      id, phase: "start", tool: "exec_command", server: "生产节点 A", detail: "curl -fsS http://127.0.0.1:8080/health",
    });
    window.fixture.receive("task-stage", {
      requestId: id, stage: "gate", status: "passed", title: "接入校验通过", summary: "检查通过", ts,
    });
    window.fixture.receive("task-stage", {
      requestId: id, stage: "static_guard", status: "warn", title: "静态规则需确认", summary: "静态规则 · curl", ts,
      meta: { staticVerdict: "approval", contextual: true },
    });
    window.fixture.receive("task-stage", {
      requestId: id, stage: "ai_review", status: "running", title: "AI 审查中", summary: "模型 deepseek-chat", ts,
      meta: { model: "deepseek-chat", staticVerdict: "approval", threshold: "dangerous_only" },
    });
  });
  await main.locator(".activity-track").getByText(/AI 审查中/).waitFor();
  await main.locator("nav").getByRole("button", { name: "任务中心" }).click();
  await main.locator(".tasks-page").getByRole("region", { name: "任务执行流水线" }).waitFor();
  await main.locator(".tasks-page").getByRole("region", { name: "AI 审查过程" }).waitFor();
  await main.locator(".tasks-page").getByText("推理中…").waitFor();

  await main.evaluate(() => {
    const id = "vis-demo-1";
    const ts = new Date().toISOString();
    window.fixture.reviewsByRequest = {
      [id]: [{
        id: 1, ts, requestId: id, tool: "exec_command", serverName: "生产节点 A",
        commandDigest: "curl -fsS http://127.0.0.1:8080/health",
        staticVerdict: "approval", aiVerdict: "allow", finalVerdict: "allow",
        risk: "low", reason: "只读本机 HTTP 健康检查", categories: [],
        model: "deepseek-chat", latencyMs: 320, tokensIn: 180, tokensOut: 32,
        attempts: 1, tokenBudget: 1024, budgetRetried: false, cached: false, error: "",
      }],
    };
    window.fixture.receive("task-stage", {
      requestId: id, stage: "ai_review", status: "passed", title: "AI 自动放行",
      summary: "只读本机 HTTP 健康检查", ts,
      meta: {
        staticVerdict: "approval", aiVerdict: "allow", finalVerdict: "allow",
        risk: "low", model: "deepseek-chat", latencyMs: 320, tokensIn: 180, tokensOut: 32,
        attempts: 1, tokenBudget: 1024, policyMode: "ai_cleared", threshold: "dangerous_only",
      },
    });
    window.fixture.receive("task-stage", {
      requestId: id, stage: "approval", status: "skipped", title: "AI 核验免审",
      summary: "仅高危模式下 AI 确认安全，已跳过人工审批", ts,
    });
    window.fixture.receive("task-stage", {
      requestId: id, stage: "execute", status: "passed", title: "执行完成",
      summary: "success · 退出码 0", ts,
    });
    window.fixture.receive("tool-activity", {
      id, phase: "done", tool: "exec_command", server: "生产节点 A",
      detail: "curl -fsS http://127.0.0.1:8080/health", ok: true, status: "success",
    });
  });
  await main.locator(".tasks-page").getByText("AI 核验通过·已免审").waitFor();
  await main.locator(".tasks-page .node-badge", { hasText: "AI 核验免审" }).waitFor();
  await main.locator(".tasks-page .xray-reason", { hasText: "只读本机 HTTP 健康检查" }).waitFor();
  await main.locator(".tasks-page").getByText("320 ms").waitFor();
  await main.close();
  console.log("通过 · 仅高危转人工开关确认流程与任务中心 5 阶段/AI 审查过程可视化");
}

async function checkSpatialServerRoom3D(context) {
  const main = await context.newPage();
  await main.setViewportSize({ width: 1280, height: 800 });
  await main.addInitScript(() => localStorage.removeItem("serverdesk.serversView"));
  await main.addInitScript(installTauri, { label: "main" });
  await main.goto(origin);
  const stage = main.locator(".server-room-stage");
  await stage.waitFor();
  await main.waitForFunction(() => document.querySelector(".server-room-stage")?.getAttribute("data-stage-mode") === "interactive");
  const isFallback = await stage.getAttribute("data-renderer") === "fallback";
  if (isFallback) {
    await main.locator(".optical-grid-pane").waitFor();
    const cards = main.locator(".optical-card");
    assert.equal(await cards.count(), 2, "降级光学网格视图应渲染全部测试服务器");
  } else {
    await main.locator(".rack-plaque").first().waitFor();
    const blades = main.locator(".blade-plate");
    await blades.first().waitFor();
    assert.equal(await blades.count(), 2, "3D 机房应渲染全部测试服务器刀片");
    assert.equal(await stage.getAttribute("data-connected-fibers"), "2", "两台已连接服务器均应建立 3D 发光光纤");
    assert.equal(await main.locator(".detail-name").isVisible(), false, "进入服务器页不应默认打开服务器详情");
    assert.equal(await main.locator("nav").getByRole("button", { name: "审批中心" }).count(), 0, "左侧导航不应再保留审批中心");
    await main.waitForFunction(() => document.querySelector(".server-room-stage")?.getAttribute("data-pelican-patrol") === "active");
    assert.equal(await main.locator(".pelican-patrol-pill").count(), 0, "3D 巡查鹈鹕不应展示常驻文字说明气泡");
    // 点击机柜铭牌进入正面独显聚焦视角，验证仅当前机架铭牌可见，再点击「返回全景」恢复全景
    await main.locator(".rack-plaque-btn").first().click();
    await main.waitForFunction(() => Boolean(document.querySelector(".server-room-stage")?.getAttribute("data-focused-rack")));
    await main.locator(".rack-focus-bar").waitFor();
    assert.equal(await main.locator(".rack-plaque").evaluateAll(els => els.filter(el => el.style.opacity !== "0").length), 1, "聚焦单机架时应仅显示当前机架铭牌");
    await main.getByRole("button", { name: "返回全景", exact: true }).click();
    await main.waitForFunction(() => document.querySelector(".server-room-stage")?.getAttribute("data-focused-rack") === "");
    // 推送新审批时应直接从「AI 核心中枢」光球冒出浮窗，收起后点击光球铭牌可重新展开
    await main.evaluate(() => window.fixture.approval(true, { id: "nexus-pop", serverName: "测试节点 B", command: "systemctl status nginx" }));
    const portal = main.locator(".nexus-approval-portal");
    await portal.getByText("systemctl status nginx").waitFor();
    await portal.getByRole("button", { name: "收起审批窗口" }).click();
    await portal.waitFor({ state: "detached" });
    await main.locator(".nexus-plaque.is-warn").click();
    await portal.getByText("systemctl status nginx").waitFor();
    await portal.getByRole("button", { name: "收起审批窗口" }).click();
    await portal.waitFor({ state: "detached" });
    await main.evaluate(() => window.fixture.approval(false));
    // 点击刀片 B 触发选中抽拉、自动聚焦对应机架与详情展开
    const bladeB = blades.filter({ hasText: "测试节点 B" });
    await bladeB.click();
    await main.locator(".blade-plate.is-pulled").filter({ hasText: "测试节点 B" }).waitFor();
    await main.waitForFunction(() => Boolean(document.querySelector(".server-room-stage")?.getAttribute("data-focused-rack")));
    await main.locator(".detail-name").filter({ hasText: "测试节点 B" }).waitFor();
    // 切换刀片 A 连接开关断开，实时减少连接光纤数量
    const toggleA = blades.filter({ hasText: "测试节点 A" }).getByRole("switch");
    await toggleA.click();
    await main.waitForFunction(() => document.querySelector(".server-room-stage")?.getAttribute("data-connected-fibers") === "1");
    // 触发 AI MCP 实时脉冲
    await main.evaluate(() => {
      window.fixture.receive("tool-activity", {
        id: "pulse-demo-1", phase: "start", tool: "exec_command", server: "测试节点 B", detail: "uptime",
      });
    });
    await main.waitForFunction(() => document.querySelector(".server-room-stage")?.getAttribute("data-pulsing") === "true");
    // 900x600 窄窗无横向溢出
    await main.setViewportSize({ width: 900, height: 600 });
    assert(await main.evaluate(() => document.documentElement.scrollWidth <= innerWidth), "900x600 窗口不应出现横向滚动条");
  }
  // 切换到任务中心后 3D 舞台进入 ambient 环境模式，且页面容器必须完全可见（opacity=1）
  await main.locator("nav").getByRole("button", { name: "任务中心", exact: true }).click();
  await main.locator(".tasks-page").waitFor();
  await main.waitForFunction(() => document.querySelector(".server-room-stage")?.getAttribute("data-stage-mode") === "ambient");
  await main.waitForFunction(() => {
    const el = document.querySelector(".tasks-page");
    return el && getComputedStyle(el).opacity === "1";
  });
  // 锁定保险库后进入 locked 匿名模式且 DOM 不泄露任何服务器名或待审批内容
  await main.evaluate(() => window.fixture.approval(true, { id: "lock-check", serverName: "测试节点 A", command: "cat /etc/hosts" }));
  await main.locator("nav").getByRole("button", { name: "服务器", exact: true }).click();
  await main.locator(".nexus-approval-portal").waitFor();
  await main.locator(".nav-lock").click();
  await main.waitForFunction(() => document.querySelector(".server-room-stage")?.getAttribute("data-stage-mode") === "locked");
  assert.equal(await main.locator(".blade-plate, .rack-plaque, .nexus-approval-portal, .pelican-patrol-pill").count(), 0, "锁屏状态下不得渲染任何机柜、服务器面板、审批浮窗或巡查气泡");
  const bodyText = await main.locator("body").innerText();
  assert(!bodyText.includes("测试节点 A") && !bodyText.includes("测试节点 B") && !bodyText.includes("cat /etc/hosts"), "锁屏状态下不得泄露服务器名称或待审批命令");
  await main.close();
  console.log(`通过 · 3D 机房空间舞台（${isFallback ? "fallback 降级模式" : "WebGL 3D 模式"}）、刀片抽拉/开关/光纤脉冲、ambient 切换及锁屏匿名隔离正常`);
}

async function checkWindowsDropdownMenu(context) {
  const winPage = await context.newPage();
  await winPage.setViewportSize({ width: 1280, height: 800 });
  await winPage.addInitScript(installTauri, { label: "main", platform: "Win32" });
  await winPage.goto(origin);
  const trigger = winPage.locator(".app-menu .menu-trigger");
  await trigger.waitFor();
  await trigger.click();
  const panel = winPage.locator("#win-app-menu.menu-panel");
  await panel.waitFor();
  const items = panel.locator("button[role='menuitem']");
  assert.equal(await items.count(), 3, "Windows 下拉菜单应包含 3 个操作项");
  const rects = await items.evaluateAll(els => els.map(el => el.getBoundingClientRect().toJSON()));
  assert(rects[1].top >= rects[0].bottom - 1 && rects[2].top >= rects[1].bottom - 1, "Windows 菜单项应纵向堆叠为下拉菜单");
  await winPage.keyboard.press("Escape");
  await panel.waitFor({ state: "detached" });
  await winPage.close();
  console.log("通过 · Windows 右上角下拉菜单垂直展开、层级正常且可用 Esc 收起");
}

const browser = await chromium.launch({
  executablePath: process.env.PLAYWRIGHT_CHROME_PATH || undefined,
  args: ["--mute-audio"],
});
try {
  const context = await browser.newContext({ locale: "zh-CN", reducedMotion: "reduce", serviceWorkers: "block" });
  const errors = [];
  context.on("page", page => page.on("pageerror", error => errors.push(error.message)));
  context.setDefaultTimeout(8000);
  await serveInMemory(context);
  await checkLowRisk(context);
  await checkAccountAndHistory(context);
  await checkLinuxPetAudio(context);
  await checkBubbles(context);
  const pelican = await context.newPage();
  await pelican.setViewportSize({ width: 216, height: 156 });
  await pelican.clock.install();
  await pelican.addInitScript(installTauri, { label: "activity-float" });
  await pelican.goto(origin);
  await pelican.locator(".status-title").filter({ hasText: "2 台已连接" }).waitFor();
  await checkCompact(pelican);
  const main = await context.newPage();
  await pelican.exposeFunction("toMain", page => main.evaluate(page => window.fixture.receive("navigate", page), page));
  await main.exposeFunction("toFloat", (event, payload) =>
    pelican.evaluate(([event, payload]) => window.fixture.receive(event, payload), [event, payload]));
  await main.addInitScript(installTauri, { label: "main", legacyChime: "coin" });
  await main.goto(origin);
  await checkReceipts(main, pelican);
  await checkModes(main, pelican);
  await checkChimes(main, pelican);
  await checkReview(main);
  await checkShortcuts(main, pelican);
  await checkReopen(pelican);
  await checkPetSnapshot(context);
  await checkApprovalFailures(context);
  await checkHealth(context);
  await checkWorkbench(context);
  await checkNativeChime(context);
  await checkDangerOnlyAndPipeline(context);
  await checkSpatialServerRoom3D(context);
  await checkWindowsDropdownMenu(context);
  assert.deepEqual(errors, [], "页面出现未处理异常");
} finally {
  await browser.close();
}
