//! 历史记录只包含有限的指标、时间和固定分类，不保存远端原文、模型回复或命令。
use super::probe::{signals, Metrics, Signal};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Source {
    Manual,
    Mcp,
    Watch,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
pub(super) enum Issue {
    Timeout,
    Connection,
    Untrusted,
    Credentials,
    Redaction,
    Incomplete,
    Unsupported,
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct Reading {
    pub at: u64,
    pub(super) source: Source,
    pub(crate) metrics: Metrics,
    pub(super) issue: Option<Issue>,
    pub(crate) request_id: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Sample {
    pub id: i64,
    pub at: u64,
    pub source: Source,
    pub level: &'static str,
    pub metrics: Metrics,
    pub(super) signals: Vec<Signal>,
    pub issue: Option<&'static str>,
    pub change: &'static str,
    #[serde(skip)]
    pub(crate) baseline_id: Option<i64>,
    pub request_id: Option<String>,
}

impl Sample {
    pub(crate) fn valid(&self) -> bool {
        self.level != "unknown"
    }

    pub(super) fn rank(&self) -> u8 {
        match self.level {
            "critical" => 4,
            "warning" => 3,
            "unknown" => 2,
            "partial" => 1,
            _ => 0,
        }
    }

    pub(super) fn notify(&self, previous: Option<&Sample>) -> bool {
        match self.change {
            "first" => self.rank() >= 2 && previous.is_none_or(|p| p.level != self.level),
            "new" | "worse" | "recovered" => true,
            _ => self.level == "unknown" && previous.is_some_and(Self::valid),
        }
    }
}

fn incomplete(m: &Metrics) -> bool {
    [m.load, m.memory, m.disk, m.inodes, m.failed, m.swap].contains(&None)
}

// 缺测不能证明问题消失。保留上一份有效证据，待指标齐全后才允许报恢复。
fn change(prev: Option<&Sample>, now: &Sample) -> &'static str {
    let Some(prev) = prev else { return "first" };
    if !now.valid() {
        return "unverified";
    }
    if now.rank() >= 3 {
        if prev.rank() < 3 {
            return "new";
        }
        // 一项恢复不能抵消另一项升级，尤其是已有其他严重信号时。
        let escalated = now.signals.iter().any(|s| {
            s.level == "critical"
                && prev
                    .signals
                    .iter()
                    .any(|old| old.key == s.key && old.level == "warning")
        });
        if escalated || now.rank() > prev.rank() {
            return "worse";
        }
        if now
            .signals
            .iter()
            .any(|new| !prev.signals.iter().any(|old| old.key == new.key))
        {
            return "new";
        }
        let eased = now.signals.iter().any(|s| {
            s.level == "warning"
                && prev
                    .signals
                    .iter()
                    .any(|old| old.key == s.key && old.level == "critical")
        });
        if now.issue.is_none()
            && (eased || now.rank() < prev.rank() || now.signals.len() < prev.signals.len())
        {
            return "improved";
        }
    } else if now.issue.is_some() {
        return "unverified";
    } else if prev.rank() >= 3 {
        return "recovered";
    }
    "stable"
}

/// 手动研判与 MCP 默认复查使用同一基准。缺测样本不能把尚未复核的异常挤掉。
pub(super) fn baseline(all: &[Sample]) -> Option<&Sample> {
    let latest = all.last()?;
    let prior = || all.iter().find(|s| Some(s.id) == latest.baseline_id);
    if !latest.valid() {
        return prior();
    }
    if latest.level == "partial" {
        if let Some(alert) = prior().filter(|s| s.rank() >= 3) {
            return Some(alert);
        }
    }
    Some(latest)
}

pub(crate) fn samples(rows: Vec<(i64, Reading)>) -> Vec<Sample> {
    let mut out = Vec::with_capacity(rows.len());
    let mut baseline: Option<usize> = None;
    for (id, row) in rows {
        let prev: Option<&Sample> = baseline.map(|idx| &out[idx]);
        let signals = signals(&row.metrics, prev.map(|s| &s.metrics));
        let issue = match row.issue {
            Some(Issue::Timeout) => Some("连接或采集超时，需复查"),
            Some(Issue::Connection) => Some("未能建立可信 SSH 会话，请核对连接及认证"),
            Some(Issue::Untrusted) => Some("SSH 拒绝本次巡检，请核对主机身份和授权"),
            Some(Issue::Credentials) => Some("无法加载连接配置，请核对本机资产"),
            Some(Issue::Redaction) => Some("本机脱敏暂不可用，请核对审查密钥后复查"),
            Some(Issue::Incomplete) => Some("采集结果不完整或格式不符，未采信"),
            Some(Issue::Unsupported) => Some("未能执行 Linux 只读探测，请核对远端系统与权限"),
            None if incomplete(&row.metrics) => Some("部分指标不可用，缺测项未参与判断"),
            None => None,
        };
        let level = if row.issue.is_some() || row.metrics == Metrics::default() {
            "unknown"
        } else if signals.iter().any(|s| s.level == "critical") {
            "critical"
        } else if !signals.is_empty() {
            "warning"
        } else if issue.is_some() {
            "partial"
        } else {
            "healthy"
        };
        let mut sample = Sample {
            id,
            at: row.at,
            source: row.source,
            level,
            metrics: row.metrics,
            signals,
            issue,
            change: "",
            baseline_id: prev.map(|s| s.id),
            request_id: row.request_id,
        };
        sample.change = change(prev, &sample);
        if sample.valid() && !(level == "partial" && prev.is_some_and(|p| p.rank() >= 3)) {
            baseline = Some(out.len());
        }
        out.push(sample);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn reading(disk: u32) -> Reading {
        Reading {
            at: 100,
            source: Source::Watch,
            metrics: Metrics {
                load: Some(15),
                memory: Some(48),
                disk: Some(disk),
                inodes: Some(31),
                failed: Some(0),
                swap: Some(0),
            },
            issue: None,
            request_id: None,
        }
    }
    #[test]
    fn individual_escalation_is_never_hidden_by_another_recovery() {
        for disk in [50, 98] {
            let mut old = reading(98);
            old.metrics.memory = Some(89);
            let mut now = reading(disk);
            now.metrics.memory = Some(98);
            let data = samples(vec![(1, old), (2, now)]);
            assert_eq!(data[1].change, "worse");
            assert!(data[1].notify(Some(&data[0])));
        }
    }

    #[test]
    fn repeated_unknown_is_not_a_new_incident() {
        let missing = |issue| Reading {
            metrics: Metrics::default(),
            issue: Some(issue),
            ..reading(0)
        };
        let data = samples(vec![
            (1, missing(Issue::Untrusted)),
            (2, missing(Issue::Credentials)),
        ]);
        assert!(data[0].notify(None));
        assert_eq!(data[1].level, "unknown");
        assert!(!data[1].notify(Some(&data[0])));
    }

    #[test]
    fn incident_requires_full_evidence_to_recover_and_does_not_repeat() {
        let mut gap = reading(50);
        gap.metrics.disk = None;
        let mut timeout = reading(50);
        timeout.metrics = Metrics::default();
        timeout.issue = Some(Issue::Timeout);
        let rows = vec![
            reading(50),
            reading(84),
            reading(98),
            reading(96),
            reading(81),
            gap,
            timeout,
            reading(60),
            reading(59),
        ];
        let data = samples(
            rows.into_iter()
                .enumerate()
                .map(|(i, v)| (i as i64, v))
                .collect(),
        );
        assert_eq!(
            data.iter().map(|s| s.change).collect::<Vec<_>>(),
            [
                "first",
                "new",
                "worse",
                "stable",
                "improved",
                "unverified",
                "unverified",
                "recovered",
                "stable"
            ]
        );
        assert_eq!(data[5].level, "partial");
        assert_eq!(data[6].level, "unknown");
        assert_eq!(data[7].baseline_id, Some(data[4].id));
        assert_eq!(baseline(&data[..7]).unwrap().id, data[4].id);
        assert!(!data[3].notify(Some(&data[2])));
        assert!(data[7].notify(Some(&data[6])));
        assert!(!data[8].notify(Some(&data[7])));
    }
}
