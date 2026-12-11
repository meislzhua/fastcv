/** 预览页（默认标签页）：当前条目 + 当前文件每条公共信息一个卡片（编号、生效的热键、最终粘贴文本）。 */

import { formatHotkey, h } from "../dom";
import type { AppContext, View } from "../context";
import type { StateSnapshot } from "../types";

const positionKey = (s: StateSnapshot): string =>
  `${s.files[s.file_index]?.path ?? ""}#${s.item_index}`;

export function createPreviewView(root: HTMLElement, ctx: AppContext): View {
  let previewEl: HTMLElement | null = null;
  let flashTimer: number | null = null;

  const render = (s: StateSnapshot, prev: StateSnapshot | null, flash: boolean) => {
    const entry = s.files[s.file_index];
    const broken = entry?.error != null;
    const children: (Node | null)[] = [
      h(
        "div",
        { class: "page-head" },
        h("h2", null, "预览"),
        h(
          "span",
          { class: "muted small" },
          entry ? `${entry.name} · ${s.infos.length} 条公共信息 · 按下热键就会粘贴下面对应的内容` : "未加载文件",
        ),
      ),
    ];

    if (!entry) {
      children.push(
        h(
          "div",
          { class: "empty-state" },
          h("div", null, "还没有加载信息文件。"),
          h("button", { class: "btn primary", onclick: () => ctx.selectTab("files") }, "去添加文件"),
        ),
      );
    } else if (broken) {
      children.push(
        h("div", { class: "error-box" }, `这个文件解析出错，无法预览：${entry.error}`),
        h(
          "div",
          { class: "empty-state" },
          h("div", null, "到「文件内容」里修改全文并保存即可修复。"),
          h("button", { class: "btn", onclick: () => ctx.selectTab("content") }, "去修复"),
        ),
      );
    } else {
      const item = s.item ?? s.items[s.item_index];
      if (item) {
        children.push(
          h(
            "div",
            { class: "current-item" },
            h("span", { class: "badge" }, `当前条目 ${s.item_index + 1}`),
            h(
              "span",
              { class: "pair" },
              h("span", { class: "muted" }, "a"),
              h("code", { title: item.a }, item.a || h("span", { class: "muted" }, "（空）")),
            ),
            h(
              "span",
              { class: "pair" },
              h("span", { class: "muted" }, "b"),
              h("code", { title: item.b }, item.b || h("span", { class: "muted" }, "（空）")),
            ),
          ),
        );
      }

      previewEl = h("div", { class: "preview" });
      if (s.infos.length === 0) {
        previewEl.appendChild(
          h(
            "div",
            { class: "empty-state" },
            h("div", null, "当前文件还没有公共信息。"),
            h(
              "div",
              { class: "small" },
              h("span", { class: "muted" }, "公共信息是要粘贴的内容，可以用 "),
              h("code", null, "${item.a}"),
              h("span", { class: "muted" }, " 引用当前条目。"),
            ),
            h("button", { class: "btn primary", onclick: () => ctx.selectTab("extra") }, "去添加公共信息"),
          ),
        );
      } else {
        for (const info of s.infos) {
          const error = info.hotkey && !info.registered ? s.hotkey_errors[`info:${info.key}`] : null;
          previewEl.appendChild(
            h(
              "div",
              { class: `info-card${info.registered ? "" : " inactive"}` },
              h(
                "div",
                { class: "info-card-head" },
                h("span", { class: "info-key", title: "编号" }, info.key),
                h("kbd", { class: "hotkey" }, formatHotkey(info.registered ?? info.hotkey)),
                info.auto_advance ? h("span", { class: "chip" }, "自动下一条") : null,
              ),
              h(
                "div",
                { class: "info-value", title: info.value },
                info.value || h("span", { class: "muted" }, "（空内容）"),
              ),
              error ? h("div", { class: "field-error visible" }, `未登记：${error}`) : null,
            ),
          );
        }
      }
      children.push(previewEl);
    }

    root.replaceChildren(...children.filter((c): c is Node => c !== null));

    // 热键导致位置变化：闪一下提示内容已更新
    if (flash && prev && positionKey(prev) !== positionKey(s) && previewEl) {
      previewEl.classList.add("flash");
      if (flashTimer !== null) window.clearTimeout(flashTimer);
      flashTimer = window.setTimeout(() => previewEl?.classList.remove("flash"), 700);
    }
  };

  return { render, onReloaded: () => {} };
}
