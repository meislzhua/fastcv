/**
 * 热键录制：把 `keydown` 的物理键位（`event.code`）翻译成热键字符串。
 *
 * 必须用 `event.code` 而不是 `event.key`：macOS 上按住 Option 时 `event.key` 是组合出来的字符
 * （Option+A → `å`、Option+S → `í`），换输入法就对不上。`KEY_BY_CODE` 是 doc/02 §4 键表的逆映射，
 * 与后端 `hotkey.rs` 的 `KEYS` 一一对应。Escape 用于取消录制，不在这张表里（配置文件手写 `esc` 仍有效）。
 */

function buildKeyTable(): Record<string, string> {
  const table: Record<string, string> = {};
  const letters = "abcdefghijklmnopqrstuvwxyz";
  for (const letter of letters) table[`Key${letter.toUpperCase()}`] = letter;
  for (let i = 0; i <= 9; i++) table[`Digit${i}`] = String(i);
  const punctuation: [string, string][] = [
    ["Backquote", "`"],
    ["Minus", "-"],
    ["Equal", "="],
    ["BracketLeft", "["],
    ["BracketRight", "]"],
    ["Backslash", "\\"],
    ["Semicolon", ";"],
    ["Quote", "'"],
    ["Comma", ","],
    ["Period", "."],
    ["Slash", "/"],
  ];
  for (const [code, name] of punctuation) table[code] = name;
  for (let i = 1; i <= 24; i++) table[`F${i}`] = `f${i}`;
  const named: [string, string][] = [
    ["Space", "space"],
    ["Tab", "tab"],
    ["Enter", "enter"],
    ["Backspace", "backspace"],
    ["Insert", "insert"],
    ["Delete", "delete"],
    ["Home", "home"],
    ["End", "end"],
    ["PageUp", "pageup"],
    ["PageDown", "pagedown"],
    ["ArrowUp", "up"],
    ["ArrowDown", "down"],
    ["ArrowLeft", "left"],
    ["ArrowRight", "right"],
    ["NumpadAdd", "numpadadd"],
    ["NumpadSubtract", "numpadsub"],
    ["NumpadMultiply", "numpadmul"],
    ["NumpadDivide", "numpaddiv"],
  ];
  for (const [code, name] of named) table[code] = name;
  for (let i = 0; i <= 9; i++) table[`Numpad${i}`] = `numpad${i}`;
  return table;
}

/** `event.code` → 键名。 */
export const KEY_BY_CODE: Record<string, string> = buildKeyTable();

export type RecordResult =
  | { ok: true; hotkey: string }
  | { ok: false; reason: "no-key" | "no-modifier" | "unknown-key"; detail?: string };

export type KeyState = Pick<KeyboardEvent, "code" | "ctrlKey" | "shiftKey" | "altKey" | "metaKey">;

/** 根据一次按键事件组热键字符串。修饰键顺序固定为 ctrl、shift、alt、cmd。 */
export function hotkeyFromEvent(e: KeyState): RecordResult {
  const key = KEY_BY_CODE[e.code];
  if (key === undefined) {
    return { ok: false, reason: "unknown-key", detail: e.code };
  }
  const mods: string[] = [];
  if (e.ctrlKey) mods.push("ctrl");
  if (e.shiftKey) mods.push("shift");
  if (e.altKey) mods.push("alt");
  if (e.metaKey) mods.push("cmd");
  if (mods.length === 0) {
    return { ok: false, reason: "no-modifier", detail: key };
  }
  return { ok: true, hotkey: `${mods.join("+")}+${key}` };
}

const MOD_ORDER = ["ctrl", "shift", "alt", "cmd"] as const;

/** 规整手写的热键文本：小写、去空白、修饰键按固定顺序排在前面。不是「若干修饰键 + 一个主键」时返回原文本。 */
export function normalizeHotkey(text: string): string {
  const tokens = text
    .split("+")
    .map((t) => t.trim().toLowerCase())
    .filter((t) => t.length > 0);
  if (tokens.length === 0) return "";
  const mods = new Set<string>();
  const mains: string[] = [];
  for (const token of tokens) {
    switch (token) {
      case "ctrl":
      case "control":
        mods.add("ctrl");
        break;
      case "shift":
        mods.add("shift");
        break;
      case "alt":
      case "option":
      case "opt":
        mods.add("alt");
        break;
      case "cmd":
      case "command":
      case "super":
      case "win":
      case "meta":
        mods.add("cmd");
        break;
      default:
        mains.push(token);
    }
  }
  if (mains.length !== 1 || mods.size === 0) return text.trim();
  return [...MOD_ORDER.filter((m) => mods.has(m)), mains[0]].join("+");
}

export interface RecorderOptions {
  /** 录到无效组合时显示提示的元素（可选）。 */
  hint?: HTMLElement | null;
  /** 录制成功后的回调。 */
  onChange?: (hotkey: string) => void;
}

interface Active {
  input: HTMLInputElement;
  options: RecorderOptions;
  placeholder: string;
}

let active: Active | null = null;
const stopListeners = new Set<() => void>();

/** 录制结束时通知（入口用它补上录制期间暂缓的渲染）。 */
export function onRecordingStop(fn: () => void): void {
  stopListeners.add(fn);
}

/** 正在录制时为 true：此时暂缓整页重绘，避免打断。 */
export function isRecording(): boolean {
  return active !== null;
}

function onCapture(e: KeyboardEvent): void {
  if (!active) return;
  e.preventDefault();
  e.stopPropagation();
  e.stopImmediatePropagation();
  if (e.key === "Escape") {
    stopRecording();
    return;
  }
  const result = hotkeyFromEvent(e);
  if (result.ok) {
    const { input, options } = active;
    input.value = result.hotkey;
    stopRecording();
    input.dispatchEvent(new Event("input", { bubbles: true }));
    options.onChange?.(result.hotkey);
    return;
  }
  if (result.reason === "no-key") return; // 只按了修饰键：继续等待
  const { hint } = active.options;
  if (hint) {
    hint.textContent =
      result.reason === "no-modifier"
        ? "需要至少一个修饰键（Ctrl / Shift / Alt / Cmd）"
        : `无法识别的键「${result.detail ?? ""}」`;
    hint.classList.add("visible");
  }
}

/** 开始录制：输入框高亮，捕获下一次组合键。 */
export function startRecording(input: HTMLInputElement, options: RecorderOptions = {}): void {
  stopRecording();
  input.classList.add("recording");
  active = { input, options, placeholder: input.placeholder };
  input.placeholder = "请按下组合键…（Esc 取消）";
  window.addEventListener("keydown", onCapture, { capture: true });
}

export function stopRecording(): void {
  if (!active) return;
  active.input.classList.remove("recording");
  active.input.placeholder = active.placeholder;
  active = null;
  window.removeEventListener("keydown", onCapture, { capture: true });
  for (const fn of stopListeners) fn();
}

/** 给输入框装上「点击即录制」。输入框只读，只能通过录制改值。 */
export function attachRecorder(input: HTMLInputElement, options: RecorderOptions = {}): void {
  input.readOnly = true;
  input.autocomplete = "off";
  input.spellcheck = false;
  input.addEventListener("click", () => startRecording(input, options));
  input.addEventListener("blur", () => {
    // 焦点移到别处（用户点了其他地方）时结束录制；程序移走焦点的情形由 setTimeout 排除
    window.setTimeout(() => {
      if (active?.input === input && document.activeElement !== input) stopRecording();
    }, 0);
  });
}
