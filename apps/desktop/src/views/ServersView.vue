<script setup lang="ts">
import { computed, h, nextTick, onActivated, onBeforeUnmount, onDeactivated, reactive, ref, watch } from "vue";
import {
  NAlert,
  NButton,
  NCard,
  NDropdown,
  NEmpty,
  NForm,
  NFormItem,
  NIcon,
  NInput,
  NInputNumber,
  NModal,
  NRadioButton,
  NRadioGroup,
  NSelect,
  NSwitch,
  NTag,
  NTree,
  useDialog,
  useMessage,
  type TreeOption,
  type DropdownOption,
  type FormInst,
  type FormRules,
} from "naive-ui";
import {
  AddOutline, CheckmarkOutline, ChevronDownOutline, ChevronForwardOutline, CloseOutline,
  ContractOutline, CopyOutline, CreateOutline, CubeOutline, ExpandOutline, FlashOutline, FolderOpenOutline,
  InformationCircleOutline, KeyOutline, LayersOutline, ListOutline, PersonOutline, PulseOutline, RefreshOutline, ReorderThreeOutline,
  SearchOutline, ShieldCheckmarkOutline, SwapVerticalOutline, TerminalOutline,
} from "@vicons/ionicons5";
import { baseName, useServerTasks } from "../composables/useServerTasks";
import TransferProgress from "../components/TransferProgress.vue";
import { callOutcome } from "../api/callOutcome";
import ServerRack from "../components/ServerRack.vue";
import ServerOpticalGrid, { type GridConnState, type GridGroup, type GridHealthInfo } from "../components/ServerOpticalGrid.vue";
import { api, type AuthMethod, type LayoutItem, type SaveServerInput, type ServerConfig } from "../api";
import { healthApi } from "../api/health";
import { open } from "@tauri-apps/plugin-dialog";
import { matchesServer, useServersStore } from "../stores/servers";
import { startDesktopTask } from "../stores/activity";
import { clearSpatialHandlers, registerSpatialHandlers, useSpatialStore } from "../stores/spatial";

const store = useServersStore();
const spatial = useSpatialStore();
const message = useMessage();
const dialog = useDialog();


const props = defineProps<{ focusRequest?: { id: string } | { connected: true } | { interrupted: true } | null }>();
const emit = defineEmits<{ focusHandled: [] }>();
const detailTitle = ref<HTMLElement | null>(null);

const actionOptions = computed<DropdownOption[]>(() => {
  const connected = selectedConnState.value === "connected";
  return [
    ...(connected
      ? [{ label: "SSH 测试", key: "test" }, { label: "断开连接", key: "disconnect", disabled: selectedServer.value ? disconnectingIds.has(selectedServer.value.id) : false }]
      : [{ label: "执行命令", key: "exec" }, { label: "文件传输", key: "files" }]),
    { type: "divider", key: "order" },
    { label: "组内上移", key: "move-up", disabled: !canMove(-1) },
    { label: "组内下移", key: "move-down", disabled: !canMove(1) },
    { label: "重置指纹", key: "reset" },
    { type: "divider", key: "divider" },
    { label: "删除服务器", key: "delete", props: { style: { color: "var(--danger)" } } },
  ];
});

function handleAction(key: string, row: ServerConfig) {
  switch (key) {
    case "test": void testRow(row); break;
    case "disconnect": void disconnectRow(row); break;
    case "exec": openExec(row); break;
    case "files": openFiles(row); break;
    case "reset": confirmResetHostkey(row); break;
    case "delete": confirmRemove(row); break;
    case "move-up": void moveWithinGroup(row, -1); break;
    case "move-down": void moveWithinGroup(row, 1); break;
  }
}

type ConnState = "connected" | "error" | "disconnected";
const connMap = ref<Record<string, ConnState>>({});
const connectFailures = reactive(new Map<string, string>());
const connectingIds = reactive(new Set<string>());
const disconnectingIds = reactive(new Set<string>());
const justConnected = ref<string | null>(null);
const viewMode = ref<"room" | "tree">(localStorage.getItem("serverdesk.serversView") === "tree" ? "tree" : "room");
function setViewMode(mode: "room" | "tree") {
  viewMode.value = mode;
  localStorage.setItem("serverdesk.serversView", mode);
  if (mode === "room" && !firstServer.value) spatial.stageMode = "interactive";
  else spatial.stageMode = "ambient";
}
const healthMap = ref<Record<string, GridHealthInfo>>({});
async function refreshHealthSnapshots() {
  try {
    const overview = await healthApi.overview();
    const map: Record<string, GridHealthInfo> = {};
    for (const s of overview.servers) {
      const latest = s.latest;
      if (!latest) continue;
      const load = latest.metrics.load;
      const memory = latest.metrics.memory;
      const disk = latest.metrics.disk;
      const highLoad =
        latest.level === "critical" ||
        (load != null && load >= 80) ||
        (memory != null && memory >= 85) ||
        (disk != null && disk >= 90);
      map[s.id] = { highLoad, level: latest.level, load, memory, disk };
    }
    healthMap.value = map;
    spatial.mergeHealthMap(map);
  } catch {
    // 巡检接口不可用或锁屏时静默保持无告警
  }
}
const connLabels = {
  connected: "已连接",
  error: "连接异常",
  disconnected: "未连接",
  connecting: "连接中",
};
let statusTimer: number | undefined;
let statusVersion = 0;

function shallowEqualMap<T>(a: Record<string, T>, b: Record<string, T>): boolean {
  const keysA = Object.keys(a);
  const keysB = Object.keys(b);
  if (keysA.length !== keysB.length) return false;
  for (const k of keysA) {
    if (a[k] !== b[k]) return false;
  }
  return true;
}

function sameStringSet(a: ReadonlySet<string>, b: ReadonlySet<string>): boolean {
  if (a.size !== b.size) return false;
  for (const v of a) {
    if (!b.has(v)) return false;
  }
  return true;
}

async function refreshConnStatus() {
  if (document.hidden) return;
  const version = ++statusVersion;
  try {
    const list = await api.sshStatus();
    if (version !== statusVersion) return;
    const map: Record<string, ConnState> = {};
    for (const c of list) {
      map[c.serverId] = c.status === "interrupted" ? "error" : c.status;
      if (c.status === "connected") connectFailures.delete(c.serverId);
    }
    for (const id of connectFailures.keys()) {
      if (map[id] !== "connected") map[id] = "error";
    }
    if (!shallowEqualMap(connMap.value, map)) {
      connMap.value = map;
    }
  } catch {
    // 保险库锁定时由主窗口切换到锁屏。
  }
}

function connState(id: string) {
  if (connectingIds.has(id)) return "connecting";
  return connMap.value[id] ?? "disconnected";
}

function markConn(id: string, state: ConnState) {
  statusVersion++;
  if (connMap.value[id] === state) return;
  connMap.value = { ...connMap.value, [id]: state };
}

let serversActive = false;

function syncSpatialState() {
  const statusMap: Record<string, GridConnState> = {};
  for (const s of store.servers) {
    statusMap[s.id] = connState(s.id);
  }
  spatial.groups = gridGroups.value;
  if (!shallowEqualMap(spatial.connMap, statusMap)) {
    spatial.connMap = statusMap;
  }
  spatial.selectedServerId = selectedServer.value?.id ?? null;
  if (!sameStringSet(spatial.disconnectingIds, disconnectingIds)) {
    spatial.disconnectingIds = new Set(disconnectingIds);
  }
  spatial.filterStatus = statusFilter.value;
  spatial.filterKeyword = keyword.value;
  if (serversActive) {
    spatial.stageMode = viewMode.value === "room" && !firstServer.value && !spatial.webglFallback
      ? "interactive"
      : "ambient";
  }
}

async function runPelicanInspect(serverId: string) {
  if (spatial.patrolCheckingId) return;
  const target = store.servers.find((s) => s.id === serverId);
  if (!target || !target.allowAi) return;
  spatial.patrolCheckingId = serverId;
  try {
    await healthApi.check([serverId]);
    await refreshHealthSnapshots();
    message.success(`鹈鹕已完成「${target.name}」健康检测`);
  } catch (e) {
    message.warning(`「${target.name}」检测未完成：${String(e)}`);
  } finally {
    if (spatial.patrolCheckingId === serverId) spatial.patrolCheckingId = null;
  }
}

onActivated(() => {
  serversActive = true;
  registerSpatialHandlers({
    onSelect: (id) => {
      selectedKey.value = id;
      spatial.inspectorOpen = true;
    },
    onConnect: (server) => { void connectRow(server); },
    onDisconnect: (server) => { void disconnectRow(server); },
    onCancelConnect: (server) => { void cancelConnect(server); },
    onContextMenu: (e, server) => { onGridContextMenu(e, server); },
    onCreateInGroup: (groupName) => { openCreate(groupName); },
    onInspectServer: (id) => { void runPelicanInspect(id); },
  });
  if (!savingLayout.value) void store.load();
  void refreshConnStatus();
  void refreshHealthSnapshots();
  syncSpatialState();
  statusTimer = window.setInterval(refreshConnStatus, 1500);
  window.addEventListener("focus", refreshConnStatus);
  document.addEventListener("visibilitychange", onVisibleRefresh);
});
onDeactivated(() => {
  serversActive = false;
  clearSpatialHandlers();
  spatial.stageMode = "ambient";
  cancelDrag();
  closeServerMenu();
  statusVersion++;
  window.clearInterval(statusTimer);
  window.removeEventListener("focus", refreshConnStatus);
  document.removeEventListener("visibilitychange", onVisibleRefresh);
  showModal.value = false;
  Object.assign(model, emptyModel());
  renameModal.value = false;
  execModal.value = false;
  filesModal.value = false;
});

function onVisibleRefresh() {
  if (document.visibilityState === "visible") void refreshConnStatus();
}

const keyword = ref("");
const statusFilter = ref<"all" | ConnState>("all");
const DEFAULT_GROUP = "默认分组";
const UNGROUPED_KEY = "g:";
const filtering = computed(() => Boolean(keyword.value.trim() || statusFilter.value !== "all"));
const firstServer = computed(() => !store.servers.length && !store.loading && !store.loadError && !filtering.value);
const filteredServers = computed(() => store.servers.filter((server) =>
  (statusFilter.value === "all" || connState(server.id) === statusFilter.value) && matchesServer(server, keyword.value)
));

const statusOptions = computed(() => {
  const counts = { connected: 0, disconnected: 0, error: 0, connecting: 0 };
  for (const server of store.servers) counts[connState(server.id)]++;
  return [
    { key: "all", label: "全部服务器", count: store.servers.length },
    { key: "connected", label: connLabels.connected, count: counts.connected },
    { key: "disconnected", label: connLabels.disconnected, count: counts.disconnected },
    { key: "error", label: connLabels.error, count: counts.error },
  ] as const;
});

