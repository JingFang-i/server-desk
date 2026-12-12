/** 用户选择本地自然日，数据库查询使用 UTC 半开区间。按日历推进以兼容夏令时。 */
export function auditDates(range: [number, number] | null) {
  if (!range) return {};
  const [start, end] = range.map(stamp => new Date(stamp));
  start.setHours(0, 0, 0, 0);
  end.setHours(0, 0, 0, 0);
  end.setDate(end.getDate() + 1);
  return { startAt: start.toISOString(), endAt: end.toISOString() };
}
