import { causes, treatments, symptomLabels,availability, type Check, type Desk, type Incident, type Lesson, type Service } from "../../api/workbench";

export function time(at: number | null | undefined) {
  if (!at) return "未采集";
  const d = new Date(at);
  const part = (n: number) => n.toString().padStart(2, "0");
  return [part(d.getMonth() + 1), part(d.getDate())].join("/") + " " + [part(d.getHours()), part(d.getMinutes()), part(d.getSeconds())].join(":");
}
export function relative(at: number, now: number) {
  const m = Math.floor((now - at) / 60000);
  if (m < 0) return "时钟异常";
  return m < 1 ? "刚刚" : m < 60 ? m + " 分钟前" : m < 1440 ? Math.floor(m / 60) + " 小时前" : time(at);
}
export function stale(at: number, now: number) {
  return now < at || now - at >= 900_000;
}
export function name(desk: Desk, id: string) {
  return desk.hosts.find(h => h.id === id)?.name || "主机不可用";
}
export function shortService(desk: Desk, id: string | null) {
  return desk.services.find(s => s.id === id)?.config.label || "服务已移除";
}
export function title(desk: Desk, item: Incident) {
  if (item.serviceId && (!item.observations || item.events.some(e=>e.kind==="rechecked"))) {
    return shortService(desk,item.serviceId) + " 监测缺失";
  }
  return item.serviceId ? shortService(desk, item.serviceId) + " 异常" : symptomLabels[item.symptom];
}
export function serviceStatus(service: Service, now: number) {
  if (!service.latest) return "未检查";
  return stale(service.latest.at, now) ? "待复核" : availability[service.latest.state];
}
export function stateTone(check: Check | null, now: number) {
  if (!check || stale(check.at, now) || check.state === "unknown") return "muted";
  return check.state === "available" ? "success" : "danger";
}
export function hint(item: Incident, now: number) {
  if (item.events.some(e=>e.kind==="rechecked")) return "已核实";
  return item.resolvedAt ? "已恢复" : item.unverified || stale(item.lastAt, now) ? "待复核" : item.severity === "critical" ? "严重" : "关注";
}
export function tone(item: Incident, now: number) {
  return item.resolvedAt ? "success" : item.unverified || stale(item.lastAt, now) ? "muted" : item.severity === "critical" ? "danger" : "warning";
}
export function lessonText(lesson: Lesson) {
  return causes[lesson.cause] + " · " + treatments[lesson.treatment];
}
const probeMetrics: Record<string, [string, string]> = {
  cores: ["逻辑核", " 核"], running: ["可运行任务", " 个"], load5: ["每核 5 分钟负载", "%"],
  cpuWait: ["CPU 等待", "%"], blocked: ["阻塞任务", " 个"], ioWait: ["I/O 等待", "%"], ioFull: ["全部阻塞", "%"],
  totalMiB: ["总内存", " MiB"], freeMiB: ["可用内存", " MiB"], slabMiB: ["不可回收缓存", " MiB"],
  anonMiB: ["匿名内存", " MiB"], memWait: ["内存等待", "%"], pswpin: ["换入", " 页"], pswpout: ["换出", " 页"],
  pgmajfault: ["主要缺页", " 次"], oom_kill: ["内存耗尽终止", " 次"], spaceMiB: ["剩余空间", " MiB"],
  freeInodes: ["可用节点", " 个"], active: ["运行", " 个"], failed: ["失败", " 个"], starting: ["启动中", " 个"], restarting: ["正在重试", " 个"],
};
export function observation(key: string, value: number) {
  const [label, unit] = probeMetrics[key] ?? [key, ""];
  const n = ["cpuWait", "ioWait", "ioFull", "memWait"].includes(key) ? value / 100 : value;
  return label + " " + n.toLocaleString("zh-CN") + unit;
}
export function serverOptions(data: Desk) {
  return data.hosts.map(h => ({
    value: h.id,
    label: (h.group ? h.group + " / " : "") + h.name +
      (data.hosts.some(a => a.name === h.name && a.group === h.group && a.id !== h.id) ? " · " + h.id.slice(0, 8) : ""),
  }));
}
