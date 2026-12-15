//! 一次 SSH 往返，只返回有限的数值指标。单项不可用就省略，不能将探测失败算成零。
use serde::{Deserialize, Serialize};

/// 固定 Linux 只读模板。服务列表只在远端计数，明确看到命令成功标记才允许报告零。
/// 只检查根文件系统，避免扫描挂载的网络盘。全部命令使用系统路径及固定区域设置。
pub(crate) const COMMAND: &str = r#"LC_ALL=C
PATH=/usr/bin:/bin
export LC_ALL PATH
[ "$(uname -s)" = Linux ] || exit 1
printf 'SDH1\n'
{
  cat /proc/loadavg /proc/meminfo | awk -v n="$(getconf _NPROCESSORS_ONLN)" '
    NR==1 && n~/^[1-9][0-9]*$/ && $1~/^[0-9]+([.][0-9]+)?$/ {
      printf "load=%.0f\n", $1*100/n
    }
    $3=="kB" && $2~/^[0-9]+$/ { v[$1]=$2+0 }
    function usage(k,t,a) {
      if ((t in v) && (a in v) && v[a]<=v[t] && (v[t] || k=="swap"))
        printf "%s=%.0f\n", k, (v[t] ? (v[t]-v[a])*100/v[t] : 0)
    }
    END {
      usage("memory","MemTotal:","MemAvailable:")
      usage("swap","SwapTotal:","SwapFree:")
    }'
  storage() {
    if row=$(df "$2" /); then
      printf '%s\n' "$row" | awk -v k="$1" '
        NR==2 && NF==6 && $2~/^[1-9][0-9]*$/ && $5~/^[0-9]+%$/ && $6=="/" {
          printf "%s=%d\n", k, $5+0
        }'
    fi
  }
  storage disk -kP
  storage inodes -iP
  { systemctl list-units --failed --type=service --plain --full --no-pager --no-legend && printf 'done\n'; } |
    awk '
      $0=="done" { done=1; next }
      $1~/[.]service$/ && $3=="failed" { count++; next }
      NF { bad=1 }
      END { if (done && !bad) printf "failed=%d\n", count }'
} 2>/dev/null
printf 'SDH-END\n'"#;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Metrics {
    /// 一分钟系统负载除以联机逻辑处理器数，单位为百分比，可能超过 100。
    pub load: Option<u32>,
    pub memory: Option<u32>,
    pub disk: Option<u32>,
    pub inodes: Option<u32>,
    pub failed: Option<u32>,
    pub swap: Option<u32>,
}

