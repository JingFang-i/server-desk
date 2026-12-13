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
function installTauri({ label, mode = "classic", deferNear = false, chime = null, legacyChime }) {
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
  window.fixture = {
    receive, requests, delivered: [], resizing: [], status: null, rejectPet: false,
    alerts, interrupted: false, deferSummary: false,
    chimeCalls: [], rejectChimeSave: false, rejectPreview: false,
    expandFailures: 0, rejectCompact: false, statusAttempts: 0, rejectNextStatus: false, deferVault: false,
    approval(show) {
      approvals = show ? [{ id: "pending", serverName: "测试节点", command: "测试请求",
        expiresAt: new Date(Date.now() + 90000).toISOString() }] : [];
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
        case "list_servers": return { servers: structuredClone(servers), errors: [] };
        case "ssh_status": return servers.map(s => ({
          serverId: s.id, status: s.id === "A" && window.fixture.interrupted ? "interrupted" : "connected",
        }));
        case "ssh_exec":
          return new Promise(resolve => requests.set(args.serverId, { id: args.taskId, resolve }));
        case "audit_failures": return 0;
        case "audit_page": return { entries: [], total: 0, page: 1, pageSize: args.pageSize };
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
        case "play_alert_sound":
          window.fixture.chimeCalls.push(["试听", chime]);
          if (window.fixture.rejectPreview) throw new Error("无法播放");
          return;
        case "approval_notification_test":
          window.fixture.chimeCalls.push(["测试", chime]);
          return "测试通知已受理";
        case "approvals_pending": return label === "main" && unlocked ? approvals
          : approvals.map(({ id, expiresAt }) => ({ id, expiresAt }));
        case "pelican_approvals": {
          const rows = structuredClone(approvals);
          if (window.fixture.deferSummary) {
            window.fixture.deferSummary = false;
            return new Promise(resolve => { window.fixture.finishSummary = () => resolve(rows); });
          }
          return rows;
        }
        case "show_main_window": return window.toMain(args.page);
        case "plugin:window|is_focused": return document.hasFocus();
        case "guard_info": return { deny: [], approval: [], whitelist: [], strictGroups: [] };
        case "ai_review_info": return { enabled: false, systemPrompt: "", defaultSystemPrompt: "" };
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

async function checkCompact(pelican) {
  async function idle() {
    await pelican.mouse.move(300, 300);
    // Chromium 无头窗口覆盖整个视口，移出边界时不保证投递 mouseleave。
    await pelican.locator(".float-root").dispatchEvent("mouseleave");
    await pelican.clock.fastForward(31000);
    await pelican.locator(".is-compact .parking-tab").waitFor();
  }
  await idle();
  await pelican.locator(".parking-tab").hover();
  await pelican.locator(".rider").waitFor();
  await idle();
  await pelican.evaluate(() => window.fixture.approval(true));
  await pelican.getByRole("button", { name: /1 条待审批/ }).first().waitFor();
  await pelican.locator(".is-answering .rider").waitFor();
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
  await pelican.locator(".rider").waitFor();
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
  console.log("通过 · A 的延迟回执不影响 B，未知结果同步到任务中心和鹈鹕");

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
  await queue.locator(".approval-row").filter({ hasText: "测试请求" }).waitFor();
  await pelican.clock.fastForward(72000);
  await checkStatus(pelican, "urgent", 1);
  await queue.locator("time.urgent").waitFor();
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

async function checkShortcuts(main, pelican) {
  await pelican.bringToFront();
  await pelican.evaluate(() => {
    window.fixture.deferSummary = true;
    window.fixture.approval(true);
  });
  await pelican.locator(".badge").click();
  await pelican.waitForFunction(() => window.fixture.finishSummary !== undefined);
  await pelican.evaluate(() => {
    window.dispatchEvent(new Event("blur"));
    window.fixture.finishSummary();
  });
  await pelican.getByText("点击面板查看待审批请求").waitFor();
  assert.equal(await pelican.locator(".approval-row").count(), 0);
  await pelican.evaluate(() => window.dispatchEvent(new Event("focus")));
  const item = pelican.locator(".approval-row");
  await item.filter({ hasText: "测试请求" }).waitFor();
  await main.evaluate(() => window.fixture.approval(true));
  await item.click();
  await main.locator(".approval-item.is-target:focus").filter({ hasText: "测试请求" }).waitFor();
  await main.evaluate(() => window.fixture.approval(false));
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
  await main.evaluate(() => window.fixture.approval(true));
  await main.getByText("「测试节点」请求执行：测试请求").waitFor();
  await main.clock.fastForward(31000);
  assert.deepEqual(await main.evaluate(() => window.fixture.chimeCalls), [["读取", "bubble"]]);
  await main.close();
  console.log("通过 · 已存音色优先，审批弹卡和轮询不会再次请求播放");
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

const browser = await chromium.launch({ args: ["--mute-audio"] });
try {
  const context = await browser.newContext({ locale: "zh-CN", reducedMotion: "reduce", serviceWorkers: "block" });
  const errors = [];
  context.on("page", page => page.on("pageerror", error => errors.push(error.message)));
  context.setDefaultTimeout(8000);
  await serveInMemory(context);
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
  await checkShortcuts(main, pelican);
  await checkReopen(pelican);
  await checkPetSnapshot(context);
  await checkNativeChime(context);
  assert.deepEqual(errors, [], "页面出现未处理异常");
} finally {
  await browser.close();
}
