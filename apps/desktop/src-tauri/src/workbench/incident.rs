//! 单项指标对应一个故障周期。缺测搁置判断，只有重新取得反证才会关闭。
//! 复盘使用有限分类，避免将工单原文、命令、日志或模型返回留在数据库。
use crate::health::{signals, Metrics};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Symptom {
    Load,
    Memory,
    Disk,
    Inodes,
    Failed,
    Swap,
    Connection,
    Service,
}

impl Symptom {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Load => "load",
            Self::Memory => "memory",
            Self::Disk => "disk",
            Self::Inodes => "inodes",
            Self::Failed => "failed",
            Self::Swap => "swap",
            Self::Connection => "connection",
            Self::Service => "service",
        }
    }
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Load => "每核负载",
            Self::Memory => "内存压力",
            Self::Disk => "根分区空间",
            Self::Inodes => "文件节点",
            Self::Failed => "系统服务失败",
            Self::Swap => "交换空间",
            Self::Connection => "采集不可用",
            Self::Service => "应用服务异常",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Severity {
    Warning,
    Critical,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Transition {
    Detected,
    Escalated,
    Eased,
    Missing,
    Observed,
    Acknowledged,
    Recovered,
    Rechecked,
    Reviewed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Event {
    pub at: u64,
    pub kind: Transition,
    pub value: Option<u32>,
    pub request_id: Option<String>,
}

/// 人工确认的经验和自动观测严格分开。复盘只能补记在已恢复的事件上。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Cause {
    Resource,
    Traffic,
    Deployment,
    Dependency,
    Configuration,
    Process,
    Connectivity,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Treatment {
    Capacity,
    ReducedLoad,
    StartService,
    RestoredConfig,
    FixedDependency,
    RevertedRelease,
    Reconnected,
    SelfRecovered,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Lesson {
    pub cause: Cause,
    pub treatment: Treatment,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Incident {
    pub id: String,
    pub server_id: String,
    pub service_id: Option<String>,
    pub symptom: Symptom,
    pub severity: Severity,
    pub started_at: u64,
    pub last_at: u64,
    pub acknowledged_at: Option<u64>,
    pub resolved_at: Option<u64>,
    pub unverified: bool,
    pub observations: u32,
    pub value: Option<u32>,
    pub peak: Option<u32>,
    pub sample_id: Option<i64>,
    pub lesson: Option<Lesson>,
    pub events: Vec<Event>,
}

#[derive(Debug)]
pub(crate) struct Observation {
    pub symptom: Symptom,
    pub service_id: Option<String>,
    pub value: Option<u32>,
    /// 未取得有效指标时不会关闭已有事件。可用的状态型信号不必携带数值。
    pub measured: bool,
    pub severity: Option<Severity>,
}

pub(crate) fn observations(m: &Metrics) -> Vec<Observation> {
    use Symptom::*;
    let signals = signals(m, None);
    let mut out = vec![Observation {
        symptom: Connection,
        service_id: None,
        value: None,
        measured: true,
        severity: (m == &Metrics::default()).then_some(Severity::Warning),
    }];
    for (symptom, value) in [
        (Load, m.load),
        (Memory, m.memory),
        (Disk, m.disk),
        (Inodes, m.inodes),
        (Failed, m.failed),
        (Swap, m.swap),
    ] {
        let severity = signals.iter().find(|s| s.key == symptom.code()).map(|s| {
            if s.level == "critical" {
                Severity::Critical
            } else {
                Severity::Warning
            }
        });
        out.push(Observation {
            symptom,
            service_id: None,
            value,
            measured: value.is_some(),
            severity,
        });
    }
    out
}

impl Incident {
    pub(crate) fn is_open(&self) -> bool {
        self.resolved_at.is_none()
    }

    pub(crate) fn create(server_id: &str, at: u64, o: &Observation) -> Option<Self> {
        let severity = o.severity?;
        Some(Self {
            id: uuid::Uuid::new_v4().to_string(),
            server_id: server_id.to_owned(),
            service_id: o.service_id.clone(),
            symptom: o.symptom,
            severity,
            started_at: at,
            last_at: at,
            acknowledged_at: None,
            resolved_at: None,
            unverified: false,
            observations: 0,
            value: None,
            peak: None,
            sample_id: None,
            lesson: None,
            events: vec![],
        })
    }

    fn log(&mut self, at: u64, kind: Transition, request: Option<&str>) {
        // 永远保留首次证据；频繁震荡时只淘汰中间节点。
        if self.events.len() >= 40 {
            self.events.remove(1);
        }
        self.events.push(Event {
            at,
            kind,
            value: if kind == Transition::Missing {
                None
            } else {
                self.value
            },
            request_id: request.map(str::to_owned),
        });
    }

    pub(crate) fn observe(
        &mut self,
        o: &Observation,
        at: u64,
        sample: Option<i64>,
        request: Option<&str>,
    ) -> Option<Transition> {
        if !self.is_open()
            || o.symptom != self.symptom
            || o.service_id != self.service_id
            || at < self.last_at
        {
            return None;
        }
        self.last_at = at;
        let event = if !o.measured {
            let first = !self.unverified;
            self.unverified = true;
            first.then_some(Transition::Missing)
        } else {
            self.value = o.value;
            self.peak = self.peak.max(o.value);
            self.sample_id = sample;
            self.observations = self.observations.saturating_add(1);
            let was_missing = std::mem::replace(&mut self.unverified, false);
            match o.severity {
                None => {
                    self.resolved_at = Some(at);
                    // 从未观测到故障，仅补齐了采样，不能当成一次真实停机后恢复。
                    if was_missing && self.observations == 1 {
                        Some(Transition::Rechecked)
                    } else {
                        Some(Transition::Recovered)
                    }
                }
                Some(level) => {
                    let before = std::mem::replace(&mut self.severity, level);
                    if self.observations == 1 {
                        self.acknowledged_at = None;
                        Some(Transition::Detected)
                    } else if level > before {
                        self.acknowledged_at = None;
                        Some(Transition::Escalated)
                    } else if level < before {
                        Some(Transition::Eased)
                    } else if was_missing {
                        Some(Transition::Observed)
                    } else {
                        None
                    }
                }
            }
        };
        if let Some(e) = event {
            self.log(at, e, request);
        }
        event
    }

    pub(crate) fn annotate(&mut self, lesson: Option<Lesson>, at: u64) -> Result<(), String> {
        match (self.is_open(), lesson) {
            (true, None) => {
                if self.acknowledged_at.is_none() {
                    self.acknowledged_at = Some(at);
                    self.log(at, Transition::Acknowledged, None);
                }
            }
            (false, Some(label)) => {
                if self.events.iter().any(|e| e.kind == Transition::Rechecked) {
                    return Err("此项只补齐了缺测记录，未确认服务故障".into());
                }
                if self.lesson != Some(label) {
                    self.lesson = Some(label);
                    self.log(at, Transition::Reviewed, None);
                }
            }
            (false, None) => return Err("事件已恢复，请刷新后复盘".into()),
            (true, Some(_)) => return Err("事件尚未恢复，不能提前确认根因".into()),
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Recurrence {
    pub previous: u32,
    pub reviewed: u32,
    pub last_lesson: Option<Lesson>,
    pub last_resolved_at: Option<u64>,
}

/// 经验按同一资产与信号隔离。只引用发生在本次事件前、已被人工复盘的记录。
pub(crate) fn memory(events: &[Incident], item: &Incident) -> Recurrence {
    let matching = events.iter().filter(|prior| {
        prior.id != item.id
            && prior.server_id == item.server_id
            && prior.service_id == item.service_id
            && prior.symptom == item.symptom
            && !prior.events.iter().any(|e| e.kind == Transition::Rechecked)
            && prior.resolved_at.is_some_and(|at| at <= item.started_at)
    });
    let last_resolved_at = matching.clone().filter_map(|i| i.resolved_at).max();
    let previous = matching.clone().count() as u32;
    let reviewed = matching.filter(|i| i.lesson.is_some());
    Recurrence {
        previous,
        last_resolved_at,
        reviewed: reviewed.clone().count() as u32,
        last_lesson: reviewed
            .max_by_key(|i| i.resolved_at)
            .and_then(|i| i.lesson),
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Cluster {
    pub symptom: Symptom,
    pub started_at: u64,
    pub servers: Vec<String>,
    pub incident_ids: Vec<String>,
}

/// 各主机的首次异常落在同一个十分钟窗口，只说明同一时期出现，不能据此推定因果。
pub(crate) fn clusters(items: &[Incident], now: u64) -> Vec<Cluster> {
    let mut by_key: HashMap<Symptom, Vec<&Incident>> = HashMap::new();
    for item in items.iter().filter(|i| {
        i.is_open() && !i.unverified && i.last_at <= now && now - i.last_at < 15 * 60_000
    }) {
        by_key.entry(item.symptom).or_default().push(item);
    }
    let mut out = vec![];
    for (symptom, mut all) in by_key {
        all.sort_by_key(|i| i.started_at);
        let mut left = all.as_slice();
        while let Some(first) = left.first() {
            let n = left.partition_point(|i| i.started_at - first.started_at <= 10 * 60_000);
            let span = &left[..n];
            let mut servers: Vec<String> = span.iter().map(|i| i.server_id.clone()).collect();
            servers.sort();
            servers.dedup();
            if servers.len() > 1 {
                out.push(Cluster {
                    symptom,
                    started_at: first.started_at,
                    servers,
                    incident_ids: span.iter().map(|i| i.id.clone()).collect(),
                });
            }
            left = &left[n..];
        }
    }
    out.sort_by(|a, b| {
        b.servers
            .len()
            .cmp(&a.servers.len())
            .then_with(|| b.started_at.cmp(&a.started_at))
            .then_with(|| a.symptom.code().cmp(b.symptom.code()))
    });
    out
}
