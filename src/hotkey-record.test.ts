import { describe, expect, it } from "vitest";

import { KEY_BY_CODE, hotkeyFromEvent, normalizeHotkey } from "./hotkey-record";

type Ev = Parameters<typeof hotkeyFromEvent>[0];

function press(code: string, mods: Partial<Ev> = {}): Ev {
  return { code, ctrlKey: false, shiftKey: false, altKey: false, metaKey: false, ...mods };
}

describe("hotkey-record", () => {
  // HR-1 物理键位 → 键名：字母、数字、标点、命名键
  it("maps event.code to key names", () => {
    expect(KEY_BY_CODE.KeyA).toBe("a");
    expect(KEY_BY_CODE.KeyZ).toBe("z");
    expect(KEY_BY_CODE.Digit1).toBe("1");
    expect(KEY_BY_CODE.Semicolon).toBe(";");
    expect(KEY_BY_CODE.Backslash).toBe("\\");
    expect(KEY_BY_CODE.F5).toBe("f5");
    expect(KEY_BY_CODE.Space).toBe("space");
    expect(KEY_BY_CODE.ArrowUp).toBe("up");
    expect(KEY_BY_CODE.NumpadAdd).toBe("numpadadd");
    expect(KEY_BY_CODE.Numpad3).toBe("numpad3");
    // Escape 是取消键，不映射；左右修饰键不是主键
    expect(KEY_BY_CODE.Escape).toBeUndefined();
    expect(KEY_BY_CODE.ShiftLeft).toBeUndefined();
  });

  // HR-2 组合键：修饰键顺序固定为 ctrl、shift、alt、cmd
  it("builds hotkey strings with fixed modifier order", () => {
    expect(
      hotkeyFromEvent(press("KeyZ", { ctrlKey: true, shiftKey: true, altKey: true })),
    ).toEqual({ ok: true, hotkey: "ctrl+shift+alt+z" });
    expect(hotkeyFromEvent(press("Digit9", { metaKey: true }))).toEqual({
      ok: true,
      hotkey: "cmd+9",
    });
    // macOS 按住 Option：event.key 会是 `å`，这里只看 code
    expect(hotkeyFromEvent(press("KeyA", { altKey: true }))).toEqual({
      ok: true,
      hotkey: "alt+a",
    });
  });

  // HR-3 不含修饰键 / 无法识别的键
  it("rejects hotkeys without modifier or with unknown key", () => {
    expect(hotkeyFromEvent(press("KeyA"))).toEqual({ ok: false, reason: "no-modifier", detail: "a" });
    expect(hotkeyFromEvent(press("ShiftLeft", { ctrlKey: true }))).toEqual({
      ok: false,
      reason: "unknown-key",
      detail: "ShiftLeft",
    });
    expect(hotkeyFromEvent(press("AudioVolumeUp", { ctrlKey: true })).ok).toBe(false);
  });

  // HR-4 手写热键文本的规整
  it("normalizes hand-written hotkey text", () => {
    expect(normalizeHotkey(" ALT + Ctrl + Shift + A ")).toBe("ctrl+shift+alt+a");
    expect(normalizeHotkey("Command+Q")).toBe("cmd+q");
    expect(normalizeHotkey("win+x")).toBe("cmd+x");
    expect(normalizeHotkey("option+opt+1")).toBe("alt+1");
    expect(normalizeHotkey("")).toBe("");
    expect(normalizeHotkey("ctrl+a+b")).toBe("ctrl+a+b");
    expect(normalizeHotkey("a")).toBe("a");
  });
});
