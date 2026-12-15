//! 仅用于用户主动关闭低风险复核后的二次检查。调用方仍须完成静态规则、分组和模型判定。
//! 脱敏用的参数识别和只读模式的写入拦截都不能证明一条命令只查询信息。
use super::{Command, Script};

pub(crate) fn low_risk_query(text: &str) -> bool {
    let Some(Script(commands)) = Script::parse_with_background(text, false) else {
        return false;
    };
    !commands.is_empty()
        && commands.iter().enumerate().all(|(i, cmd)| {
            // 不依赖展开后的参数，也不接受通过引号或转义拼出的程序名和选项。
            cmd.words.iter().all(|word| {
                word.raw == word.value && !word.raw.contains(['*', '?', '[', '~', '!', '#'])
            }) && query(cmd, i > 0 && commands[i - 1].piped)
        })
}

fn query(cmd: &Command<'_>, piped: bool) -> bool {
    let args: Vec<_> = cmd.args().iter().map(|word| word.raw).collect();
    let args = args.as_slice();
    match cmd.program() {
        "uptime" | "uname" | "whoami" | "id" | "pwd" | "nproc" | "echo" => true,
        // 仅接受单次查询。持续采样、监听挂载变化和从文件读取参数均须复核。
        "who" => args.iter().all(|s| short_flags(s, "aAbdHlmpqrstTu")),
        "free" => args.iter().all(|s| short_flags(s, "bkmghtwl")),
        "findmnt" => args
            .iter()
            .all(|s| short_flags(s, "lnrT") || s.starts_with('/')),
        "df" => paths_and_flags(args, "ahHiklPT"),
        "du" => paths_and_flags(args, "abchkmsx"),
        "ls" => paths_and_flags(args, "1aAldhiLnRUtsSrF"),
        "lsblk" => paths_and_flags(args, "abdfilnoprst"),
        "stat" => paths_and_flags(args, "fLt"),
        "readlink" => paths_and_flags(args, "efmnqsv"),
        "date" => {
            matches!(args, [] | ["-u"] | ["--utc"] | ["-I"] | ["-R"])
                || matches!(args, [format] if format.starts_with('+'))
        }
        "hostname" => matches!(args, [] | ["-f" | "-s" | "-I" | "-i"]),
        "ps" => matches!(
            args,
            [] | ["aux" | "ax" | "-ef" | "-e" | "-A" | "-eo"]
                | ["-eo", "pid,comm" | "pid,ppid,comm"]
        ),
        "cat" => {
            (piped && args.is_empty())
                || (!args.is_empty()
                    && args.iter().all(|path| {
                        matches!(
                            *path,
                            "/etc/os-release"
                                | "/proc/uptime"
                                | "/proc/loadavg"
                                | "/proc/meminfo"
                                | "/proc/cpuinfo"
                                | "/proc/version"
                                | "/proc/mounts"
                        )
                    }))
        }
        "systemctl" => {
            let mut words = args
                .iter()
                .copied()
                .filter(|s| !matches!(*s, "--no-pager" | "--plain" | "--full"));
            matches!(
                words.next(),
                Some("status" | "is-active" | "is-enabled" | "is-failed" | "list-units")
            ) && words.all(unit_name)
        }
        "journalctl" => {
            let mut words = args.iter().copied();
            while let Some(option) = words.next() {
                match option {
                    "--no-pager" | "-b" | "-k" | "-x" | "--disk-usage" => {}
                    "-u" | "--unit" if words.next().is_some_and(unit_name) => {}
                    "-n" | "--lines" if words.next().is_some_and(line_count) => {}
                    _ => return false,
                }
            }
            true
        }
        // 仅允许消费上游标准输出，不给筛选器传入脚本、额外输入文件或输出位置。
        "head" | "tail" if piped => args.is_empty() || matches!(args, ["-n", n] if line_count(n)),
        "wc" if piped => matches!(args, [] | ["-l" | "-c" | "-w"]),
        "grep" if piped => {
            matches!(args, [pattern] | ["-i" | "-F" | "-c", pattern] if !pattern.starts_with('-'))
        }
        "sort" if piped => args.iter().all(|arg| short_flags(arg, "nrufhV")),
        _ => false,
    }
}

fn short_flags(arg: &str, allowed: &str) -> bool {
    arg.strip_prefix('-')
        .is_some_and(|flags| !flags.is_empty() && flags.chars().all(|c| allowed.contains(c)))
}

fn paths_and_flags(args: &[&str], allowed: &str) -> bool {
    args.iter()
        .all(|arg| !arg.starts_with('-') || short_flags(arg, allowed))
}

fn unit_name(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.@-".contains(&c))
}

fn line_count(value: &str) -> bool {
    value.parse::<u32>().is_ok_and(|n| n <= 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entire_query_must_be_recognized() {
        for text in [
            "uptime && df -h /",
            "/bin/ls -l /srv",
            "free -m",
            "df -h / 2>&1 | head",
            "du -sh /srv",
            "findmnt -T /srv",
            "ps aux | head -n 10",
            "systemctl --no-pager status nginx.service",
            "systemctl is-active nginx",
            "journalctl -u nginx -n 20 --no-pager",
            "cat /proc/loadavg",
            "date 2>/dev/null",
        ] {
            assert!(low_risk_query(text), "{text}");
        }
        for text in [
            "",
            "df -h > result",
            "uptime | sh",
            "uptime &",
            "uptime & df -h",
            "free -s 1",
            "findmnt --poll",
            "findmnt --tab-file /tmp/list",
            "du --files0-from=/tmp/list",
            "who /tmp/list",
            "uptime && touch result",
            "echo $(date)",
            "ls ; sudo uptime",
            "sh -c uptime",
            "/tmp/uptime",
            "ps eww",
            "hostname other",
            "systemctl restart nginx",
            "systemctl --host remote status",
            "journalctl --rotate",
            "cat /etc/shadow",
            "cat /srv/.env",
            "curl https://example.invalid",
            "find . -delete",
            "ls | sort -o result",
            "ls | tail -n 2 extra",
            "date -s tomorrow",
        ] {
            assert!(!low_risk_query(text), "{text}");
        }
    }
}
