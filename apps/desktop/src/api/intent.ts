// 意图和范围在本机解析。只有受支持的枚举和用户看到的主机 ID 能进入后端。
import type { Desk, DeskTab, Focus, Service } from "./workbench";

export interface Intent {
  target: DeskTab | "preview" | "duty";
  ids: string[];
  focus: Focus;
  service?: Service;
  reason: string;
  error?: string;
  today: boolean;
  resolved: boolean;
  explicit: boolean;
  application?: string;
}

function normalize(text: string) {
  return text.normalize("NFKC").trim().toLocaleLowerCase().replace(/\s+/g, " ");
}

interface Reference { text: string; ids: string[]; service?: Service; application?: string; kind: "host" | "group" | "service" | "app" }
function references(desk: Desk) {
  const refs: Reference[] = [];
  for (const h of desk.hosts) {
    refs.push({ text: normalize(h.name), ids: [h.id], kind: "host" });
    if (h.group && !refs.some(r => r.kind === "group" && r.text === normalize(h.group!))) {
      refs.push({ text: normalize(h.group), kind: "group", ids: desk.hosts.filter(a => a.group === h.group).map(a => a.id) });
    }
  }
  for (const s of desk.services) {
    const c = s.config;
    for (const label of [c.label, c.unit, c.unit.replace(/\.service$/, "")]) {
      if (label) refs.push({ text: normalize(label), service: s, ids: [c.serverId], kind: "service" });
    }
    const name = normalize(c.application);
    if (!refs.some(r => r.kind === "app" && r.text === name)) {
      refs.push({ text: name, kind: "app", application: c.application,
        ids: desk.services.filter(item => normalize(item.config.application) === name).map(item => item.config.serverId) });
    }
  }
  return refs.filter(r => r.text && r.text.length >= 2).sort((a, b) => b.text.length - a.text.length);
}

// 长名称优先匹配，避免 web-01 同时命中 web 和 web-01。英文只在完整标识边界匹配。
function mentioned(desk: Desk, text: string) {
  const hits: Reference[] = [];
  const occupied: boolean[] = [];
  let ambiguous = false;
  for (const ref of references(desk)) {
    let at = text.indexOf(ref.text);
    while (at >= 0) {
      const end = at + ref.text.length;
      const edge = /[a-z0-9_.-]/;
      const attached = (edge.test(ref.text[0]) && edge.test(text[at - 1] || "")) ||
        (edge.test(ref.text[ref.text.length - 1]) && edge.test(text[end] || ""));
      if (!attached) {
        const same = hits.find(r => r.text === ref.text);
        if (same && (same.ids.slice().sort().join() !== ref.ids.slice().sort().join() ||
          (ref.service && same.service && ref.service.id !== same.service.id))) ambiguous = true;
        if (!occupied.slice(at, end).some(Boolean)) {
          hits.push(ref);
          for (let i = at; i < end; i++) occupied[i] = true;
        } else if (same && ref.service && !same.service) {
          same.service = ref.service;
        }
      }
      at = text.indexOf(ref.text, end);
    }
  }
  return { hits, ambiguous };
}

