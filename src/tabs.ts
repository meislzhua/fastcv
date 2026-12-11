/**
 * 标签页：同时只显示一个页面，标签上用黄色圆点标记「这一页有未保存修改」。
 *
 * 当前标签页记在 `localStorage`，页面重载后回到上次的标签页。标签页的内容由各视图照常渲染
 * （不在前台也更新），所以切过去就是最新状态；切到前台时通知入口调用视图的 `onShow()`。
 */

import { h } from "./dom";

export type TabId = "preview" | "items" | "extra" | "content" | "files" | "settings" | "help";

export interface TabDef {
  id: TabId;
  label: string;
  /** 对应的页面容器；由这里负责显示 / 隐藏。 */
  page: HTMLElement;
}

export interface Tabs {
  active(): TabId;
  select(id: TabId): void;
  /** 显示 / 隐藏标签上的「有未保存修改」圆点。 */
  setDirty(id: TabId, dirty: boolean): void;
  /** 切换到某个标签页时调用（初次创建不调用）。 */
  onChange(fn: (id: TabId) => void): void;
}

const STORAGE_KEY = "fastcv.active-tab";

function readSaved(): string | null {
  try {
    return window.localStorage.getItem(STORAGE_KEY);
  } catch {
    return null;
  }
}

function writeSaved(id: TabId): void {
  try {
    window.localStorage.setItem(STORAGE_KEY, id);
  } catch {
    // 隐私模式等情况下不可写：忽略，只是记不住上次所在的标签页
  }
}

export function createTabs(nav: HTMLElement, defs: TabDef[]): Tabs {
  const buttons = new Map<TabId, HTMLButtonElement>();
  const listeners = new Set<(id: TabId) => void>();
  let current: TabId = defs[0].id;
  const saved = readSaved();
  if (saved && defs.some((d) => d.id === saved)) current = saved as TabId;

  for (const def of defs) {
    const btn = h(
      "button",
      {
        class: "tab",
        id: `tab-${def.id}`,
        type: "button",
        role: "tab",
        onclick: () => select(def.id),
      },
      def.label,
      h("i", { class: "tab-dot", title: "有未保存的修改" }),
    ) as HTMLButtonElement;
    buttons.set(def.id, btn);
    nav.appendChild(btn);
    def.page.setAttribute("aria-labelledby", `tab-${def.id}`);
  }

  const paint = () => {
    for (const def of defs) {
      const on = def.id === current;
      const btn = buttons.get(def.id);
      btn?.classList.toggle("active", on);
      btn?.setAttribute("aria-selected", String(on));
      btn?.setAttribute("tabindex", on ? "0" : "-1");
      def.page.classList.toggle("active", on);
    }
  };

  function select(id: TabId): void {
    if (id === current) return;
    current = id;
    writeSaved(id);
    paint();
    for (const fn of listeners) fn(id);
  }

  paint();

  return {
    active: () => current,
    select,
    setDirty: (id, dirty) => buttons.get(id)?.classList.toggle("dirty", dirty),
    onChange: (fn) => listeners.add(fn),
  };
}