function clearFilters() {
  statusFilter.value = "all";
  keyword.value = "";
}

/** 树节点上挂的业务字段（naive-ui 的 TreeOption 允许透传自定义字段） */
type NodeExt = TreeOption & {
  isServerNode?: boolean;
  isGroupNode?: boolean;
  server?: ServerConfig;
  groupName?: string | null;
};

/** 分组 → 该组服务器（未分组用独立键，不会被真实的「默认分组」合并） */
const groupings = computed(() => {
  const groups = new Map<string, ServerConfig[]>();
  let ungrouped: ServerConfig[] = [];
  for (const s of filteredServers.value) {
    const g = (s.group ?? "").trim();
    if (!g) {
      ungrouped.push(s);
      continue;
    }
    if (!groups.has(g)) groups.set(g, []);
    groups.get(g)!.push(s);
  }
  return { groups, ungrouped };
});

const gridGroups = computed<GridGroup[]>(() => {
  const { groups, ungrouped } = groupings.value;
  const out: GridGroup[] = [];
  const names = [...groups.keys()].sort((a, b) => a.localeCompare(b, "zh-CN"));
  for (const name of names) {
    out.push({ key: `g:${name}`, name, isUngrouped: false, servers: groups.get(name)! });
  }
  if (ungrouped.length || (!filtering.value && groups.size > 0 && viewMode.value === "tree")) {
    out.push({ key: UNGROUPED_KEY, name: DEFAULT_GROUP, isUngrouped: true, servers: ungrouped });
  }
  return out;
});

const copiedPair = computed(() =>
  selectedServer.value && copiedField.value
    ? { id: selectedServer.value.id, field: copiedField.value }
    : null,
);
function onGridContextMenu(e: MouseEvent, server: ServerConfig) {
  selectedKey.value = server.id;
  serverMenu.value = { id: server.id, x: e.clientX, y: e.clientY };
}

const treeData = computed<TreeOption[]>(() => {
  const { groups, ungrouped } = groupings.value;
  const nodes: TreeOption[] = [];
  const names = [...groups.keys()].sort((a, b) => a.localeCompare(b, "zh-CN"));
  for (const g of names) {
    const children = groups.get(g)!;
    nodes.push({
      key: `g:${g}`,
      label: g,
      suffix: () => h("span", { class: "group-count" }, children.length),
      prefix: () =>
        h(NIcon, { size: 15, color: "var(--muted)" }, { default: () => h(FolderOpenOutline) }),
      isGroupNode: true,
      groupName: g,
      children: children.map((s) => serverNode(s)),
    });
  }
  if (ungrouped.length || (!filtering.value && groups.size > 0)) {
    nodes.push({
      key: UNGROUPED_KEY,
      label: DEFAULT_GROUP,
      suffix: () => h("span", { class: "group-count" }, ungrouped.length),
      prefix: () =>
        h(NIcon, { size: 15, color: "var(--muted)" }, { default: () => h(FolderOpenOutline) }),
      isGroupNode: true,
      groupName: null,
      children: ungrouped.map((s) => serverNode(s)),
    });
  }
  return nodes;
});

function serverNode(s: ServerConfig): TreeOption {
  return {
    key: s.id,
    label: s.name,
    suffix: () => [
      h("span", { class: `tree-status s-${connState(s.id)}` }, [
        h("span", connLabels[connState(s.id)]),
      ]),
      // 一键复制服务器名称。pointerdown 必须 stop：行的 onPointerdown 会
      // setPointerCapture 到行元素，点击会被重定向到行上，按钮收不到 click
      h(
        "button",
        {
          class: "tree-copy-btn",
          type: "button",
          title: "复制服务器名称",
          "aria-label": `复制服务器名称 ${s.name}`,
          onPointerdown: (e: PointerEvent) => e.stopPropagation(),
          onClick: (e: MouseEvent) => {
            e.stopPropagation();
            void copyServerField(s, "name");
          },
        },
        h(NIcon, { size: 13 }, { default: () => h(CopyOutline) })
      ),
      canReorder.value && h(NIcon, { size: 16, class: "tree-grip", title: "拖动排序或换组", "aria-hidden": "true" },
        { default: () => h(ReorderThreeOutline) }),
    ],
    isServerNode: true,
    server: s,
  };
}

function renderNodeLabel({ option }: { option: TreeOption }) {
  const { server } = option as NodeExt;
  if (!server) return h("span", { title: String(option.label) }, String(option.label));
  return h("span", { class: "tree-identity", title: `${server.name}  ${server.host}:${server.port}` }, [
    h("span", server.name),
    h("span", { class: "tree-address" }, `${server.host}:${server.port}`),
  ]);
}

/** key → 节点附加信息（选中后取详情用） */
const nodeInfo = computed(() => {
  const map = new Map<
    string,
    { server?: ServerConfig; groupName?: string | null; isGroupNode?: boolean }
  >();
  const walk = (nodes: TreeOption[]) => {
    for (const n of nodes) {
      const info = n as NodeExt;
      map.set(String(n.key), {
        server: info.server,
        groupName: info.groupName,
        isGroupNode: info.isGroupNode,
      });
      if (n.children) walk(n.children);
    }
  };
  walk(treeData.value);
  return map;
});

const selectedKey = ref<string | null>(null);
const detailPane = ref<HTMLElement | null>(null);
watch(selectedKey, () => {
  if (detailPane.value) detailPane.value.scrollTop = 0;
}, { flush: "post" });
const selectedKeys = computed<string[]>(() =>
  selectedKey.value ? [selectedKey.value] : []
);
const selectedServer = computed(() => store.servers.find((server) => server.id === selectedKey.value) ?? null);
watch(
  [gridGroups, connMap, () => connectingIds.size, () => disconnectingIds.size, () => selectedKey.value, viewMode, firstServer, () => spatial.webglFallback],
  () => { syncSpatialState(); },
  { deep: false },
);
const selectedGroup = computed(() => {
  if (!selectedKey.value) return null;
  const info = nodeInfo.value.get(selectedKey.value);
  if (!info?.isGroupNode) return null;
  const { groupName } = info;
  const { groups, ungrouped } = groupings.value;
  const members = groupName === null ? ungrouped : groups.get(groupName ?? "") ?? [];
  return { name: groupName ?? DEFAULT_GROUP, isUngrouped: groupName === null, members };
});

function onSelect(keys: string[]) {
  selectedKey.value = keys[0] ?? null;
  if (keys[0]) spatial.inspectorOpen = true;
}

const expandedKeys = ref<string[]>([]);
const allExpanded = computed(() => treeData.value.every(node => expandedKeys.value.includes(String(node.key))));
const collapsedGroups = new Set<string>();
function updateExpanded(keys: Array<string | number>) {
  expandedKeys.value = keys.map(String);
  for (const node of treeData.value) {
    const key = String(node.key);
    if (expandedKeys.value.includes(key)) collapsedGroups.delete(key);
    else collapsedGroups.add(key);
  }
}
// 保留用户已有的折叠状态：搜索/刷新导致数据重算时，只有「新出现的分组」默认展开
watch(
  treeData,
  (nodes) => {
    const keys = nodes.map((n) => String(n.key));
    expandedKeys.value = keys.filter((key) => filtering.value || !collapsedGroups.has(key));
    // 列表和详情共用同一筛选范围；初始进入不默认选中或展开首台服务器，仅在已选中项被过滤移除时清空。
    if (selectedKey.value && !nodeInfo.value.has(selectedKey.value)) {
      selectedKey.value = null;
      spatial.inspectorOpen = false;
    }
  },
  { immediate: true }
);

// 全局搜索和保存后同时定位到树行与详情，包括原来折叠的分组。
async function revealServer(server: ServerConfig) {
  const group = normGroup(server.group);
  const key = group ? `g:${group}` : UNGROUPED_KEY;
  collapsedGroups.delete(key);
  selectedKey.value = server.id;
  spatial.inspectorOpen = true;
  if (!expandedKeys.value.includes(key)) expandedKeys.value.push(key);
  // 若当前处于单机架聚焦态，自动切到包含目标服务器的机架（含多机柜拆分键 #1/#2）
  if (spatial.focusedGroupKey) {
    const owner = gridGroups.value.find((g) => g.servers.some((s) => s.id === server.id));
    if (owner) {
      const idx = owner.servers.findIndex((s) => s.id === server.id);
      const nextKey = owner.servers.length <= 6 ? owner.key : `${owner.key}#${Math.floor(idx / 6) + 1}`;
      spatial.focusedGroupKey = nextKey;
    } else {
      spatial.focusedGroupKey = null;
    }
  }
  await nextTick();
  treeScroll.value?.querySelector(".n-tree-node--selected")?.scrollIntoView({ block: "nearest" });
  detailTitle.value?.focus({ preventScroll: true });
}

watch(() => props.focusRequest, (request) => {
  if (!request) return;
  emit("focusHandled");
  clearFilters();
  if ("connected" in request || "interrupted" in request) {
    statusFilter.value = "connected" in request ? "connected" : "error";
    void refreshConnStatus();
    return;
  }
  const server = store.servers.find(({ id }) => id === request.id);
  if (server) void revealServer(server);
  else message.info("这台服务器已不在当前资产列表中");
}, { immediate: true, flush: "post" });

const groupOptions = computed(() => store.groups.map((g) => ({ label: g, value: g })));

const serverMenu = ref<{ id: string; x: number; y: number } | null>(null);
const serverMenuOptions: DropdownOption[] = [
  { label: "编辑服务器信息", key: "edit" },
  { label: "复制名称", key: "copy-name" },
  { label: "复制 IP 地址", key: "copy-host" },
];

function closeServerMenu() {
  serverMenu.value = null;
}

function onServerMenuSelect(key: string) {
  const server = store.servers.find(({ id }) => id === serverMenu.value?.id);
  closeServerMenu();
  if (!server) return;
  if (key === "edit") openEdit(server);
  else if (key === "copy-name" || key === "copy-host") void copyServerField(server, key === "copy-name" ? "name" : "host");
}

// ---------- 拖拽排序 / 拖到其它分组 ----------
const savingLayout = ref(false);
const canReorder = computed(() =>
  !filtering.value && !store.loading && !store.loadError && !savingLayout.value && !saving.value && !renaming.value
);
const treeScroll = ref<HTMLElement | null>(null);

type DropTarget = { key: string; position: "before" | "after" | "inside" };
const draggingId = ref<string | null>(null);
const dropTarget = ref<DropTarget | null>(null);
let pointer: { id: number; serverId: string; x: number; y: number } | null = null;
let scrollFrame = 0;

