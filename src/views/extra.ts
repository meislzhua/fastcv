/** 公共信息编辑区：当前文件的公共信息表（编号 / 内容 / 粘贴热键 / 粘贴后切换 / 删除）。 */

import { h } from "../dom";
import { currentPath, type AppContext, type View } from "../context";
import { attachRecorder } from "../hotkey-record";
import type { ExtraInput, InfoView, StateSnapshot } from "../types";

interface Row {
  key: string;
  text: string;
  hotkey: string;
  auto_advance: boolean;
}

interface Draft {
  path: string;
  name: string;
  /** 建立草稿时的公共信息签名；未修改且签名变化时整体重建 */
  sig: string;
  rows: Row[];
  dirty: boolean;
}

interface RowRefs {
  valueEl: HTMLElement;
  errorEl: HTMLElement;
}

const infoSig = (s: StateSnapshot): string =>
  JSON.stringify([currentPath(s), s.infos.map((i) => [i.key, i.text, i.hotkey, i.auto_advance])]);

export function createExtraView(root: HTMLElement, ctx: AppContext): View {
  let last: StateSnapshot | null = null;
  let draft: Draft | null = null;
  let refs: RowRefs[] = [];

  const countEl = h("span", { class: "muted" });
  const noticeEl = h("div", { class: "notice hidden" });
  const errorEl = h("div", { class: "field-error extra-error" });
  const rowsEl = h("tbody") as HTMLTableSectionElement;
  const addBtn = h("button", { class: "btn", onclick: () => void addRow() }, "添加一条") as HTMLButtonElement;
  const revertBtn = h("button", { class: "btn", onclick: () => revert() }, "还原") as HTMLButtonElement;
  const saveBtn = h("button", { class: "btn primary", onclick: () => void save() }, "保存到文件") as HTMLButtonElement;

  root.replaceChildren(
    h("h2", null, "公共信息 ", countEl),
    h(
      "p",
      { class: "help-text" },
      "每条公共信息是一项可以粘贴的内容；热键每个文件各自一套，只有当前文件的热键会生效。内容里可以用 ",
      h("code", null, "${item.a}"),
      " 引用当前条目。",
    ),
    noticeEl,
    h(
      "table",
      { class: "table extra-table" },
      h("thead", null, h("tr", null, h("th", null, "编号"), h("th", null, "内容"), h("th", null, "粘贴热键"), h("th", null, "粘贴后切换"), h("th", null))),
      rowsEl,
    ),
    h("div", { class: "row" }, addBtn, revertBtn, saveBtn),
    errorEl,
  );

  const markDirty = () => {
    if (draft) draft.dirty = true;
    revertBtn.disabled = false;
    saveBtn.disabled = false;
    ctx.markDirty("extra", true);
  };

  const clearError = () => {
    errorEl.textContent = "";
    errorEl.classList.remove("visible");
  };

  const buildRow = (row: Row, index: number): RowRefs => {
    const valueEl = h("div", { class: "value-line" });
    const errorLine = h("div", { class: "field-error" });
    const textInput = h("input", {
      class: "input",
      placeholder: "要粘贴的内容，例如 ${item.a}",
      spellcheck: false,
      value: row.text,
      oninput: (e: Event) => {
        row.text = (e.target as HTMLInputElement).value;
        markDirty();
        updateValueLine(index, valueEl, errorLine);
      },
    }) as HTMLInputElement;
    const hotkeyInput = h("input", {
      class: "input hotkey-input",
      value: row.hotkey,
      spellcheck: false,
      oninput: (e: Event) => {
        row.hotkey = (e.target as HTMLInputElement).value;
        markDirty();
        errorLine.classList.remove("visible");
      },
    }) as HTMLInputElement;
    attachRecorder(hotkeyInput, { hint: errorLine, onChange: () => updateValueLine(index, valueEl, errorLine) });
    const clearBtn = h("button", { class: "btn tiny", title: "清除热键（未设置）", onclick: () => {
      row.hotkey = "";
      hotkeyInput.value = "";
      markDirty();
      updateValueLine(index, valueEl, errorLine);
    } }, "✕") as HTMLButtonElement;

    rowsEl.appendChild(
      h(
        "tr",
        null,
        h("td", { class: "key" }, row.key || h("span", { class: "muted", title: "保存时自动分配编号" }, "新")),
        h("td", null, textInput, valueEl),
        h("td", null, h("div", { class: "hotkey-wrap" }, hotkeyInput, clearBtn), errorLine),
        h("td", null, h("input", { type: "checkbox", checked: row.auto_advance, onchange: (e: Event) => {
          row.auto_advance = (e.target as HTMLInputElement).checked;
          markDirty();
        } })),
        h("td", null, h("button", { class: "btn tiny danger", onclick: () => {
          draft?.rows.splice(index, 1);
          markDirty();
          renderRows();
        } }, "删除")),
      ),
    );
    return { valueEl, errorEl: errorLine };
  };

  /** 「粘贴结果」：未修改的行直接用后端算好的；改过内容的行等保存后再显示。 */
  const updateValueLine = (index: number, valueEl: HTMLElement, errorLine: HTMLElement) => {
    const s = last;
    const row = draft?.rows[index];
    if (!s || !row) return;
    const info: InfoView | undefined = s.infos[index];
    const unchanged = info !== undefined && info.key === row.key && info.text === row.text;
    if (unchanged) {
      valueEl.textContent = info.value === row.text ? "" : `粘贴结果：${info.value}`;
      valueEl.classList.toggle("hidden", info.value === row.text);
      const error = info.hotkey === row.hotkey ? s.hotkey_errors[`info:${info.key}`] : undefined;
      errorLine.textContent = error ? `未登记：${error}` : "";
      errorLine.classList.toggle("visible", Boolean(error));
    } else {
      valueEl.textContent = "保存后显示粘贴结果";
      valueEl.classList.remove("hidden");
    }
  };

  /** 草稿保留不动，只刷新每行的「粘贴结果」与登记错误。 */
  const updateDynamic = () => {
    if (!draft) return;
    refs.forEach((r, i) => updateValueLine(i, r.valueEl, r.errorEl));
  };

  const renderRows = () => {
    rowsEl.replaceChildren();
    refs = draft ? draft.rows.map(buildRow) : [];
    if (draft && draft.rows.length === 0) {
      rowsEl.appendChild(h("tr", null, h("td", { colspan: 5, class: "empty" }, "还没有公共信息，点「添加一条」")));
    }
    addBtn.disabled = !draft || !draft.path;
    revertBtn.disabled = !draft || !draft.dirty;
    saveBtn.disabled = !draft || !draft.dirty;
    ctx.markDirty("extra", Boolean(draft?.dirty));
    if (draft && !draft.dirty) clearError();
  };

  async function save() {
    if (!draft) return;
    const entries: ExtraInput[] = draft.rows.map((r) => ({
      key: r.key || null,
      text: r.text,
      hotkey: r.hotkey || null,
      auto_advance: r.auto_advance,
    }));
    const target = draft.name;
    const path = draft.path;
    const error = await ctx.saveExtra(path, entries);
    if (error) {
      errorEl.textContent = error;
      errorEl.classList.add("visible");
      return;
    }
    draft = null;
    if (last) render(last);
    ctx.toast(`已保存到「${target}」`);
  }

  function addRow() {
    if (!draft || !last) return;
    draft.rows.push({ key: "", text: "", hotkey: last.next_info.hotkey, auto_advance: false });
    markDirty();
    renderRows();
    updateDynamic();
    const input = rowsEl.querySelector<HTMLInputElement>("tr:last-child input.input:not(.hotkey-input)");
    input?.focus();
  }

  function revert() {
    draft = null;
    if (last) render(last);
  }

  const render = (s: StateSnapshot) => {
    last = s;
    const entry = s.files[s.file_index];
    const path = currentPath(s);
    const sig = infoSig(s);
    countEl.textContent = entry ? `· ${entry.name} · ${s.infos.length} 条` : "· 未加载文件";
    if (!draft || (!draft.dirty && sig !== draft.sig)) {
      draft = { path, name: entry?.name ?? "", sig, rows: s.infos.map((i) => ({ key: i.key, text: i.text, hotkey: i.hotkey, auto_advance: i.auto_advance })), dirty: false };
      renderRows();
      updateDynamic();
    } else {
      updateDynamic();
    }
    // 热键把当前文件切走了：保留正在编辑的内容，保存仍写入原来的文件
    const switched = draft.path !== path;
    noticeEl.textContent = switched ? `当前文件已切换；下面的修改保存时仍写入原来的文件「${draft.name}」。` : "";
    noticeEl.classList.toggle("hidden", !switched);
    if (draft.dirty) {
      revertBtn.disabled = false;
      saveBtn.disabled = false;
    }
  };

  return {
    render,
    onReloaded: () => {
      if (draft?.dirty) {
        noticeEl.textContent = `文件已在别处修改；你对「${draft.name}」的未保存修改已保留，点「还原」可放弃。`;
        noticeEl.classList.remove("hidden");
        return;
      }
      draft = null;
      if (last) render(last);
    },
  };
}
