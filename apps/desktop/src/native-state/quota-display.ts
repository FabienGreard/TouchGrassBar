import { invoke } from "@tauri-apps/api/core";
import type { QuotaDisplay } from "@touchgrass/ui";
import { useSyncExternalStore } from "react";

// Display only, so it stays in the webview. The panel and Settings windows share
// the origin, and the storage event keeps them in step. The menu-bar icon is
// drawn natively, so each change is also sent to the native side.
const storageKey = "touchgrass.quota-display";
const listeners = new Set<() => void>();

function readQuotaDisplay(): QuotaDisplay {
  try {
    return globalThis.localStorage?.getItem(storageKey) === "used" ? "used" : "remaining";
  } catch {
    return "remaining";
  }
}

function syncMenuBar(display: QuotaDisplay) {
  if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) return;
  invoke("set_menu_bar_quota_display", { used: display === "used" }).catch(() => undefined);
}

function setQuotaDisplay(display: QuotaDisplay) {
  try {
    globalThis.localStorage?.setItem(storageKey, display);
  } catch {
    return;
  }
  syncMenuBar(display);
  for (const listener of listeners) listener();
}

// Send the saved setting once at startup. The panel and Settings windows load
// hidden when the app starts.
syncMenuBar(readQuotaDisplay());

function subscribe(listener: () => void) {
  listeners.add(listener);
  const onStorage = (event: StorageEvent) => {
    if (event.key === storageKey) listener();
  };
  globalThis.addEventListener?.("storage", onStorage);
  return () => {
    listeners.delete(listener);
    globalThis.removeEventListener?.("storage", onStorage);
  };
}

function useQuotaDisplay() {
  return useSyncExternalStore(subscribe, readQuotaDisplay, () => "remaining" as const);
}

export { readQuotaDisplay, setQuotaDisplay, useQuotaDisplay };