function treeNodeProps({ option }: { option: TreeOption }) {
  const key = String(option.key);
  const isServer = Boolean((option as NodeExt).server);
  const position = dropTarget.value?.key === key ? dropTarget.value.position : null;
  return {
    "data-layout-key": key,
    class: [
      isServer ? "tree-server" : "tree-group",
      isServer && canReorder.value && "tree-draggable",
      draggingId.value === key && "tree-dragging",
      position && `tree-drop-${position}`,
    ],
    onContextmenu(event: MouseEvent) {
      if (!isServer) {
        closeServerMenu();
        return;
      }
      event.preventDefault();
      cancelDrag();
      serverMenu.value = { id: key, x: event.clientX, y: event.clientY };
    },
    onPointerdown(event: PointerEvent) {
      if (!isServer || !canReorder.value || pointer || !event.isPrimary || event.button !== 0) return;
      pointer = { id: event.pointerId, serverId: key, x: event.clientX, y: event.clientY };
      (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
    },
  };
}

function findDropTarget(x: number, y: number): DropTarget | null {
  const row = document.elementFromPoint(x, y)?.closest<HTMLElement>("[data-layout-key]");
  const key = row?.dataset.layoutKey;
  if (!row || !key || key === draggingId.value || !treeScroll.value?.contains(row)) return null;
  const { top, height } = row.getBoundingClientRect();
  const position = nodeInfo.value.get(key)?.isGroupNode ? "inside" : y < top + height / 2 ? "before" : "after";
  return { key, position };
}

function updateDragTarget(x: number, y: number) {
  cancelAnimationFrame(scrollFrame);
  dropTarget.value = findDropTarget(x, y);
  const scroll = treeScroll.value;
  if (!scroll) return;
  const bounds = scroll.getBoundingClientRect();
  if (x < bounds.left || x > bounds.right || y < bounds.top || y > bounds.bottom) return;
  const step = y < bounds.top + 24 ? -8 : y > bounds.bottom - 24 ? 8 : 0;
  if (step === 0) return;
  scrollFrame = requestAnimationFrame(() => {
    const previous = scroll.scrollTop;
    scroll.scrollTop += step;
    if (scroll.scrollTop !== previous) updateDragTarget(x, y);
  });
}

function moveDrag(event: PointerEvent) {
  if (pointer?.id !== event.pointerId || !canReorder.value) return;
  if (!draggingId.value) {
    if (Math.hypot(event.clientX - pointer.x, event.clientY - pointer.y) < 5) return;
    draggingId.value = pointer.serverId;
    // 开始拖动后把捕获转到列表容器，松手时不会触发原行的点击。
    treeScroll.value?.setPointerCapture(event.pointerId);
  }
  updateDragTarget(event.clientX, event.clientY);
}

function cancelDrag() {
  cancelAnimationFrame(scrollFrame);
  pointer = null;
  draggingId.value = null;
  dropTarget.value = null;
}

function endDrag(event: PointerEvent) {
  if (pointer?.id !== event.pointerId) return;
  const id = draggingId.value;
  const target = id && findDropTarget(event.clientX, event.clientY);
  cancelDrag();
  if (id && target && canReorder.value) void moveServer(id, target);
}

/** 分组名归一：空白 → null（默认分组），与后端 group_name 的语义保持一致 */
function normGroup(group: string | null | undefined): string | null {
  const trimmed = (group ?? "").trim();
  return trimmed ? trimmed : null;
}

/** 树上的可见顺序 → 扁平列表（分组按名称排序、默认分组垫底，与 treeData 一致） */
function flattenedOrder(): ServerConfig[] {
  const { groups, ungrouped } = groupings.value;
  const names = [...groups.keys()].sort((a, b) => a.localeCompare(b, "zh-CN"));
  const flat: ServerConfig[] = [];
  for (const name of names) flat.push(...groups.get(name)!);
  flat.push(...ungrouped);
  return flat;
}

/** 提交整表新顺序 + 分组归属（后端单事务落库），失败回滚本地状态 */
async function commitLayout(flat: ServerConfig[]) {
  const normalized = flat.map((s) => ({ ...s, group: normGroup(s.group) }));
  const items: LayoutItem[] = normalized.map((s, index) => ({
    id: s.id,
    group: s.group,
    sortOrder: index,
  }));
  const generation = store.generation;
  const snapshot = store.servers.slice();
  // 乐观更新：松手立刻看到新位置，不必等一趟 IPC
  store.servers = normalized;
  savingLayout.value = true;
  try {
    await api.applyServerLayout(items);
  } catch (e) {
    if (generation === store.generation) store.servers = snapshot;
    message.error(`保存排序失败：${String(e)}`);
  } finally {
    savingLayout.value = false;
  }
}

function canMove(step: number) {
  if (!canReorder.value || !selectedServer.value) return false;
  const flat = flattenedOrder();
  const index = flat.findIndex(({ id }) => id === selectedKey.value);
  const target = flat[index + step];
  return Boolean(index >= 0 && target && normGroup(target.group) === normGroup(selectedServer.value.group));
}

async function moveWithinGroup(row: ServerConfig, step: number) {
  if (!canMove(step)) return;
  const flat = flattenedOrder();
  const index = flat.findIndex(({ id }) => id === row.id);
  flat.splice(index, 1);
  flat.splice(index + step, 0, row);
  await commitLayout(flat);
}

/** 以当前列表计算落点，分组行表示组尾，服务器行表示紧邻该服务器。 */
async function moveServer(id: string, { key, position }: DropTarget) {
  const original = flattenedOrder();
  const moving = original.find((s) => s.id === id);
  const target = nodeInfo.value.get(key);
  if (!moving || !target) return;

  const flat = original.filter((s) => s.id !== moving.id);
  let group: string | null;
  let insertAt: number;
  if (target.isGroupNode) {
    group = normGroup(target.groupName);
    const last = flat.map((s) => normGroup(s.group)).lastIndexOf(group);
    insertAt = last === -1 ? flat.length : last + 1;
  } else if (target.server) {
    group = normGroup(target.server.group);
    const index = flat.findIndex((s) => s.id === target.server!.id);
    if (index < 0) return;
    insertAt = position === "before" ? index : index + 1;
  } else {
    return;
  }

  flat.splice(insertAt, 0, { ...moving, group });
  if (group === normGroup(moving.group) && flat.every((s, index) => s.id === original[index].id)) return;
  if (target.isGroupNode) collapsedGroups.delete(key);
  await commitLayout(flat);
}

// ---------- 分组重命名 ----------
const renameModal = ref(false);
const renaming = ref(false);
const renameTo = ref("");

function openRename() {
  const group = selectedGroup.value;
  if (!group || group.isUngrouped) return;
  renameTo.value = group.name;
  renameModal.value = true;
}

async function submitRename() {
  const group = selectedGroup.value;
  if (!group || group.isUngrouped) return;
  const to = renameTo.value.trim();
  if (!to) {
    message.error("分组名不能为空");
    return;
  }
  if (to === group.name) {
    renameModal.value = false;
    return;
  }
  renaming.value = true;
  try {
    const affected = await api.renameServerGroup(group.name, to);
    message.success(`分组已重命名为「${to}」（${affected} 台服务器）`);
    renameModal.value = false;
    await store.load();
    // 选中改名后的分组节点，避免面板跳空
    selectedKey.value = `g:${to}`;
  } catch (e) {
    message.error(String(e));
  } finally {
    renaming.value = false;
  }
}

// ---------- 连接 / 测试 / 执行 ----------
// 连续切换同一台机器的连接状态时，移除上次的成功提示，避免遮挡筛选栏。
const connectionNotices = new Map<string, ReturnType<typeof message.info>>();
function notifyConnection(id: string, text: string, type: "success" | "info") {
  const notice = message[type](text, {
    onAfterLeave: () => {
      if (connectionNotices.get(id) === notice) connectionNotices.delete(id);
    },
  });
  connectionNotices.set(id, notice);
}

async function connectRow(row: ServerConfig) {
  if (connectingIds.has(row.id)) return;
  connectionNotices.get(row.id)?.destroy();
  // 状态即将改变，保留正在操作的服务器，避免详情自动跳到下一台。
  statusFilter.value = "all";
  connectingIds.add(row.id);
  const finish = startDesktopTask(row, "ssh_connect");
  try {
    await api.sshConnect(row.id, finish.id);
    finish("success");
    connectFailures.delete(row.id);
    markConn(row.id, "connected");
    justConnected.value = row.id;
    notifyConnection(row.id, `「${row.name}」已连接`, "success");
  } catch (e) {
    const error = String(e);
    if (error.includes("连接已取消")) {
      finish("cancelled");
      message.info(`「${row.name}」已取消连接`);
    } else {
      finish("failed");
      connectFailures.set(row.id, error);
      markConn(row.id, "error");
      message.error(`「${row.name}」连接失败`);
    }
  } finally {
    connectingIds.delete(row.id);
    void refreshConnStatus();
  }
}

async function disconnectRow(row: ServerConfig) {
  if (disconnectingIds.has(row.id)) return;
  connectionNotices.get(row.id)?.destroy();
  statusFilter.value = "all";
  disconnectingIds.add(row.id);
  const finish = startDesktopTask(row, "ssh_disconnect");
  try {
    await api.sshDisconnect(row.id, finish.id);
    finish("success");
    connectFailures.delete(row.id);
    markConn(row.id, "disconnected");
    notifyConnection(row.id, `「${row.name}」已断开连接`, "info");
  } catch (e) {
    finish("failed");
    message.error(String(e));
  } finally {
    disconnectingIds.delete(row.id);
    void refreshConnStatus();
  }
}

/** 取消进行中的连接：握手立即中断，connectRow 的 Promise 会以「连接已取消」结束 */
async function cancelConnect(row: ServerConfig) {
  try {
    const ok = await api.sshConnectCancel(row.id);
    if (!ok) message.info("连接已结束，无需取消");
  } catch (e) {
    message.error(String(e));
  }
}

async function testRow(row: ServerConfig) {
  if (statusFilter.value !== "connected") statusFilter.value = "all";
  message.loading(`正在测试「${row.name}」的 SSH 认证…`, { duration: 1500 });
  const finish = startDesktopTask(row, "ssh_test");
  try {
    const r = await api.sshTest(row.id, finish.id);
    finish(r.ok ? "success" : "failed");
    if (r.ok) {
      connectFailures.delete(row.id);
      message.success(`「${row.name}」${r.message}`);
    } else {
      connectFailures.set(row.id, r.message);
      message.error(`「${row.name}」SSH 测试失败`);
    }
  } catch (e) {
    finish("failed");
    connectFailures.set(row.id, String(e));
    message.error(`「${row.name}」SSH 测试失败`);
  } finally {
    refreshConnStatus();
  }
}

async function resetHostkey(row: ServerConfig) {
  try {
    await api.sshResetHostkey(row.id);
    message.success(`「${row.name}」主机密钥指纹已重置，下次连接将重新记录`);
  } catch (e) {
    message.error(String(e));
  }
}

function confirmRemove(row: ServerConfig) {
  dialog.warning({
    title: "删除确认",
    content: `确认删除「${row.name}」？该操作不可恢复。`,
    positiveText: "删除",
    negativeText: "取消",
    onPositiveClick: () => removeRow(row),
  });
}

function confirmResetHostkey(row: ServerConfig) {
  dialog.warning({
    title: "重置主机密钥指纹",
    content: `确认重置「${row.name}」的指纹？仅应在服务器重装/更换主机密钥后使用。`,
    positiveText: "重置",
    negativeText: "取消",
    onPositiveClick: () => resetHostkey(row),
  });
}

const {
  execModal, execTarget, execCommand, execRunning, execOutput, openExec, runExec,
  filesModal, filesTarget, uploadRemoteDir, downloadRemotePath, uploading, downloading,
  transfers, picking, openFiles, doUpload, doDownload,
} = useServerTasks(refreshConnStatus);

// ---------- 新增 / 编辑表单 ----------
const showModal = ref(false);
const editingId = ref<string | null>(null);
const editStamp = ref<string | null>(null);
const formRef = ref<FormInst | null>(null);
const saving = ref(false);
const testingForm = ref(false);

interface FormModel {
  name: string;
  host: string;
  port: number;
  username: string;
  authType: "password" | "key";
  password: string;
  privateKey: string;
  passphrase: string | null;
  group: string | null;
  tags: string[];
  notes: string | null;
  allowAi: boolean;
}

const emptyModel = (): FormModel => ({
  name: "",
  host: "",
  port: 22,
  username: "root",
  authType: "password",
  password: "",
  privateKey: "",
  passphrase: null,
  group: null,
  tags: [],
  notes: null,
  allowAi: true,
});
const model = reactive<FormModel>(emptyModel());
const replaceAuth = ref(false);
const savedServer = computed(() => store.servers.find(s => s.id === editingId.value));
const sameTarget = computed(() => {
  const row = savedServer.value;
  return row && model.host.trim() === row.host && model.port === row.port && model.username.trim() === row.username;
});
const keepAuth = computed(() => !!editingId.value && !replaceAuth.value && sameTarget.value);
let editVersion = 0;
function clearSecret() {
  editVersion++;
  model.password = model.privateKey = "";
  model.passphrase = null;
}
watch(showModal, open => { if (!open) clearSecret(); }, { flush: "sync" });
watch(keepAuth, keep => {
  if (keep && savedServer.value) {
    clearSecret();
    model.authType = savedServer.value.authType;
  }
});
onBeforeUnmount(clearSecret);

const rules: FormRules = {
  name: { required: true, message: "请输入名称", trigger: "blur" },
  host: { required: true, message: "请输入主机地址", trigger: "blur" },
  username: { required: true, message: "请输入用户名", trigger: "blur" },
  port: { required: true, type: "number", message: "请输入端口", trigger: "blur" },
};

function openCreate(group: string | null = null) {
  Object.assign(model, emptyModel(), { group: group ?? null });
  editingId.value = null;
  editStamp.value = null;
  showModal.value = true;
}

function openEdit(row: ServerConfig) {
  Object.assign(model, emptyModel(), {
    name: row.name,
    host: row.host,
    port: row.port,
    username: row.username,
    authType: row.authType,
    group: row.group,
    tags: [...row.tags],
    notes: row.notes,
    allowAi: row.allowAi,
  });
  editingId.value = row.id;
  editStamp.value = row.updatedAt;
  replaceAuth.value = false;
  showModal.value = true;
}

function buildAuth(): AuthMethod {
  return model.authType === "password"
    ? { type: "password", password: model.password }
    : {
        type: "key",
        privateKey: model.privateKey,
        passphrase: model.passphrase || null,
      };
}

function buildInput(): SaveServerInput {
  return {
    id: editingId.value,
    name: model.name.trim(),
    host: model.host.trim(),
    port: model.port,
    username: model.username.trim(),
    auth: keepAuth.value ? null : buildAuth(),
    expectedUpdatedAt: editStamp.value,
    group: model.group,
    tags: model.tags,
    notes: model.notes,
    allowAi: model.allowAi,
  };
}

async function submit() {
  if (saving.value) return;
  try {
    await formRef.value?.validate();
  } catch {
    return;
  }
  if (!keepAuth.value && model.authType === "password" && !model.password) {
    message.error("密码不能为空");
    return;
  }
  if (!keepAuth.value && model.authType === "key" && !model.privateKey.trim()) {
    message.error("私钥内容不能为空");
    return;
  }
  saving.value = true;
  try {
    const saved = await store.save(buildInput());
    message.success(editingId.value ? "服务器已更新" : "服务器已添加");
    showModal.value = false;
    if (!filteredServers.value.some(({ id }) => id === saved.id)) clearFilters();
    await revealServer(saved);
  } catch (e) {
    message.error(String(e));
  } finally {
    saving.value = false;
  }
}

async function removeRow(row: ServerConfig) {
  connectFailures.delete(row.id);
  try {
    await store.remove(row.id);
    message.success(`已删除「${row.name}」`);
  } catch (e) {
    message.error(String(e));
  } finally {
    refreshConnStatus();
  }
}

async function testForm() {
  if (testingForm.value) return;
  const host = model.host.trim();
  const username = model.username.trim();
  if (!host) {
    message.warning("请先填写主机地址");
    return;
  }
  if (!username) {
    message.warning("请先填写用户名");
    return;
  }
  if (!keepAuth.value && model.authType === "password" && !model.password) {
    message.warning("请先填写登录密码");
    return;
  }
  if (!keepAuth.value && model.authType === "key" && !model.privateKey.trim()) {
    message.warning("请先填写或导入私钥内容");
    return;
  }
  testingForm.value = true;
  try {
    const r = keepAuth.value && editingId.value ? await api.sshTest(editingId.value) : await api.testSshParams({
      host,
      port: model.port,
      username,
      auth: buildAuth(),
    });
    if (r.ok) message.success(r.message);
    else message.error(r.message);
  } catch (e) {
    message.error(String(e));
  } finally {
    testingForm.value = false;
  }
}

// 从文件导入私钥（~/.ssh/id_ed25519、id_rsa、*.pem 等）
const importingKey = ref(false);
async function pickKeyFile() {
  const version = editVersion;
  importingKey.value = true;
  try {
    const path = await open({
      title: "选择私钥文件",
      multiple: false,
      // 不按后缀过滤：id_ed25519 / id_rsa 等默认私钥无后缀；选错内容由后端 PRIVATE KEY 标记校验兜底
    });
    if (typeof path !== "string") return;
    const content = await api.readKeyFile(path);
    if (version !== editVersion || !showModal.value || keepAuth.value) return;
    model.privateKey = content;
    message.success(
      `已导入私钥：${baseName(path, path)}（如有口令请在下方填写）`
    );
  } catch (e) {
    message.error(String(e));
  } finally {
    importingKey.value = false;
  }
}

// ---------- 详情面板辅助 ----------
function fmtTs(ts: string | null): string {
  if (!ts) return "—";
  const d = new Date(ts);
  return isNaN(+d) ? ts : d.toLocaleString("zh-CN", { hour12: false });
}

const authLabel = (s: ServerConfig) => s.authType === "password" ? "密码" : "SSH 私钥";

const selectedConnState = computed(() => selectedServer.value ? connState(selectedServer.value.id) : "disconnected");
watch(canReorder, (allowed) => { if (!allowed) cancelDrag(); });

/** 复制服务器名称 / IP 地址：成功后对应图标短暂变为对勾 */
const copiedField = ref<"name" | "host" | null>(null);
let copiedTimer: ReturnType<typeof setTimeout> | null = null;
async function copyServerField(server: ServerConfig, field: "name" | "host") {
  try {
    await navigator.clipboard.writeText(field === "name" ? server.name : server.host);
    copiedField.value = field;
    message.success(field === "name" ? "已复制服务器名称" : "已复制服务器 IP 地址");
    if (copiedTimer) clearTimeout(copiedTimer);
    copiedTimer = setTimeout(() => (copiedField.value = null), 1200);
  } catch {
    message.warning("复制失败，请手动选择文本复制");
  }
}
onBeforeUnmount(() => {
  cancelDrag();
  if (copiedTimer) clearTimeout(copiedTimer);
});
</script>

<template>
  <div class="page server-page" :class="{ 'is-room-mode': !firstServer && viewMode === 'room' && !spatial.webglFallback }">
    <div v-if="!firstServer" class="toolbar server-toolbar">
      <n-button class="btn-add-server" type="primary" strong @click="openCreate()">
        <template #icon><n-icon :component="AddOutline" /></template>新增服务器
      </n-button>
      <div class="status-filters" role="group" aria-label="按连接状态筛选">
        <button v-for="option in statusOptions" :key="option.key" type="button"
          class="status-filter" :class="'filter-' + option.key" :aria-pressed="statusFilter === option.key"
          @click="statusFilter = option.key">
          <n-icon v-if="option.key === 'all'" :component="LayersOutline" size="15" />
          <span v-else class="srv-dot" :class="`s-${option.key}`" aria-hidden="true" />
          <span>{{ option.label }}</span><strong>{{ option.count }}</strong>
        </button>
      </div>
      <div class="toolbar-spacer" />
      <n-input v-if="viewMode === 'room' && spatial.webglFallback" v-model:value="keyword" class="grid-search" placeholder="名称、地址或标签" clearable
        :input-props="{ 'aria-label': '筛选服务器' }">
        <template #prefix><n-icon :component="SearchOutline" /></template>
      </n-input>
      <div class="view-toggle" role="group" aria-label="切换视图">
        <button type="button" :aria-pressed="viewMode === 'room'" aria-label="3D 机房" title="3D 机房" @click="setViewMode('room')">
          <n-icon :component="CubeOutline" size="15" />
        </button>
        <button type="button" :aria-pressed="viewMode === 'tree'" aria-label="列表视图" title="列表视图" @click="setViewMode('tree')">
          <n-icon :component="ListOutline" size="15" />
        </button>
      </div>
      <button type="button" class="pill-refresh" :disabled="savingLayout || store.loading" @click="store.load()">
        <n-icon :component="RefreshOutline" size="15" />
        <span>刷新</span>
      </button>
    </div>

    <n-alert v-if="store.loadError" type="error" title="服务器列表加载失败" class="hud-alert">
      {{ store.loadError }}
    </n-alert>

    <div
      class="servers-layout"
      :class="{
        'initial-layout': firstServer,
        'room-layout': !firstServer && viewMode === 'room' && !spatial.webglFallback,
        'grid-layout': !firstServer && viewMode === 'room' && spatial.webglFallback,
        'inspector-closed': !firstServer && viewMode === 'room' && !spatial.inspectorOpen,
      }"
    >
      <!-- WebGL 不可用时的 2D 光学网格优雅降级 -->
      <section v-if="!firstServer && viewMode === 'room' && spatial.webglFallback" class="optical-grid-pane" aria-label="服务器光学网格">
        <div v-if="filtering" class="tree-filter grid-filter-bar">
          <span>匹配 {{ filteredServers.length }} 台</span>
          <button type="button" @click="clearFilters">清除筛选</button>
        </div>
        <ServerOpticalGrid
          v-if="gridGroups.length"
          :groups="gridGroups"
          :selected-id="selectedKey"
          :conn-state="connState"
          :disconnecting-ids="disconnectingIds"
          :health-map="healthMap"
          :copied="copiedPair"
          @select="id => { selectedKey = id; spatial.inspectorOpen = true; }"
          @connect="connectRow"
          @disconnect="disconnectRow"
          @cancel-connect="cancelConnect"
          @exec="openExec"
          @files="openFiles"
          @copy="copyServerField"
          @contextmenu="onGridContextMenu"
        />
        <n-empty v-else size="small" class="tree-empty"
          :description="store.loading ? '正在加载服务器…' : store.loadError ? '请刷新重试' : filtering ? '没有匹配的服务器' : '还没有服务器'" />
        <n-dropdown trigger="manual" placement="bottom-start" role="menu" aria-label="服务器右键菜单"
          :show="serverMenu !== null" :x="serverMenu?.x ?? 0" :y="serverMenu?.y ?? 0" :options="serverMenuOptions"
          :node-props="() => ({ role: 'menuitem' })"
          @clickoutside="closeServerMenu" @update:show="closeServerMenu" @select="onServerMenuSelect" />
      </section>

      <!-- 3D 机房模式：左侧留空直透 WebGL 3D 舞台，仅保留右键菜单与空筛选提示 -->
      <div v-else-if="!firstServer && viewMode === 'room'" class="room-stage-spacer">
        <div v-if="filtering && !filteredServers.length" class="room-empty-hint">
          <n-empty size="small" description="没有匹配的服务器">
            <template #extra><n-button size="small" @click="clearFilters">清除筛选</n-button></template>
          </n-empty>
        </div>
        <div v-else-if="!store.servers.length && store.loading" class="room-empty-hint">
          <n-empty size="small" description="正在加载服务器…" />
        </div>
        <button
          v-if="!spatial.inspectorOpen && selectedServer"
          type="button"
          class="inspector-restore-pill"
          @click="spatial.inspectorOpen = true"
        >
          <n-icon :component="InformationCircleOutline" size="15" />
          <span>展开详情</span>
        </button>
        <n-dropdown trigger="manual" placement="bottom-start" role="menu" aria-label="服务器右键菜单"
          :show="serverMenu !== null" :x="serverMenu?.x ?? 0" :y="serverMenu?.y ?? 0" :options="serverMenuOptions"
          :node-props="() => ({ role: 'menuitem' })"
          @clickoutside="closeServerMenu" @update:show="closeServerMenu" @select="onServerMenuSelect" />
      </div>

      <!-- 传统列表模式（保留完整拖拽排序与分组管理） -->
      <aside v-else-if="!firstServer" class="tree-pane" aria-label="服务器分组">
        <div class="tree-tools">
          <n-input v-model:value="keyword" placeholder="名称、地址或标签" clearable
            :input-props="{ 'aria-label': '筛选服务器' }">
            <template #prefix><n-icon :component="SearchOutline" /></template>
          </n-input>
          <n-button quaternary :disabled="!treeData.length"
            :aria-label="allExpanded ? '折叠全部分组' : '展开全部分组'" :title="allExpanded ? '折叠全部分组' : '展开全部分组'"
            @click="updateExpanded(allExpanded ? [] : treeData.map(node => String(node.key)))">
            <template #icon><n-icon :component="allExpanded ? ContractOutline : ExpandOutline" /></template>
          </n-button>
        </div>
        <div v-if="filtering" class="tree-filter">
          <span>匹配 {{ filteredServers.length }} 台</span>
          <button type="button" @click="clearFilters">清除筛选</button>
        </div>
        <div ref="treeScroll" class="tree-scroll" :class="{ 'tree-scroll-dragging': draggingId }"
          @pointermove="moveDrag" @pointerup="endDrag" @pointercancel="cancelDrag"
          @lostpointercapture.self="cancelDrag" @scroll="closeServerMenu">
          <n-tree v-if="treeData.length" block-line :indent="10" :node-props="treeNodeProps" :render-label="renderNodeLabel"
            :data="treeData" :selected-keys="selectedKeys" :expanded-keys="expandedKeys"
            @update:selected-keys="onSelect" @update:expanded-keys="updateExpanded" />
          <n-empty v-else size="small" class="tree-empty"
            :description="store.loading ? '正在加载服务器…' : store.loadError ? '请刷新重试' : filtering ? '没有匹配的服务器' : '还没有服务器'" />
        </div>
        <n-dropdown trigger="manual" placement="bottom-start" role="menu" aria-label="服务器右键菜单"
          :show="serverMenu !== null" :x="serverMenu?.x ?? 0" :y="serverMenu?.y ?? 0" :options="serverMenuOptions"
          :node-props="() => ({ role: 'menuitem' })"
          @clickoutside="closeServerMenu" @update:show="closeServerMenu" @select="onServerMenuSelect" />
        <div v-if="savingLayout" class="tree-foot" role="status">正在保存排序…</div>
      </aside>

      <section
        v-show="firstServer || viewMode === 'tree' || (spatial.inspectorOpen && Boolean(selectedServer || selectedGroup))"
        ref="detailPane"
        class="detail-pane"
        :class="{ 'floating-inspector': !firstServer && viewMode === 'room' && !spatial.webglFallback }"
        aria-label="服务器详情"
      >
        <article v-if="selectedServer" class="detail-card">
          <header class="asset-header" :class="{ 'compact-header': viewMode === 'room' && !spatial.webglFallback }">
            <ServerRack v-if="viewMode === 'tree' || spatial.webglFallback" class="asset-rack" :state="selectedConnState" />
            <div class="detail-heading" :class="{ 'full-width': viewMode === 'room' && !spatial.webglFallback }">
              <div class="detail-name-row">
                <h2 ref="detailTitle" tabindex="-1" class="detail-name">{{ selectedServer.name }}</h2>
                <n-button quaternary size="tiny" class="copy-btn"
                  :title="copiedField === 'name' ? '已复制' : '复制服务器名称'"
                  :aria-label="`复制服务器名称 ${selectedServer.name}`"
                  @click="copyServerField(selectedServer, 'name')">
                  <n-icon :component="copiedField === 'name' ? CheckmarkOutline : CopyOutline" size="15" />
                </n-button>
                <span class="inline-status" :class="`s-${selectedConnState}`" role="status">
                  <span class="srv-dot" :class="{ 'connection-flash': justConnected === selectedServer.id }"
                    aria-hidden="true" @animationend="justConnected = null" />
                  {{ connLabels[selectedConnState] }}
                </span>
                <button
                  v-if="viewMode === 'room'"
                  type="button"
                  class="inspector-close-btn"
                  aria-label="收起详情面板"
                  title="收起详情面板"
                  @click="spatial.inspectorOpen = false"
                >
                  <n-icon :component="CloseOutline" size="15" />
                </button>
              </div>
              <div class="addr-wrap">
                <code>{{ selectedServer.host }}:{{ selectedServer.port }}</code>
                <n-button quaternary size="tiny" class="copy-btn"
                  :title="copiedField === 'host' ? '已复制' : '复制 IP 地址'"
                  :aria-label="`复制 IP 地址 ${selectedServer.host}`"
                  @click="copyServerField(selectedServer, 'host')">
                  <n-icon :component="copiedField === 'host' ? CheckmarkOutline : CopyOutline" size="14" />
                </n-button>
              </div>
            </div>
            <div class="detail-actions">
              <n-button v-if="selectedConnState === 'connecting'" @click="cancelConnect(selectedServer)">取消连接</n-button>
              <template v-else-if="selectedConnState === 'connected'">
                <n-button type="primary" strong @click="openExec(selectedServer)">
                  <template #icon><n-icon :component="TerminalOutline" /></template>执行命令
                </n-button>
                <n-button @click="openFiles(selectedServer)">
                  <template #icon><n-icon :component="SwapVerticalOutline" /></template>文件传输
                </n-button>
              </template>
              <template v-else>
                <n-button type="primary" strong @click="connectRow(selectedServer)">
                  <template #icon><n-icon :component="FlashOutline" /></template>
                  {{ selectedConnState === "error" ? "重试连接" : "连接" }}
                </n-button>
                <n-button @click="testRow(selectedServer)">
                  <template #icon><n-icon :component="PulseOutline" /></template>SSH 测试
                </n-button>
              </template>
              <n-dropdown :options="actionOptions" trigger="click" @select="(key: string) => handleAction(key, selectedServer!)">
                <n-button icon-placement="right">
                  更多<template #icon><n-icon :component="ChevronDownOutline" size="14" /></template>
                </n-button>
              </n-dropdown>
            </div>
          </header>
          <div class="asset-info">
            <n-alert v-if="selectedConnState === 'error'" class="connection-error" type="error"
              :title="connectFailures.has(selectedServer.id) ? '连接失败' : 'SSH 连接中断'">
              {{ connectFailures.get(selectedServer.id) || '已建立的会话意外结束。请检查网络或服务器状态，再重试连接。' }}
            </n-alert>
            <div class="detail-section-heading">
              <h3>资产信息</h3>
              <n-button size="small" quaternary type="primary" @click="openEdit(selectedServer)">
                <template #icon><n-icon :component="CreateOutline" /></template>编辑服务器
              </n-button>
            </div>
            <dl class="detail-facts">
              <div>
                <dt><n-icon :component="PersonOutline" />登录用户</dt>
                <dd><code>{{ selectedServer.username }}</code></dd>
              </div>
              <div>
                <dt><n-icon :component="KeyOutline" />认证方式</dt>
                <dd>{{ authLabel(selectedServer) }}</dd>
              </div>
              <div>
                <dt><n-icon :component="FolderOpenOutline" />所属分组</dt>
                <dd>{{ selectedServer.group || DEFAULT_GROUP }}</dd>
              </div>
              <div>
                <dt><n-icon :component="ShieldCheckmarkOutline" />AI 权限</dt>
                <dd>{{ selectedServer.allowAi ? "允许" : "禁止" }}</dd>
              </div>
              <div class="asset-extra">
                <dt>标签</dt>
                <dd class="server-tags">
                  <span v-for="tag in selectedServer.tags" :key="tag" class="server-tag">{{ tag }}</span>
                  <span v-if="!selectedServer.tags.length" class="absent">暂无标签</span>
                </dd>
              </div>
              <div class="asset-extra">
                <dt>备注</dt>
                <dd class="server-notes" :class="{ absent: !selectedServer.notes }">{{ selectedServer.notes || "暂无备注" }}</dd>
              </div>
            </dl>
          </div>
          <footer class="asset-time">
            <span>创建于 {{ fmtTs(selectedServer.createdAt) }}</span>
            <span>更新于 {{ fmtTs(selectedServer.updatedAt) }}</span>
          </footer>
        </article>

        <!-- 选中分组：展示组内成员 -->
        <article v-else-if="selectedGroup" class="detail-card group-detail">
          <header class="asset-header">
            <div class="detail-name-row">
              <n-icon :size="24" color="var(--accent)" :component="FolderOpenOutline" />
              <h2 class="detail-name">{{ selectedGroup.name }}</h2>
              <span class="member-count">{{ selectedGroup.members.length }} 台</span>
            </div>
            <div class="detail-actions">
              <n-button type="primary" strong @click="openCreate(selectedGroup.isUngrouped ? null : selectedGroup.name)">
                <template #icon><n-icon :component="AddOutline" /></template>新增到该分组
              </n-button>
              <n-button v-if="!selectedGroup.isUngrouped" @click="openRename">重命名分组</n-button>
            </div>
          </header>
          <div class="asset-info">
            <n-empty v-if="!selectedGroup.members.length" description="分组中还没有服务器" />
            <button v-for="m in selectedGroup.members" :key="m.id" class="member-row" type="button" @click="selectedKey = m.id">
              <span>{{ m.name }}</span>
              <code>{{ m.host }}:{{ m.port }}</code>
              <span class="inline-status" :class="`s-${connState(m.id)}`">
                <span class="srv-dot" />{{ connLabels[connState(m.id)] }}
              </span>
              <n-icon :component="ChevronForwardOutline" />
            </button>
            <details class="group-help">
              <summary>如何调整分组与排序</summary>
              <p>拖到服务器行的上半部或下半部可调整顺序。拖到分组标题会移到组尾。筛选时无法拖动。</p>
            </details>
          </div>
        </article>
        <div v-else-if="firstServer" class="detail-empty">
          <ServerRack />
          <h2>添加第一台服务器</h2>
          <p>填写主机地址和登录信息，凭据将加密保存在本地保险库。</p>
          <div class="toolbar">
            <n-button type="primary" strong @click="openCreate()">
              <template #icon><n-icon :component="AddOutline" /></template>新增服务器
            </n-button>
            <n-button quaternary @click="store.load()">
              <template #icon><n-icon :component="RefreshOutline" /></template>刷新
            </n-button>
          </div>
        </div>
        <div v-else class="detail-empty">
          <n-empty :description="store.loading ? '正在读取服务器…' : store.loadError ? '暂时无法读取服务器' : filtering ? '没有符合筛选条件的服务器' : '选择一台服务器查看详情'">
            <template #extra>
              <n-button v-if="!store.loading && store.loadError" @click="store.load()">重试</n-button>
              <n-button v-else-if="!store.loading && filtering" @click="clearFilters">清除筛选</n-button>
            </template>
          </n-empty>
        </div>
      </section>
    </div>

    <n-modal
      v-model:show="showModal"
      preset="card"
      :title="editingId ? '编辑服务器' : '新增服务器'"
      style="width: min(720px, 96vw); max-height: calc(100vh - 32px)"
      content-style="min-height: 0; overflow: auto; padding-block: 4px 16px"
    >
      <n-form
        ref="formRef"
        :model="model"
        :rules="rules"
        label-placement="left"
        label-width="80"
        class="editor-grid"
      >
        <n-form-item label="名称" path="name">
          <n-input v-model:value="model.name" placeholder="如：生产-网关-01" />
        </n-form-item>
        <n-form-item label="分组">
          <n-select
            v-model:value="model.group"
            :options="groupOptions"
            tag
            filterable
            clearable
            placeholder="选择或输入新分组"
          />
        </n-form-item>
        <n-form-item label="主机" path="host">
          <n-input v-model:value="model.host" placeholder="IP 或域名" />
        </n-form-item>
        <n-form-item label="端口" path="port">
          <n-input-number
            v-model:value="model.port"
            :min="1"
            :max="65535"
            style="width: 100%"
          />
        </n-form-item>
        <n-form-item label="用户名" path="username">
          <n-input v-model:value="model.username" placeholder="如：root" />
        </n-form-item>
        <n-form-item label="认证方式" :show-feedback="false">
          <n-radio-group :disabled="!!keepAuth" v-model:value="model.authType" aria-label="认证方式">
            <n-radio-button value="password">密码</n-radio-button>
            <n-radio-button value="key">SSH 私钥</n-radio-button>
          </n-radio-group>
        </n-form-item>
        <n-form-item v-if="editingId" label="认证信息" class="editor-wide" :show-feedback="false">
          <n-switch v-if="sameTarget" v-model:value="replaceAuth" aria-label="更换认证信息" />
          <span class="hint">{{ !sameTarget ? "连接目标已变更，请重新填写认证信息" :
            keepAuth ? "沿用已保存的凭据，打开开关可更换" : "填写新凭据，关闭开关可恢复原凭据" }}</span>
        </n-form-item>
        <template v-if="!keepAuth">
        <n-form-item v-if="model.authType === 'password'" label="密码" class="editor-wide" :show-feedback="false">
          <n-input
            v-model:value="model.password"
            type="password"
            show-password-on="click"
            placeholder="登录密码"
          />
        </n-form-item>
        <template v-else>
          <n-form-item label="私钥" class="editor-wide" :show-feedback="false">
            <div style="width: 100%">
              <n-input
                v-model:value="model.privateKey"
                type="textarea"
                :rows="6"
                placeholder="粘贴私钥内容，或点击下方按钮从文件导入"
              />
              <div style="margin-top: 6px">
                <n-button size="small" :loading="importingKey" @click="pickKeyFile">
                  选择私钥文件…
                </n-button>
                <span class="hint">支持 id_ed25519 / id_rsa / *.pem 等 OpenSSH/PEM 明文私钥</span>
              </div>
            </div>
          </n-form-item>
          <n-form-item label="私钥口令" class="editor-wide" :show-feedback="false">
            <n-input
              v-model:value="model.passphrase"
              type="password"
              show-password-on="click"
              placeholder="无则留空"
            />
          </n-form-item>
        </template>
        </template>
        <n-form-item label="标签" class="editor-wide" :show-feedback="false">
          <n-select
            v-model:value="model.tags"
            :options="[]"
            tag
            filterable
            multiple
            placeholder="输入后回车添加"
          />
        </n-form-item>
        <n-form-item label="允许 AI" class="editor-wide" :show-feedback="false">
          <n-switch v-model:value="model.allowAi" aria-label="允许 AI" />
          <span class="hint">关闭后 AI 工具不可操作此服务器</span>
        </n-form-item>
        <n-form-item label="备注" class="editor-wide" :show-feedback="false">
          <n-input v-model:value="model.notes" type="textarea" :rows="2" />
        </n-form-item>
      </n-form>
      <template #footer>
        <div class="editor-actions">
          <n-button :loading="testingForm" :disabled="!model.host.trim()" @click="testForm">
            <template #icon><n-icon :component="PulseOutline" /></template>测试连接
          </n-button>
          <n-button @click="showModal = false">取消</n-button>
          <n-button type="primary" :loading="saving" @click="submit">保存</n-button>
        </div>
      </template>
    </n-modal>

    <n-modal
      v-model:show="renameModal"
      preset="card"
      title="重命名分组"
      style="width: 460px"
    >
      <n-form label-placement="left" label-width="80">
        <n-form-item label="分组名">
          <n-input
            v-model:value="renameTo"
            maxlength="60"
            show-count
            placeholder="如：生产环境"
            @keyup.enter="submitRename"
          />
        </n-form-item>
      </n-form>
      <p class="hint" style="margin: 0">
        改名会批量更新该分组内的所有服务器；与已有分组同名等同于把两个分组合并。
      </p>
      <template #footer>
        <div style="display: flex; gap: 8px; justify-content: flex-end">
          <n-button @click="renameModal = false">取消</n-button>
          <n-button type="primary" :loading="renaming" @click="submitRename">保存</n-button>
        </div>
      </template>
    </n-modal>

    <n-modal
      v-model:show="execModal"
      preset="card"
      title="执行命令"
      style="width: min(760px, 96vw)"
    >
      <div v-if="execTarget" class="target-line">
        <n-icon :component="TerminalOutline" />{{ execTarget.name }}
        <code>{{ execTarget.username }}@{{ execTarget.host }}:{{ execTarget.port }}</code>
      </div>
      <div class="toolbar">
        <n-input
          v-model:value="execCommand"
          class="command-input" :disabled="execRunning"
          :input-props="{ 'aria-label': '命令', spellcheck: false }"
          placeholder="如：df -h /"
          @keyup.enter="runExec"
        />
        <n-button type="primary" :loading="execRunning" @click="runExec">
          执行（60s 超时）
        </n-button>
      </div>
      <p class="hint" style="margin: 8px 0 0">
        关闭弹窗后命令会继续运行，可在任务中心查看状态与审计。
      </p>
      <div v-if="execOutput" class="execout">
        <div class="execline">
          <n-tag size="small" :type="callOutcome(execOutput.status)?.type" :bordered="false">
            {{ callOutcome(execOutput.status)?.label }}<template v-if="execOutput.exitCode != null"> · exit = {{ execOutput.exitCode }}</template>
          </n-tag>
          <n-tag v-if="execOutput.timedOut" size="small" type="error" :bordered="false">
            读取超时（远端可能仍在执行）
          </n-tag>
          <n-tag v-if="execOutput.truncated" size="small" type="warning" :bordered="false">
            输出已截断
          </n-tag>
        </div>
        <n-alert v-if="execOutput.status === 'unknown' || execOutput.status === 'timeout'" type="warning">
          远端命令可能已经执行。请先核对审计与服务器实际状态，再决定是否重试。
        </n-alert>
        <pre v-if="execOutput.stdout" class="pre">stdout：
{{ execOutput.stdout }}</pre>
        <pre v-if="execOutput.stderr" class="pre preerr">stderr：
{{ execOutput.stderr }}</pre>
      </div>
    </n-modal>

    <n-modal
      v-model:show="filesModal"
      preset="card"
      title="文件传输（SFTP）"
      style="width: min(640px, 96vw)"
    >
      <div v-if="filesTarget" class="target-line">
        <n-icon :component="SwapVerticalOutline" />{{ filesTarget.name }}
        <code>{{ filesTarget.username }}@{{ filesTarget.host }}:{{ filesTarget.port }}</code>
      </div>
      <TransferProgress v-for="task in transfers" :key="task.id" :task="task" />
      <n-card size="small" title="上传：本地 → 服务器" style="margin-bottom: 14px">
        <div style="display: flex; gap: 8px; align-items: center">
          <span style="flex-shrink: 0; font-size: 13px; opacity: 0.8">远端目录</span>
          <n-input v-model:value="uploadRemoteDir" placeholder="/root/" />
          <n-button type="primary" :disabled="picking" :loading="uploading" @click="doUpload">
            选择文件并上传
          </n-button>
        </div>
        <p class="hint" style="margin: 8px 0 0">
          同名文件仅在传输完整后替换，不支持安全替换时停止。上限 512 MB。
        </p>
      </n-card>
      <n-card size="small" title="下载：服务器 → 本地">
        <div style="display: flex; gap: 8px; align-items: center">
          <span style="flex-shrink: 0; font-size: 13px; opacity: 0.8">远端文件</span>
          <n-input
            v-model:value="downloadRemotePath"
            placeholder="如 /var/log/nginx/access.log"
            @keyup.enter="doDownload"
          />
          <n-button type="primary" :disabled="picking" :loading="downloading" @click="doDownload">
            保存到本地…
          </n-button>
        </div>
        <p class="hint" style="margin: 8px 0 0">
          上限 1GB。所有传输都会写入审计日志。
        </p>
      </n-card>
    </n-modal>

  </div>
