/** 极简 DOM 工具：元素构建、toast、确认框。无框架、无依赖。 */

export type Child = Node | string | number | null | undefined | false | Child[];
type Attrs = Record<string, unknown>;

const BOOLEAN_PROPS = new Set(["disabled", "checked", "readonly", "hidden", "required"]);

function append(el: HTMLElement, children: Child[]) {
  for (const child of children) {
    if (child === null || child === undefined || child === false) continue;
    if (Array.isArray(child)) append(el, child as Child[]);
    else if (child instanceof Node) el.appendChild(child);
    else el.appendChild(document.createTextNode(String(child)));
  }
}

/**
 * `h("button", { class: "btn", onclick: fn, disabled: true }, "文本")`
 * - `on*` 开头的函数绑定事件；`class`、`dataset` 特殊处理；其余同名 DOM 属性直接赋值，否则设为 HTML 特性。
 */
export function h(tag: string, attrs?: Attrs | null, ...children: Child[]): HTMLElement {
  const el = document.createElement(tag);
  if (attrs) {
    for (const [key, value] of Object.entries(attrs)) {
      if (value === null || value === undefined) continue;
      if (value === false && !BOOLEAN_PROPS.has(key) && key !== "class") continue;
      // `style` 是只读访问器属性，不能直接赋值
      if (key === "class") el.className = String(value);
      else if (key === "style" && typeof value === "string") el.setAttribute("style", value);
      else if (key === "dataset" && typeof value === "object")
        Object.assign(el.dataset, value as Record<string, string>);
      else if (key.startsWith("on") && typeof value === "function")
        el.addEventListener(key.slice(2).toLowerCase(), value as EventListener);
      else if (key in el && typeof value !== "object")
        (el as unknown as Record<string, unknown>)[key] = value;
      else el.setAttribute(key, String(value));
    }
  }
  append(el, children);
  return el;
}

export function clear(el: Element): void {
  el.replaceChildren();
}

export type ToastKind = "info" | "warn" | "error";

/** 右下角轻提示，4 秒后自动消失。 */
export function toast(message: string, kind: ToastKind = "info"): void {
  const container = document.getElementById("toasts");
  if (!container) return;
  const el = h("div", { class: `toast ${kind}` }, message);
  container.appendChild(el);
  requestAnimationFrame(() => el.classList.add("show"));
  window.setTimeout(() => {
    el.classList.remove("show");
    window.setTimeout(() => el.remove(), 300);
  }, 4000);
}

/** 页内确认框（Tauri WebView 里不依赖原生 `window.confirm`）。 */
export function confirmDialog(message: string, okText = "确定"): Promise<boolean> {
  return new Promise((resolve) => {
    const root = document.getElementById("modal-root");
    if (!root) {
      resolve(window.confirm(message));
      return;
    }
    let done = false;
    const finish = (result: boolean) => {
      if (done) return;
      done = true;
      overlay.remove();
      document.removeEventListener("keydown", onKey, true);
      resolve(result);
    };
    const overlay = h(
      "div",
      { class: "modal-overlay", onclick: (e: Event) => {
          if (e.target === overlay) finish(false);
        } },
      h(
        "div",
        { class: "modal", role: "dialog", "aria-modal": "true" },
        h("div", { class: "modal-message" }, message),
        h(
          "div",
          { class: "modal-actions" },
          h("button", { class: "btn", onclick: () => finish(false) }, "取消"),
          h("button", { class: "btn danger", onclick: () => finish(true) }, okText),
        ),
      ),
    );
    const onKey = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopPropagation();
      if (e.key === "Escape") finish(false);
      if (e.key === "Enter") finish(true);
    };
    root.appendChild(overlay);
    document.addEventListener("keydown", onKey, true);
    overlay.querySelector<HTMLButtonElement>("button.danger")?.focus();
  });
}

/** 「刚刚 / n 秒前 / n 分钟前」。 */
export function fmtTimeAgo(unixSeconds: number, now = Date.now() / 1000): string {
  const diff = Math.max(0, Math.round(now - unixSeconds));
  if (diff < 5) return "刚刚";
  if (diff < 60) return `${diff} 秒前`;
  const minutes = Math.floor(diff / 60);
  if (minutes < 60) return `${minutes} 分钟前`;
  return new Date(unixSeconds * 1000).toLocaleTimeString();
}

/** 热键的友好展示：`ctrl+shift+alt+z` → `Ctrl + Shift + Alt + Z`。 */
export function formatHotkey(hotkey: string): string {
  if (!hotkey) return "未设置";
  return hotkey
    .split("+")
    .map((part) => (part.length === 1 ? part.toUpperCase() : part[0].toUpperCase() + part.slice(1)))
    .join(" + ");
}

export function basename(path: string): string {
  const parts = path.split(/[\\/]/);
  return parts[parts.length - 1] || path;
}
