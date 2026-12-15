//! 只读探针。原始输出不进入记录、模型、审计或界面。每个字段都有独立的协议和上限。
use super::topology::{Availability, Check, Definition, UnitState};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Hash, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Probe {
    Cpu,
    Io,
    Memory,
    Paging,
    Storage,
    Services,
}

pub(crate) type Numbers = BTreeMap<String, u64>;
const BEGIN:&str="LC_ALL=C\nPATH=/usr/bin:/bin\nexport LC_ALL PATH\n[ \"$(uname -s)\" = Linux ] || exit 1\nprintf 'SDP1\\n'\n{\n";
const END: &str = "\n} 2>/dev/null\nprintf 'SDP-END\\n'\n";

// PSI 是最近十秒内至少有一项任务处于该类等待的时间比例。采用基点以保留小数。
const CPU: &str = r#"
awk -v n="$(getconf _NPROCESSORS_ONLN)" '
    NR==1 && n~/^[1-9][0-9]*$/ && $2~/^[0-9.]+$/ {
        printf "cores=%d\nload5=%.0f\n", n, $2*100/n
    }' /proc/loadavg
awk '$1=="procs_running" {printf "running=%s\n",$2}' /proc/stat
awk '$1=="some" && $2~/^avg10=/ {printf "cpuWait=%.0f\n",substr($2,7)*100}' /proc/pressure/cpu
"#;
const IO: &str = r#"
awk '$1=="procs_blocked" {printf "blocked=%s\n",$2}' /proc/stat
awk '$2~/^avg10=/ {
    if ($1=="some") printf "ioWait=%.0f\n",substr($2,7)*100
    if ($1=="full") printf "ioFull=%.0f\n",substr($2,7)*100
}' /proc/pressure/io
"#;
const MEMORY: &str = r#"
awk '$2~/^[0-9]+$/ && $3=="kB" {
    if ($1=="MemTotal:") printf "totalMiB=%.0f\n",$2/1024
    if ($1=="MemAvailable:") printf "freeMiB=%.0f\n",$2/1024
    if ($1=="SUnreclaim:") printf "slabMiB=%.0f\n",$2/1024
    if ($1=="AnonPages:") printf "anonMiB=%.0f\n",$2/1024
}' /proc/meminfo
awk '$1=="some" && $2~/^avg10=/ {printf "memWait=%.0f\n",substr($2,7)*100}' /proc/pressure/memory
"#;
const PAGING: &str = r#"
{ cat /proc/vmstat && printf 'split\n' && sleep 1 && cat /proc/vmstat && printf 'done\n'; } |
awk '$1=="split" {second=1; next}
     $1=="done" {ok=1; next}
     $1~/^(pswpin|pswpout|pgmajfault|oom_kill)$/ && $2~/^[0-9]+$/ {
        if (!second) before[$1]=$2
        else if (($1 in before) && before[$1]<=$2) delta[$1]=$2-before[$1]
     }
     END {if (ok) for (k in delta) printf "%s=%.0f\n",k,delta[k]}'
"#;
const STORAGE: &str = r#"
space() {
    if row=$(df "$2" /); then
        printf '%s\n' "$row" | awk -v k="$1" '
        NR==2 && NF==6 && $4~/^[0-9]+$/ && $6=="/" {
            if (k=="blocks") printf "spaceMiB=%.0f\n",int($4/1024)
            else printf "freeInodes=%s\n",$4
        }'
    fi
}
space blocks -kP
space inodes -iP
"#;
const SERVICES: &str = r#"
{ systemctl list-units --type=service --all --plain --full --no-pager --no-legend && printf 'done\n'; } |
awk '$0=="done" {ok=1;next}
     $1~/[.]service$/ && 4<=NF {
        if ($3=="active") a++
        if ($3=="failed") f++
        if ($3=="activating") w++
        if ($4=="auto-restart") r++
        next
     }
     NF {bad=1}
     END {if (ok && !bad) printf "active=%d\nfailed=%d\nstarting=%d\nrestarting=%d\n",a,f,w,r}'
"#;

