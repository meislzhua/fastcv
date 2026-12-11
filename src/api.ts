/** 前端与 Rust 的唯一通道：`invoke` 命令（请求-响应）+ `listen` 事件（推送）。 */

import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen, type Event, type UnlistenFn } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { revealItemInDir } from "@tauri-apps/plugin-opener";

import type {
  Config,
  ConfigPatch,
  ExtraInput,
  FileContent,
  LastAction,
  Notice,
  StateSnapshot,
} from "./types";

/** Rust 侧 `AppError` 序列化出来的中文说明。 */
export class ApiError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "ApiError";
  }
}

export function errorMessage(e: unknown): string {
  if (e instanceof ApiError) return e.message;
  if (typeof e === "string") return e;
  if (e && typeof e === "object") {
    const message = (e as { message?: unknown }).message;
    if (typeof message === "string") return message;
  }
  return String(e);
}

async function call<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  try {
    return await invoke<T>(cmd, args);
  } catch (e) {
    throw new ApiError(errorMessage(e));
  }
}

export const api = {
  /** 是否运行在 fastcv 桌面应用里（直接用浏览器打开时为 false）。 */
  isAvailable: (): boolean => isTauri(),

  getState: () => call<StateSnapshot>("get_state"),
  getConfig: () => call<Config>("get_config"),
  setConfig: (patch: ConfigPatch) => call<StateSnapshot>("set_config", { patch }),
  addFiles: (paths: string[]) => call<StateSnapshot>("add_files", { paths }),
  removeFile: (path: string, deleteDisk: boolean) =>
    call<StateSnapshot>("remove_file", { path, delete_disk: deleteDisk }),
  createFile: (name: string) => call<StateSnapshot>("create_file", { name }),
  reloadFiles: () => call<StateSnapshot>("reload_files"),
  saveExtra: (path: string, entries: ExtraInput[]) =>
    call<StateSnapshot>("save_extra", { path, entries }),
  getFileContent: (path: string) => call<FileContent>("get_file_content", { path }),
  saveFileContent: (path: string, content: string) =>
    call<StateSnapshot>("save_file_content", { path, content }),
  saveItem: (path: string, index: number | null, a: string, b: string) =>
    call<StateSnapshot>("save_item", { path, a, b, index }),
  deleteItem: (path: string, index: number) =>
    call<StateSnapshot>("delete_item", { path, index }),
  navigate: (action: string) => call<StateSnapshot>("navigate", { action }),
  selectFile: (fileIndex: number) => call<StateSnapshot>("navigate", { file_index: fileIndex }),
  testNotify: () => call<{ ok: boolean; backend: string }>("test_notify"),
  setAutostart: (enabled: boolean) => call<StateSnapshot>("set_autostart", { enabled }),

  onStateChanged: (fn: (s: StateSnapshot) => void): Promise<UnlistenFn> =>
    listen<StateSnapshot>("state-changed", (e: Event<StateSnapshot>) => fn(e.payload)),
  onLastAction: (fn: (a: LastAction) => void): Promise<UnlistenFn> =>
    listen<LastAction>("last-action", (e: Event<LastAction>) => fn(e.payload)),
  onNotice: (fn: (n: Notice) => void): Promise<UnlistenFn> =>
    listen<Notice>("notice", (e: Event<Notice>) => fn(e.payload)),
  onFilesReloaded: (fn: () => void): Promise<UnlistenFn> =>
    listen<unknown>("files-reloaded", () => fn()),

  /** 系统文件对话框（可多选，只列 .json）；返回真实路径。 */
  pickFiles: async (): Promise<string[]> => {
    const result = await open({
      multiple: true,
      directory: false,
      title: "选择信息 JSON 文件",
      filters: [{ name: "JSON", extensions: ["json"] }],
    });
    if (result === null) return [];
    return Array.isArray(result) ? result : [result];
  },

  /** 在文件管理器中显示。 */
  reveal: (path: string): Promise<void> => revealItemInDir(path),
};
