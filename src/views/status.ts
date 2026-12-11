/**
 * 固定状态栏（不属于任何标签页）：当前文件（下拉框，选择即切换）、条目位置、导航按钮、
 * 「最近热键」、「粘贴后自动下一条」小灯。
 *
 * 元素只创建一次，每次快照只更新文字与禁用状态：用户正展开着文件下拉框时来了新快照也不会被打断。
 */

import { fmtTimeAgo, h } from "../dom";
import type { AppContext, View } from "../context";
import type { LastAction, NavActionId, StateSnapshot } from "../types";

const NAV: { action: NavActionId; label: string; name: string }[] = [
  { action: "prev_item", label: "▲ 条目", name: "上一个条目" },
  { action: "next_item", label: "▼ 条目", name: "下一个条目" },
  { action: "prev_file", label: "⇤ 文件", name: "上一个文件" },
  { action: "next_file", label: "⇥ 文件", name: "下一个文件" },
];

export interface StatusView extends View {
  setLastAction(action: LastAction): void;
}

export function createStatusView(root: HTMLElement, ctx: AppContext): StatusView {
  let lastAction: LastAction | null = null;
  /** 文件列表 + 当前下标的签名：变化时才重建下拉框的选项 */
  let listKey = "";

  const fileSelect = h("select", {
    class: "input file-select",
    "aria-label": "当前文件",
    onchange: () => void ctx.selectFile(Number(fileSelect.value)),
  }) as HTMLSelectElement;
  const noFileEl = h("span", { class: "file-name muted" }, "未加载文件");
  const badgeEl = h("span", { class: "badge" });
  const positionEl = h("span", { class: "muted position" });
  const lastActionEl = h("span", { class: "muted" });
  const autoLampDot = h("i", { class: "dot" });
  const autoLampText = h("span");
  const autoLamp = h(
    "span",
    { class: "lamp", title: "勾选了「粘贴后切换到下一条」的公共信息" },
    autoLampDot,
    autoLampText,
  );
  const navButtons = NAV.map((n) =>
    h("button", { class: "btn small", onclick: () => void ctx.navigate(n.action) }, n.label),
  ) as HTMLButtonElement[];

  fileSelect.addEventListener("focus", () => {
    // 展开前把完整路径放进 title，便于确认是哪一个文件
    const s = ctx.current();
    fileSelect.title = s?.files[s.file_index]?.path ?? "切换当前文件";
  });

  root.replaceChildren(
    h(
      "div",
      { class: "statusbar-main" },
      h("div", { class: "statusbar-title" }, fileSelect, noFileEl, badgeEl, positionEl),
      h("div", { class: "nav-buttons" }, ...navButtons),
    ),
    h("div", { class: "statusbar-meta" }, lastActionEl, autoLamp),
  );

  // 「刚刚 / n 秒前」由前端定时刷新文字，不依赖后端
  window.setInterval(() => {
    if (lastAction) lastActionEl.textContent = `最近热键：${lastAction.label} · ${fmtTimeAgo(lastAction.at)}`;
  }, 1000);

  const setLastAction = (action: LastAction) => {
    lastAction = action;
    lastActionEl.textContent = `最近热键：${action.label} · ${fmtTimeAgo(action.at)}`;
  };

  const render = (s: StateSnapshot) => {
    const count = s.files.length;
    const entry = s.files[s.file_index];

    const key = JSON.stringify([s.files, s.file_index]);
    if (key !== listKey) {
      listKey = key;
      fileSelect.replaceChildren(
        ...s.files.map((f, i) => h("option", { value: String(i) }, f.error ? `⚠ ${f.name}` : f.name)),
      );
      fileSelect.value = String(s.file_index);
      fileSelect.title = entry?.path ?? "";
    }
    fileSelect.classList.toggle("hidden", count === 0);
    noFileEl.classList.toggle("hidden", count > 0);
    badgeEl.textContent = `共 ${count} 个文件`;
    positionEl.textContent = s.items.length ? `条目 ${s.item_index + 1} / ${s.items.length}` : "条目 0 / 0";

    for (const [i, n] of NAV.entries()) {
      const isFile = n.action.endsWith("_file");
      const btn = navButtons[i];
      btn.disabled = count === 0 || (!isFile && s.items.length === 0);
      // 上一个 / 下一个文件：提示里带上目标文件名，不用切过去再看
      const step = n.action === "prev_file" ? -1 : 1;
      const neighbor = isFile && count > 0 ? s.files[(s.file_index + step + count) % count] : null;
      btn.title = `${n.name}${neighbor ? `：${neighbor.name}` : ""}\n热键 ${s.hotkeys[n.action] ?? "未设置"}`;
    }

    const autoKeys = s.infos.filter((i) => i.auto_advance).map((i) => i.key);
    autoLampText.textContent = `粘贴后自动下一条：${autoKeys.length ? autoKeys.join("、") : "无"}`;
    autoLamp.classList.toggle("on", autoKeys.length > 0);
    if (!lastAction) lastActionEl.textContent = "最近热键：（还没有按过）";
  };

  return { render, setLastAction, onReloaded: () => {} };
}
