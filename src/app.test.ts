// @vitest-environment jsdom
/**
 * 前端冒烟测试：把 Tauri 的 IPC 全部替换成 mock，真实挂载整个应用（index.html 的骨架 + main.ts），
 * 验证首屏渲染、标签页切换、事件跟随与各标签页的交互。Rust 侧的行为由 src-tauri 的测试覆盖，这里只关心页面。
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

import indexHtml from "../index.html?raw";
import type { StateSnapshot } from "./types";

type Handler = (e: { payload: unknown }) => void;
type DragHandler = (e: { payload: { type: string; paths?: string[] } }) => void;

const mock = vi.hoisted(() => ({
  handlers: new Map<string, Handler>(),
  drag: null as DragHandler | null,
  invoke: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({ isTauri: () => true, invoke: mock.invoke }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (name: string, fn: Handler) => {
    mock.handlers.set(name, fn);
    return () => {};
  }),
}));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    onDragDropEvent: async (fn: DragHandler) => {
      mock.drag = fn;
      return () => {};
    },
  }),
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn(async () => null) }));
vi.mock("@tauri-apps/plugin-opener", () => ({ revealItemInDir: vi.fn(async () => {}) }));

const NAV = {
  prev_item: "ctrl+shift+alt+z",
  next_item: "ctrl+shift+alt+x",
  prev_file: "ctrl+shift+alt+q",
  next_file: "ctrl+shift+alt+w",
};
const LABELS = {
  prev_item: "上一个 item",
  next_item: "下一个 item",
  prev_file: "上一个信息 JSON",
  next_file: "下一个信息 JSON",
};

function snapshot(overrides: Partial<StateSnapshot> = {}): StateSnapshot {
  const items = [
    { a: "A1", b: "" },
    { a: "A2", b: "备注" },
    { a: "A3", b: "" },
  ];
  const s: StateSnapshot = {
    version: 1,
    files: [{ path: "/data/话术.json", name: "话术.json", count: items.length, error: null }],
    file_index: 0,
    item_index: 0,
    item: items[0],
    items,
    infos: [
      {
        key: "1",
        text: "单号${item.a}",
        value: "单号A1",
        hotkey: "ctrl+shift+alt+1",
        auto_advance: true,
        registered: "ctrl+shift+alt+1",
      },
      { key: "2", text: "你好", value: "你好", hotkey: "", auto_advance: false, registered: null },
    ],
    next_info: { key: "3", hotkey: "ctrl+shift+alt+3" },
    hotkeys: { ...NAV },
    hotkey_defaults: { ...NAV },
    hotkey_errors: {},
    registered_hotkeys: { ...NAV, "info:1": "ctrl+shift+alt+1" },
    config_path: "/Users/me/Library/Application Support/com.fastcv.app/config.json",
    action_labels: { ...LABELS },
    action_order: ["prev_item", "next_item", "prev_file", "next_file"],
    permissions: null,
    autostart: false,
    notify_backend: "测试通知",
    hotkeys_enabled: true,
    settings: {
      restore_clipboard: true,
      paste_delay_ms: 80,
      restore_delay_ms: 500,
      notify_enabled: true,
    },
    ...overrides,
  };
  return s;
}

/** 直接用真实的 index.html，测试与页面不会脱节。 */
const SKELETON = /<body>([\s\S]*)<\/body>/.exec(indexHtml)![1].replace(/<script[^>]*><\/script>/, "");

let state: StateSnapshot;
let calls: [string, Record<string, unknown>][];
let nextVersion: number;

const clone = <T>(v: T): T => JSON.parse(JSON.stringify(v)) as T;
const tick = (ms = 30) => new Promise<void>((resolve) => setTimeout(resolve, ms));

function emit(name: string, payload: unknown): void {
  // 与真实后端一致：version 单调递增，推过去的高版本之后的命令返回值要比它更大
  const version = (payload as { version?: number } | null)?.version;
  if (typeof version === "number") nextVersion = Math.max(nextVersion, version);
  mock.handlers.get(name)?.({ payload });
}

function q<T extends Element>(selector: string, root: ParentNode = document): T {
  const el = root.querySelector<T>(selector);
  if (!el) throw new Error(`找不到元素 ${selector}`);
  return el;
}

function buttonByText(text: string, root: ParentNode = document): HTMLButtonElement {
  const btn = [...root.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent?.trim() === text);
  if (!btn) throw new Error(`找不到按钮「${text}」`);
  return btn;
}

