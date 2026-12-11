/** 视图与入口之间的约定：视图只通过 `AppContext` 发命令，不直接依赖入口模块。 */

import type { ConfigPatch, ExtraInput, FileContent, NavActionId, StateSnapshot } from "./types";
import type { TabId } from "./tabs";
import type { ToastKind } from "./dom";

/**
 * 命令调用的返回：成功为 `null`，失败为 Rust 侧给出的中文说明。
 * 表单类命令（`saveExtra` / `saveContent` / `setConfig`）不弹 toast，由视图就地显示；其余命令失败时入口已弹过 toast。
 * 成功时返回的快照已经完成渲染。
 */
export type CommandResult = Promise<string | null>;

export interface AppContext {
  navigate(action: NavActionId): CommandResult;
  selectFile(index: number): CommandResult;
  addFiles(paths: string[]): CommandResult;
  createFile(name: string): CommandResult;
  removeFile(path: string, deleteDisk: boolean): CommandResult;
  saveExtra(path: string, entries: ExtraInput[]): CommandResult;
  saveItem(path: string, index: number | null, a: string, b: string): CommandResult;
  deleteItem(path: string, index: number): CommandResult;
  saveContent(path: string, content: string): CommandResult;
  setConfig(patch: ConfigPatch): CommandResult;
  setAutostart(enabled: boolean): CommandResult;
  /** 所用通知方式；失败返回 null */
  testNotify(): Promise<string | null>;
  reloadFiles(): CommandResult;
  getFileContent(path: string): Promise<FileContent | null>;
  pickFiles(): Promise<string[]>;
  reveal(path: string): Promise<void>;
  toast(message: string, kind?: ToastKind): void;
  confirm(message: string, okText?: string): Promise<boolean>;
  /** 标记某个标签页有 / 没有未保存的修改（标签上显示黄色圆点）。 */
  markDirty(tab: TabId, dirty: boolean): void;
  /** 切换到某个标签页（空状态里的引导按钮用）。 */
  selectTab(tab: TabId): void;
  /** 最近一次已渲染的快照 */
  current(): StateSnapshot | null;
}

/** 每个标签页实现它。 */
export interface View {
  /** `flash`：位置变化来自热键（预览区闪一下）。 */
  render(snapshot: StateSnapshot, prev: StateSnapshot | null, flash: boolean): void;
  /** 磁盘上的文件被重新加载（手动按钮 / 托盘重新打开窗口）后调用。 */
  onReloaded(): void;
  /** 所在标签页被切到前台时调用（可选），例如把当前行滚动到可见范围。 */
  onShow?(): void;
}

/** 当前文件的路径（没有文件时为空串）。 */
export function currentPath(snapshot: StateSnapshot): string {
  return snapshot.files[snapshot.file_index]?.path ?? "";
}

/** 当前文件是否解析出错（出错时不能编辑条目 / 公共信息，只能改源码）。 */
export function currentBroken(snapshot: StateSnapshot): boolean {
  return snapshot.files[snapshot.file_index]?.error != null;
}
