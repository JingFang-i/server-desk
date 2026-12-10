//! R1 观测五件套：list_files / tail_log / log_search / list_services / port_check。
//! 每个工具都是**固定安全命令模板**（参数仅经 sh_quote 注入），不走自由命令黑名单，
//! 但保留：allow_ai 闸门 → 文件路径泄露防护（READ_PATH_DENY）→ 执行 → 输出脱敏 → 审计。

use crate::ops::{load_server_config, resolve_target, run_fixed_template, run_template};
use crate::ssh::ExecResult;
use crate::state::AppState;

/// POSIX 安全引用：单引号包裹，内部单引号转义。
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

// ---------- 命令模板（纯函数，可单测） ----------

const LIST_FILES_LINES: usize = 200;

pub fn build_list_files_cmd(path: &str) -> String {
    // 末行传递 ls 的退出码。远端只发送展示行和一行截断标记，仍能报告 ls 的错误。
    format!(
        r#"{{ ls -lah {}; printf '%s\n' "$?"; }} | awk 'NR != 1 && NR <= {} {{ print prev }} {{ prev = $0 }} END {{ exit (prev ~ /^[0-9]+$/ ? prev : 1) }}'"#,
        sh_quote(path),
        LIST_FILES_LINES + 2,
    )
}

pub fn build_tail_log_cmd(path: &str, lines: u32) -> String {
    let lines = lines.clamp(1, 2000);
    format!("tail -n {} {} 2>&1", lines, sh_quote(path))
}

pub fn build_log_search_cmd(
    path: &str,
    pattern: &str,
    ignore_case: bool,
    max_matches: u32,
    context: u32,
) -> String {
    let max_matches = max_matches.clamp(1, 200);
    let context = context.clamp(0, 5);
    let flag = if ignore_case { " -i" } else { "" };
    format!(
        r#"grep -n{} -m {} -C {} -e {} {} || {{ rc=$?; [ "$rc" -eq 1 ] || exit "$rc"; }}"#,
        flag,
        max_matches,
        context,
        sh_quote(pattern),
        sh_quote(path)
    )
}

pub fn build_list_services_cmd() -> String {
    "systemctl list-units --type=service --all --no-pager --plain 2>/dev/null || service --status-all".to_string()
}

pub fn build_port_check_cmd(port: u16) -> String {
    format!(
        r#"listeners=$(ss -tlnp 2>/dev/null || netstat -tlnp) || exit $?
printf '%s\n' "$listeners" | grep -E '[:.]{port}([[:space:]]|$)' || {{ rc=$?; [ "$rc" -eq 1 ] || exit "$rc"; echo 'no listener on port {port}'; }}"#
    )
}

/// 在保留远端退出码后限制展示行数，避免管道末端的 head 掩盖工具失败。
fn limit_lines(mut result: ExecResult, cap: usize) -> ExecResult {
    if let Some((end, _)) = result.stdout.match_indices('\n').nth(cap - 1) {
        if end + 1 < result.stdout.len() {
            result.stdout.truncate(end + 1);
            result.truncated = true;
        }
    }
    result
}

// ---------- 对外入口 ----------

pub async fn list_files(
    state: &AppState,
    server_ref: &str,
    path: &str,
) -> crate::tool_error::ToolResult<ExecResult> {
    let cfg = load_server_config(state, server_ref)?;
    let target = resolve_target(state, &cfg, path, false).await?;
    run_template(
        state,
        &cfg,
        shared::action::MCP_LIST_FILES,
        &build_list_files_cmd(&target.canonical),
        30,
        Some(&target),
    )
    .await
    .map(|result| limit_lines(result, LIST_FILES_LINES))
}

pub async fn tail_log(
    state: &AppState,
    server_ref: &str,
    path: &str,
    lines: u32,
) -> crate::tool_error::ToolResult<ExecResult> {
    let cfg = load_server_config(state, server_ref)?;
    let target = resolve_target(state, &cfg, path, false).await?;
    run_template(
        state,
        &cfg,
        shared::action::MCP_TAIL_LOG,
        &build_tail_log_cmd(&target.canonical, lines),
        30,
        Some(&target),
    )
    .await
}

pub async fn log_search(
    state: &AppState,
    server_ref: &str,
    path: &str,
    pattern: &str,
    ignore_case: bool,
    max_matches: u32,
    context: u32,
) -> crate::tool_error::ToolResult<ExecResult> {
    let cfg = load_server_config(state, server_ref)?;
    let target = resolve_target(state, &cfg, path, false).await?;
    let command = build_log_search_cmd(
        &target.canonical,
        pattern,
        ignore_case,
        max_matches,
        context,
    );
    run_template(
        state,
        &cfg,
        shared::action::MCP_LOG_SEARCH,
        &command,
        60,
        Some(&target),
    )
    .await
    .map(|result| limit_lines(result, 600))
}

