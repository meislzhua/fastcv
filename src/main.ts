/**
 * 入口：先挂好事件监听，再拉取初始快照；之后所有变化都由 `state-changed` 事件推送。
 *
 * 更新只有一条路径：`apply(snapshot)` → `render()` → 各标签页按需重绘（不在前台的也更新，切过去即是最新）。
 * 页面操作与热键走的是同一条路径，所以界面始终与热键保持一致，不需要手动刷新。
 */

import { getCurrentWindow } from "@tauri-apps/api/window";

import { api, errorMessage } from "./api";
import type { AppContext, View } from "./context";
import { confirmDialog, h, toast } from "./dom";
import { isRecording, onRecordingStop } from "./hotkey-record";
import { createTabs, type TabId, type TabDef } from "./tabs";
import type { StateSnapshot } from "./types";
import { createExtraView } from "./views/extra";
import { createFileContentView } from "./views/file-content";
import { createFilesView } from "./views/files";
import { createItemsView } from "./views/items";
import { createPreviewView } from "./views/preview";
import { createSettingsView } from "./views/settings";
import { createStatusView } from "./views/status";

const TABS: { id: TabId; label: string }[] = [
  { id: "preview", label: "预览" },
  { id: "items", label: "条目" },
  { id: "extra", label: "公共信息" },
  { id: "content", label: "文件内容" },
  { id: "files", label: "文件" },
  { id: "settings", label: "设置" },
  { id: "help", label: "帮助" },
];

/** 等到队列里已排定的渲染执行完。 */
function flush(): Promise<void> {
  return new Promise((resolve) => queueMicrotask(resolve));
}

function showStandaloneNotice(): void {
  const app = document.getElementById("app");
  if (!app) return;
  app.replaceChildren(
    h(
      "div",
      { class: "card standalone" },
      h("h2", null, "请在 fastcv 桌面应用中打开"),
      h(
        "p",
        { class: "muted" },
        "这是 fastcv 的配置界面，需要通过 ",
        h("code", null, "npm run tauri dev"),
        " 或安装后的应用打开。",
      ),
    ),
  );
}