const setConfigCalls = () => calls.filter(([cmd]) => cmd === "set_config").map(([, args]) => args.patch);

async function mount(initial: StateSnapshot): Promise<void> {
  state = clone(initial);
  document.body.innerHTML = SKELETON;
  window.localStorage.clear();
  mock.handlers.clear();
  mock.drag = null;
  calls = [];
  nextVersion = state.version;
  mock.invoke.mockReset();
  mock.invoke.mockImplementation(async (cmd: string, args: Record<string, unknown> = {}) => {
    calls.push([cmd, args]);
    switch (cmd) {
      case "get_state":
        return clone(state);
      case "get_file_content":
        return {
          path: args.path,
          name: "话术.json",
          structure: "object",
          count: 3,
          error: null,
          content: '{\n  "items": []\n}\n',
        };
      case "navigate": {
        if (args.action === "next_item") {
          state = { ...state, version: ++nextVersion, item_index: (state.item_index + 1) % state.items.length };
        } else {
          state = { ...state, version: ++nextVersion };
        }
        return clone(state);
      }
      case "set_config": {
        // 与后端一致：深合并，只改给出的字段
        const patch = (args.patch ?? {}) as Record<string, unknown>;
        const settings = { ...state.settings } as Record<string, unknown>;
        for (const key of ["restore_clipboard", "paste_delay_ms", "restore_delay_ms", "notify_enabled"]) {
          if (key in patch) settings[key] = patch[key];
        }
        state = {
          ...state,
          version: ++nextVersion,
          hotkeys: { ...state.hotkeys, ...((patch.hotkeys as Record<string, string>) ?? {}) },
          settings: settings as unknown as StateSnapshot["settings"],
        };
        return clone(state);
      }
      case "set_autostart":
        state = { ...state, version: ++nextVersion, autostart: Boolean(args.enabled) };
        return clone(state);
      case "save_item":
      case "save_extra":
      case "add_files":
      case "reload_files":
        state = { ...state, version: ++nextVersion };
        return clone(state);
      case "test_notify":
        return { ok: true, backend: "测试通知" };
      default:
        throw new Error(`未 mock 的命令：${cmd}`);
    }
  });
  await import("./main");
  await tick();
}

beforeEach(() => {
  vi.resetModules();
});

