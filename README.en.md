<img src="apps/desktop/src-tauri/icons/128x128.png" width="80" height="80" align="right" alt="ServerDesk app icon">

# ServerDesk

[简体中文](README.md) · **English** · [Download](https://github.com/JingFang-i/server-desk/releases) · [Quick start](#quick-start) · [Connect an MCP client](#connect-an-mcp-client) · [Local development](#local-development)

ServerDesk manages servers from your desktop. Check a group of Linux hosts yourself or let an AI client use the Model Context Protocol (MCP) to collect evidence, investigate incidents, and propose a recovery plan. ServerDesk keeps SSH credentials on your computer, enforces your access rules, and records approvals and outcomes.

> **Which hosts are running out of disk space? Did the last fix work?**
>
> Start in the Operations Center to find affected hosts. Open the AI Workbench to compare root filesystem usage and inode counts. After the change, check against the original sample to see which metrics recovered, which are still abnormal, and which need more evidence.

This guide covers the **0.3.4 source tree**. Desktop targets include macOS 14+ on Apple Silicon, Windows 10/11 on x64, and Linux on x64 (Debian 12 and Ubuntu 22.04+). Check the version and architecture on the release page before downloading.

## Quick start

Start with one test host. **Health checks and local investigations work without a model or an external AI client.** Chinese labels below match the desktop interface.

1. **Add a test host.** Set a vault master password on first launch. Go to Servers → Add server (服务器 → 新增服务器). Enter the name, address, port, and username. Select password or SSH key authentication and save. The form enables Allow AI (允许 AI) by default. Keep it on only for hosts you authorize.
2. **Verify SSH.** Select the saved host and click SSH 测试. ServerDesk records the host key fingerprint on the first connection to a saved host and rejects later mismatches. The connection test in the new server form checks the handshake and authentication without saving a fingerprint.
3. **Review permissions.** For a first run, enable Read-only mode (只读模式) under Settings → Advanced AI policy (设置 → AI 高级策略) and select 保存高级策略 to save. Check each host's permission and confirm that 允许 AI 通过 MCP 操作服务器 is enabled under 设置 → MCP 接入. Desktop health checks and investigations also require both permissions.
4. **Run a health check.** In the Operations Center (运维中心), filter the host list and click 一键巡检. The first sample establishes a baseline for load per core, memory, root disk usage, root inode usage, swap, and failed services. Subsequent checks show what changed.
5. **Investigate and verify.** Open AI Workbench → Investigate (AI 工作台 → 智能排查), select hosts, enter a goal, and confirm the scope before clicking 开始排查. After addressing the issue, return to the Operations Center and select 单机复查 to check the host again. Missing data or a failed connection leaves the result unconfirmed.

Hosts in strict groups are excluded from health checks, workbench investigations, and scheduled monitoring. Use `server_status` to request human approval for each host individually.

## From detection to recovery

| Goal | Where to look | What you get |
| --- | --- | --- |
| Prioritize hosts | Operations Center | Six metrics, sample times, and changes by severity. A single MCP health check accepts up to 20 hosts. The desktop app can split a larger selection into batches. |
| Investigate a cause | AI Workbench → Investigate | Up to 8 hosts and 4 extra read-only checks per host. Reports distinguish observations, correlations, and hypotheses that still need testing. |
| Identify recurring issues | Incident Center (事件中心) | Ongoing alerts are grouped with related observations, past fixes, and capacity warnings. Acknowledging an incident keeps it open until recovery is verified. |
| Assess the impact | Application topology (应用拓扑) | Register applications, systemd units, TCP ports, and upstream dependencies to see which downstream services may be affected. |
| Trace an operation | Tasks, audit log, and change history (任务中心、审计日志、变更记录) | Follow a request ID through approvals, per-host results, and file backups. Recovery history (修复记录) shows service starts and conditional rollbacks. |

### Describe the goal in one sentence

The workbench matches host, group, application, and service names locally. Substitute your registered names in these examples or select the hosts yourself.

- **“Check disk usage in staging”** selects the staging group and storage checks. Confirm the selection before collecting data.
- **“Show incidents today”** filters local records without opening a new SSH connection.
- **“Show topology for Orders”** opens the dependency map for the registered Orders application.
- **“Verify web-01”** rechecks the host metrics and registered services.

To hand off a report without host identifiers, copy the summary (交接摘要). To continue with an external AI client, use 复制排查任务 in the Operations Center. This copies the asset ID, sample time, metrics, and baseline ID when available.

### Schedule read-only monitoring

Under 运维中心 → 值守设置, choose up to 20 hosts and an interval of 5, 15, 30, or 60 minutes. Basic monitoring groups changes into notifications without calling a model. Enable enhanced monitoring (增强值守) in the workbench to check registered services and collect more evidence when an issue changes. Background model requests require separate consent.

Monitoring is off by default. It runs while the app is open, the vault is unlocked, and access is authorized. Recent valid samples help estimate whether root disk or inode usage could reach 95% within 24 hours. Use this forecast to schedule a follow-up check.

### Request recovery for a stopped service

Enable 允许为本业务单元申请启动与条件回退 only for a service you intend to start. Recovery requires a registered, stopped, standalone systemd service whose main process listens directly on the verification port. Read-only mode blocks starts.

1. Select the service in Application topology and click 修复预演. ServerDesk checks the unit, port, dependencies, and access rules. A successful preview produces a single-use plan valid for **5 minutes**.
2. Click 提交人工审批 and review the start and rollback conditions in the Approval Center (审批中心). Every attempt requires human approval. An unanswered request is rejected after **120 seconds**. ServerDesk checks the conditions again after approval.
3. Two consecutive checks must confirm that the same main process owns the listening port. If the same instance consistently fails to listen and all conditions still hold, ServerDesk performs the authorized stop and verifies the result. A changed identity, lost connection, or uncertain outcome requires manual review.

> **Rollback only restores the stopped process state.** It cannot undo application writes, sent messages, or other side effects. Once the port check passes, verify business requests and data integrity as appropriate.

## Connect an MCP client

Keep ServerDesk running and the vault unlocked. Under Settings → MCP access (设置 → MCP 接入), click 复制配置 to copy the client configuration. If your client accepts `mcpServers`, merge the JSON into its configuration. For other clients, select standard input and output (stdio), use the generated `command` as the executable, and leave the arguments empty.

For example, if you installed ServerDesk in Applications on macOS, add the following to `~/.codex/config.toml` for Codex. Update the existing entry if you already have one. For other installation locations, use the executable path shown by ServerDesk.

```toml
[mcp_servers.serverdesk]
command = "/Applications/ServerDesk.app/Contents/MacOS/serverdesk-mcp"
args = []
```

Keep SSH passwords, private keys, the vault password, and local connection tokens out of the client configuration. **Connect only clients you trust.** `list_servers` lists the name, address, port, username, group, tags, and AI permission of every registered host. Turning off Allow AI blocks remote operations on that host. Its inventory details remain visible.

### Verify the connection

1. Reconnect the ServerDesk MCP server in your client. In 0.3.4, `tools/list` should return **23 tools**, including `inspect_health` and `investigate`. Tool discovery does not contact your hosts.
2. Ask the client to call `inspect_health` with `{"mode":"inbox"}`. This reads local records and checks that the client can reach the unlocked desktop app. An empty list may simply mean no samples have been collected.
3. For fresh measurements, specify a host or group. Try a request like this in your AI client.

> Run a read-only health check on the staging group. List hosts with warnings or missing data. Investigate disk warnings and separate confirmed facts from possible causes. Recommend the next check without making any changes.

If you still see only 17 tools after upgrading, let active tasks finish. Check the executable path and reconnect ServerDesk MCP. Restart the client if it has no reconnect option.

### Tool reference

| Purpose | Tools | Behavior |
| --- | --- | --- |
| Inventory | `list_servers` | Return asset IDs, host details, and permissions. Login passwords and private keys stay in ServerDesk. |
| Health | `inspect_health` | Read local history by default. Use `check` for a group or list of IDs. Pass `baseline_id` to compare one host with an earlier sample. |
| Investigation | `investigate` | Follow up on evidence with fixed read-only checks. Use `full` for load, memory, root storage, and services, or `verify` for a follow-up. This tool makes no additional model calls. |
| Incidents | `list_incidents` | Read local incidents, recurrences, correlations across hosts, capacity warnings, and confirmed lessons. |
| Topology | `service_topology` | Read registered service IDs, recent results, and dependencies visible within the selected scope. |
| Preview | `plan_recovery` | Check start conditions and return blockers or a single-use plan. |
| Recovery | `apply_recovery` | Submit a plan for human approval and track the start, verification, and conditional rollback. |
| Host status | `server_status` | Inspect uptime, CPU count, load, memory, and disk usage. |
| Files | `list_files`, `read_file` | List directories and read permitted files. |
| Logs | `tail_log`, `log_search` | Read recent lines or search logs. |
| Services | `list_services`, `port_check` | Inspect systemd services or check a port. |
| Commands | `exec_command`, `exec_batch` | Run a command on one or more hosts under the configured approval rules. Results are recorded per host. |
| Transfers | `upload_file`, `download_file` | Uploads require approval. Downloads go to a managed local directory. |
| Writes | `append_file`, `write_file` | Append text, create a file, or replace one with human approval. |
| File recovery | `list_file_backups`, `restore_file` | List pre-write backups and request approval to restore a specific copy. |
| Receipts | `get_call_status` | Look up the outcome using the original `request_id`. |

**Check the receipt after a disconnect.** You can generate a UUID before a call and pass it as `request_id`. Reusing the ID within seven days returns the existing status. If the result is `unknown` or `not_found`, check the audit log and remote state before retrying. For a fresh measurement, use a new request ID. To compare a single host with an earlier baseline, pass the earlier sample's `latest.id` as `baseline_id`.

## Permissions, review, and data sharing

```mermaid
flowchart TD
    client["AI client"] -->|"MCP · stdio"| sidecar["serverdesk-mcp"]
    sidecar -->|"Local IPC"| guard["Desktop access and policy checks"]
    ui["Operations Center and AI Workbench"] --> guard
    guard -.->|"Optional review"| review["Configured model provider"]
    guard -->|"Confirmation required"| approval["Human approval"]
    guard -->|"Allowed"| ssh["SSH / SFTP"]
    approval -->|"Approved and rechecked"| ssh
    ssh --> host["Authorized servers"]
```

- **Local policy.** Global and per-host permissions, read-only mode, command rules, and rate limits determine which actions can run. Blocked commands never reach the reviewer. A model cannot waive a human approval requirement.
- **Health analysis and ranking.** The AI analysis (AI 研判) and ranking (AI 排序) options send predefined questions, candidate choices, and numeric measurements to your configured model. Host names, addresses, the goal you typed, and raw server output stay out of those requests. The model can choose from predefined options only. Its response cannot supply commands to execute.
- **Command review.** Optional AI review supports OpenAI-compatible endpoints, Anthropic Messages, and local Ollama. The provider receives the prompt, tool name, static decision, and redacted command. Server context is disabled by default. An external AI client receives the results of the tools it calls.
- **File protection.** Before an AI write, upload, or restore replaces an existing file, ServerDesk saves and verifies an encrypted copy. It stops if the original exceeds 1 MiB or a complete backup cannot be verified. Appends and new files have no pre-write backup. Text responses are redacted. Downloaded files retain their original bytes.

### Can I approve a recurring command once per server?

Yes. In the Approval Center or pelican bubble, check the targets and command, choose **总是允许** (Always allow), then confirm. This approves the current request and remembers the exact command, including arguments, for each approved server. A grant for `curl -fsS http://localhost:8080/health` on A does not cover another path or server B. Batch previews distinguish existing grants from targets awaiting approval. The regular approve button applies once.

If several servers share a name, specify the server ID returned by `list_servers`. Check the group, login, host and port before approving. Search by those details or by command and revoke individual grants under **审批中心 → 长期授权**. If an existing grant is revoked while a batch awaits approval, resubmit the batch.

This option is available for recognized queries. When AI review is enabled, ServerDesk still checks the current result. High-risk operations, strict groups, sensitive inputs, incomplete previews and file changes are ineligible. Encrypted local grants survive restarts. See the [grant rules and checks](docs/r36-acceptance.md) (in Chinese).

### Why am I still asked to approve a command?

The “低风险仍需人工审批” switch in Settings → AI review (设置 → AI 智能审查) is on by default, including after an upgrade. To let eligible queries run automatically, turn it off, read the warning and disclaimer, confirm, then save the AI review configuration. Turn it back on and save to restore manual review.

This applies to single-host and batch commands when local rules permit the operation, each step is a recognized one-time read-only query such as `uptime && df -h /`, and a valid model response recommends review at low risk. Strict groups, mandatory approval rules and file writes retain their safeguards. Denials and review failures follow their existing policies. See the [approval settings and test cases](docs/r35-acceptance.md) (in Chinese).

In the Approval Center, check the reason for the request separately from the AI recommendation. With review enabled, `credential_input` means the command may contain credentials. ServerDesk keeps it local and asks for human review. Older records with `call_failed` indicate a failed model request. Settings → AI review (设置 → AI 智能审查) shows recent review times and failure reasons for up to 100 reviews, including authentication errors, rate limits, timeouts, and response format issues.

Reviews default to a **15,000 ms** timeout and **1,024 output tokens** for the first attempt. Failed reviews request human approval by default. Existing custom budgets are preserved. To restore the default budget, select 应用建议值, then use 打开调试面板 → 配置验证 to test the draft with the fixed sample `uptime`. Save after validation. The test contacts the configured model without connecting to a managed host or executing a command. See [review troubleshooting](docs/r21-acceptance.md) and [approval reasons](docs/r22-acceptance.md).

If review health shows a response timeout (等待响应超时), select 延长至 30 秒 in the review budget, validate the draft, and save. The wait can be extended to 45 seconds without changing the token budget. For a server timeout (服务端超时, HTTP 408 or 504), check the model service or gateway. Increasing the client timeout cannot change an upstream limit.

## Desktop features and migration

- **Desktop pet.** The macOS menu bar or system tray shows activity by default. On Linux desktops without a tray, click the pelican beside the main search button. In 设置 → 鹈鹕显示, choose a transparent pet or a draggable floating window. The pelican waits on its bicycle with one foot on the ground and rides through the harbor while tasks run. When the scenery fades, the bicycle stays. In the floating window, click the bell to say hello or the rear rack to check the status.
- **Approval bubble.** Unlock the vault and click the countdown beside the pelican’s beak. Review the redacted command, targets, and changes. Reject directly or confirm approval in a second step. Losing focus or locking hides the details. Truncated previews require the Approval Center. The transparent pet returns to click-through mode when the bubble closes.
- **Change your master password.** In 设置 → 保险库安全设置 → 修改主密码, verify the current password and enter the new one twice. Use at least eight characters. Credentials, keychain preferences, and existing backups are preserved. The separate backup passphrase stays the same.
- **Clear history.** Filter the audit log (审计日志) or change history (变更记录), then select 清理 to preview the count across all matching pages. Both views share change events, so removing an event affects both. File backups and remote files are preserved.
- **Alerts and sounds.** Choose separate sounds for approvals, failed operations, and SSH interruptions, or import MP3 and WAV files. The latter two alert categories are off by default. Pending approvals repeat about every 30 seconds, including during quiet hours.
- **Manual transfers.** SFTP transfers support progress reporting and cancellation. Replacing a file on upload requires OpenSSH atomic rename support on the server.
- **Vault and migration.** ServerDesk derives a key from your master password with Argon2 and encrypts stored credentials with AES-256-GCM. It supports the system keychain, automatic locking, and scheduled backups. Before moving to another computer, export a v2 backup manually in 备份恢复. Use the backup passphrase to merge or replace assets in a new vault. Legacy v1 and automatic backups still require the original vault.
- **Backup scope.** Portable asset backups exclude service registrations, monitoring settings, and workbench history. If you used the experimental Secret Indirection feature, read the [retirement and migration guide](docs/r9-secret-ref-design.md).

### Linux desktop tips

- Launching ServerDesk again tries to bring the existing window forward. If you are in a different desktop session or the session D-Bus is unavailable, return to the original session. Only one instance can use a data directory at a time to keep MCP connected.
- On X11 the pelican floats over the desktop when compositing is enabled. Without a compositor, it uses a compact rounded background. You can also switch to tray mode under 设置 → 鹈鹕显示.
- On Wayland the desktop controls window placement. Approval bubbles expand up and to the left within a fixed area. Clicks pass through the unused margins. You can collapse the classic window manually. Automatic edge docking is unavailable.
- Alerts use `paplay`, `pw-play`, or `aplay`. If those commands are unavailable, ServerDesk can play through PulseAudio or `pipewire-pulse` using `libpulse-simple.so.0`. Debian and Ubuntu provide this library in `libpulse0`. Preview a sound and send a test notification under 设置 → 提醒与声音.

## Local development

The desktop app uses Tauri 2, Vue 3, TypeScript, and SQLite. The repository has one Rust workspace. Install stable Rust, Node.js 20, pnpm 10, and your platform's Tauri build dependencies. See the [release workflow](.github/workflows/release.yml) for Linux packages. Start each command block at the repository root.

**Start the desktop app in development mode**

```bash
cd apps/desktop
pnpm install --frozen-lockfile
pnpm tauri dev
```

**Run checks and tests** after installing frontend dependencies. The import check requires Python 3.

```bash
cargo build --locked -p serverdesk-mcp
node apps/desktop/scripts/stage-sidecar.mjs --debug
cargo check --locked --workspace
cargo test --locked --workspace
python3 apps/desktop/scripts/check_vue_imports.py
cd apps/desktop
pnpm build
```

**Build a local bundle for testing** with updater artifacts disabled.

```bash
cd apps/desktop
pnpm tauri build --config '{"bundle":{"createUpdaterArtifacts":false}}'
```

Both `pnpm tauri dev` and `pnpm tauri build` compile and stage the matching MCP executable. Native builds default to `target/release/bundle/` in the repository root. For distribution, configure signing and updater artifacts and use the default `pnpm tauri build`. See [releasing ServerDesk](docs/release.md) and [macOS signing](docs/macos-signing-setup.md).

| Directory | Contents |
| --- | --- |
| [apps/desktop/src](apps/desktop/src/) | Vue views, components, state, and desktop API |
| [apps/desktop/src-tauri/src](apps/desktop/src-tauri/src/) | Vault, SSH, access rules, AI review, health checks, and workbench |
| [apps/mcp-sidecar](apps/mcp-sidecar/) | MCP stdio server and tool definitions |
| [crates/shared](crates/shared/) | Shared data types, tool names, and request deadlines |

## Further reading

The project guides below are in Chinese.

- [Health checks and baseline comparisons](docs/r23-acceptance.md) · [Workbench, incidents, dependencies, and recovery](docs/r24-r28-acceptance.md)
- [Master password changes, approval bubbles, desktop scenes, and history cleanup](docs/r29-r34-acceptance.md)
- [Tasks and backups](docs/r17-acceptance.md) · [Pelican display modes](docs/r18-acceptance.md) · [Approvals and notifications](docs/r20-acceptance.md)
- [Project design](docs/plan.md) · [Core feature checks](docs/acceptance-final.md) · [Early MCP tools](docs/r1-r5-acceptance.md) · [Contributor guide](AGENTS.md)
