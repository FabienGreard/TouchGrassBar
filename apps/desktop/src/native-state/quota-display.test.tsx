// @vitest-environment happy-dom
import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";

import { readQuotaDisplay, setQuotaDisplay, useQuotaDisplay } from "./quota-display";

const invoke = vi.hoisted(() => vi.fn(() => Promise.resolve()));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

// Node's own localStorage hides the happy-dom one, so give each test a fresh store.
beforeEach(() => {
  const values = new Map<string, string>();
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => void values.set(key, value),
  });
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  invoke.mockClear();
  Reflect.deleteProperty(window, "__TAURI_INTERNALS__");
});

function Probe() {
  return <span>{useQuotaDisplay()}</span>;
}

test("defaults to remaining", () => {
  expect(readQuotaDisplay()).toBe("remaining");
  localStorage.setItem("touchgrass.quota-display", "nonsense");
  expect(readQuotaDisplay()).toBe("remaining");
});

test("saves the choice and updates subscribers", () => {
  render(<Probe />);
  expect(screen.getByText("remaining")).toBeTruthy();
  act(() => setQuotaDisplay("used"));
  expect(screen.getByText("used")).toBeTruthy();
  expect(readQuotaDisplay()).toBe("used");
});

test("follows a change made in another window", () => {
  render(<Probe />);
  act(() => {
    localStorage.setItem("touchgrass.quota-display", "used");
    window.dispatchEvent(new StorageEvent("storage", { key: "touchgrass.quota-display" }));
  });
  expect(screen.getByText("used")).toBeTruthy();
});

test("tells the menu bar about a change in the native app", () => {
  setQuotaDisplay("used");
  expect(invoke).not.toHaveBeenCalled();

  Object.assign(window, { __TAURI_INTERNALS__: {} });
  setQuotaDisplay("used");
  expect(invoke).toHaveBeenCalledWith("set_menu_bar_quota_display", { used: true });
  setQuotaDisplay("remaining");
  expect(invoke).toHaveBeenLastCalledWith("set_menu_bar_quota_display", { used: false });
});
