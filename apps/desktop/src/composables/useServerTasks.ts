import { computed, onBeforeUnmount, ref, shallowRef, watch } from "vue";
import { open, save } from "@tauri-apps/plugin-dialog";
import { useMessage } from "naive-ui";
import { api, type ExecResult, type ServerConfig } from "../api";
import { startDesktopTask, useActivityStore } from "../stores/activity";

export function baseName(path: string, fallback: string): string {
  return path.split(/[\\/]/).filter(Boolean).pop() ?? fallback;
}

/** 弹窗只展示当前提交的结果。关闭、切换或锁定后，异步完成事件只更新原任务。 */
export function useServerTasks(refresh: () => void) {
  const message = useMessage();
  const activity = useActivityStore();
  const execModal = ref(false);
  const execTarget = shallowRef<ServerConfig | null>(null);
  const execCommand = ref("uptime");
  const execId = ref("");
  const execRunning = computed(() => !!execId.value);
  const execOutput = shallowRef<ExecResult | null>(null);
  let disposed = false;

  function resetExec() {
    execId.value = "";
    execOutput.value = null;
  }
  watch(execModal, open => { if (!open) resetExec(); }, { flush: "sync" });
  watch(execCommand, () => { execOutput.value = null; }, { flush: "sync" });

  function openExec(row: ServerConfig) {
    resetExec();
    execTarget.value = row;
    execCommand.value = "uptime";
    execModal.value = true;
  }

  async function runExec() {
    const target = execTarget.value;
    const command = execCommand.value;
    if (!target || !execModal.value || execRunning.value || !command.trim()) return;
    const finish = startDesktopTask(target, "ssh_exec");
    execId.value = finish.id;
    execOutput.value = null;
    try {
      const result = await api.sshExec(target.id, command, 60, finish.id);
      const status = result.status ?? "unknown";
      finish(status);
      if (execId.value === finish.id && execTarget.value?.id === target.id && execCommand.value === command) {
        execOutput.value = { ...result, status };
      }
    } catch (e) {
      finish("failed");
      if (execId.value === finish.id) message.error(String(e));
    } finally {
      if (execId.value === finish.id) execId.value = "";
      if (!disposed) refresh();
    }
  }

  const filesModal = ref(false);
  const filesTarget = shallowRef<ServerConfig | null>(null);
  const uploadRemoteDir = ref("/root/");
  const downloadRemotePath = ref("");
  const picking = ref(false);
  const transfers = computed(() => activity.entries.filter(item => item.running &&
    item.serverId === filesTarget.value?.id && item.tool.startsWith("sftp_")));
  const uploading = computed(() => transfers.value.some(item => item.tool === "sftp_upload"));
  const downloading = computed(() => transfers.value.some(item => item.tool === "sftp_download"));
  let revision = 0;
  watch(filesModal, () => { revision++; }, { flush: "sync" });

  function openFiles(row: ServerConfig) {
    revision++;
    filesTarget.value = row;
    uploadRemoteDir.value = "/root/";
    downloadRemotePath.value = "";
    filesModal.value = true;
  }

  async function transfer(upload: boolean) {
    const target = filesTarget.value;
    if (!target || !filesModal.value || picking.value || (upload ? uploading.value : downloading.value)) return;
    const remote = (upload ? uploadRemoteDir : downloadRemotePath).value.trim();
    if (!remote) return message.error(upload ? "请输入上传目录" : "请输入远程文件路径");
    const before = revision;
    picking.value = true;
    let local;
    try {
      local = upload ? await open({ title: "选择要上传的本地文件", multiple: false })
        : await save({ title: "选择保存位置", defaultPath: baseName(remote, "download") });
    } catch {
      if (revision === before) message.error("无法选择文件");
    } finally {
      picking.value = false;
    }
    if (typeof local !== "string" || revision !== before || disposed) return;
    const finish = startDesktopTask(target, upload ? "sftp_upload" : "sftp_download");
    try {
      const bytes = upload
        ? await api.sftpUpload(target.id, local, remote.replace(/\/+$/, "") + "/" + baseName(local, "file"), finish.id)
        : await api.sftpDownload(target.id, remote, local, finish.id);
      finish("success", bytes);
      if (before === revision) message.success((upload ? "上传" : "下载") + "完成，共 " + bytes + " 字节");
    } catch (e) {
      const cancelled = String(e).includes("传输已取消");
      finish(cancelled ? "cancelled" : "failed");
      if (before === revision) message[cancelled ? "info" : "error"](String(e));
    } finally {
      if (!disposed) refresh();
    }
  }

  onBeforeUnmount(() => { disposed = true; revision++; resetExec(); });
  return {
    execModal, execTarget, execCommand, execRunning, execOutput, openExec, runExec,
    filesModal, filesTarget, uploadRemoteDir, downloadRemotePath, uploading, downloading,
    transfers, picking, openFiles, doUpload: () => transfer(true), doDownload: () => transfer(false),
  };
}