</template>

<style scoped>
.server-page { flex: 1; min-height: 0; pointer-events: none; }
.server-page.is-room-mode { gap: 12px; }
.server-toolbar { flex: none; pointer-events: auto; gap: 8px; }
.hud-alert { pointer-events: auto; }
.toolbar-spacer { flex: 1; }

/* 主按钮：冰蓝实心发光胶囊（严格还原参考图） */
.btn-add-server {
  border-radius: 10px !important;
  height: 36px !important;
  padding-inline: 14px !important;
  background: linear-gradient(135deg, #86d8ff, #5bbcff) !important;
  color: #061322 !important;
  border: 1px solid rgba(205, 240, 255, 0.72) !important;
  box-shadow: 0 0 22px -6px rgba(104, 198, 255, 0.78), 0 8px 20px -12px rgba(0, 0, 0, 0.85) !important;
}
.btn-add-server:hover {
  background: linear-gradient(135deg, #a6e4ff, #74c7ff) !important;
}

/* 顶部独立磨砂筛选胶囊 */
.inline-status, .status-filters, .status-filter { display: inline-flex; align-items: center; }
.status-filters { gap: 6px; flex-wrap: wrap; }
.status-filter {
  gap: 7px;
  border: 1px solid rgba(148, 197, 255, 0.16);
  padding: 0 12px;
  min-height: 34px;
  border-radius: 10px;
  font-size: 12.5px;
  background: rgba(13, 23, 39, 0.66);
  backdrop-filter: blur(18px);
  -webkit-backdrop-filter: blur(18px);
  box-shadow: 0 8px 20px -14px rgba(0, 0, 0, 0.85), inset 0 1px 0 rgba(210, 238, 255, 0.09);
  color: #d3e1f4;
  cursor: pointer;
  transition: border-color 160ms ease, background 160ms ease, color 160ms ease, box-shadow 160ms ease;
}
.status-filter strong { font: 600 12.5px var(--mono); color: #9eb4cf; }
.status-filter:hover {
  background: rgba(22, 38, 64, 0.8);
  border-color: rgba(148, 197, 255, 0.36);
}
.status-filter[aria-pressed="true"] {
  background: rgba(34, 82, 134, 0.44);
  border-color: rgba(114, 208, 255, 0.68);
  color: #eaf7ff;
  font-weight: 600;
  box-shadow: 0 0 18px -6px rgba(92, 200, 255, 0.56);
}
.status-filter[aria-pressed="true"] strong { color: #a5e3ff; }

.pill-refresh {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  height: 34px;
  padding: 0 12px;
  border-radius: 10px;
  border: 1px solid rgba(148, 197, 255, 0.18);
  background: rgba(13, 23, 39, 0.66);
  backdrop-filter: blur(18px);
  -webkit-backdrop-filter: blur(18px);
  color: #d8e4f5;
  font-size: 12.5px;
  cursor: pointer;
  transition: border-color 160ms ease, color 160ms ease, background 160ms ease;
}
.pill-refresh:hover:not(:disabled) {
  border-color: rgba(108, 203, 255, 0.55);
  color: #f4f9ff;
  background: rgba(22, 38, 64, 0.82);
}
.pill-refresh:disabled { opacity: 0.55; cursor: not-allowed; }

.servers-layout {
  display: grid;
  grid-template-columns: clamp(258px, 25vw, 340px) minmax(0, 1fr);
  gap: 16px;
  flex: 1;
  min-height: 0;
  pointer-events: none;
}
.servers-layout > * { pointer-events: auto; }
.servers-layout.room-layout {
  grid-template-columns: minmax(0, 1fr) clamp(310px, 27vw, 372px);
  align-items: start;
}
.servers-layout.grid-layout { grid-template-columns: minmax(0, 1.35fr) minmax(300px, 380px); }
.servers-layout.room-layout.inspector-closed,
.servers-layout.grid-layout.inspector-closed {
  grid-template-columns: minmax(0, 1fr);
}
.servers-layout.initial-layout { grid-template-columns: minmax(0, 1fr); }

.room-stage-spacer {
  position: relative;
  min-height: 0;
  height: 100%;
  pointer-events: none;
}
.room-empty-hint {
  position: absolute;
  top: 42%;
  left: 50%;
  transform: translate(-50%, -50%);
  padding: 20px 26px;
  border-radius: 14px;
  background: rgba(12, 22, 38, 0.78);
  border: 1px solid rgba(148, 197, 255, 0.22);
  backdrop-filter: blur(18px);
  pointer-events: auto;
}
.inspector-restore-pill {
  position: fixed;
  right: 20px;
  bottom: 54px;
  display: inline-flex;
  align-items: center;
  gap: 6px;
  height: 34px;
  padding: 0 13px;
  border-radius: 999px;
  border: 1px solid rgba(108, 203, 255, 0.48);
  background: rgba(13, 24, 42, 0.78);
  backdrop-filter: blur(18px);
  color: #e6f4ff;
  font-size: 12.5px;
  cursor: pointer;
  pointer-events: auto;
  box-shadow: 0 12px 26px -14px rgba(0, 0, 0, 0.86);
}
.inspector-restore-pill:hover {
  border-color: rgba(124, 214, 255, 0.85);
  background: rgba(20, 38, 66, 0.88);
}

.optical-grid-pane {
  display: flex; flex-direction: column; min-width: 0; min-height: 0;
  border: 1px solid var(--line); border-radius: var(--radius-panel);
  background: rgba(8, 15, 29, 0.42);
  backdrop-filter: blur(14px);
  padding: 12px 14px 0;
  overflow: hidden;
}
.grid-filter-bar { padding: 0 4px 8px; flex: none; }
.grid-search { width: 184px; }
.view-toggle {
  display: inline-flex;
  padding: 3px;
  gap: 2px;
  border-radius: 10px;
  background: rgba(13, 23, 39, 0.66);
  backdrop-filter: blur(18px);
  -webkit-backdrop-filter: blur(18px);
  border: 1px solid rgba(148, 197, 255, 0.18);
}
.view-toggle button {
  width: 28px;
  height: 26px;
  border: 0;
  border-radius: 7px;
  display: grid;
  place-items: center;
  background: transparent;
  color: var(--muted);
  cursor: pointer;
  transition: background 150ms ease, color 150ms ease;
}
.view-toggle button:hover { color: var(--text); }
.view-toggle button[aria-pressed="true"] {
  background: rgba(108, 203, 255, 0.22);
  color: #8ee0ff;
  box-shadow: inset 0 0 0 1px rgba(114, 208, 255, 0.48);
}
.tree-pane, .detail-card, .detail-empty {
  border: 1px solid rgba(148, 197, 255, 0.2);
  border-radius: var(--radius-panel);
  background: rgba(13, 23, 40, 0.74);
  backdrop-filter: blur(22px);
  -webkit-backdrop-filter: blur(22px);
  box-shadow: 0 24px 52px -24px rgba(0, 0, 0, 0.88), inset 0 1px 0 rgba(210, 238, 255, 0.16);
}
.detail-pane.floating-inspector {
  max-height: calc(100% - 4px);
  align-self: center;
  margin-right: 2px;
}
.detail-pane.floating-inspector .detail-card {
  min-height: 0;
  background: linear-gradient(160deg, rgba(16, 28, 48, 0.78), rgba(10, 19, 34, 0.82));
  border-color: rgba(136, 198, 255, 0.24);
}
.inspector-close-btn {
  margin-left: auto;
  width: 24px;
  height: 24px;
  display: grid;
  place-items: center;
  border: 0;
  border-radius: 6px;
  background: transparent;
  color: #93abc7;
  cursor: pointer;
}
.inspector-close-btn:hover {
  background: rgba(148, 197, 255, 0.14);
  color: #f1f5f9;
}
.asset-header.compact-header {
  padding: 20px 20px 16px;
  background: linear-gradient(135deg, rgba(28, 48, 78, 0.42), rgba(14, 24, 42, 0.18));
}
.detail-heading.full-width { width: 100%; }
.tree-pane {
  display: flex; flex-direction: column; gap: 10px; min-height: 0; padding: 14px 8px 8px;
}
.tree-tools { display: flex; gap: 4px; margin: 0 3px 0 6px; }
.tree-tools .n-button { color: var(--muted); }
.tree-scroll { flex: 1; min-height: 0; overflow: auto; }
.tree-empty { padding: 28px 0; }
.tree-filter { display: flex; justify-content: space-between; color: var(--muted); font-size: 12px; padding: 0 8px; }
.tree-filter button { background: transparent; color: var(--accent); border: 0; cursor: pointer; }
.tree-foot { font-size: 12px; color: var(--muted); text-align: center; }

/* 树行由 Naive UI 生成，名称与地址独立省略，右侧操作不挤压文本。 */
.tree-scroll :deep(.n-tree-node) { align-items: center; border-radius: 7px; padding-right: 9px; }
.tree-scroll :deep(.n-tree-node-content) { flex: 1; min-width: 0; align-items: center; }
.tree-scroll :deep(.n-tree-node-content__text), .tree-scroll :deep(.tree-identity > span) {
  min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
}
.tree-scroll :deep(.tree-group) { padding-left: 6px; min-height: 33px; font-size: 13px; font-weight: 550; }
.tree-scroll :deep(.tree-group .n-tree-node-content) { gap: 3px; }
.tree-scroll :deep(.group-count) { color: var(--muted); font: 12px var(--mono); }
.tree-scroll :deep(.tree-server) { min-height: 50px; }
.tree-scroll :deep(.tree-server .n-tree-node-switcher) { display: none; }
.tree-scroll :deep(.tree-server .n-tree-node-content) { padding-left: 24px; }
.tree-scroll :deep(.tree-identity) { display: grid; gap: 3px; line-height: 1.3; font-weight: 500; color: var(--text); }
.tree-scroll :deep(.tree-address) { color: var(--muted); font: 12px/1.3 var(--mono); }
.tree-scroll :deep(.n-tree-node--selected) { background: var(--accent-soft); }
.tree-scroll :deep(.n-tree-node--selected .tree-identity) { color: var(--accent); }
.tree-scroll :deep(.tree-status) { display: flex; gap: 5px; align-items: center; font-size: 11px; white-space: nowrap; }
.tree-scroll :deep(.tree-server .n-tree-node-content__suffix) {
  display: flex; align-items: center; align-self: center; gap: 3px; line-height: 1;
}
.tree-scroll :deep(.tree-grip) {
  display: inline-flex; align-items: center; justify-content: center; flex: none;
  width: 21px; height: 21px; margin: 0; color: var(--muted); line-height: 1;
}
.tree-scroll :deep(.tree-grip svg) { display: block; width: 16px; height: 16px; }
.tree-scroll :deep(.tree-copy-btn) {
  display: inline-flex; align-items: center; justify-content: center; padding: 4px;
  border: 0; border-radius: 4px; background: transparent; color: var(--muted); cursor: pointer;
}
.tree-scroll :deep(.tree-copy-btn:hover) { color: var(--accent); background: var(--field); }
.tree-scroll :deep(.tree-server:not(:hover):not(:focus-within) .tree-grip),
.tree-scroll :deep(.tree-server:not(:hover):not(:focus-within) .tree-copy-btn) {
  position: absolute; opacity: 0; pointer-events: none;
}
.tree-scroll :deep(.tree-server:is(:hover, :focus-within) .tree-status span) { position: absolute; opacity: 0; }
.tree-scroll :deep(.tree-draggable), .tree-scroll :deep(.tree-draggable .n-tree-node-content) {
  cursor: grab; touch-action: none; user-select: none;
}
.tree-scroll-dragging, .tree-scroll-dragging :deep(.n-tree-node *) { cursor: grabbing; }
.tree-scroll :deep(.tree-dragging) { opacity: 0.5; }
.tree-scroll :deep(.tree-drop-before) { box-shadow: inset 0 2px var(--accent); }
.tree-scroll :deep(.tree-drop-after) { box-shadow: inset 0 -2px var(--accent); }
.tree-scroll :deep(.tree-drop-inside) { outline: 2px solid var(--accent); outline-offset: -2px; }

.detail-pane { min-width: 0; min-height: 0; overflow: auto; container-type: inline-size; }
.detail-card { display: flex; flex-direction: column; min-height: 100%; overflow: hidden; }
.asset-header {
  position: relative; isolation: isolate; overflow: hidden; padding: 26px;
  background: linear-gradient(112deg, #1d2c44, #182944);
  border-bottom: 1px solid var(--line);
}
.asset-rack {
  position: absolute; z-index: -1; top: 50%; right: -14px; transform: translateY(-50%);
  width: min(49%, 310px); mask-image: linear-gradient(90deg, transparent, black 31%);
}
.detail-heading { width: 65%; }
.detail-name { font-size: 23px; line-height: 1.35; font-weight: 650; color: var(--text); margin: 0; overflow-wrap: anywhere; user-select: text; -webkit-user-select: text; }
.detail-name-row, .addr-wrap { display: flex; align-items: center; gap: 5px; }
.detail-name-row { flex-wrap: wrap; }
.detail-name-row .inline-status { margin-left: 5px; }
.copy-btn { padding-inline: 5px; color: var(--muted); }
.copy-btn:hover, .copy-btn:focus-visible { color: var(--accent); }
.addr-wrap { margin-top: 5px; color: var(--emphasis); font-size: 14px; overflow-wrap: anywhere; }
.detail-actions { display: flex; gap: 9px; flex-wrap: wrap; margin-top: 22px; }
.asset-info { padding: 18px 24px 20px; flex: 1; }
.connection-error { margin-bottom: 12px; overflow-wrap: anywhere; }
.detail-section-heading { display: flex; align-items: center; justify-content: space-between; margin-right: -8px; }
.detail-section-heading h3 { margin: 0; color: var(--text); font-size: 16px; }
.detail-facts { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 20px; margin: 18px 0 0; }
.detail-facts dt { display: flex; align-items: center; gap: 6px; color: var(--muted); font-size: 13px; }
.detail-facts dt .n-icon { font-size: 16px; }
.detail-facts dd { margin: 4px 0 0 22px; color: var(--text); overflow-wrap: anywhere; user-select: text; -webkit-user-select: text; }
.asset-extra { grid-column: 1 / -1; display: grid; grid-template-columns: 56px minmax(0, 1fr); align-items: baseline; }
.asset-extra dd { margin: 0; color: var(--emphasis); font-size: 13px; }
.asset-extra .absent { color: var(--muted); }
.asset-extra:has(.server-tags) { border-top: 1px solid var(--line); padding-top: 18px; }
.server-tags { display: flex; flex-wrap: wrap; gap: 6px; }
.server-tag { padding: 2px 9px; max-width: 100%; background: var(--surface-raised); border: 1px solid var(--control-line); border-radius: 6px; font-size: 12px; }
.server-notes { white-space: pre-wrap; line-height: 1.7; }
.asset-time {
  display: flex; gap: 6px 22px; flex-wrap: wrap; padding: 13px 24px; border-top: 1px solid var(--line);
  color: var(--muted); font-size: 12px; font-variant-numeric: tabular-nums;
}
.group-help { margin: 16px 0; font-size: 13px; color: var(--muted); }
.group-help summary { cursor: pointer; }
.member-count { color: var(--muted); margin-left: 8px; }
.member-row {
  display: grid; grid-template-columns: 1fr 1fr auto auto; align-items: center; gap: 10px; overflow-wrap: anywhere;
  width: 100%; padding: 14px 10px; border: none; border-bottom: 1px solid var(--line-soft);
  background: transparent; color: var(--text); cursor: pointer; text-align: left;
}
.member-row:hover { background: var(--surface-raised); }
.member-row code { font-size: 13px; color: var(--muted); }
.detail-empty {
  display: flex; flex-direction: column; align-items: center; justify-content: center;
  padding: 20px; text-align: center; min-height: 100%;
}
.detail-empty svg.rack { width: min(100%, 228px); mask-image: radial-gradient(ellipse, black 50%, transparent 74%); }
.detail-empty h2 { margin: 16px 0 5px; font-size: 19px; }
.detail-empty p { margin: 0 0 20px; color: var(--muted); font-size: 13px; }

.inline-status {
  gap: 6px; font-size: 12px; white-space: nowrap; line-height: 24px; padding: 0 9px;
  background: color-mix(in srgb, currentColor 11%, transparent); border-radius: 12px;
}
.server-page :deep(.s-disconnected) { color: var(--muted); }
.server-page :deep(.s-connected) { color: var(--success); }
.server-page :deep(.s-connecting) { color: var(--accent); }
.server-page :deep(.s-error) { color: var(--danger); }
.srv-dot, .tree-scroll :deep(.tree-status::before) {
  content: ""; display: inline-block; width: 7px; height: 7px; border-radius: 50%; flex: none; background: currentColor;
}
.srv-dot.s-disconnected, .s-disconnected .srv-dot, .tree-scroll :deep(.tree-status.s-disconnected::before) {
  background: transparent; border: 1px solid currentColor;
}
.connection-flash { animation: connection-flash var(--motion-fast) ease-out; }
@keyframes connection-flash {
  from { box-shadow: 0 0 0 0 var(--success); }
  to { box-shadow: 0 0 0 6px transparent; }
}

.editor-grid { display: grid; grid-template-columns: 1.15fr 1fr; column-gap: 14px; }
.editor-grid .n-form-item { min-width: 0; }
.editor-wide { grid-column: 1 / -1; }
.editor-wide + .editor-wide { margin-top: 16px; }
.editor-actions { display: flex; gap: 8px; border-top: 1px solid var(--line); padding-top: 16px; }
.editor-actions .n-button:first-child { margin-right: auto; }
.target-line { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; margin-bottom: 14px; overflow-wrap: anywhere; }
.target-line .n-icon { color: var(--accent); font-size: 18px; }
.target-line code { color: var(--muted); font-size: 13px; }
.command-input { flex: 1; min-width: 180px; font-family: var(--mono); }
.execout {
  margin-top: 12px;
}
.execline {
  display: flex;
  gap: 6px;
  margin-bottom: 8px;
}
.pre {
  background: rgba(255, 255, 255, 0.04);
  border-radius: 6px;
  padding: 10px 12px;
  font-size: 12px;
  line-height: 1.6;
  max-height: 320px;
  overflow: auto;
  white-space: pre-wrap;
  word-break: break-all;
  margin: 6px 0;
}
.preerr {
  color: #ff8a8a;
}
@container (max-width: 560px) {
  .asset-header, .asset-info { padding: 18px; }
  .asset-rack { width: 45%; right: -24px; }
  .detail-actions { margin-top: 14px; }
  .detail-name { font-size: 20px; }
  .detail-facts { gap: 14px; margin-top: 12px; }
  .asset-time { padding: 10px 18px; }
}
@container (max-width: 462px) {
  .asset-rack { display: none; }
  .detail-heading { width: 100%; }
  .member-row { grid-template-columns: minmax(0, 1fr) auto auto; }
  .member-row code { grid-column: 1; grid-row: 2; }
}
@media (max-height: 680px) {
  .server-page { gap: 12px; }
  .asset-header { padding-block: 16px; }
  .detail-actions { margin-top: 14px; }
  .asset-info { padding-block: 12px; }
  .detail-facts { gap: 12px; margin-top: 10px; }
  .asset-extra:has(.server-tags) { padding-top: 12px; }
  .tree-scroll :deep(.tree-server) { min-height: 45px; }
}
@media (max-width: 880px) {
  .servers-layout { grid-template-columns: minmax(215px, 34%) minmax(0, 1fr); }
  .servers-layout.room-layout { grid-template-columns: minmax(0, 1fr) 292px; }
  .server-toolbar { gap: 6px; }
  .status-filter { padding: 0 8px; gap: 5px; font-size: 12px; }
}
@media (max-width: 700px) {
  .editor-grid { display: block; }
  .editor-wide { margin-top: 16px; }
  .server-page { flex: none; }
  .servers-layout, .servers-layout.room-layout { grid-template-columns: minmax(0, 1fr); }
  .tree-pane { max-height: 36vh; }
  .detail-pane { overflow: visible; }
}
</style>
