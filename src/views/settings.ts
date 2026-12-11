/**
 * 设置页：导航热键（可录制 / 恢复默认）、粘贴选项、系统通知、开机自启。
 *
 * **没有保存按钮，每一项修改后立即保存并生效**（doc/04 §1.3）：
 * - 复选框：`change` 即保存；
 * - 数字输入：`change`（失焦 / 回车 / 上下箭头）时保存，`input` 期间只标黄，不把输入过程中的中间值写进去；
 * - 导航热键：录到合法组合键即保存；「默认」/「全部恢复默认」直接写入。
 * 保存成功右上角短暂显示「已保存」；被拒时原因显示在页面顶部，对应项恢复原值。
 */

import { h } from "../dom";
import { type AppContext, type View } from "../context";
import { attachRecorder } from "../hotkey-record";
import type { ConfigPatch, StateSnapshot } from "../types";

/** 延时输入的上限（毫秒）：避免多敲几个零把粘贴卡住一分钟。 */
const DELAY_MAX_MS = 60_000;

type NumberKey = "paste_delay_ms" | "restore_delay_ms";

export function createSettingsView(root: HTMLElement, ctx: AppContext): View {
  let last: StateSnapshot | null = null;
  /** 正在聚焦的数字输入框：快照到达时不改写（用户可能正在输入） */
  const editing = new Set<string>();
  /** 已录到、正在保存的导航热键：保存返回前快照里还是旧值，先用新值显示 */
  const pending = new Map<string, string>();
  const hotkeyInputs: Record<string, HTMLInputElement> = {};
  const hotkeyHints: Record<string, HTMLElement> = {};
  let flashTimer: number | null = null;

  const savedEl = h("span", { class: "saved-flash" }, "✓ 已保存");
  const errorEl = h("div", { class: "error-box hidden" });
  const notifyBackendEl = h("span", { class: "muted small" });
  const hotkeyBody = h("tbody") as HTMLTableSectionElement;
  const restoreAllBtn = h("button", { class: "btn small", onclick: () => void restoreAllDefaults() }, "全部恢复默认");
  const restoreClip = h("input", { type: "checkbox" }) as HTMLInputElement;
  const notifyEnabled = h("input", { type: "checkbox" }) as HTMLInputElement;
  const autostart = h("input", { type: "checkbox" }) as HTMLInputElement;
  const pasteDelay = h("input", { type: "number", min: "0", step: "10", class: "input num" }) as HTMLInputElement;
  const restoreDelay = h("input", { type: "number", min: "0", step: "50", class: "input num" }) as HTMLInputElement;
  const testNotifyBtn = h("button", { class: "btn small", onclick: () => void testNotify() }, "测试通知");

  /** 复选框一行：`[✓] 标题`，右侧可带按钮，说明另起一行。 */
  const checkRow = (title: string, box: HTMLInputElement, desc: string, trailing: Node[] = []) =>
    h(
      "div",
      { class: "setting-row" },
      h("label", { class: "setting-check" }, box, h("span", { class: "setting-title" }, title)),
      trailing.length ? h("div", { class: "setting-control" }, ...trailing) : null,
      h("div", { class: "setting-desc" }, desc),
    );

  /** 数字输入一行：标题 + 说明在左，输入框在右。 */
  const numberRow = (title: string, input: HTMLInputElement, desc: string) =>
    h(
      "div",
      { class: "setting-row" },
      h(
        "div",
        { class: "setting-main" },
        h("div", { class: "setting-title" }, title),
        h("div", { class: "setting-desc" }, desc),
      ),
      h("div", { class: "setting-control" }, input, h("span", { class: "unit" }, "ms")),
    );

  root.replaceChildren(
    h(
      "div",
      { class: "settings-head" },
      h("h2", null, "设置"),
      savedEl,
    ),
    h("p", { class: "help-text" }, "每一项修改后立即保存并生效，不需要再点保存。"),
    errorEl,
    h(
      "div",
      { class: "setting-group" },
      h("div", { class: "group-head" }, h("h3", null, "导航热键"), restoreAllBtn),
      h("p", { class: "group-desc" }, "所有文件共用；点击输入框后按下组合键即录制，录到就生效。"),
      h(
        "table",
        { class: "table settings-table" },
        h("thead", null, h("tr", null, h("th", null, "动作"), h("th", null, "热键"), h("th", null))),
        hotkeyBody,
      ),
    ),
    h(
      "div",
      { class: "setting-group" },
      h("div", { class: "group-head" }, h("h3", null, "粘贴")),
      checkRow(
        "粘贴后恢复剪贴板",
        restoreClip,
        "粘贴完成后把剪贴板恢复为粘贴前的内容。只在剪贴板仍然是我们写入的内容时才恢复，不会覆盖你新复制的东西。",
      ),
      numberRow(
        "写入后延时",
        pasteDelay,
        "剪贴板写入后、按下 ⌘V 前的等待时间，是粘贴延迟的主要来源（写入本身不到 1 ms）。普通应用 0–20；粘贴到远程桌面 / 虚拟机里出旧内容时调大。",
      ),
      numberRow(
        "恢复前延时",
        restoreDelay,
        "注入粘贴键后、再次改动剪贴板（恢复，或连按时写下一条）前的等待时间，实际不小于 150；也决定连按两次时两条粘贴之间的间隔。",
      ),
    ),
    h(
      "div",
      { class: "setting-group" },
      h("div", { class: "group-head" }, h("h3", null, "系统通知")),
      checkRow("用热键切换文件 / 条目后弹通知", notifyEnabled, "位置确实变化时才弹。", [
        testNotifyBtn,
        notifyBackendEl,
      ]),
    ),
    h(
      "div",
      { class: "setting-group" },
      h("div", { class: "group-head" }, h("h3", null, "启动")),
      checkRow("登录时自动启动 fastcv", autostart, "立即生效。"),
    ),
  );

  // ---- 反馈 ----

  const showError = (message: string) => {
    errorEl.textContent = message;
    errorEl.classList.remove("hidden");
  };

  const clearError = () => {
    errorEl.textContent = "";
    errorEl.classList.add("hidden");
  };

  const flashSaved = () => {
    savedEl.classList.add("show");
    if (flashTimer !== null) window.clearTimeout(flashTimer);
    flashTimer = window.setTimeout(() => savedEl.classList.remove("show"), 1500);
  };

  // ---- 保存 ----

  /** 发出一个只含改动字段的 patch。失败时就地显示原因并执行 `onReject`（恢复该项）。 */
  async function saveField(patch: ConfigPatch, onReject?: () => void): Promise<boolean> {
    const error = await ctx.setConfig(patch);
    if (error) {
      showError(error);
      onReject?.();
      return false;
    }
    clearError();
    flashSaved();
    return true;
  }

  const bindCheck = (patch: (value: boolean) => ConfigPatch, box: HTMLInputElement) => {
    box.addEventListener("change", () => {
      const value = box.checked;
      void saveField(patch(value), () => {
        box.checked = !value;
      });
    });
  };
  bindCheck((value) => ({ restore_clipboard: value }), restoreClip);
  bindCheck((value) => ({ notify_enabled: value }), notifyEnabled);

  autostart.addEventListener("change", () => {
    void (async () => {
      const enabled = autostart.checked;
      const error = await ctx.setAutostart(enabled);
      if (error) {
        autostart.checked = !enabled;
        return;
      }
      clearError();
      flashSaved();
    })();
  });

  /** 非负整数才算合法；`type=number` 的输入框在内容非法时 `value` 为空串。 */
  const readNumber = (input: HTMLInputElement): number | null => {
    const text = input.value.trim();
    if (!/^\d+$/.test(text)) return null;
    const value = Number(text);
    return Number.isSafeInteger(value) ? value : null;
  };

  const resetNumber = (key: NumberKey, input: HTMLInputElement) => {
    input.value = savedValue(key);
    input.classList.remove("dirty");
  };

  async function saveNumber(key: NumberKey, input: HTMLInputElement) {
    const value = readNumber(input);
    if (value === null || value > DELAY_MAX_MS) {
      ctx.toast(`延时必须是不大于 ${DELAY_MAX_MS} 的非负整数（毫秒）`, "warn");
      resetNumber(key, input);
      return;
    }
    if (String(value) === savedValue(key)) {
      resetNumber(key, input);
      return;
    }
    const patch: ConfigPatch = key === "paste_delay_ms" ? { paste_delay_ms: value } : { restore_delay_ms: value };
    await saveField(patch, undefined);
    resetNumber(key, input);
  }

  const bindNumber = (key: NumberKey, input: HTMLInputElement) => {
    const paint = () => input.classList.toggle("dirty", input.value.trim() !== savedValue(key));
    input.addEventListener("focus", () => editing.add(key));
    input.addEventListener("blur", () => {
      editing.delete(key);
      paint();
    });
    input.addEventListener("input", paint);
    input.addEventListener("change", () => void saveNumber(key, input));
  };
  bindNumber("paste_delay_ms", pasteDelay);
  bindNumber("restore_delay_ms", restoreDelay);

  // ---- 导航热键 ----

  const buildHotkeyRows = (s: StateSnapshot) => {
    hotkeyBody.replaceChildren();
    for (const action of s.action_order) {
      const hint = h("div", { class: "field-error" });
      const input = h("input", { class: "input hotkey-input", spellcheck: false }) as HTMLInputElement;
      attachRecorder(input, { hint, onChange: (hotkey) => void saveHotkeys({ [action]: hotkey }) });
      const defaultBtn = h(
        "button",
        {
          class: "btn tiny",
          title: "填回默认热键并立即生效",
          onclick: () => void saveHotkeys({ [action]: s.hotkey_defaults[action] ?? "" }, "已恢复默认热键"),
        },
        "默认",
      );
      hotkeyInputs[action] = input;
      hotkeyHints[action] = hint;
      hotkeyBody.appendChild(
        h("tr", null, h("td", null, s.action_labels[action] ?? action), h("td", null, input, hint), h("td", null, defaultBtn)),
      );
    }
  };

  /** 保存若干导航热键（与当前生效值相同的略过）。 */
  async function saveHotkeys(values: Record<string, string>, doneMessage?: string): Promise<void> {
    if (!last) return;
    const changed = Object.entries(values).filter(([action, value]) => last?.hotkeys[action] !== value);
    if (changed.length === 0) return;
    const patch: Record<string, string> = {};
    for (const [action, value] of changed) {
      patch[action] = value;
      pending.set(action, value);
    }
    const ok = await saveField({ hotkeys: patch }, undefined);
    for (const [action] of changed) pending.delete(action);
    if (last) sync(last);
    if (ok && doneMessage) ctx.toast(doneMessage);
  }

  function restoreAllDefaults() {
    if (!last) return;
    const values: Record<string, string> = {};
    for (const action of last.action_order) values[action] = last.hotkey_defaults[action] ?? "";
    void saveHotkeys(values, "已恢复全部默认热键");
  }

  // ---- 同步 ----

  const savedValue = (key: string): string => {
    const s = last;
    if (!s) return "";
    switch (key) {
      case "restore_clipboard":
        return String(s.settings.restore_clipboard);
      case "paste_delay_ms":
        return String(s.settings.paste_delay_ms);
      case "restore_delay_ms":
        return String(s.settings.restore_delay_ms);
      case "notify_enabled":
        return String(s.settings.notify_enabled);
      default:
        return s.hotkeys[key] ?? "";
    }
  };

  /** 把快照里的已保存值同步到输入框（正在聚焦 / 正在保存的字段除外）。 */
  const sync = (s: StateSnapshot) => {
    for (const action of s.action_order) {
      const input = hotkeyInputs[action];
      if (!input) continue;
      input.value = pending.get(action) ?? s.hotkeys[action] ?? "";
      const hint = hotkeyHints[action];
      if (hint) {
        const error = s.hotkey_errors[action];
        hint.textContent = error ?? (input.value.trim() && !s.registered_hotkeys[action] && s.hotkeys_enabled ? "未能登记" : "");
        hint.classList.toggle("visible", Boolean(hint.textContent));
      }
    }
    const simple: [string, HTMLInputElement][] = [
      ["restore_clipboard", restoreClip],
      ["paste_delay_ms", pasteDelay],
      ["restore_delay_ms", restoreDelay],
      ["notify_enabled", notifyEnabled],
    ];
    for (const [key, input] of simple) {
      if (editing.has(key)) continue;
      if (input.type === "checkbox") input.checked = savedValue(key) === "true";
      else resetNumber(key as NumberKey, input);
    }
    autostart.checked = s.autostart;
    notifyBackendEl.textContent = `当前方式：${s.notify_backend}`;
  };

  async function testNotify() {
    const backend = await ctx.testNotify();
    if (backend) {
      ctx.toast(`已发送测试通知（${backend}）。没有出现的话，请检查系统设置里是否允许 fastcv 发通知、是否开了勿扰。`);
    }
  }

  const render = (s: StateSnapshot) => {
    if (!last || last.action_order.join() !== s.action_order.join()) buildHotkeyRows(s);
    last = s;
    sync(s);
  };

  return { render, onReloaded: () => {} };
}
