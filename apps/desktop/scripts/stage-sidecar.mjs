#!/usr/bin/env node
// 把 MCP sidecar 复制为 Tauri 一等公民 sidecar（bundle.externalBin）：
// src-tauri/binaries/serverdesk-mcp-<target-triple>[.exe]
// bundler 会把它装到主程序旁边并随整包自动签名/公证（macOS 含 hardened runtime
// 与安全时间戳——此前放在 Resources 资源目录里的裸二进制需要手工签名，
// 公证还会因缺 hardened runtime 而 Invalid）。
// 路径按脚本自身位置解析，与调用方 CWD 无关。
import { copyFileSync, existsSync, mkdirSync, readFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const appDir = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const workspace = resolve(appDir, "../..");
const host = execFileSync("rustc", ["-vV"], { encoding: "utf8" }).match(/host:\s*(\S+)/)?.[1];
if (!host) throw new Error("无法确认本机 Rust 平台");
const triple = process.env.TAURI_ENV_TARGET_TRIPLE || host;
if (!/^[a-zA-Z0-9_-]+$/.test(triple)) throw new Error("无效的目标平台");
const ext = triple.includes("windows") ? ".exe" : "";
const profile = process.argv.includes("--debug") ? "debug" : process.argv.includes("--release") ? "release" :
  (process.env.TAURI_ENV_TARGET_DIR_BASE || "release");
if (!["debug", "release"].includes(profile)) throw new Error("请明确指定 --debug 或 --release");
const target = resolve(workspace, process.env.CARGO_TARGET_DIR || "target");
const src = join(target, triple === host ? "" : triple, profile, "serverdesk-mcp" + ext);
const dest = join(appDir, "src-tauri", "binaries", "serverdesk-mcp-" + triple + ext);

// tauri-build 会把 externalBin 复制到目标目录，可能覆盖 cargo 刚编好的同名文件。
// 先验证实际进程的握手和清单，严禁把占位文件或旧版工具清单带入应用。
if (!existsSync(src)) {
  throw new Error("缺少 MCP 入口，请先编译对应平台及模式的 serverdesk-mcp\n" + src);
}
if (host === triple) {
  const requests = [
    { jsonrpc: "2.0", id: 1, method: "initialize", params: {
      protocolVersion: "2024-11-05", capabilities: {}, clientInfo: { name: "serverdesk-build", version: "1" },
    } },
    { jsonrpc: "2.0", method: "notifications/initialized" },
    { jsonrpc: "2.0", id: 2, method: "tools/list" },
  ];
  // 仅调用协议发现接口，不触发桌面 IPC 或资产访问。并发回复允许顺序不同。
  const replies = execFileSync(src, [], {
    encoding: "utf8", input: requests.map(r => JSON.stringify(r)).join("\n") + "\n",
    timeout: 15000, maxBuffer: 1024 * 1024, windowsHide: true,
  }).trim().split(/\r?\n/).map(line => JSON.parse(line));
  const info = replies.find(r => r.id === 1)?.result?.serverInfo;
  const tools = replies.find(r => r.id === 2)?.result?.tools;
  const version = JSON.parse(readFileSync(join(appDir, "src-tauri", "tauri.conf.json"), "utf8")).version;
  const shared = readFileSync(join(workspace, "crates/shared/src/lib.rs"), "utf8");
  const names = shared.match(/pub const MCP_TOOL_NAMES[^=]*=\s*&\[([^\]]+)\]/)?.[1] ?? "";
  const expected = Array.from(names.matchAll(/"([a-z_]+)"/g), m => m[1]);
  if (info?.name !== "serverdesk" || info.version !== version || !Array.isArray(tools) ||
      !expected.length || new Set(expected).size !== expected.length ||
      tools.length !== expected.length || tools.some((t, i) => t.name !== expected[i])) {
    throw new Error("MCP 入口与桌面端不匹配。需要 " + version + " 和 " + expected.length +
      " 个工具，实际 " + info?.version + " 和 " + tools?.length + " 个工具。请重新编译 serverdesk-mcp。");
  }
  console.log("已验证 ServerDesk MCP " + version + " 的 " + tools.length + " 个工具");
} else {
  console.warn("交叉编译无法在宿主机验证握手，请在目标平台验证 MCP 入口。");
}
mkdirSync(dirname(dest), { recursive: true });
copyFileSync(src, dest);
console.log("sidecar 已暂存 " + dest);