impl Probe {
    pub(crate) fn command(self) -> String {
        let script = match self {
            Self::Cpu => CPU,
            Self::Io => IO,
            Self::Memory => MEMORY,
            Self::Paging => PAGING,
            Self::Storage => STORAGE,
            Self::Services => SERVICES,
        };
        [BEGIN, script, END].concat()
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Cpu => "计算排队",
            Self::Io => "读写阻塞",
            Self::Memory => "内存构成",
            Self::Paging => "换页活动",
            Self::Storage => "根分区余量",
            Self::Services => "服务重试",
        }
    }

    pub(crate) fn parse(self, text: &str) -> Option<Numbers> {
        let limits: &[(&str, u64)] = match self {
            Self::Cpu => &[
                ("cores", 65536),
                ("running", 100_000_000),
                ("load5", 100_000),
                ("cpuWait", 10_000),
            ],
            Self::Io => &[
                ("blocked", 100_000_000),
                ("ioWait", 10_000),
                ("ioFull", 10_000),
            ],
            Self::Memory => &[
                ("totalMiB", 1 << 36),
                ("freeMiB", 1 << 36),
                ("slabMiB", 1 << 36),
                ("anonMiB", 1 << 36),
                ("memWait", 10_000),
            ],
            Self::Paging => &[
                ("pswpin", 1 << 36),
                ("pswpout", 1 << 36),
                ("pgmajfault", 1 << 36),
                ("oom_kill", 1 << 24),
            ],
            Self::Storage => &[("spaceMiB", 1 << 48), ("freeInodes", 1 << 52)],
            Self::Services => &[
                ("active", 1_000_000),
                ("failed", 1_000_000),
                ("starting", 1_000_000),
                ("restarting", 1_000_000),
            ],
        };
        let n = parse(text, limits)?;
        if n.get("cores") == Some(&0) || n.get("totalMiB") == Some(&0) {
            return None;
        }
        if let Some(total) = n.get("totalMiB") {
            if ["freeMiB", "slabMiB", "anonMiB"]
                .iter()
                .any(|k| n.get(*k).is_some_and(|v| v > total))
            {
                return None;
            }
        }
        Some(n)
    }
}

fn parse(text: &str, limits: &[(&str, u64)]) -> Option<Numbers> {
    if text.len() > 1024 || !text.is_ascii() {
        return None;
    }
    let mut lines = text.lines();
    if lines.next() != Some("SDP1") || lines.next_back() != Some("SDP-END") {
        return None;
    }
    let mut numbers = Numbers::new();
    for line in lines {
        let (key, raw) = line.split_once('=')?;
        let max = limits.iter().find(|(k, _)| *k == key)?.1;
        if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let value = raw.parse::<u64>().ok()?;
        if value > max || numbers.insert(key.to_owned(), value).is_some() {
            return None;
        }
    }
    (!numbers.is_empty()).then_some(numbers)
}

/// 这一段同样用于变更指令紧邻执行前的最后一次比对。只带回状态码，任务名称和进程列表留在主机。
const UNIT: &str = r#"
unit_state() {
  info=$(systemctl --no-pager show -p Id,ActiveState,SubState,LoadState,CanStart,CanStop,MainPID,NRestarts,StateChangeTimestampMonotonic,NeedDaemonReload,RefuseManualStop,RemainAfterExit,Type,Job,TriggeredBy,PartOf,RequiredBy,InvocationID -- "$unit") || return 1
  printf '%s\n' "$info" | awk -F= -v name="$unit" '
    2<=NF {v[$1]=$2}
    END {
        if (v["Id"]!=name) exit 1
        if (v["LoadState"]=="not-found") s=6
        else if (v["LoadState"]!="loaded") s=0
        else if (v["ActiveState"]=="active") s=1
        else if (v["ActiveState"]=="inactive" && v["SubState"]=="dead") s=2
        else if (v["ActiveState"]=="failed") s=3
        else if (v["ActiveState"]=="activating") s=4
        else if (v["ActiveState"]=="deactivating") s=5
        else s=0
        printf "state=%d\n",s
        if (v["NRestarts"]~/^[0-9]+$/) printf "restarts=%s\n",v["NRestarts"]
        if (v["MainPID"]~/^[0-9]+$/) printf "pid=%s\n",v["MainPID"]
        if (v["StateChangeTimestampMonotonic"]~/^[0-9]+$/) printf "changed=%s\n",v["StateChangeTimestampMonotonic"]
        can=(v["CanStart"]=="yes" && v["CanStop"]=="yes" && v["NeedDaemonReload"]=="no" && v["RefuseManualStop"]=="no" && v["RemainAfterExit"]=="no" && v["Type"]~/^(exec|notify|simple|forking)$/ && ("Job" in v) && v["Job"]=="" && ("TriggeredBy" in v) && v["TriggeredBy"]=="" && ("PartOf" in v) && v["PartOf"]=="" && ("RequiredBy" in v) && v["RequiredBy"]=="")
        printf "eligible=%d\n",can
        printf "instance=%d\n",(length(v["InvocationID"])==32 && v["InvocationID"]~/^[a-f0-9]+$/ && v["SubState"]=="running")
    }' || return 1
  awk '$1=="btime" && $2~/^[0-9]+$/ {printf "boot=%s\n",$2}' /proc/stat
}
unit_state
"#;
const PORT: &str = r#"
if sockets=$(ss -H -ltn "sport = :$port"); then
    if [ -n "$sockets" ]; then printf 'listening=1\n'; else printf 'listening=0\n'; fi