async function main(): Promise<void> {
  if (!api.isAvailable()) {
    showStandaloneNotice();
    return;
  }
  const $ = (id: string): HTMLElement => {
    const el = document.getElementById(id);
    if (!el) throw new Error(`缺少元素 #${id}`);
    return el;
  };

  let current: StateSnapshot | null = null;
  let rendered: StateSnapshot | null = null;
  let scheduled = false;
  // 收到过 last-action：说明随后的位置变化来自热键（预览区闪一下）
  let hotkeyFlag = false;

  const tabs = createTabs(
    $("tabs"),
    TABS.map((t): TabDef => ({ ...t, page: $(`page-${t.id}`) })),
  );

  /** 页面加载、窗口恢复显示时拉取。 */
  function apply(snapshot: StateSnapshot): void {
    if (current && snapshot.version <= current.version) return;
    current = snapshot;
    schedule();
  }

  function schedule(): void {
    if (scheduled) return;
    scheduled = true;
    queueMicrotask(render);
  }

  function render(): void {
    scheduled = false;
    const s = current;
    if (!s) return;
    if (isRecording()) return; // 录制期间暂缓，结束时会补渲染
    const prev = rendered;
    rendered = s;
    const positionChanged =
      prev !== null &&
      (prev.file_index !== s.file_index ||
        prev.item_index !== s.item_index ||
        prev.files[prev.file_index]?.path !== s.files[s.file_index]?.path);
    const flash = hotkeyFlag && positionChanged;
    hotkeyFlag = false;
    for (const view of views) view.render(s, prev, flash);
    $("config-path").textContent = s.config_path;
    renderBanner(s);
  }

  /** 顶部提示条：macOS 权限、--no-hotkeys。 */
  function renderBanner(s: StateSnapshot): void {
    const banner = $("perm-banner");
    const lines: string[] = [];
    if (s.permissions && !s.permissions.post) lines.push(...s.permissions.advice);
    if (!s.hotkeys_enabled) {
      lines.push("本次以 --no-hotkeys 启动：全局热键不会生效，只能在这个页面里操作。");
    }
    banner.classList.toggle("hidden", lines.length === 0);
    if (lines.length) banner.replaceChildren(...lines.map((line) => h("div", null, line)));
  }

  /** 发命令 → 应用返回的快照 → 等渲染完成。`quiet`：失败时不弹 toast（由视图就地显示）。 */
  async function run(action: () => Promise<StateSnapshot>, quiet = false): Promise<string | null> {
    try {
      apply(await action());
      await flush();
      return null;
    } catch (e) {
      const message = errorMessage(e);
      if (!quiet) toast(message, "error");
      return message;
    }
  }

  const ctx: AppContext = {
    navigate: (action) => run(() => api.navigate(action)),
    selectFile: (index) => run(() => api.selectFile(index)),
    addFiles: (paths) => run(() => api.addFiles(paths)),
    createFile: (name) => run(() => api.createFile(name)),
    removeFile: (path, deleteDisk) => run(() => api.removeFile(path, deleteDisk)),
    saveExtra: (path, entries) => run(() => api.saveExtra(path, entries), true),
    saveItem: (path, index, a, b) => run(() => api.saveItem(path, index, a, b)),
    deleteItem: (path, index) => run(() => api.deleteItem(path, index)),
    saveContent: (path, content) => run(() => api.saveFileContent(path, content), true),
    setConfig: (patch) => run(() => api.setConfig(patch), true),
    setAutostart: (enabled) => run(() => api.setAutostart(enabled)),
    reloadFiles: () => run(() => api.reloadFiles()),
    testNotify: async () => {
      try {
        return (await api.testNotify()).backend;
      } catch (e) {
        toast(errorMessage(e), "error");
        return null;
      }
    },
    getFileContent: async (path) => {
      try {
        return await api.getFileContent(path);
      } catch (e) {
        toast(errorMessage(e), "error");
        return null;
      }
    },
    pickFiles: () => api.pickFiles(),
    reveal: (path) => api.reveal(path),
    toast,
    confirm: confirmDialog,
    markDirty: (tab, dirty) => tabs.setDirty(tab, dirty),
    selectTab: (tab) => tabs.select(tab),
    current: () => rendered,
  };

  const statusView = createStatusView($("sec-status"), ctx);
  const pageViews: Record<TabId, View> = {
    preview: createPreviewView($("page-preview"), ctx),
    items: createItemsView($("page-items"), ctx),
    extra: createExtraView($("page-extra"), ctx),
    content: createFileContentView($("page-content"), ctx),
    files: createFilesView($("page-files"), ctx),
    settings: createSettingsView($("page-settings"), ctx),
    help: { render: () => {}, onReloaded: () => {} },
  };
  const views: View[] = [statusView, ...Object.values(pageViews)];
  tabs.onChange((id) => pageViews[id].onShow?.());

  const dropOverlay = $("drop-overlay");

  // 先挂监听，再拉初始状态：避免漏掉中间的变化
  await Promise.all([
    api.onStateChanged(apply),
    api.onLastAction((action) => {
      hotkeyFlag = true;
      statusView.setLastAction(action);
    }),
    api.onNotice((notice) => toast(notice.message, notice.level)),
    api.onFilesReloaded(() => {
      for (const view of views) view.onReloaded();
    }),
    getCurrentWindow().onDragDropEvent(
      (e: { payload: { type: string; paths?: string[] } }) => {
        const { type, paths } = e.payload;
        // 拖放期间整个窗口盖一层提示：不必先切到「文件」标签页
        const dragging = type === "enter" || type === "over";
        dropOverlay.classList.toggle("hidden", !dragging);
        if (type === "drop") {
          const json = (paths ?? []).filter((p) => p.toLowerCase().endsWith(".json"));
          if (json.length) {
            tabs.select("files");
            void ctx.addFiles(json);
          } else if (paths?.length) toast("只支持 .json 文件", "warn");
        }
      },
    ),
  ]);
  onRecordingStop(schedule);

  $("btn-reload").addEventListener("click", () => void ctx.reloadFiles());
  $("btn-reveal").addEventListener("click", () => {
    const s = rendered;
    if (!s) return;
    api.reveal(s.config_path).catch((e: unknown) => toast(errorMessage(e), "error"));
  });

  // Cmd/Ctrl + 1…7 切换标签页（录制热键时按键被录制逻辑截获，不会切走）
  document.addEventListener("keydown", (e: KeyboardEvent) => {
    if (!(e.metaKey || e.ctrlKey) || e.altKey || e.shiftKey) return;
    const index = Number(e.key) - 1;
    if (!Number.isInteger(index) || index < 0 || index >= TABS.length) return;
    e.preventDefault();
    tabs.select(TABS[index].id);
  });

  apply(await api.getState());
  await flush();
  pageViews[tabs.active()].onShow?.();
}

void main();
