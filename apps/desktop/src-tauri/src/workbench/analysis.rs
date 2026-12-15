//! 先在本地构造可核对的解释与反证。没有相应观测的方向不进入候选。
//! 趋势只用于提前复核，不以外推值关闭事件或授权操作。
use super::{incident::Symptom, probes::Probe, report::Report, topology::Availability};
use crate::health::Sample;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Forecast {
    pub server_id: String,
    pub symptom: Symptom,
    pub observed_at: u64,
    pub span_minutes: u64,
    pub points: u32,
    pub current: u32,
    pub gain: u32,
    pub minutes_to_critical: u64,
}

/// 连续四个及以上有效样本、跨度至少 30 分钟，至少三次增长且没有回落。
/// 只预测 24 小时内可能越过严重阈值的持久型容量指标。时钟回拨、缺测和断层都会截断窗口。
pub(crate) fn forecast(server_id: &str, history: &[Sample], now: u64) -> Vec<Forecast> {
    let Some(latest) = history.last() else {
        return vec![];
    };
    if latest.at > now || now - latest.at >= super::topology::FRESH_MS {
        return vec![];
    }
    let mut out = Vec::new();
    for symptom in [Symptom::Disk, Symptom::Inodes] {
        let value = |s: &Sample| match symptom {
            Symptom::Disk => s.metrics.disk,
            _ => s.metrics.inodes,
        };
        let Some(current) = value(latest).filter(|v| (50..95).contains(v)) else {
            continue;
        };
        let (mut prior, mut at) = (current, latest.at);
        let mut growth = 0;
        let mut count = 1;
        for sample in history.iter().rev().skip(1) {
            let Some(n) = value(sample) else {
                break;
            };
            if sample.at >= at
                || at - sample.at > 90 * 60_000
                || latest.at - sample.at > 24 * 60 * 60_000
                || n > prior
            {
                break;
            }
            growth += u32::from(n < prior);
            count += 1;
            prior = n;
            at = sample.at;
        }
        let span = (latest.at - at) / 60_000;
        if span < 30 || count < 4 || growth < 3 || current - prior < 3 {
            continue;
        }
        let remaining = ((latest.at - at) * u64::from(95 - current))
            .div_ceil(u64::from(current - prior) * 60_000);
        if remaining <= 1440 {
            out.push(Forecast {
                server_id: server_id.into(),
                symptom,
                observed_at: latest.at,
                span_minutes: span,
                points: count,
                current,
                gain: current - prior,
                minutes_to_critical: remaining,
            });
        }
    }
    out
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Support {
    Observed,
    Correlated,
    Unconfirmed,
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Hypothesis {
    ResourceWait,
    StorageWait,
    MemoryPressure,
    SwapActivity,
    Capacity,
    NodeCapacity,
    Upstream,
    ServiceDown,
    Port,
    Restarting,
    Unavailable,
}

impl Hypothesis {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::ResourceWait => "cpu",
            Self::StorageWait => "io",
            Self::MemoryPressure => "memory",
            Self::SwapActivity => "swap",
            Self::Capacity => "disk",
            Self::NodeCapacity => "inodes",
            Self::Upstream => "upstream",
            Self::ServiceDown => "inactive",
            Self::Port => "port",
            Self::Restarting => "retry",
            Self::Unavailable => "connection",
        }
    }

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::ResourceWait => "计算资源竞争",
            Self::StorageWait => "读写阻塞",
            Self::MemoryPressure => "内存分配压力",
            Self::SwapActivity => "交换活动",
            Self::Capacity => "根分区容量风险",
            Self::NodeCapacity => "文件节点不足",
            Self::Upstream => "上游服务可能影响当前应用",
            Self::ServiceDown => "登记的业务单元异常",
            Self::Port => "服务状态与端口不一致",
            Self::Restarting => "系统服务反复启动",
            Self::Unavailable => "采集链路异常",
        }
    }

    pub(crate) fn verify(self) -> &'static str {
        match self {
            Self::ResourceWait => {
                "在相同负载下对比运行队列和 CPU 等待。若读写等待更高，优先定位 I/O。"
            }
            Self::StorageWait => "对比同一时段的换页数与磁盘延迟，排除内存紧张引发的读写压力。",
            Self::MemoryPressure => "对比可用内存与分配等待的连续样本，核查工作集和内核占用变化。",
            Self::SwapActivity => "延长取样窗口，对照换页增量和应用延迟，排除历史冷页。",
            Self::Capacity => "对比根分区可写余量及增长路径。先确认业务数据实际写在该分区。",
            Self::NodeCapacity => "比较文件数量增长和可用节点，排查短周期临时文件堆积。",
            Self::Upstream => "先检查异常上游恢复后下游是否同时恢复，再决定是否调整下游。",
            Self::ServiceDown => "核对维护计划、服务退出原因与最近部署，先排除计划内停机。",
            Self::Port => "核对服务监听配置和启动时长。进程活动不能证明端口或应用可用。",
            Self::Restarting => "核对失败服务的重启间隔和退出状态，检查资源限制和依赖。",
            Self::Unavailable => "核对主机身份、网络和资产配置。无法观测不代表服务器已经宕机。",
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Finding {
    pub kind: Hypothesis,
    pub title: String,
    pub support: Support,
    pub evidence: String,
    pub verify: String,
}

pub(super) fn findings(r: &Report) -> Vec<Finding> {
    use Hypothesis::*;
    use Support::*;
    let mut result = Vec::new();
    let mut add = |kind: Hypothesis, support, evidence: String| {
        result.push(Finding {
            kind,
            title: kind.title().into(),
            support,
            evidence,
            verify: kind.verify().into(),
        })
    };
    let n = |p, key: &str| {
        r.evidence
            .iter()
            .find(|e| e.probe == p)?
            .numbers
            .get(key)
            .copied()
    };
    let m = &r.metrics;
    if *m == crate::health::Metrics::default() {
        add(
            Unavailable,
            Observed,
            "本轮未取得有效主机指标，保留先前事件。".into(),
        );
        return result;
    }
    let affected = r.services.iter().filter(|s| s.upstream_alerts > 0).count();
    if affected > 0 {
        add(
            Upstream,
            Correlated,
            format!("{affected} 个登记服务存在异常上游。依赖由管理员声明，尚不能确认故障传播。"),
        );
    }
    let stopped = r
        .services
        .iter()
        .filter(|s| matches!(s.check.state, Availability::Stopped | Availability::Failed))
        .count();
    if stopped > 0 {
        add(
            ServiceDown,
            Observed,
            format!("{stopped} 个登记的单元已停止或失败，尚未确认停机原因。"),
        );
    }
    let endpoints = r
        .services
        .iter()
        .filter(|s| s.check.state == Availability::PortDown)
        .count();
    if endpoints > 0 {
        add(
            Port,
            Observed,
            format!("{endpoints} 个验证端口未监听，需继续核对启动时长和配置。"),
        );
    }
    if let Some(retries) = n(Probe::Services, "restarting").filter(|x| *x > 0) {
        add(
            Restarting,
            Observed,
            format!("系统中有 {retries} 个服务处于自动重启状态，未必属于已登记的应用。"),
        );
    }
    let load = m.load.is_some_and(|v| v >= 100);
    let cpu = n(Probe::Cpu, "cpuWait");
    let io = n(Probe::Io, "ioWait");
    let blocked = n(Probe::Io, "blocked");
    if cpu.is_some_and(|v| v >= 1000) {
        add(
            ResourceWait,
            Observed,
            format!(
                "10 秒内有任务等待 CPU 的时间占比为 {}%。",
                cpu.unwrap_or_default() as f64 / 100.
            ),
        );
    } else if load {
        add(
            ResourceWait,
            Unconfirmed,
            if cpu.is_some() {
                "负载升高，但短时 CPU 等待低于 10%，暂不支持持续计算争用。"
            } else {
                "负载升高，缺少等待数据，无法区分计算与阻塞。"
            }
            .into(),
        );
    }
    if io.is_some_and(|v| v >= 500) || blocked.is_some_and(|v| v > 0) {
        add(
            StorageWait,
            Observed,
            match (io, blocked) {
                (Some(p), Some(b)) => format!(
                    "10 秒内 I/O 等待占比 {}%，采样时阻塞 {b} 项。",
                    p as f64 / 100.
                ),
                _ => "出现阻塞任务或 I/O 等待占比达到 5%。".into(),
            },
        );
    }
    let memory = m.memory.is_some_and(|v| v >= 85);
    if n(Probe::Paging, "oom_kill").is_some_and(|v| v > 0) {
        add(
            MemoryPressure,
            Observed,
            "约一秒窗口内内核因内存耗尽而终止进程。".into(),
        );
    } else if n(Probe::Memory, "memWait").is_some_and(|v| v >= 100) {
        add(
            MemoryPressure,
            Observed,
            "内存分配等待达到 1%，存在可观测的回收压力。".into(),
        );
    } else if memory {
        add(
            MemoryPressure,
            Unconfirmed,
            "内存使用率升高，但缺少正在发生分配等待的证据。".into(),
        );
    }
    if let Some((input, output)) = n(Probe::Paging, "pswpin").zip(n(Probe::Paging, "pswpout")) {
        if input + output > 0 {
            add(
                SwapActivity,
                Observed,
                format!("约一秒内换入 {input} 页、换出 {output} 页。"),
            );
        } else if m.swap.is_some_and(|v| v >= 75) {
            add(
                SwapActivity,
                Unconfirmed,
                "交换空间占用偏高，但当前窗口换入和换出均为零。".into(),
            );
        }
    }
    for (kind, percent, count, unit) in [
        (Capacity, m.disk, n(Probe::Storage, "spaceMiB"), "MiB"),
        (
            NodeCapacity,
            m.inodes,
            n(Probe::Storage, "freeInodes"),
            "个节点",
        ),
    ] {
        if let Some(v) = percent.filter(|v| *v >= 80) {
            let detail = count
                .map(|val| format!("，本次可用余量为 {val} {unit}"))
                .unwrap_or_default();
            add(
                kind,
                Observed,
                format!("使用率 {v}%{detail}，未读取目录或用户数据。"),
            );
        }
    }
    result.sort_by_key(|f| f.support);
    result
}

pub(super) fn prioritize(items: &mut [Finding], codes: &[String]) {
    // 模型只能在相同证据等级内调整顺序。直接观测优先于同期关联和未证实的解释。
    items.sort_by_key(|f| {
        (
            f.support,
            codes
                .iter()
                .position(|c| c == f.kind.code())
                .unwrap_or(usize::MAX),
        )
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        health::{
            history_samples,
            tests::{fixture, reading},
        },
        ops,
    };

    #[test]
    fn requires_fresh_monotone_capacity_samples_without_gaps() {
        let (db, row, _) = fixture();
        let rev = ops::asset_revision(&row);
        let add = |i: u64, disk| {
            let mut data = reading(i * 600_000);
            data.metrics.disk = disk;
            db.record_health(&row.id, &rev, None, &data).unwrap();
            history_samples(db.health_history(&row.id).unwrap())
        };
        add(0, Some(75));
        add(1, Some(76));
        assert!(forecast(&row.id, &add(2, Some(77)), 1_200_000).is_empty());
        let series = add(3, Some(78));
        let risk = forecast(&row.id, &series, 1_800_000).remove(0);
        assert_eq!(risk.minutes_to_critical, 170);
        assert!(forecast(&row.id, &series, 2_700_000).is_empty());
        assert!(forecast(&row.id, &add(4, Some(77)), 2_400_000).is_empty());
        assert!(forecast(&row.id, &add(5, None), 3_000_000).is_empty());
    }

    #[test]
    fn model_never_promotes_speculation_over_an_observation() {
        let empty = || String::new();
        let mut events = [
            (Hypothesis::Upstream, Support::Correlated),
            (Hypothesis::ResourceWait, Support::Unconfirmed),
            (Hypothesis::Capacity, Support::Observed),
            (Hypothesis::ServiceDown, Support::Observed),
        ]
        .map(|(kind, support)| Finding {
            kind,
            support,
            title: empty(),
            evidence: empty(),
            verify: empty(),
        });
        prioritize(
            &mut events,
            &["cpu".into(), "upstream".into(), "inactive".into()],
        );
        assert_eq!(events[0].kind, Hypothesis::ServiceDown);
        assert_eq!(events[1].kind, Hypothesis::Capacity);
        assert_eq!(events[3].support, Support::Unconfirmed);
    }
}