fi
"#;

pub(crate) fn service_command(config: &Definition) -> Result<String, String> {
    config.validate()?;
    let mut text = String::from(BEGIN);
    if !config.unit.is_empty() {
        text.push_str(&format!("unit='{}'\n", config.unit));
        text.push_str(UNIT);
    }
    if let Some(port) = config.port {
        text.push_str(&format!("port={port}\n"));
        text.push_str(PORT);
        if config.allow_recovery {
            text.push_str(OWNER);
        }
    }
    text.push_str(END);
    Ok(text)
}

// 仅核实登记端口是否确实由主进程监听。进程名和地址不离开远端。
const OWNER: &str = r#"
if [ -n "$sockets" ]; then
    pid=$(printf '%s\n' "$info" | awk -F= '$1=="MainPID" && $2~/^[1-9][0-9]*$/ {print $2}')
    if [ -n "$pid" ] && details=$(ss -H -ltnp "sport = :$port"); then
        printf '%s\n' "$details" | awk -v p="$pid" '
            index($0,",pid=" p ",") {matched=1}
            END {if (matched) printf "owner=%s\n",p}'
    fi
fi
"#;

pub(super) fn operation(config: &Definition, stop: bool) -> Result<String, String> {
    config.validate()?;
    if !config.allow_recovery {
        return Err("该服务未登记启动权限".into());
    }
    Ok(format!(
        "systemctl {} {}",
        if stop { "stop" } else { "start" },
        config.unit
    ))
}

/// 状态快照必须逐字段一致、端口仍未监听才能执行。前置判断失败使用独立状态码。
/// 单元名已校验为字面量，其余所有输入只可能是有限的无符号整数。
pub(super) fn mutation(config: &Definition, mark: &Mark, stop: bool) -> Result<String, String> {
    operation(config, stop)?;
    let port = config.port.ok_or("缺少验证端口")?;
    let unit = &config.unit;
    let action = if stop { "stop" } else { "start" };
    let state = if stop { 1 } else { 2 };
    let definition = UNIT
        .strip_suffix("unit_state\n")
        .ok_or("单元检查模板无效")?;
    let expected = format!(
        "state={state}\nrestarts={}\npid={}\nchanged={}\neligible=1\ninstance={}\nboot={}",
        mark.restarts,
        mark.pid,
        mark.changed,
        u8::from(mark.running),
        mark.boot
    );
    Ok(format!(
        r#"LC_ALL=C
PATH=/usr/bin:/bin
export LC_ALL PATH
unit='{unit}'
{definition}
listeners=$(ss -H -ltn "sport = :{port}") || exit 70
[ -z "$listeners" ] || exit 70
now=$(unit_state) || exit 70
[ "$now" = '{expected}' ] || exit 70
systemctl {action} --no-ask-password --job-mode=fail -- '{unit}' || exit 71
printf 'SD-APPLIED\n'
"#
    ))
}

// 身份信息只参与预演与补偿，不向界面、模型、审计或数据库暴露。
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Mark {
    pub boot: u64,
    pub pid: u32,
    pub changed: u64,
    pub restarts: u32,
    pub running: bool,
}

#[derive(Clone)]
pub(crate) struct Snapshot {
    pub check: Check,
    pub mark: Option<Mark>,
    pub owns_listener: bool,
}

impl Snapshot {
    pub(crate) fn unknown(at: u64) -> Self {
        Self {
            check: Check {
                at,
                state: Availability::Unknown,
                unit: None,
                listening: None,
                restarts: None,
            },
            mark: None,
            owns_listener: false,
        }
    }
}

