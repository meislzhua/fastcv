/**
 * 条目页：当前文件的条目列表（可筛选；热键切换后自动滚到当前行）+ a / b 编辑框（新增 / 替换 / 删除）。
 */

import { h } from "../dom";
import { currentBroken, currentPath, type AppContext, type View } from "../context";
import type { ItemView, StateSnapshot } from "../types";

function clip(text: string, max = 60): string {
  const line = text.replace(/\s+/g, " ").trim();
  return line.length > max ? `${line.slice(0, max)}…` : line;
}

export function createItemsView(root: HTMLElement, ctx: AppContext): View {
  let last: StateSnapshot | null = null;
  let lastPath = "";
  let listKey = "";
  let selected: number | null = null;
  let filter = "";
  /** 上次已滚动到可见范围的当前条目下标 */
  let seenIndex = -1;

  const countEl = h("span", { class: "muted small" });
  const filterInput = h("input", {
    class: "input filter-input",
    placeholder: "筛选条目（按 a / b 包含的文字）…",
    spellcheck: false,
    autocomplete: "off",
  }) as HTMLInputElement;
  const clearFilterBtn = h("button", {
    class: "btn tiny hidden",
    title: "清除筛选",
    onclick: () => setFilter(""),
  }, "✕");
  const listEl = h("ul", { class: "item-list" });
  const inputA = h("input", { class: "input", placeholder: "a，例如运单号", spellcheck: false, autocomplete: "off" }) as HTMLInputElement;
  const inputB = h("input", { class: "input", placeholder: "b，例如备注", spellcheck: false, autocomplete: "off" }) as HTMLInputElement;
  const saveBtn = h("button", { class: "btn primary", onclick: () => void save() }, "保存条目") as HTMLButtonElement;
  const deleteBtn = h("button", { class: "btn danger", onclick: () => void remove() }, "删除选中") as HTMLButtonElement;
  const addBtn = h("button", { class: "btn", onclick: () => void add() }, "新增条目") as HTMLButtonElement;
  const editingEl = h("div", { class: "muted small" });

  root.replaceChildren(
    h("div", { class: "page-head" }, h("h2", null, "条目 ", countEl)),
    h(
      "p",
      { class: "help-text" },
      "条目是数据，不直接粘贴；它的字段供公共信息引用，例如 ",
      h("code", null, "${item.a}"),
      "。",
    ),
    h(
      "div",
      { class: "split" },
      h(
        "div",
        { class: "list-pane" },
        h("div", { class: "list-toolbar" }, filterInput, clearFilterBtn),
        listEl,
      ),
      h(
        "div",
        { class: "editor-pane" },
        editingEl,
        h("label", { class: "field" }, h("span", null, "a"), inputA),
        h("label", { class: "field" }, h("span", null, "b"), inputB),
        h("div", { class: "row wrap" }, saveBtn, addBtn, deleteBtn),
      ),
    ),
  );

  /** 编辑框里的 a / b 与所选条目不一致 = 有未保存修改（标签上显示圆点）。 */
  const reportDirty = () => {
    const item = last && selected !== null ? last.items[selected] : undefined;
    ctx.markDirty("items", item !== undefined && (inputA.value !== item.a || inputB.value !== item.b));
  };
  inputA.addEventListener("input", reportDirty);
  inputB.addEventListener("input", reportDirty);

  const syncEditor = () => {
    const s = last;
    const path = s ? currentPath(s) : "";
    const disabled = !s || !path || currentBroken(s);
    inputA.disabled = disabled;
    inputB.disabled = disabled;
    addBtn.disabled = disabled;
    deleteBtn.disabled = disabled || selected === null;
    saveBtn.disabled = disabled || selected === null;
    saveBtn.textContent = selected === null ? "保存条目（先点选一条）" : "保存条目";
    editingEl.textContent =
      selected === null
        ? "点左边的条目可以载入编辑；「新增条目」会追加到末尾。"
        : `正在编辑第 ${selected + 1} 条，改完点「保存条目」`;
  };

  const matches = (item: ItemView): boolean =>
    !filter || item.a.toLowerCase().includes(filter) || item.b.toLowerCase().includes(filter);

  const renderList = (s: StateSnapshot | null, scrollToCurrent: boolean) => {
    listEl.replaceChildren();
    if (!s) return;
    const visible = s.items.map((item, i) => (matches(item) ? i : -1)).filter((i) => i >= 0);
    if (s.items.length === 0) {
      listEl.appendChild(h("li", { class: "empty" }, "当前文件没有条目"));
    } else if (visible.length === 0) {
      listEl.appendChild(h("li", { class: "empty" }, "没有符合条件的条目"));
    }
    let currentRow: HTMLElement | null = null;
    for (const i of visible) {
      const item = s.items[i];
      const row = h(
        "li",
        {
          class: ["item-row", i === s.item_index ? "current" : "", i === selected ? "selected" : ""]
            .filter(Boolean)
            .join(" "),
          onclick: () => {
            selected = i;
            inputA.value = item.a;
            inputB.value = item.b;
            renderList(last, false);
            syncEditor();
            reportDirty();
          },
        },
        h("span", { class: "item-index" }, String(i + 1)),
        h("span", { class: "item-a", title: item.a }, clip(item.a) || h("span", { class: "muted" }, "（空）")),
        h("span", { class: "item-b", title: item.b }, clip(item.b, 30)),
      );
      if (i === s.item_index) currentRow = row;
      listEl.appendChild(row);
    }
    clearFilterBtn.classList.toggle("hidden", filter === "");
    // 热键切换后让当前行留在可见范围（jsdom 没有 scrollIntoView）
    if (scrollToCurrent && currentRow) currentRow.scrollIntoView?.({ block: "nearest" });
  };

  const setFilter = (value: string) => {
    filter = value.trim().toLowerCase();
    filterInput.value = value;
    listKey = "";
    renderList(last, false);
    if (value) filterInput.focus();
  };
  filterInput.addEventListener("input", () => setFilter(filterInput.value));

  const readEditor = (): { a: string; b: string } | null => {
    const s = last;
    if (!s) return null;
    if (!currentPath(s)) {
      ctx.toast("先添加一个信息文件", "warn");
      return null;
    }
    return { a: inputA.value, b: inputB.value };
  };

  async function save() {
    if (selected === null) {
      ctx.toast("先在列表里点选要修改的条目", "warn");
      return;
    }
    const values = readEditor();
    if (!values) return;
    await ctx.saveItem(currentPath(last!), selected, values.a, values.b);
  }

  async function add() {
    const values = readEditor();
    if (!values) return;
    const path = currentPath(last!);
    const error = await ctx.saveItem(path, null, values.a, values.b);
    if (error) return;
    // 新增后回到「新条目」状态：表单清空、不选中任何行，避免再点「保存条目」把刚加的那条覆盖成空
    selected = null;
    inputA.value = "";
    inputB.value = "";
    listKey = "";
    renderList(last, true);
    syncEditor();
    reportDirty();
    inputA.focus();
  }

  async function remove() {
    if (selected === null) return;
    const s = last!;
    const item = s.items[selected];
    if (!(await ctx.confirm(`删除第 ${selected + 1} 条（a = ${clip(item.a, 40)}）？`))) return;
    const path = currentPath(s);
    await ctx.deleteItem(path, selected);
    selected = null;
    inputA.value = "";
    inputB.value = "";
    reportDirty();
  }

  const render = (s: StateSnapshot) => {
    last = s;
    const path = currentPath(s);
    // 当前文件变化时取消选中：选中的下标属于上一个文件，保留的话「保存条目」会把旧内容写进新文件
    if (path !== lastPath) {
      selected = null;
      lastPath = path;
      inputA.value = "";
      inputB.value = "";
      if (filter) {
        filter = "";
        filterInput.value = "";
        listKey = "";
      }
    }
    const entry = s.files[s.file_index];
    countEl.textContent = entry ? `· ${entry.name} · 共 ${s.items.length} 条` : "· 未加载文件";
    const scrollToCurrent = s.item_index !== seenIndex;
    seenIndex = s.item_index;
    const key = JSON.stringify([path, s.items, selected, s.item_index, entry?.error, filter]);
    if (key !== listKey) {
      listKey = key;
      renderList(s, scrollToCurrent);
    }
    syncEditor();
    reportDirty();
  };

  return {
    render,
    onReloaded: () => {},
    // 切到这一页时把热键所在的当前行滚到可见范围
    onShow: () => renderList(last, true),
  };
}