/// 仅接受一帧完整的版本化响应。遇到杂音、截断、重复字段或越界值时拒绝整帧。
pub(crate) fn parse(stdout: &str) -> Option<Metrics> {
    if stdout.len() > 192 {
        return None;
    }
    let mut lines = stdout.lines();
    if lines.next()? != "SDH1" || lines.next_back()? != "SDH-END" {
        return None;
    }
    let mut metrics = Metrics::default();
    for line in lines {
        let (key, value) = line.split_once('=')?;
        let (field, limit) = match key {
            "load" => (&mut metrics.load, 100_000),
            "memory" => (&mut metrics.memory, 100),
            "disk" => (&mut metrics.disk, 100),
            "inodes" => (&mut metrics.inodes, 100),
            "failed" => (&mut metrics.failed, 100_000),
            "swap" => (&mut metrics.swap, 100),
            _ => return None,
        };
        if field.is_some() || value.len() > 6 || !value.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let n: u32 = value.parse().ok()?;
        if n > limit {
            return None;
        }
        *field = Some(n);
    }
    (metrics != Metrics::default()).then_some(metrics)
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Signal {
    pub key: String,
    pub level: String,
    pub title: String,
    pub evidence: String,
    pub next: String,
}

/// 单点只提示压力和后续核查方向，不能据此判定根因或建议自动变更。
pub(crate) fn signals(current: &Metrics, previous: Option<&Metrics>) -> Vec<Signal> {
    let mut result = Vec::new();
    let mut assess = |key: &str,
                      read: fn(&Metrics) -> Option<u32>,
                      warning: u32,
                      critical: u32,
                      title: &str,
                      next: &str| {
        let Some(value) = read(current).filter(|v| *v >= warning) else {
            return;
        };
        let unit = if key == "failed" { " 个" } else { "%" };
        let mut evidence = format!("{value}{unit}");
        if let Some(last) = previous.and_then(read) {
            let delta = i64::from(value) - i64::from(last);
            if delta == 0 {
                evidence.push_str("，与上次持平");
            } else {
                let change = if key == "failed" {
                    " 个"
                } else {
                    " 个百分点"
                };
                evidence.push_str(&format!("，较上次 {delta:+}{change}"));
            }
        }
        result.push(Signal {
            key: key.into(),
            level: if value >= critical {
                "critical"
            } else {
                "warning"
            }
            .into(),
            title: title.into(),
            evidence,
            next: next.into(),
        });
    };
    assess(
        "disk",
        |m| m.disk,
        80,
        95,
        "根分区空间紧张",
        "先核对根分区剩余容量，再比较日志与应用数据目录的占用，确认增长来源。",
    );
    assess(
        "inodes",
        |m| m.inodes,
        80,
        95,
        "根分区 inode 紧张",
        "核对根分区可用 inode，检查缓存、会话或队列目录是否积累大量小文件。",
    );
    assess(
        "memory",
        |m| m.memory,
        85,
        95,
        "内存占用偏高",
        "按常驻内存查看进程占用，结合交换活动判断是否仍有内存压力。",
    );
    assess(
        "failed",
        |m| m.failed,
        1,
        3,
        "存在失败的服务",
        "用 list_services 定位失败服务，再核对首次失败时间、退出状态和近期变更。",
    );
    assess(
        "load",
        |m| m.load,
        100,
        200,
        "每核一分钟负载偏高",
        "对照五分钟负载、运行队列和磁盘等待，区分持续繁忙与短暂排队。",
    );
    assess(
        "swap",
        |m| m.swap,
        75,
        95,
        "交换空间占用偏高",
        "先看可用内存和近期换入换出速率。交换空间中的旧页可能已不再活跃。",
    );
    result.sort_by_key(|signal| signal.level != "critical");
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fields_stay_unknown_even_when_others_are_zero() {
        assert_eq!(
            parse("SDH1\r\nload=340\r\nfailed=0\r\nswap=0\r\nSDH-END\r\n"),
            Some(Metrics {
                load: Some(340),
                failed: Some(0),
                swap: Some(0),
                ..Default::default()
            })
        );
        assert_eq!(parse("SDH1\ndisk=100\nSDH-END").unwrap().disk, Some(100));
    }

    #[test]
    fn empty_ambiguous_malformed_or_truncated_frames_are_rejected() {
        for data in [
            "",
            "disk=10",
            "SDH1\nSDH-END\n",
            "SDH1\nmemory=30\n",
            "SDH2\ndisk=10\nSDH-END\n",
            "SDH1\ndisk=10\nSDH-END\nnoise",
            "SDH1\ndisk=10\nSDH-END\nSDH1\ndisk=20\nSDH-END\n",
        ] {
            assert_eq!(parse(data), None);
        }
        for line in [
            "failed=0\nfailed=5",
            "other=0",
            "memory=101",
            "swap=999",
            "disk=101",
            "inodes=101",
            "load=100001",
            "failed=100001",
            "load=4294967296",
            "load=-1",
            "disk=+9",
            "memory=99%",
            "failed=",
            "failed=4.5",
            "disk=5 0",
            "disk=８",
            "load=32\n",
            "load=32\0",
            "disk=1=2",
            "failed=[REDACTED]",
            &"X".repeat(1024),
        ] {
            assert_eq!(parse(&format!("SDH1\n{line}\nSDH-END\n")), None);
        }
    }

    #[test]
    fn signals_follow_thresholds_and_prioritize_critical_findings() {
        let below = Metrics {
            load: Some(99),
            memory: Some(84),
            disk: Some(79),
            inodes: Some(79),
            failed: Some(0),
            swap: Some(74),
        };
        assert!(signals(&below, None).is_empty());
        let warning = Metrics {
            load: Some(100),
            memory: Some(85),
            disk: Some(80),
            inodes: Some(80),
            failed: Some(1),
            swap: Some(75),
        };
        let results = signals(&warning, None);
        assert_eq!(results.len(), 6);
        assert!(results
            .iter()
            .all(|r| r.level == "warning" && !r.next.is_empty()));
        let critical = Metrics {
            load: Some(200),
            memory: Some(95),
            disk: Some(95),
            inodes: Some(95),
            failed: Some(3),
            swap: Some(95),
        };
        let results = signals(&critical, Some(&warning));
        assert_eq!(results.len(), 6);
        assert!(results.iter().all(|r| r.level == "critical"));
        let mixed = Metrics {
            disk: Some(80),
            load: Some(220),
            failed: Some(2),
            ..Default::default()
        };
        let results = signals(&mixed, Some(&critical));
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].key, "load");
        assert!(results[0].evidence.contains("+20 个百分点"));
        assert!(results
            .iter()
            .any(|r| r.key == "failed" && r.evidence.contains("-1 个")));
        assert!(signals(&Metrics::default(), Some(&critical)).is_empty());
    }

    // 在系统 Shell 上运行与生产相同的固定模板。所有主机数据均由函数替身提供。
    #[cfg(unix)]
    fn simulate(fixtures: &str) -> Option<Metrics> {
        let program = format!(
            r#"uname() {{ echo Linux; }}
getconf() {{ echo 4; }}
cat() {{ printf '5.60 1.23 1.00 1/100 0\nMemTotal: 1000 kB\nMemAvailable: 130 kB\nSwapTotal: 0 kB\nSwapFree: 0 kB\n'; }}
df() {{
  printf 'header\n'
  case "$1" in
    -kP) printf '/dev/test 100 91 9 91%% /\n' ;;
    -iP) printf '/dev/test 100 77 23 77%% /\n' ;;
    *) return 1 ;;
  esac
}}
systemctl() {{ :; }}
{fixtures}
{COMMAND}"#
        );
        let result = std::process::Command::new("/bin/sh")
            .env_clear()
            .arg("-c")
            .arg(program)
            .output()
            .unwrap();
        if !result.status.success() {
            return None;
        }
        parse(std::str::from_utf8(&result.stdout).unwrap())
    }

    #[cfg(unix)]
    #[test]
    fn template_reports_only_numbers_and_counts_successfully_listed_services() {
        let expected = Metrics {
            load: Some(140),
            memory: Some(87),
            disk: Some(91),
            inodes: Some(77),
            failed: Some(0),
            swap: Some(0),
        };
        assert_eq!(simulate(""), Some(expected.clone()));
        let failed = simulate(
            r#"systemctl() { printf 'one.service loaded failed failed fixture\ntwo.service loaded failed failed fixture\n'; }"#,
        );
        assert_eq!(
            failed,
            Some(Metrics {
                failed: Some(2),
                ..expected
            })
        );
    }

    #[cfg(unix)]
    #[test]
    fn template_does_not_convert_incomplete_or_unsupported_sources_to_zero() {
        assert_eq!(simulate("uname() { echo Other; }"), None);
        let sample = simulate(
            r#"getconf() { echo 0; }
cat() { printf '1.00 0.5 0.3\nMemTotal: 1000 kB\nSwapTotal: 200 kB\nSwapFree: 10 kB\n'; }
df() { printf 'header\n/dev/test 100 90 10 90%% /\n'; return 1; }
systemctl() { printf 'one.service loaded failed failed fixture\n'; return 1; }"#,
        );
        assert_eq!(
            sample,
            Some(Metrics {
                swap: Some(95),
                ..Default::default()
            })
        );
        let sample = simulate(
            r#"cat() { printf 'MemTotal: 100 kB\nMemAvailable: 110 kB\nSwapTotal: 0 kB\n'; }
df() { printf 'header\n/dev/test 0 0 0 - /\n'; }
systemctl() { echo 'unexpected'; }"#,
        );
        assert_eq!(sample, None);
    }
}
