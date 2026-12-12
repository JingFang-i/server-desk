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
function installTauri(label) {
  const servers = ["A", "B"].map(id => ({
    id, name: "测试节点 " + id, host: id.toLowerCase() + ".invalid", port: 22, username: "demo",
    auth: { type: "password", password: "" }, tags: [], allowAi: false,
    createdAt: new Date().toISOString(), updatedAt: new Date().toISOString(),
  }));
  const handlers = new Map(), listeners = new Map(), requests = new Map();
  let next = 0, unlocked = true, approvals = [];
  function receive(event, payload) {
    if (event === "vault-locked") unlocked = false;
    if (event === "vault-unlocked") unlocked = true;
    for (const [id, args] of listeners) {
      if (args.event === event) handlers.get(args.handler)?.({ id, event, payload });
    }
  }
  window.fixture = {
    receive, requests, delivered: [], resizing: [],
    approval(show) {
      approvals = show ? [{ id: "pending", expiresAt: new Date(Date.now() + 90000).toISOString() }] : [];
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
        case "vault_status": return { initialized: true, unlocked, autoLockMinutes: 15, keychainAutoUnlock: false };
        case "vault_lock": receive("vault-locked"); return;
        case "vault_unlock": unlocked = true; return;
        case "list_servers": return { servers: structuredClone(servers), errors: [] };
        case "ssh_status": return servers.map(s => ({ serverId: s.id, status: "connected" }));
        case "ssh_exec":
          return new Promise(resolve => requests.set(args.serverId, { id: args.taskId, resolve }));
        case "audit_failures": return 0;
        case "audit_page": return { entries: [], total: 0, page: 1, pageSize: args.pageSize };
        case "approval_notification_permission": return "granted";
        case "approvals_pending": return approvals;
        case "get_float_enabled": return true;
        case "get_float_preferences": return { opacity: 100, alwaysOnTop: true, autoCompact: true };
        case "float_parking":
          window.fixture.resizing.push(args.mode);
          return args.mode === "compact";
        default: return null;
      }
    },
  };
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
  await close();
  await start("B");
  await finish("A", "success");
  assert.equal(await main.locator(".execout").count(), 0, "A 的输出串入了 B");
  assert(await command.isDisabled(), "A 的回执提前解除了 B 的执行状态");
  await finish("B", "unknown");
  await main.locator(".execout").getByText("远端结果未知").waitFor();
  assert.match(await main.locator(".execout").innerText(), /模拟输出-B/);
  await pelican.locator(".status-title").filter({ hasText: "远端结果未知" }).waitFor();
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
  await main.getByLabel("主密码", { exact: true }).fill("fixture-only");
  await main.getByRole("button", { name: "解锁保险库" }).click();
  await pelican.locator(".status-title").filter({ hasText: "2 台已连接" }).waitFor();
  await finish("A", "unknown");
  await nav("任务中心");
  await main.getByText("暂无新任务").waitFor();
  assert.equal(await tasks.count(), 0);
  await pelican.getByRole("button", { name: "近期活动" }).click();
  await pelican.getByText("暂无活动").waitFor();
  assert.equal(await pelican.locator(".history-list details").count(), 0);
  console.log("通过 · 重新解锁后，旧任务的迟到回执未重现");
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
  await pelican.addInitScript(installTauri, "activity-float");
  await pelican.goto(origin);
  await pelican.locator(".status-title").filter({ hasText: "2 台已连接" }).waitFor();
  await checkCompact(pelican);
  const main = await context.newPage();
  await main.exposeFunction("toFloat", (event, payload) =>
    pelican.evaluate(([event, payload]) => window.fixture.receive(event, payload), [event, payload]));
  await main.addInitScript(installTauri, "main");
  await main.goto(origin);
  await checkReceipts(main, pelican);
  assert.deepEqual(errors, [], "页面出现未处理异常");
} finally {
  await browser.close();
}