pub async fn list_services(state: &AppState, server_ref: &str) -> crate::tool_error::ToolResult<ExecResult> {
    run_fixed_template(
        state,
        server_ref,
        shared::action::MCP_LIST_SERVICES,
        &build_list_services_cmd(),
        30,
    )
    .await
    .map(|result| limit_lines(result, 150))
}

pub async fn port_check(
    state: &AppState,
    server_ref: &str,
    port: u16,
) -> crate::tool_error::ToolResult<ExecResult> {
    run_fixed_template(
        state,
        server_ref,
        shared::action::MCP_PORT_CHECK,
        &build_port_check_cmd(port),
        30,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sh_quote_wraps_and_escapes() {
        assert_eq!(sh_quote("/var/log/app.log"), "'/var/log/app.log'");
        let evil = "a'; rm -rf /; echo '";
        let q = sh_quote(evil);
        assert!(q.starts_with('\'') && q.ends_with('\''));
        assert!(q.contains(r"'\''"), "内部单引号必须转义: {q}");
    }

    #[test]
    fn templates_embed_quoted_paths() {
        let c = build_list_files_cmd("/etc/nginx");
        assert!(c.contains("'/etc/nginx'"), "{c}");
        let t = build_tail_log_cmd("/var/log/a b.log", 100);
        assert!(t.contains("'/var/log/a b.log'"), "{t}");
        let s = build_log_search_cmd("/var/log/x", "Err'; drop", true, 50, 2);
        assert!(s.contains(" -i"), "{s}");
        assert!(s.contains("'Err'\\''; drop'"), "{s}");
        let p = build_port_check_cmd(8080);
        assert!(p.contains("8080") && p.contains("[:.]"), "{p}");
        assert!(build_list_services_cmd().contains("systemctl"));
    }

    #[test]
    fn line_limit_preserves_failure_and_marks_incomplete_output() {
        let result = ExecResult {
            status: "failed",
            stdout: "一\n二\n三".into(),
            stderr: String::new(),
            exit_code: Some(2),
            truncated: false,
            timed_out: false,
        };
        let limited = limit_lines(result, 2);
        assert_eq!(limited.stdout, "一\n二\n");
        assert_eq!(limited.exit_code, Some(2));
        assert!(limited.truncated);
    }

    #[cfg(unix)]
    #[test]
    fn directory_listing_bounds_wire_output_and_preserves_ls_failure() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&dir).unwrap();
        for i in 0..(LIST_FILES_LINES + 32) {
            std::fs::File::create(dir.join(i.to_string())).unwrap();
        }
        let list = |path: &std::path::Path| std::process::Command::new("/bin/sh")
            .args(["-c", &build_list_files_cmd(path.to_str().unwrap())])
            .output()
            .unwrap();
        let listing = list(&dir);
        assert!(listing.status.success());
        assert_eq!(String::from_utf8(listing.stdout).unwrap().lines().count(), LIST_FILES_LINES + 1);
        let missing = dir.join("missing");
        let expected = std::process::Command::new("ls").arg("-lah").arg(&missing).output().unwrap();
        let actual = list(&missing);
        assert!(!actual.status.success());
        assert_eq!(actual.status.code(), expected.status.code());
        assert!(actual.stdout.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn missing_tools_fail_and_an_empty_search_is_successful() {
        let status = |command: String, path: &str| {
            std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(command)
                .env("PATH", path)
                .output()
                .unwrap()
                .status
        };
        assert!(!status(build_list_files_cmd("/"), "").success());
        assert!(!status(build_list_services_cmd(), "").success());
        assert!(!status(build_port_check_cmd(8080), "").success());
        assert!(status(
            build_log_search_cmd("/dev/null", "example", false, 10, 0),
            "/usr/bin:/bin"
        )
        .success());
    }

    #[test]
    fn params_clamped() {
        let c = build_tail_log_cmd("/x", 99_999);
        assert!(!c.contains("99999"), "行数必须被夹紧: {c}");
        assert!(c.contains("tail -n 2000"), "{c}");
        let s = build_log_search_cmd("/x", "p", false, 9999, 99);
        assert!(!s.contains("-m 9999") && !s.contains("-C 99"), "{s}");
        assert!(s.contains("-m 200") && s.contains("-C 5"), "{s}");
    }
}