describe("fastcv 界面", () => {
  // U-1 首屏：先挂监听再拉快照；固定状态栏 + 默认停在「预览」标签页，其余标签页的内容也已渲染
  it("renders the first screen from get_state", async () => {
    await mount(snapshot());
    expect(calls[0][0]).toBe("get_state");
    const status = q("#sec-status");
    expect(q<HTMLSelectElement>("#sec-status .file-select").value).toBe("0");
    expect(q("#sec-status .file-select option").textContent).toBe("话术.json");
    expect(q("#sec-status .badge").textContent).toBe("共 1 个文件");
    expect(status.textContent).toContain("条目 1 / 3");
    expect(status.textContent).toContain("还没有按过");
    expect(status.textContent).toContain("自动下一条：1");
    expect(q("#tab-preview").classList.contains("active")).toBe(true);
    expect(q("#page-preview").classList.contains("active")).toBe(true);
    expect(q("#page-items").classList.contains("active")).toBe(false);
    expect(q("#page-preview .info-card")).toBeTruthy();
    expect(q("#page-preview").textContent).toContain("单号A1");
    expect(q("#page-preview").textContent).toContain("当前条目 1");
    expect(document.querySelectorAll("#page-items .item-row").length).toBe(3);
    expect(document.querySelectorAll("#page-extra tbody tr").length).toBe(2);
    expect(q("#page-extra").textContent).toContain("粘贴结果");
    expect(q("#page-extra").textContent).not.toContain("粘贴结果：你好"); // 没有变量时不显示
    expect(document.querySelectorAll("#page-files tbody tr").length).toBe(1);
    expect(q("#page-files").textContent).toContain("/data/话术.json");
    expect([...document.querySelectorAll<HTMLInputElement>("#page-settings .hotkey-input")].map((i) => i.value)).toEqual([
      NAV.prev_item,
      NAV.next_item,
      NAV.prev_file,
      NAV.next_file,
    ]);
    expect(q<HTMLInputElement>("#page-settings input[type=number]").value).toBe("80");
    expect(q<HTMLTextAreaElement>("#page-content textarea").value).toContain('"items"');
    expect(q("#page-help").textContent).toContain("排查指引");
    expect(q("#config-path").textContent).toContain("com.fastcv.app/config.json");
    expect(q("#perm-banner").classList.contains("hidden")).toBe(true);
    expect(mock.handlers.has("state-changed")).toBe(true);
    expect(mock.handlers.has("last-action")).toBe(true);
    expect(mock.handlers.has("notice")).toBe(true);
    expect(mock.handlers.has("files-reloaded")).toBe(true);
  });

  // U-2 事件跟随：state-changed 更新位置，last-action 更新「最近热键」，notice 弹 toast；旧版本被忽略
  it("follows pushed state without manual refresh", async () => {
    await mount(snapshot());
    const next = snapshot({ version: 2, item_index: 1, item: { a: "A2", b: "备注" } });
    next.infos[0] = { ...next.infos[0], value: "单号A2" };
    emit("state-changed", next);
    emit("last-action", { action: "next_item", label: "下一个 item", at: Date.now() / 1000 });
    await tick();
    expect(q("#sec-status").textContent).toContain("条目 2 / 3");
    expect(q("#sec-status").textContent).toContain("下一个 item · 刚刚");
    expect(q("#page-preview").textContent).toContain("单号A2");
    expect(document.querySelectorAll("#page-items .item-row.current").length).toBe(1);
    expect(q("#page-items .item-row.current").textContent).toContain("2A2");
    expect(q("#page-extra").textContent).toContain("粘贴结果：单号A2");
    // 旧版本不回退
    emit("state-changed", snapshot({ version: 1 }));
    await tick();
    expect(q("#sec-status").textContent).toContain("条目 2 / 3");
    emit("notice", { level: "warn", message: "没有「辅助功能」权限" });
    await tick();
    expect(q("#toasts").textContent).toContain("没有「辅助功能」权限");
  });

  // U-3 导航按钮、文件下拉框与热键走同一套命令
  it("navigates through the navigate command", async () => {
    await mount(snapshot());
    buttonByText("▼ 条目", q("#sec-status")).click();
    await tick();
    expect(calls.some(([cmd, args]) => cmd === "navigate" && args.action === "next_item")).toBe(true);
    expect(q("#sec-status").textContent).toContain("条目 2 / 3");
    buttonByText("⇥ 文件", q("#sec-status")).click();
    await tick();
    expect(calls.some(([cmd, args]) => cmd === "navigate" && args.action === "next_file")).toBe(true);
    // 文件下拉框：选择即切换
    const select = q<HTMLSelectElement>("#sec-status .file-select");
    select.dispatchEvent(new Event("change"));
    await tick();
    expect(calls.some(([cmd, args]) => cmd === "navigate" && args.file_index === 0)).toBe(true);
  });

  // U-12 标签页：点击 / 快捷键切换，只显示当前页；有未保存修改的标签带圆点；空状态按钮直达对应页
  it("switches tabs and marks unsaved changes", async () => {
    await mount(snapshot());
    buttonByText("条目").click();
    expect(q("#tab-items").classList.contains("active")).toBe(true);
    expect(q("#page-items").classList.contains("active")).toBe(true);
    expect(q("#page-preview").classList.contains("active")).toBe(false);
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "2", metaKey: true, bubbles: true }));
    expect(q("#tab-items").classList.contains("active")).toBe(true);
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "6", ctrlKey: true, bubbles: true }));
    expect(q("#tab-settings").classList.contains("active")).toBe(true);
    expect(q("#tab-settings").getAttribute("aria-selected")).toBe("true");
    // 未保存圆点：公共信息加一行 → 有圆点；还原 → 消失
    expect(q("#tab-extra").classList.contains("dirty")).toBe(false);
    buttonByText("添加一条", q("#page-extra")).click();
    expect(q("#tab-extra").classList.contains("dirty")).toBe(true);
    buttonByText("还原", q("#page-extra")).click();
    expect(q("#tab-extra").classList.contains("dirty")).toBe(false);
    // 源码框改动 → 「文件内容」带圆点
    const textarea = q<HTMLTextAreaElement>("#page-content textarea");
    textarea.value = "{}";
    textarea.dispatchEvent(new Event("input", { bubbles: true }));
    expect(q("#tab-content").classList.contains("dirty")).toBe(true);
  });

  // U-12b 空状态里的按钮直接跳到对应标签页；当前标签页会记住
  it("jumps to the right tab from empty states", async () => {
    await mount(snapshot({ infos: [] }));
    expect(q("#tab-preview").classList.contains("active")).toBe(true);
    buttonByText("去添加公共信息").click();
    expect(q("#tab-extra").classList.contains("active")).toBe(true);
    expect(window.localStorage.getItem("fastcv.active-tab")).toBe("extra");
  });

  // U-12c 没有加载任何文件：状态栏提示、导航按钮禁用，预览页引导到「文件」
  it("handles the no-files state", async () => {
    await mount(snapshot({ files: [], file_index: 0, items: [], item: null, infos: [] }));
    expect(q("#sec-status").textContent).toContain("未加载文件");
    expect(q("#sec-status").textContent).toContain("条目 0 / 0");
    expect(buttonByText("▼ 条目", q("#sec-status")).disabled).toBe(true);
    expect(buttonByText("去添加文件").disabled).toBe(false);
    buttonByText("去添加文件").click();
    expect(q("#tab-files").classList.contains("active")).toBe(true);
  });

  // U-4 条目：点选载入编辑框；新增走 save_item，新增后回到「新条目」状态
  it("edits and adds items", async () => {
    await mount(snapshot());
    let rows = document.querySelectorAll<HTMLLIElement>("#page-items .item-row");
    rows[1].click();
    const [a, b] = [...document.querySelectorAll<HTMLInputElement>("#page-items .editor-pane input")];
    expect(a.value).toBe("A2");
    expect(b.value).toBe("备注");
    expect(q("#tab-items").classList.contains("dirty")).toBe(false);
    a.value = "新条目";
    a.dispatchEvent(new Event("input", { bubbles: true }));
    expect(q("#tab-items").classList.contains("dirty")).toBe(true);
    b.value = "新备注";
    buttonByText("新增条目", q("#page-items")).click();
    await tick();
    const call = calls.find(([cmd]) => cmd === "save_item");
    expect(call).toBeDefined();
    expect(call![1]).toEqual({ path: "/data/话术.json", a: "新条目", b: "新备注", index: null });
    expect(buttonByText("保存条目（先点选一条）", q("#page-items")).disabled).toBe(true);
    // 点行会把该条目载入编辑框；改完点「保存条目」替换这一条
    rows = document.querySelectorAll<HTMLLIElement>("#page-items .item-row");
    rows[0].click();
    const editor = [...document.querySelectorAll<HTMLInputElement>("#page-items .editor-pane input")];
    expect(editor[0].value).toBe("A1");
    editor[0].value = "改过的";
    buttonByText("保存条目", q("#page-items")).click();
    await tick();
    const replace = calls.filter(([cmd]) => cmd === "save_item").at(-1)!;
    expect(replace[1]).toEqual({ path: "/data/话术.json", index: 0, a: "改过的", b: "" });
  });

  // U-13 条目筛选：按 a / b 包含的文字过滤，行上的下标仍是真实下标；清除后恢复
  it("filters the item list", async () => {
    await mount(snapshot());
    const filter = q<HTMLInputElement>("#page-items .filter-input");
    filter.value = "a2";
    filter.dispatchEvent(new Event("input", { bubbles: true }));
    let rows = document.querySelectorAll<HTMLLIElement>("#page-items .item-row");
    expect(rows.length).toBe(1);
    expect(rows[0].textContent).toContain("2A2");
    filter.value = "zzz";
    filter.dispatchEvent(new Event("input", { bubbles: true }));
    expect(q("#page-items .item-list").textContent).toContain("没有符合条件的条目");
    buttonByText("✕", q("#page-items")).click();
    rows = document.querySelectorAll<HTMLLIElement>("#page-items .item-row");
    expect(rows.length).toBe(3);
    expect(q<HTMLInputElement>("#page-items .filter-input").value).toBe("");
  });

  // U-5 公共信息：添加一行预填默认热键；保存时 key 为空（由后端分配）
  it("adds and saves extra entries", async () => {
    await mount(snapshot());
    buttonByText("添加一条", q("#page-extra")).click();
    const rows = document.querySelectorAll<HTMLTableRowElement>("#page-extra tbody tr");
    expect(rows.length).toBe(3);
    const inputs = [...rows[2].querySelectorAll<HTMLInputElement>("input")];
    expect((inputs.find((i) => i.classList.contains("hotkey-input")) as HTMLInputElement).value).toBe("ctrl+shift+alt+3");
    const text = rows[2].querySelector<HTMLInputElement>("input.input:not(.hotkey-input)") as HTMLInputElement;
    text.value = "投诉${item.a}";
    text.dispatchEvent(new Event("input", { bubbles: true }));
    buttonByText("保存到文件", q("#page-extra")).click();
    await tick();
    const call = calls.find(([cmd]) => cmd === "save_extra")!;
    expect(call[1].path).toBe("/data/话术.json");
    const entries = call[1].entries as { key: string | null; text: string; hotkey: string | null; auto_advance: boolean }[];
    expect(entries.length).toBe(3);
    expect(entries[0]).toEqual({ key: "1", text: "单号${item.a}", hotkey: "ctrl+shift+alt+1", auto_advance: true });
    expect(entries[2]).toMatchObject({ key: null, text: "投诉${item.a}", hotkey: "ctrl+shift+alt+3" });
    expect(q("#tab-extra").classList.contains("dirty")).toBe(false);
  });

  // U-6 保存被拒：错误就地显示在编辑区下方，草稿保留
  it("shows inline errors when the backend rejects", async () => {
    await mount(snapshot());
    mock.invoke.mockImplementation(async (cmd: string) => {
      if (cmd === "save_extra") throw "热键「ctrl+shift+alt+1」在第 1 条和第 2 条重复";
      return clone(state);
    });
    buttonByText("添加一条", q("#page-extra")).click();
    buttonByText("保存到文件", q("#page-extra")).click();
    await tick();
    expect(q("#page-extra .extra-error").textContent).toContain("重复");
    expect(document.querySelectorAll("#page-extra tbody tr").length).toBe(3);
    buttonByText("还原", q("#page-extra")).click();
    expect(document.querySelectorAll("#page-extra tbody tr").length).toBe(2);
  });

  // U-7 设置改完即保存：勾选立即发只含该字段的 patch；延时在 change 时保存、聚焦期间不被快照覆盖；非法值提示并恢复
  it("saves settings immediately", async () => {
    await mount(snapshot());
    expect([...document.querySelectorAll("#page-settings button")].some((b) => b.textContent?.includes("保存设置"))).toBe(false);
    expect(q("#page-settings").textContent).toContain("立即保存并生效");
    const [restoreClip, notify, autostart] = [...document.querySelectorAll<HTMLInputElement>("#page-settings input[type=checkbox]")];
    expect(restoreClip.checked).toBe(true);
    expect(notify.checked).toBe(true);
    notify.checked = false;
    notify.dispatchEvent(new Event("change"));
    await tick();
    expect(setConfigCalls()).toEqual([{ notify_enabled: false }]);
    expect(q("#page-settings .saved-flash").classList.contains("show")).toBe(true);

    const delay = q<HTMLInputElement>("#page-settings input[type=number]");
    delay.focus();
    delay.value = "150";
    delay.dispatchEvent(new Event("input", { bubbles: true }));
    expect(delay.classList.contains("dirty")).toBe(true);
    expect(setConfigCalls().length).toBe(1); // 还没保存：等失焦 / 回车
    // 这期间来了新快照：正在修改的字段不被覆盖
    emit("state-changed", snapshot({ version: 5 }));
    await tick();
    expect(q<HTMLInputElement>("#page-settings input[type=number]").value).toBe("150");
    delay.dispatchEvent(new Event("change"));
    await tick();
    expect(setConfigCalls().at(-1)).toEqual({ paste_delay_ms: 150 });
    expect(q<HTMLInputElement>("#page-settings input[type=number]").value).toBe("150");
    expect(q<HTMLInputElement>("#page-settings input[type=number]").classList.contains("dirty")).toBe(false);

    // 非法值：提示并恢复为已保存的值，不发 patch
    const before = setConfigCalls().length;
    delay.value = "-5";
    delay.dispatchEvent(new Event("change"));
    await tick();
    expect(setConfigCalls().length).toBe(before);
    expect(delay.value).toBe("150");
    expect(q("#toasts").textContent).toContain("延时必须是");

    // 开机自启：立即生效
    expect(autostart.checked).toBe(false);
    autostart.checked = true;
    autostart.dispatchEvent(new Event("change"));
    await tick();
    expect(calls.find(([cmd]) => cmd === "set_autostart")![1]).toEqual({ enabled: true });
  });

  // U-10 录制期间暂缓重绘，结束后补上；录到的导航热键立即保存
  it("defers rendering while recording a hotkey and saves it", async () => {
    await mount(snapshot());
    const input = q<HTMLInputElement>("#page-settings .hotkey-input");
    input.click();
    expect(input.classList.contains("recording")).toBe(true);
    emit("state-changed", snapshot({ version: 9, item_index: 2, item: { a: "A3", b: "" } }));
    await tick();
    expect(q("#sec-status").textContent).toContain("条目 1 / 3");
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    await tick();
    expect(input.classList.contains("recording")).toBe(false);
    expect(q("#sec-status").textContent).toContain("条目 3 / 3");
    // 录制：Ctrl + Shift + Alt + K → 写入输入框并立即保存
    input.click();
    window.dispatchEvent(
      new KeyboardEvent("keydown", { key: "k", code: "KeyK", ctrlKey: true, shiftKey: true, altKey: true, bubbles: true }),
    );
    expect(input.value).toBe("ctrl+shift+alt+k");
    await tick();
    expect(setConfigCalls()).toEqual([{ hotkeys: { prev_item: "ctrl+shift+alt+k" } }]);
    expect(q<HTMLInputElement>("#page-settings .hotkey-input").value).toBe("ctrl+shift+alt+k");
    // 「默认」直接填回默认值并保存；已是默认值的热键不再发送
    q<HTMLButtonElement>("#page-settings tbody tr:first-child button").click();
    await tick();
    expect(setConfigCalls().at(-1)).toEqual({ hotkeys: { prev_item: NAV.prev_item } });
    expect(q<HTMLInputElement>("#page-settings .hotkey-input").value).toBe(NAV.prev_item);
    const count = setConfigCalls().length;
    buttonByText("全部恢复默认").click();
    await tick();
    expect(setConfigCalls().length).toBe(count);
    expect(q("#toasts").textContent).not.toContain("已恢复全部默认热键");
  });

  // U-8 权限横幅与 --no-hotkeys 提示
  it("shows the permission banner", async () => {
    await mount(
      snapshot({
        hotkeys_enabled: false,
        permissions: { post: false, advice: ["缺少「辅助功能」权限"] },
      }),
    );
    const banner = q("#perm-banner");
    expect(banner.classList.contains("hidden")).toBe(false);
    expect(banner.textContent).toContain("缺少「辅助功能」权限");
    expect(banner.textContent).toContain("--no-hotkeys");
  });

  // U-9 拖放：整个窗口盖一层提示，松开后 .json 交给 add_files 并切到「文件」页，其他类型提示
  it("handles drag and drop", async () => {
    await mount(snapshot());
    expect(q("#tab-preview").classList.contains("active")).toBe(true);
    mock.drag?.({ payload: { type: "enter", paths: [] } });
    expect(q("#drop-overlay").classList.contains("hidden")).toBe(false);
    mock.drag?.({ payload: { type: "over", paths: [] } });
    expect(q("#drop-overlay").classList.contains("hidden")).toBe(false);
    mock.drag?.({ payload: { type: "drop", paths: ["/a.json", "/b.txt"] } });
    await tick();
    expect(q("#drop-overlay").classList.contains("hidden")).toBe(true);
    expect(q("#tab-files").classList.contains("active")).toBe(true);
    expect(calls.find(([cmd]) => cmd === "add_files")![1]).toEqual({ paths: ["/a.json"] });
    mock.drag?.({ payload: { type: "drop", paths: ["/c.txt"] } });
    await tick();
    expect(q("#toasts").textContent).toContain("只支持 .json 文件");
  });

  // U-11 文件重新加载：源码框干净时重读磁盘内容；有未保存修改时保留并提示
  it("reloads file content on files-reloaded", async () => {
    await mount(snapshot());
    const textarea = q<HTMLTextAreaElement>("#page-content textarea");
    expect(textarea.value).toContain('"items"');
    // 有未保存修改：保留，并提示文件已在别处修改
    textarea.value = "{";
    textarea.dispatchEvent(new Event("input", { bubbles: true }));
    expect(q("#page-content").textContent).toContain("语法错误");
    emit("files-reloaded", {});
    await tick();
    expect(textarea.value).toBe("{");
    expect(q("#page-content .notice").textContent).toContain("未保存修改已保留");
    // 放弃修改：内容恢复，语法提示消失
    buttonByText("重新载入", q("#page-content")).click();
    await tick();
    // 有未保存修改：先弹页内确认框，确认后才重新读取
    expect(q("#modal-root .modal").textContent).toContain("放弃未保存的修改");
    q<HTMLButtonElement>("#modal-root button.danger").click();
    await tick(60);
    expect(document.querySelector("#modal-root .modal")).toBeNull();
    expect(textarea.value).toContain('"items"');
    expect(q("#page-content").textContent).not.toContain("语法错误");
  });
});
