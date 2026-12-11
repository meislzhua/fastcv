/** 文件内容区：当前文件的完整 JSON 源码编辑（格式化 / 重新载入 / 保存）。 */

import { errorMessage } from "../api";
import { h } from "../dom";
import { currentPath, type AppContext, type View } from "../context";
import type { StateSnapshot } from "../types";

interface Draft {
  path: string;
  name: string;
  text: string;
  dirty: boolean;
}

/** 解析错误的位置提示（不同 WebView 的报错格式不同，尽量取出行列）。 */
function syntaxMessage(text: string): string | null {
  try {
    JSON.parse(text);
    return null;
  } catch (e) {
    const message = errorMessage(e);
    const position = /position (\d+)/.exec(message);
    if (position) {
      const index = Number(position[1]);
      const before = text.slice(0, index);
      const line = before.split("\n").length;
      const col = index - before.lastIndexOf("\n");
      return `第 ${line} 行第 ${col} 列附近有语法错误`;
    }
    return `语法错误：${message}`;
  }
}

export function createFileContentView(root: HTMLElement, ctx: AppContext): View {
  let last: StateSnapshot | null = null;
  let draft: Draft | null = null;
  let loadToken = 0;

  const nameEl = h("span", { class: "muted" });
  const metaEl = h("span", { class: "muted small" });
  const hintEl = h("span", { class: "syntax-hint" });
  const noticeEl = h("div", { class: "notice hidden" });
  const errorEl = h("div", { class: "field-error" });
  const textarea = h("textarea", {
    class: "input code",
    spellcheck: false,
    wrap: "off",
    placeholder: "先到「文件」标签页添加或新建一个文件",
  }) as HTMLTextAreaElement;
  const formatBtn = h("button", { class: "btn small", onclick: () => format() }, "格式化") as HTMLButtonElement;
  const reloadBtn = h("button", { class: "btn small", onclick: () => void reload() }, "重新载入") as HTMLButtonElement;
  const saveBtn = h("button", { class: "btn small primary", onclick: () => void save() }, "保存到文件") as HTMLButtonElement;

  root.replaceChildren(
    h("h2", null, "文件内容 ", nameEl),
    h(
      "div",
      { class: "toolbar" },
      h("span", { class: "muted small" }, "整份 JSON 直接编辑；保存时校验，不合法不会落盘。"),
      h("span", { class: "grow" }),
      hintEl,
      formatBtn,
      reloadBtn,
      saveBtn,
    ),
    noticeEl,
    textarea,
    metaEl,
    errorEl,
  );

  const syncHint = () => {
    const problem = draft ? syntaxMessage(draft.text) : null;
    hintEl.textContent = draft ? (problem ?? "✓ JSON 合法") : "";
    hintEl.classList.toggle("bad", problem !== null);
  };

  const updateButtons = () => {
    const disabled = !draft;
    formatBtn.disabled = disabled;
    saveBtn.disabled = disabled;
    reloadBtn.disabled = !last || !currentPath(last);
    if (draft) metaEl.textContent = `· ${draft.name}${draft.dirty ? "（有未保存的修改）" : ""}`;
    ctx.markDirty("content", Boolean(draft?.dirty));
  };

  const load = async (path: string) => {
    const token = ++loadToken;
    const fc = await ctx.getFileContent(path);
    if (token !== loadToken) return;
    if (fc) {
      draft = { path, name: fc.name, text: fc.content, dirty: false };
      textarea.value = fc.content;
      textarea.disabled = false;
      errorEl.textContent = "";
      errorEl.classList.remove("visible");
      syncHint();
    }
    updateButtons();
  };

  textarea.addEventListener("input", () => {
    if (!draft) return;
    draft.text = textarea.value;
    draft.dirty = true;
    errorEl.classList.remove("visible");
    syncHint();
    updateButtons();
  });
  textarea.addEventListener("keydown", (e: KeyboardEvent) => {
    // Ctrl/Cmd+S 保存；Tab 插入 2 个空格（不要把焦点移走）
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") {
      e.preventDefault();
      void save();
    } else if (e.key === "Tab") {
      e.preventDefault();
      const start = textarea.selectionStart;
      const end = textarea.selectionEnd;
      textarea.setRangeText("  ", start, end, "end");
      textarea.dispatchEvent(new Event("input", { bubbles: true }));
    }
  });

  async function save() {
    if (!draft) return;
    const target = draft.name;
    const error = await ctx.saveContent(draft.path, draft.text);
    if (error) {
      errorEl.textContent = error;
      errorEl.classList.add("visible");
      return;
    }
    draft.dirty = false;
    errorEl.classList.remove("visible");
    updateButtons();
    ctx.toast(`已保存「${target}」`);
  }

  async function reload() {
    if (!last) return;
    const path = currentPath(last);
    if (!path) return;
    if (draft?.dirty && !(await ctx.confirm("放弃未保存的修改，重新从磁盘载入？", "重新载入"))) return;
    draft = null;
    await load(path);
  }

  function format() {
    if (!draft) return;
    try {
      const value: unknown = JSON.parse(draft.text);
      draft.text = `${JSON.stringify(value, null, 2)}\n`;
      draft.dirty = true;
      textarea.value = draft.text;
      syncHint();
      updateButtons();
    } catch {
      ctx.toast("内容不是合法 JSON，无法格式化", "warn");
    }
  }

  const render = (s: StateSnapshot) => {
    last = s;
    const entry = s.files[s.file_index];
    const path = currentPath(s);
    nameEl.textContent = entry ? `· ${entry.name}` : "· 未加载文件";
    if (draft && draft.path === path) {
      noticeEl.classList.add("hidden");
      updateButtons();
      return;
    }
    if (draft && draft.dirty && path) {
      // 热键把当前文件切走了：保留正在编辑的内容，保存仍写入原来的文件
      noticeEl.textContent = `当前文件已切换；下面编辑的是「${draft.name}」，保存仍写入原来的文件。`;
      noticeEl.classList.remove("hidden");
      updateButtons();
      return;
    }
    if (!path) {
      loadToken++;
      draft = null;
      textarea.value = "";
      textarea.disabled = true;
      noticeEl.classList.add("hidden");
      updateButtons();
      syncHint();
      return;
    }
    noticeEl.classList.add("hidden");
    void load(path);
  };

  return {
    render,
    onReloaded: () => {
      if (draft?.dirty) {
        noticeEl.textContent = `文件已在别处修改；你对「${draft.name}」的未保存修改已保留。点「重新载入」读取磁盘上的最新内容。`;
        noticeEl.classList.remove("hidden");
        return;
      }
      if (last && currentPath(last)) void load(currentPath(last));
    },
  };
}
