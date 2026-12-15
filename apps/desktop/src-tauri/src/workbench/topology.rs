//! 依赖只来自用户声明。共用一台主机、同时告警均不能构成依赖证据。
use super::incident::{Observation, Severity, Symptom};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};

pub(crate) const MAX_SERVICES: usize = 128;
pub(crate) const PER_HOST: usize = 6;
pub(crate) const FRESH_MS: u64 = 15 * 60_000;

/// 只支持一个字面量 systemd 业务单元。禁止路径、选项、通配符、转义和模板实例。
pub(crate) fn valid_unit(unit: &str) -> bool {
    let Some(base) = unit.strip_suffix(".service") else {
        return false;
    };
    unit.len() <= 96
        && base.starts_with(|c: char| c.is_ascii_alphanumeric())
        && !unit.contains("..")
        && base
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// 运维中心的自动步骤绝不操作系统基础设施。业务单元还需用户在主窗口逐项登记许可。
pub(crate) fn recoverable_unit(unit: &str) -> bool {
    if !valid_unit(unit) {
        return false;
    }
    let stem = unit.trim_end_matches(".service").to_ascii_lowercase();
    ![
        "ssh",
        "systemd",
        "dbus",
        "network",
        "firewall",
        "iptables",
        "nftables",
        "ufw",
        "polkit",
        "sudo",
        "fail2ban",
        "audit",
        "apparmor",
        "selinux",
        "getty",
        "serial-getty",
        "cron",
        "rsyslog",
        "syslog",
        "docker",
        "containerd",
        "kubelet",
        "cloud-",
        "udev",
        "multipath",
        "mount",
        "lvm",
        "cryptsetup",
        "sssd",
        "sslh",
        "dropbear",
        "vpn",
        "openvpn",
        "wireguard",
        "wg-",
        "resolved",
        "chrony",
        "ntp",
        "qemu-guest",
        "os-",
        "unattended-upgrades",
        "apt-",
        "packagekit",
        "snapd",
        "firewalld",
        "auth",
        "system-",
        "reboot",
        "shutdown",
        "emergency",
        "rescue",
        "poweroff",
        "halt",
        "init",
        "rc-local",
    ]
    .iter()
    .any(|p| stem.starts_with(p))
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Definition {
    pub server_id: String,
    pub application: String,
    pub label: String,
    pub unit: String,
    pub port: Option<u16>,
    pub allow_recovery: bool,
    pub requires: Vec<String>,
}

impl Definition {
    pub(crate) fn validate(&self) -> Result<(), String> {
        for field in [&self.application, &self.label] {
            if field.is_empty()
                || field.trim() != field
                || field.chars().count() > 48
                || field.chars().any(|c| {
                    c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                })
            {
                return Err("应用和服务名称应为 1 到 48 个可见字符".into());
            }
        }
        if self.unit.is_empty() && self.port.is_none() {
            return Err("至少指定服务单元或本机监听端口".into());
        }
        if !self.unit.is_empty() && !valid_unit(&self.unit) {
            return Err("请输入完整的 .service 单元名，限字母、数字、点、短横线和下划线".into());
        }
        if self.port == Some(0) {
            return Err("端口应在 1 到 65535 之间".into());
        }
        if self.allow_recovery && (!recoverable_unit(&self.unit) || self.port.is_none()) {
            return Err("只有配置了验证端口的独立业务单元可以申请启动修复".into());
        }
        let unique: HashSet<_> = self.requires.iter().collect();
        if unique.len() != self.requires.len() || unique.len() > 12 {
            return Err("每个服务最多登记 12 个不同的依赖".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum UnitState {
    Active,
    Inactive,
    Failed,
    Starting,
    Stopping,
    Missing,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Availability {
    Available,
    Stopped,
    Failed,
    PortDown,
    Unknown,
}

impl Availability {
    pub(crate) fn abnormal(self) -> bool {
        !matches!(self, Self::Available | Self::Unknown)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Check {
    pub at: u64,
    pub state: Availability,
    pub unit: Option<UnitState>,
    pub listening: Option<bool>,
    pub restarts: Option<u32>,
}

impl Check {
    pub(crate) fn fresh(&self, now: u64) -> bool {
        self.at <= now && now - self.at < FRESH_MS
    }
    pub(crate) fn observation(&self, id: &str) -> Observation {
        Observation {
            symptom: Symptom::Service,
            service_id: Some(id.to_owned()),
            measured: self.state != Availability::Unknown,
            value: None,
            // 首次就无法核实也要进入待办。未测到服务状态不能推断为故障。
            severity: match self.state {
                Availability::Unknown => Some(Severity::Warning),
                Availability::Available => None,
                _ => Some(Severity::Critical),
            },
        }
    }
}

/// 版本号同时绑定资产、单元与探针，编辑后旧计划不可复用。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Binding {
    pub id: String,
    pub revision: String,
    pub config: Definition,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Service {
    #[serde(flatten)]
    pub binding: Binding,
    pub latest: Option<Check>,
}

impl Service {
    pub(crate) fn id(&self) -> &str {
        &self.binding.id
    }
    pub(crate) fn owner(&self) -> &str {
        &self.binding.config.server_id
    }
    pub(crate) fn config(&self) -> &Definition {
        &self.binding.config
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Relation {
    pub service_id: String,
    pub upstream_alerts: Vec<String>,
    pub affected: Vec<String>,
    pub uncertain: bool,
    pub unavailable_dependencies: bool,
}

pub(crate) struct Graph<'a> {
    nodes: HashMap<&'a str, &'a Service>,
    downstream: HashMap<&'a str, Vec<&'a str>>,
}

impl<'a> Graph<'a> {
    pub(crate) fn new(services: &'a [Service]) -> Self {
        let nodes: HashMap<_, _> = services.iter().map(|s| (s.id(), s)).collect();
        let mut downstream: HashMap<&str, Vec<&str>> = HashMap::new();
        for node in services {
            for dep in &node.config().requires {
                if nodes.contains_key(dep.as_str()) {
                    downstream.entry(dep).or_default().push(node.id());
                }
            }
        }
        Self { nodes, downstream }
    }

    pub(crate) fn validate_change(&self, id: &str, next: &Definition) -> Result<(), String> {
        next.validate()?;
        if !self.nodes.contains_key(id) && self.nodes.len() >= MAX_SERVICES {
            return Err("已达到 128 个服务的上限".into());
        }
        let mut count = 0;
        for s in self
            .nodes
            .values()
            .filter(|s| s.id() != id && s.owner() == next.server_id)
        {
            count += 1;
            if (!next.unit.is_empty() && next.unit == s.config().unit)
                || (next.port.is_some() && next.port == s.config().port)
            {
                return Err("这台主机已登记相同单元或端口".into());
            }
        }
        if count >= PER_HOST {
            return Err("单台主机最多登记 6 个服务".into());
        }
        let mut visited = HashSet::new();
        let mut queue: Vec<_> = next.requires.iter().map(String::as_str).collect();
        while let Some(dep) = queue.pop() {
            if dep == id {
                return Err("不能形成循环依赖".into());
            }
            if !visited.insert(dep) {
                continue;
            }
            let node = self
                .nodes
                .get(dep)
                .ok_or("依赖服务已移除或不可用，请重新选择")?;
            queue.extend(node.config().requires.iter().map(String::as_str));
        }
        Ok(())
    }

    /// 广度优先，距离最近的依赖优先。不可见节点不展开，也不会泄露其编号或名称。
    fn related(&self, id: &'a str, up: bool) -> (Vec<&'a Service>, bool) {
        let mut out = Vec::new();
        let mut missing = false;
        let mut queue = VecDeque::from([id]);
        let mut seen = HashSet::from([id]);
        while let Some(current) = queue.pop_front() {
            let Some(node) = self.nodes.get(current) else {
                missing = true;
                continue;
            };
            let next: Vec<_> = if up {
                node.config().requires.iter().map(String::as_str).collect()
            } else {
                self.downstream.get(current).cloned().unwrap_or_default()
            };
            for key in next {
                if !seen.insert(key) {
                    continue;
                }
                if let Some(other) = self.nodes.get(key) {
                    queue.push_back(key);
                    out.push(*other);
                } else {
                    missing = true;
                }
            }
        }
        (out, missing)
    }

    pub(crate) fn relation(&self, service: &'a Service, now: u64) -> Relation {
        let (deps, missing) = self.related(service.id(), true);
        let uncertain = missing
            || deps.iter().any(|s| {
                !s.latest
                    .as_ref()
                    .is_some_and(|c| c.fresh(now) && c.state != Availability::Unknown)
            });
        let upstream_alerts = deps
            .iter()
            .filter(|s| {
                s.latest
                    .as_ref()
                    .is_some_and(|c| c.fresh(now) && c.state.abnormal())
            })
            .map(|s| s.id().to_string())
            .collect();
        let affected = self
            .related(service.id(), false)
            .0
            .iter()
            .map(|s| s.id().to_string())
            .collect();
        let unavailable_dependencies = service
            .config()
            .requires
            .iter()
            .any(|id| !self.nodes.contains_key(id.as_str()));
        Relation {
            service_id: service.id().to_string(),
            upstream_alerts,
            affected,
            uncertain,
            unavailable_dependencies,
        }
    }
}
