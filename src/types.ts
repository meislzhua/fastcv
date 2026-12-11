/** 与 Rust 侧 `StateSnapshot` 等结构一一对应（字段 snake_case，见 doc/04 §2）。 */

export interface FileInfo {
  path: string;
  name: string;
  count: number;
  error: string | null;
}

export interface ItemView {
  a: string;
  b: string;
}

export interface InfoView {
  key: string;
  text: string;
  /** 针对当前条目的最终粘贴文本 */
  value: string;
  hotkey: string;
  auto_advance: boolean;
  /** 实际登记生效的热键；null = 未设置或未能登记 */
  registered: string | null;
}

export interface NextInfo {
  key: string;
  hotkey: string;
}

export interface Settings {
  restore_clipboard: boolean;
  paste_delay_ms: number;
  restore_delay_ms: number;
  notify_enabled: boolean;
}

export interface Permissions {
  post: boolean;
  advice: string[];
}

export type NavActionId = "prev_item" | "next_item" | "prev_file" | "next_file";

export interface StateSnapshot {
  /** 单调递增；不大于已渲染版本时忽略 */
  version: number;
  files: FileInfo[];
  file_index: number;
  item_index: number;
  item: ItemView | null;
  /** 当前文件的全部条目 */
  items: ItemView[];
  /** 当前文件的公共信息（按编号排序） */
  infos: InfoView[];
  next_info: NextInfo;
  hotkeys: Record<string, string>;
  hotkey_defaults: Record<string, string>;
  hotkey_errors: Record<string, string>;
  registered_hotkeys: Record<string, string>;
  config_path: string;
  action_labels: Record<string, string>;
  action_order: string[];
  permissions: Permissions | null;
  autostart: boolean;
  notify_backend: string;
  hotkeys_enabled: boolean;
  settings: Settings;
}

export interface LastAction {
  action: string;
  label: string;
  /** Unix 秒 */
  at: number;
}

export interface Notice {
  level: "info" | "warn" | "error";
  message: string;
}

/** `save_extra` 的一条输入；`key` 为空时由后端分配下一个编号。 */
export interface ExtraInput {
  key: string | null;
  text: string;
  hotkey: string | null;
  auto_advance: boolean;
}

export interface FileContent {
  path: string;
  name: string;
  structure: "array" | "object" | null;
  count: number;
  error: string | null;
  content: string;
}

/** `set_config` 的局部更新：只有给出的字段会被修改。 */
export interface ConfigPatch {
  files?: string[];
  hotkeys?: Record<string, string>;
  restore_clipboard?: boolean;
  paste_delay_ms?: number;
  restore_delay_ms?: number;
  notify_enabled?: boolean;
}

export interface Config {
  files: string[];
  hotkeys: Record<string, string>;
  restore_clipboard: boolean;
  paste_delay_ms: number;
  restore_delay_ms: number;
  notify_enabled: boolean;
}
