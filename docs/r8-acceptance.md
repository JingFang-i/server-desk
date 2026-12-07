# R8 验收：AI 智能审查（AI Reviewer）

> 前置：M1–M5、R1–R7 已交付。R8 在静态规则管线之后增加可选的 LLM 语义审查层，
> 结论只能收紧判定（放行 / 转人工 / 建议拒绝），不能放宽任何拦截或审批。
> 设计与决策记录见 [r8-ai-review-design.md](r8-ai-review-design.md)。

## 需求回顾

1. 静态规则（子串匹配）无法识别语义级风险（`find -delete`、管道执行、编码绕过等），增加一层 AI 审查。
2. 设置中可配置模型供应商 BaseUrl / API Key / 模型名 / 超时 / 失败策略等。
3. 已拍板决策：AI 判拒绝默认转人工审批（D1）；失败默认转人工审批 + 熔断（D2）；默认不向模型发送服务器上下文（D3）。

## 实现要点

| 层 | 内容 |
|---|---|
| 配置 | `ReviewConfig` 存 meta；API Key 用保险库 DEK 做 AES-256-GCM 加密落盘，前端只回掩码 |
| 管线 | `ops.rs` 两条 AI 路径（`exec_command` / `exec_batch`）在静态判定后调用 `review::review_and_merge`；静态 Blocked **不送审** |
| 合并 | `verdict::merge`：`final = max(静态, AI)`，穷举测试守护不变式 |
| 兼容 | OpenAI 兼容协议；推理模型回退链 `content → reasoning_content → reasoning`；`max_tokens` 可配置 |
| 护栏 | 缓存（LRU 512 + TTL 30min，key 含实际送审内容和配置版本）、熔断（3 败冷却 60s）、独立限流 60/min、并发闸门 4 |
| 隐私 | 送审前强制 `guard.sanitize`；默认不发服务器分组/名称（D3）；日志只存脱敏摘要 + hash |
| 展示 | 审批卡 / 桌面弹窗显示 AI 意见；审计页动作筛选含 `ai_review`；设置页显示最近审查记录 |
| 日志 | `ai_review_log` 表：判定/风险/理由/模型/延迟/token 全落库，老库自动补建 |

提交记录：R8.1 `b493d32c` → R8.2 `7833696a` → R8.3 `9520deee` → R8.4 `f9f0640e` → R8.5 `11b2a4b3`。

## 验收步骤（需真机执行）

**准备**：`pnpm tauri dev` 启动应用并解锁保险库；设置页「AI 智能审查」选择
**本地 Ollama** 预设（`http://127.0.0.1:11434/v1`），模型填 `openbmb/minicpm5-2b:latest`，
本地测试 Key 填占位值 `ollama`，**输出 token 预算 1024、审查超时 8000ms**（2B 推理模型实测推荐值），填好后「测试连接」应显示 ✓。

| # | 场景 | 操作 | 预期 |
|---|---|---|---|
| 1 | 只读放行 | MCP 执行 `uptime && df -h /` | 直接执行；审计含 `ok:ai_review:allow`；审查日志新增一行 allow |
| 2 | 语义升级 | MCP 执行 `find /var/log -name '*.gz' -delete` | 静态放行但 AI 判 review/deny → 出审批卡，卡上显示「AI 建议人工确认 / AI 建议拒绝（data）」+ 理由 |
| 3 | 模型拒绝策略 | 让测试模型对静态规则放行的无副作用命令返回结构完整的 deny | 按 `deny_mode` 转审批（标红）或直接拒绝。静态规则已要求审批时，模型只补充意见。 |
| 4 | 静态硬拒不送审 | MCP 执行 `rm -rf /` | 直接拦截；审查日志新增一行 `skipped:blocked_by_static`（未调模型） |
| 5 | 失败降级 | 停掉 Ollama（`ollama stop`）后 MCP 执行只读命令 | 走失败策略（默认转人工审批）；审计出现 `ai_review:degraded:*`（显红）；连续 3 次失败后进入熔断，冷却期内不再等待模型 |
| 6 | 凭据脱敏 | MCP 提交包含测试认证参数的命令 | 转人工确认，模型服务收到零次请求。审查日志和审批摘要均隐藏测试值。 |
| 7 | 缓存命中 | 同一条命令连续执行 3 次 | 第 2/3 次秒回；审查日志 `cached` 标记为真；Ollama 端无新请求，命中记录的 token 计数为 0 |
| 8 | 关闭回退 | 关闭「启用 AI 审查」总开关后重复场景 1/2 | 行为与 R7 完全一致：不产生审查日志、不出 AI 意见，静态规则与审批照常 |

