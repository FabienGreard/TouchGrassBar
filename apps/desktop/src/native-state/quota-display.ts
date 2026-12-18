import type { QuotaDisplay } from "@touchgrass/ui";
import { useSyncExternalStore } from "react";

// Display only, so it stays in the webview. The panel and Settings windows share
// the origin, and the storage event keeps them in step.
const storageKey = "touchgrass.quota-display";
const listeners = new Set<() => void>();

function readQuotaDisplay(): QuotaDisplay {
  try {
    return globalThis.localStorage?.getItem(storageKey) === "used" ? "used" : "remaining";
  } catch {
    return "remaining";
  }
}

function setQuotaDisplay(display: QuotaDisplay) {
  try {
    globalThis.localStorage?.setItem(storageKey, display);
  } catch {
    return;
  }
  for (const listener of listeners) listener();
}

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