export function interpret(raw: string, desk: Desk, selected: string[] = []): Intent {
  const text = normalize(raw);
  const query: Intent = {
    target: "investigate", focus: "general", ids: selected.slice(), explicit: false, reason: "仅操作上方选中的主机",
    today: /今天|今日|\btoday\b/.test(text), resolved: /已恢复|复盘|历史|上次故障|解决过/.test(text),
  };
  if (!text) return query;
  if (raw.length > 200 || /[\u0000-\u001f\u202a-\u202e\u2066-\u2069]|[|;&\x60<>]|\$\(|\b(?:sudo|rm|mkfs|shutdown|reboot|curl|systemctl|bash|ssh|passwd|password|token|secret|api[_ -]?key)\b|密码|凭据|密钥|私钥|删除|关机|重启|清空|执行命令|修改配置/.test(text)) {
    return { ...query, error: "这里只接受排查目标。请去掉凭据、命令和直接变更要求。" };
  }
  const { hits, ambiguous } = mentioned(desk, text);
  const services = Array.from(new Set(hits.flatMap(r => r.service ? [r.service] : [])));
  if (services.length === 1) query.service = services[0];
  query.application = hits.find(r => r.application)?.application ?? query.service?.config.application;
  if (ambiguous) return { ...query, error: "名称对应多个目标。请移除重名词，手动选择主机或在拓扑中指定服务。" };
  if (/除了|除去|排除|不要查|不含|非生产|以外|except\b/.test(text)) {
    return { ...query, error: "排除范围容易产生歧义，请直接选择要检查的主机。" };
  }
  const topics: Focus[] = [];
  if (/磁盘|存储|根盘|空间|容量|分区|文件节点|inodes?|disk\b|storage\b/.test(text)) topics.push("storage");
  if (/内存|换页|交换|oom\b|memory\b|swap\b/.test(text)) topics.push("memory");
  if (/负载|排队|卡顿|处理器|cpu\b|\bi\/?o\b|变慢|很慢|响应慢|性能|延[时迟]/.test(text)) topics.push("cpu");
  if (/服务(?!器)|实例|进程|不可用|端口|故障|掉线|service\b/.test(text)) topics.push("services");
  if (/值守|定时|自动巡检|watch\b/.test(text)) query.target = "duty";
  else if (/回退记录|修复记录|处置记录|修复结果/.test(text)) query.target = "receipts";
  else if (/拓扑|依赖|下游|上游|影响范围|topology\b/.test(text)) query.target = "topology";
  else if (/修复|启动服务|预演|拉起|恢复服务|修好|恢复运行|repair\b/.test(text)) query.target = "preview";
  else if (/复核|复查|验证|恢复了|还正常|好了吗|verify\b/.test(text)) query.focus = "verify";
  else if (/事件|复盘|历史|同时|复发|哪些|汇总|报告|概况|告警|趋势|有问题|incidents?\b/.test(text)
      && !/即时|实时|定位|排查|重查/.test(text)) query.target = "incidents";
  else if (topics.length>1 || /四项深查|全面检查|全面排查|全项检查|full check\b/.test(text)) query.focus = "full";
  else if (topics.length===1) query.focus = topics[0];
  else if (services.length) query.focus = "services";
  else if (!/检查|健康|巡检|排查|诊断|状况|情况|状态|异常|问题|风险|看看|查一|分析|正常|inspect\b|health\b|investigate\b|check\b/.test(text)) {
    return { ...query, error: "未识别排查目标。可以描述负载、内存、磁盘、服务、事件或依赖。" };
  }
  if (hits.length) {
    const specific = hits.filter(r => r.kind === "host" || r.kind === "service");
    const refs = specific.length ? specific : hits;
    query.ids = [...new Set(refs.flatMap(r => r.ids))];
    query.reason = "按名称匹配 " + refs.map(r => "「" + r.text + "」").join("、");
    query.explicit = true;
  } else if (/异常主机|告警主机|有问题的|故障主机|待处理/.test(text)) {
    query.ids = [...new Set(desk.cases.filter(i => !i.resolvedAt).map(i => i.serverId))];
    query.reason = "当前有未恢复事件的主机";
    query.explicit = true;
  } else if (/全部主机|所有主机|所有服务器|全部服务器|全量|所有机器|全组|全网/.test(text)) {
    query.ids = desk.hosts.map(h => h.id);
    query.reason = "全部已授权主机";
    query.explicit = true;
  }
  if (query.target === "preview") {
    query.reason = query.service ? "仅预演 " + query.service.config.label + "，需要另行申请审批" : "请在拓扑中选择确切的服务后预演";
  }
  return query;
}