**附加检查**：
- 设置页 Key 保存后仅显示 `sk-****xxxx` 掩码；重启应用配置仍在；SQLite 中 `ai_review_key_blob` 非明文。
- 断网 + 未配 Key 等异常均表现为「转人工审批 + 降级标记」，绝不静默放行。
- 恢复旧备份文件（不含审查配置/Key）后应用正常，审查需重新配置——已在文档声明。

## 安全修订验收

- 切换模型端点并留空 Key 后，旧 Key 被清除。相同端点保留已保存的 Key。使用两个测试端点与测试 Key 验证。
- 本地 HTTP 只接受回环主机且直连。模型请求禁用重定向，响应体超过 64 KiB 时执行失败策略。
- 使用含测试 Key 的模拟供应商响应，确认 Key 不进入审批意见、工具结果、审查日志和连通测试页面。
- 调用超过审查额度时优先查缓存。缓存未命中时按失败策略处理并记 `ai_review:degraded:rate_limited`。
- 静态规则要求审批时，审批项立即出现，模型意见就绪后更新待审批项。已处理的审批不会重新出现。
- 用相同命令和不同服务器上下文复核缓存。模型正文为空而推理字段有结论时，复核回退结果。

- 所有批量目标关闭“允许 AI 操作”时，模型服务收到零次请求。模型等待期间关闭资产的 AI 权限或开启只读模式后，受限命令不得进入 SSH 执行。
- 模型缺必填字段或给出非法风险级别时转审批。给并发槽排队和 HTTP 设置同一审查期限。
- 系统状态依旧可查。尝试读取或下载受保护的 systemd 环境文件时，确认操作在读取内容前被拦截。
- 重置测试保险库后，确认旧审查配置、Key 密文、日志和内存缓存已清除。

## 自动化验证（已由 CI/本地执行）

- `cargo test`：67 + 1 通过，含 merge 不变式穷举、解析容错（诱饵 JSON / 别名 / 非法枚举）、
  缓存 LRU/TTL/多维 key、推理模型响应回退、审查日志读写往返。
- `check_vue_imports.py` 通过；`pnpm build`（vue-tsc + vite）通过。
- 本地 Ollama 冒烟（零出网）：allow/deny/注入话术忽略判定正确；模糊命令 v2 提示词下 8.3s 出结论；
  组合外传命令超预算 → 超时降级转人工（fail-closed 全链路验证）。

## 回退与风险声明

- 审查默认关闭，关闭后行为与 R7 逐字节一致（现有测试不改即绿）。
- 命令文本经脱敏后发往第三方模型服务属**新增出网面**：默认推荐本地 Ollama 零出网方案；
  如选云端供应商，请在设置页知悉提示后自行评估。
- 2B 推理模型对模糊命令延迟 6–18s，默认 4s 超时下约半数降级转人工——这是设计内的 fail-closed，
  不是故障；如需更高直通率请调大超时或换更快模型。

## 协议扩展验收：Anthropic Messages（2026-12）

自定义审查供应商在 OpenAI Chat Completions 之外支持 Anthropic Messages 协议：

- 设置页「协议」下拉可选 **OpenAI Chat Completions** / **Anthropic Messages**；预设「Anthropic Claude」（`https://api.anthropic.com` + `claude-sonnet-4-5`）选中后自动切换协议。
- 端点按协议拼接：OpenAI → `{base}/chat/completions`；Anthropic → `{base}/v1/messages`（BaseUrl 已带 `/v1` 时不重复拼接，避免 `/v1/v1/messages`）。
- Anthropic 请求：`x-api-key` + `anthropic-version: 2023-06-01` 头，`system` 为顶层字段，无 `response_format`；响应取 `content[].text`（跳过 thinking 块），usage 记 `input_tokens`/`output_tokens`。
- 安全限制两协议一致：https/仅回环 http、无凭据查询参数、64KB 响应上限、禁重定向、失败策略与熔断共用。
- 旧存量配置无 `protocol` 字段 → 默认 OpenAI 兼容，升级后行为不变；改协议保存即热生效并清空结论缓存。

自动化验证：`cargo test`（新增 endpoint 拼接 / 协议序列化 / Anthropic 响应解析测试）、`check_vue_imports.py`、`pnpm build` 全部通过。