pub(crate) fn service_result(config: &Definition, at: u64, raw: &str) -> Option<Snapshot> {
    let n = parse(
        raw,
        &[
            ("state", 6),
            ("restarts", u32::MAX as u64),
            ("pid", u32::MAX as u64),
            ("changed", i64::MAX as u64),
            ("boot", 1 << 36),
            ("eligible", 1),
            ("instance", 1),
            ("listening", 1),
            ("owner", u32::MAX as u64),
        ],
    )?;
    if (config.unit.is_empty() && n.keys().any(|k| k != "listening"))
        || (config.port.is_none() && n.contains_key("listening"))
    {
        return None;
    }
    let unit = (!config.unit.is_empty()).then(|| match n.get("state") {
        Some(1) => UnitState::Active,
        Some(2) => UnitState::Inactive,
        Some(3) => UnitState::Failed,
        Some(4) => UnitState::Starting,
        Some(5) => UnitState::Stopping,
        Some(6) => UnitState::Missing,
        _ => UnitState::Unknown,
    });
    let listening = n.get("listening").map(|v| *v == 1);
    let state = match unit {
        Some(UnitState::Failed) => Availability::Failed,
        Some(UnitState::Inactive) => Availability::Stopped,
        Some(UnitState::Active) | None => match (config.port, listening) {
            (Some(_), Some(false)) => Availability::PortDown,
            (Some(_), None) => Availability::Unknown,
            _ => Availability::Available,
        },
        _ => Availability::Unknown,
    };
    let restarts = n.get("restarts").map(|v| *v as u32);
    let mark = (|| {
        if n.get("eligible") != Some(&1) {
            return None;
        }
        Some(Mark {
            pid: *n.get("pid")? as u32,
            changed: *n.get("changed")?,
            boot: *n.get("boot")?,
            restarts: restarts?,
            running: *n.get("instance")? == 1,
        })
    })();
    let owns_listener = listening == Some(true)
        && n.get("instance") == Some(&1)
        && n.get("pid")
            .is_some_and(|pid| *pid != 0 && n.get("owner") == Some(pid));
    let state = if config.allow_recovery && state == Availability::Available && !owns_listener {
        Availability::Unknown
    } else {
        state
    };
    Some(Snapshot {
        check: Check {
            at,
            state,
            unit,
            listening,
            restarts,
        },
        mark,
        owns_listener,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        guard::{Decision, GuardRuleScope, GuardRules},
        health::tests::fixture,
    };
    pub(super) fn config() -> Definition {
        Definition {
            server_id: "a".into(),
            application: "应用".into(),
            label: "实例".into(),
            unit: "demo-api.service".into(),
            port: Some(8090),
            allow_recovery: true,
            requires: vec![],
        }
    }

    #[test]
    fn all_probes_pass_readonly_policy_and_custom_denials_are_enforced() {
        let (store, _, guard) = fixture();
        let mut rules = GuardRules {
            readonly: true,
            ..Default::default()
        };
        guard
            .set_rules(&store, rules.clone(), GuardRuleScope::All)
            .unwrap();
        for step in [
            Probe::Cpu,
            Probe::Io,
            Probe::Memory,
            Probe::Paging,
            Probe::Storage,
            Probe::Services,
        ] {
            assert!(
                matches!(
                    guard.evaluate_fixed_template(&step.command()),
                    Decision::Allow
                ),
                "{step:?}"
            );
        }
        let service = service_command(&config()).unwrap();
        assert!(matches!(
            guard.evaluate_fixed_template(&service),
            Decision::Allow
        ));
        rules.deny.push("systemctl".into());
        guard.set_rules(&store, rules, GuardRuleScope::All).unwrap();
        assert!(matches!(
            guard.evaluate_fixed_template(&service),
            Decision::Blocked(_)
        ));
    }

    #[test]
    fn malformed_unknown_and_partial_fields_do_not_turn_green() {
        for example in [
            "cpuWait=0\ncpuWait=0",
            "cpuWait=10001",
            "cores=0",
            "running=-1",
            "cores=+1",
            "cpuWait=5\nnote=xyz",
            "untrusted",
        ] {
            assert!(Probe::Cpu
                .parse(&format!("SDP1\n{example}\nSDP-END"))
                .is_none());
        }
        assert!(Probe::Cpu
            .parse("SDP1\ncores=8\nSDP-END\nuntrusted")
            .is_none());
        let c = config();
        let result = |s: &str| service_result(&c, 3, &format!("SDP1\n{s}\nSDP-END")).unwrap();
        for partial in ["state=1", "listening=1", "state=6\nlistening=1", "state=4"] {
            assert_eq!(result(partial).check.state, Availability::Unknown);
        }
        assert_eq!(
            result("state=1\nlistening=0").check.state,
            Availability::PortDown
        );
        assert_eq!(
            result("state=1\nlistening=1").check.state,
            Availability::Unknown
        );
        assert_eq!(
            result("state=1\nlistening=1\npid=23\ninstance=1\nowner=21")
                .check
                .state,
            Availability::Unknown
        );
        assert_eq!(
            result("state=1\nlistening=1\npid=23\ninstance=1\nowner=23")
                .check
                .state,
            Availability::Available
        );
        assert!(result("state=2\nlistening=0").mark.is_none());
    }
}
