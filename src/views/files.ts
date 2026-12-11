/** 文件页：选择 / 拖放 / 新建 / 按路径添加，以及已加载文件列表（切换 / 移除 / 删除）。拖放提示由入口盖在整个窗口上。 */

import { h } from "../dom";
import { type AppContext, type View } from "../context";
import type { StateSnapshot } from "../types";

export function createFilesView(root: HTMLElement, ctx: AppContext): View {
  let listKey = "";

  const countEl = h("span", { class: "muted" });
  const rowsEl = h("tbody") as HTMLTableSectionElement;
  const pathInput = h("input", {
    class: "input",
    placeholder: "/绝对路径/文件.json 或 ~/文件.json",
    spellcheck: false,
  }) as HTMLInputElement;
  const nameInput = h("input", { class: "input", placeholder: "文件名（可留空）", spellcheck: false }) as HTMLInputElement;
  const newForm = h("div", { class: "row collapse" });
  const addByPathBtn = h("button", { class: "btn", onclick: () => void addByPath() }, "添加") as HTMLButtonElement;
  const createBtn = h("button", { class: "btn primary", onclick: () => void create() }, "创建") as HTMLButtonElement;

  const toggleNewForm = () => {
    const open = newForm.classList.toggle("open");
    if (open) nameInput.focus();
  };
  const newFileBtn = h("button", { class: "btn", onclick: toggleNewForm }, "新建文件") as HTMLButtonElement;
  const pickBtn = h("button", { class: "btn primary", onclick: () => void pick() }, "选择文件…") as HTMLButtonElement;

  newForm.append(
    nameInput,
    createBtn,
    h("button", { class: "btn", onclick: toggleNewForm }, "取消"),
  );
  nameInput.addEventListener("keydown", (e: KeyboardEvent) => {
    if (e.key === "Enter") void create();
  });
  pathInput.addEventListener("keydown", (e: KeyboardEvent) => {
    if (e.key === "Enter") void addByPath();
  });

  root.replaceChildren(
    h("div", { class: "page-head" }, h("h2", null, "信息 JSON 文件 ", countEl)),
    h(
      "div",
      { class: "row" },
      pickBtn,
      newFileBtn,
      h("details", { class: "inline" }, h("summary", null, "按路径添加"), h("div", { class: "row" }, pathInput, addByPathBtn)),
    ),
    newForm,
    h("div", { class: "drop-hint" }, "也可以把 .json 文件拖进窗口的任何位置"),
    h(
      "table",
      { class: "table files-table" },
      h("thead", null, h("tr", null, h("th", null, "文件"), h("th", null, "条目"), h("th", null, "操作"))),
      rowsEl,
    ),
  );

  async function pick() {
    const paths = await ctx.pickFiles();
    if (paths.length) await ctx.addFiles(paths);
  }

  async function addByPath() {
    const value = pathInput.value.trim();
    if (!value) {
      ctx.toast("请输入文件路径", "warn");
      return;
    }
    const error = await ctx.addFiles([value]);
    if (!error) pathInput.value = "";
  }

  async function create() {
    const error = await ctx.createFile(nameInput.value.trim());
    if (error) return;
    nameInput.value = "";
    newForm.classList.remove("open");
  }

  const renderList = (s: StateSnapshot) => {
    rowsEl.replaceChildren();
    if (s.files.length === 0) {
      rowsEl.appendChild(
        h("tr", null, h("td", { colspan: 3, class: "empty" }, "还没有加载任何文件：点「选择文件…」、拖放 .json 进来，或「新建文件」")),
      );
      return;
    }
    s.files.forEach((file, i) => {
      const current = i === s.file_index;
      rowsEl.appendChild(
        h(
          "tr",
          { class: current ? "current" : "" },
          h(
            "td",
            null,
            h("div", { class: "file-name" }, h("span", { class: "status-dot", title: current ? "当前文件" : "" }), file.name),
            h("div", { class: "muted small path", title: file.path }, file.path),
            file.error ? h("div", { class: "field-error visible" }, file.error) : null,
          ),
          h("td", { class: "num" }, String(file.count)),
          h(
            "td",
            { class: "actions" },
            h("button", { class: "btn tiny", disabled: current, onclick: () => void ctx.selectFile(i) }, "切换"),
            h("button", { class: "btn tiny", title: "只从列表移除，文件保留在磁盘", onclick: () => void ctx.removeFile(file.path, false) }, "移除"),
            h("button", {
              class: "btn tiny danger",
              title: "同时删除磁盘上的文件",
              onclick: async () => {
                if (await ctx.confirm(`删除磁盘上的文件？\n${file.path}\n此操作不可恢复。`, "删除文件")) {
                  await ctx.removeFile(file.path, true);
                }
              },
            }, "删除文件"),
          ),
        ),
      );
    });
  };

  const render = (s: StateSnapshot) => {
    countEl.textContent = `· 共 ${s.files.length} 个`;
    const key = JSON.stringify([s.files, s.file_index]);
    if (key !== listKey) {
      listKey = key;
      renderList(s);
    }
  };

  return { render, onReloaded: () => {} };
}
