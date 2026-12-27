// @vitest-environment happy-dom

import type { DoomerboardRowV1, SanitizedDesktopState } from "@touchgrass/contracts";
import { onlineManager, QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, expect, test, vi } from "vitest";

import * as receipt from "./usage-receipt";
import { PanelScreen } from "@/components/panel/panel-screen";
import { createBrowserSanitizedDesktopStateAdapter } from "@/dev/browser-sanitized-desktop-state-adapter";
import { previewComputerUsage } from "@/dev/preview-computers";
import type { DoomerboardPort, DoomerboardPortOutcome } from "@/native-state/doomerboard-query";
import {
  createSanitizedDesktopStateDelivery,
  type SanitizedDesktopStateDelivery,
} from "@/native-state/sanitized-desktop-state-delivery";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(async () => undefined) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => undefined) }));

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

type TestDoomerboardPort = DoomerboardPort & {
  changed: () => void;
  setScoreVersion: (version: number) => void;
};

function doomerboardPort(): TestDoomerboardPort {
  let receiveChange: (() => void) | undefined;
  let scoreVersion = 1;
  return {
    remove: vi.fn(async () => ({ ok: true as const, value: true })),
    add: vi.fn(async () => ({
      ok: true as const,
      value: { contractVersion: 1, status: "added" },
    })),
    read: vi.fn(async (_profileKey, selection) => ({
      ok: true as const,
      value: {
        contractVersion: 1,
        rows: [
          {
            displayName: `${selection.audience}-${selection.scope}-${selection.windowDays}-v${scoreVersion}`,
            rank: 1,
            tokenScore: 4_200_000,
            touchGrassId: "TG-7K4P9D",
          },
        ],
        status: "ready",
      },
    })),
    readComputers: vi.fn(async () => ({
      ok: true as const,
      value: { contractVersion: 1, status: "unavailable" },
    })),
    changed: () => receiveChange?.(),
    setScoreVersion: (version) => {
      scoreVersion = version;
    },
    subscribe: vi.fn(async (receive) => {
      receiveChange = receive;
      return { ok: true as const, value: () => undefined };
    }),
    subscribeFocus: vi.fn(async () => ({ ok: true as const, value: () => undefined })),
  };
}

function mutableStateDelivery(initialSnapshot: SanitizedDesktopState) {
  const subscribers = new Set<() => void>();
  let view: ReturnType<SanitizedDesktopStateDelivery["getSnapshot"]> = {
    phase: "ready",
    refreshing: false,
    snapshot: initialSnapshot,
  };
  return {
    delivery: {
      getSnapshot: () => view,
      requestRefresh: async () => undefined,
      subscribe: (notify) => {
        subscribers.add(notify);
        return () => subscribers.delete(notify);
      },
    } satisfies SanitizedDesktopStateDelivery,
    publish: (snapshot: SanitizedDesktopState) => {
      view = { phase: "ready", refreshing: false, snapshot };
      for (const subscriber of subscribers) subscriber();
    },
  };
}

test("provider revision notices do not keep the initial Doomerboard loading", async () => {
  const browser = createBrowserSanitizedDesktopStateAdapter(
    "current",
    () => new Date("2026-08-31T10:00:00.000Z"),
    undefined,
    "synced",
  );
  const initial = await browser.readSnapshot();
  if (!initial.ok) throw new Error("Missing browser snapshot");
  const state = mutableStateDelivery(initial.value as SanitizedDesktopState);
  const native = doomerboardPort();
  const read = native.read;
  native.read = vi.fn(
    (profileKey, selection, signal) =>
      new Promise<DoomerboardPortOutcome<unknown>>((resolve) => {
        const timer = setTimeout(() => {
          void read(profileKey, selection).then(resolve);
        }, 1_000);
        signal?.addEventListener(
          "abort",
          () => {
            clearTimeout(timer);
            resolve({ ok: false, fault: { code: "doomerboard-unavailable" } });
          },
          { once: true },
        );
      }),
  );
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-08-31T10:00:00.000Z"));
  render(
    <QueryClientProvider client={new QueryClient()}>
      <PanelScreen doomerboardPort={native} hasNativeRuntime stateDelivery={state.delivery} />
    </QueryClientProvider>,
  );
  await act(() => vi.advanceTimersByTimeAsync(0));
  expect(screen.getByRole("status", { name: "Loading Doomerboard" })).toBeTruthy();

  for (let notice = 0; notice < 10; notice += 1) {
    await act(() => vi.advanceTimersByTimeAsync(200));
    await act(async () => {
      native.changed();
      await vi.advanceTimersByTimeAsync(0);
    });
  }

  expect(screen.queryByRole("status", { name: "Loading Doomerboard" })).toBeNull();
  expect(screen.getByText("global-combined-1-v1")).toBeTruthy();
});

test("notices during a cached Doomerboard refresh join one follow-up read", async () => {
  const browser = createBrowserSanitizedDesktopStateAdapter(
    "current",
    () => new Date("2026-08-31T10:00:00.000Z"),
    undefined,
    "synced",
  );
  const initial = await browser.readSnapshot();
  if (!initial.ok) throw new Error("Missing browser snapshot");
  const state = mutableStateDelivery(initial.value as SanitizedDesktopState);
  const native = doomerboardPort();
  const read = native.read;
  let delayRefresh = false;
  native.read = vi.fn(async (profileKey, selection) => {
    const outcome = await read(profileKey, selection);
    if (
      delayRefresh &&
      selection.audience === "global" &&
      selection.scope === "combined" &&
      selection.windowDays === 1
    ) {
      await new Promise<void>((resolve) => setTimeout(resolve, 1_000));
    }
    return outcome;
  });
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-08-31T10:00:00.000Z"));
  render(
    <QueryClientProvider client={new QueryClient()}>
      <PanelScreen doomerboardPort={native} hasNativeRuntime stateDelivery={state.delivery} />
    </QueryClientProvider>,
  );
  await act(() => vi.advanceTimersByTimeAsync(1));
  expect(screen.getByText("global-combined-1-v1")).toBeTruthy();

  delayRefresh = true;
  native.setScoreVersion(2);
  await act(async () => {
    native.changed();
    await vi.advanceTimersByTimeAsync(200);
  });
  native.setScoreVersion(3);
  await act(async () => {
    native.changed();
    native.changed();
    native.changed();
    await vi.advanceTimersByTimeAsync(200);
  });
  expect(screen.getByText("global-combined-1-v1")).toBeTruthy();
  expect(screen.queryByRole("status", { name: "Loading Doomerboard" })).toBeNull();

  await act(() => vi.advanceTimersByTimeAsync(1_601));
  expect(screen.getByText("global-combined-1-v3")).toBeTruthy();
  expect(
    vi
      .mocked(native.read)
      .mock.calls.filter(
        ([, selection]) =>
          selection.audience === "global" &&
          selection.scope === "combined" &&
          selection.windowDays === 1,
      ),
  ).toHaveLength(3);
});

test.each(["revision", "reopen"] as const)(
  "a failed Doomerboard remains unavailable during a %s retry until scores arrive",
  async (trigger) => {
    const browser = createBrowserSanitizedDesktopStateAdapter(
      "current",
      () => new Date("2026-10-13T10:00:00.000Z"),
      undefined,
      "synced",
    );
    const initial = await browser.readSnapshot();
    if (!initial.ok) throw new Error("Missing browser snapshot");
    const state = mutableStateDelivery(initial.value as SanitizedDesktopState);
    const native = doomerboardPort();
    const read = native.read;
    let firstRead = true;
    native.read = vi.fn(async (profileKey, selection) => {
      if (firstRead) {
        firstRead = false;
        return { ok: true as const, value: { contractVersion: 1, status: "unavailable" } };
      }
      await new Promise<void>((resolve) => setTimeout(resolve, 1_000));
      return read(profileKey, selection);
    });
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-10-13T10:00:00.000Z"));
    const client = new QueryClient();
    const open = () =>
      render(
        <QueryClientProvider client={client}>
          <PanelScreen doomerboardPort={native} hasNativeRuntime stateDelivery={state.delivery} />
        </QueryClientProvider>,
      );
    const view = open();
    await act(() => vi.advanceTimersByTimeAsync(10));
    expect(screen.getByText("Leaderboard unavailable")).toBeTruthy();

    if (trigger === "revision") {
      await act(async () => {
        native.changed();
        await vi.advanceTimersByTimeAsync(10);
      });
    } else {
      view.unmount();
      open();
      await act(() => vi.advanceTimersByTimeAsync(10));
    }

    expect(screen.queryByRole("status", { name: "Loading Doomerboard" })).toBeNull();
    expect(screen.getByText("Leaderboard unavailable")).toBeTruthy();
    await act(() => vi.advanceTimersByTimeAsync(1_001));
    expect(screen.getByText("global-combined-1-v1")).toBeTruthy();
    expect(screen.queryByText("Leaderboard unavailable")).toBeNull();
  },
);

test("removing the last friend refreshes Friends and clears cached selections while Global stays intact", async () => {
  const native = doomerboardPort();
  const originalRead = native.read;
  let removed = false;
  native.read = vi.fn(async (profileKey, selection) => {
    if (selection.audience === "global") return originalRead(profileKey, selection);
    return {
      ok: true as const,
      value: {
        contractVersion: 1,
        status: "ready",
        rows: removed
          ? []
          : [
              { displayName: "You", rank: 1, tokenScore: 200, touchGrassId: "TG-7K4P9D" },
              { displayName: "Friend", rank: 2, tokenScore: 100, touchGrassId: "TG-234567" },
            ],
      },
    };
  });
  native.remove = vi.fn(async () => {
    removed = true;
    return { ok: true as const, value: true };
  });
  const stateDelivery = createSanitizedDesktopStateDelivery(
    createBrowserSanitizedDesktopStateAdapter(
      "current",
      () => new Date("2026-08-31T10:00:00.000Z"),
      undefined,
      "synced",
    ),
  );
  const client = new QueryClient();
  render(
    <QueryClientProvider client={client}>
      <PanelScreen doomerboardPort={native} hasNativeRuntime stateDelivery={stateDelivery} />
    </QueryClientProvider>,
  );
  await screen.findByText("global-combined-1-v1");
  await waitFor(() => expect(native.read).toHaveBeenCalledTimes(18));
  fireEvent.mouseDown(screen.getByRole("tab", { name: "Friends" }), { button: 0, ctrlKey: false });
  await screen.findByText("Friend");
  fireEvent.pointerDown(screen.getByRole("button", { name: "Friend actions for Friend" }), {
    button: 0,
    ctrlKey: false,
  });
  fireEvent.click(await screen.findByRole("menuitem", { name: "Remove friend" }));
  await screen.findByText("Your Leaderboard is lonely");
  expect(native.remove).toHaveBeenCalledExactlyOnceWith("TG-7K4P9D", "TG-234567");
  for (const query of client.getQueryCache().findAll({ queryKey: ["doomerboard", "TG-7K4P9D"] })) {
    if (query.queryKey[3] === "mine") {
      expect(
        query.state.data === undefined || JSON.stringify(query.state.data).includes('"rows":[]'),
      ).toBe(true);
    }
  }
  fireEvent.mouseDown(screen.getByRole("tab", { name: "Global" }), { button: 0, ctrlKey: false });
  expect(await screen.findByText("global-combined-1-v1")).toBeTruthy();
});

test("switching audience uses the prefetched Doomerboard", async () => {
  const native = doomerboardPort();
  const stateDelivery = createSanitizedDesktopStateDelivery(
    createBrowserSanitizedDesktopStateAdapter(
      "current",
      () => new Date("2026-08-31T10:00:00.000Z"),
      undefined,
      "synced",
    ),
  );
  const client = new QueryClient();

  render(
    <QueryClientProvider client={client}>
      <PanelScreen doomerboardPort={native} hasNativeRuntime stateDelivery={stateDelivery} />
    </QueryClientProvider>,
  );

  await screen.findByText("global-combined-1-v1");
  await waitFor(() => expect(native.read).toHaveBeenCalledTimes(18));

  fireEvent.mouseDown(screen.getByRole("tab", { name: "Friends" }), {
    button: 0,
    ctrlKey: false,
  });

  expect(await screen.findByText("mine-combined-1-v1")).toBeTruthy();
  expect(native.read).toHaveBeenCalledTimes(18);
});

test("audience intent prefetches before the current Doomerboard finishes", async () => {
  let announceCurrentRead!: () => void;
  let finishCurrentRead!: () => void;
  const currentReadStarted = new Promise<void>((resolve) => {
    announceCurrentRead = resolve;
  });
  const currentReadFinished = new Promise<void>((resolve) => {
    finishCurrentRead = resolve;
  });
  const native = doomerboardPort();
  const read = native.read;
  native.read = vi.fn(async (profileKey, selection) => {
    if (
      selection.audience === "global" &&
      selection.scope === "combined" &&
      selection.windowDays === 1
    ) {
      announceCurrentRead();
      await currentReadFinished;
    }
    return read(profileKey, selection);
  });
  const stateDelivery = createSanitizedDesktopStateDelivery(
    createBrowserSanitizedDesktopStateAdapter(
      "current",
      () => new Date("2026-08-31T10:00:00.000Z"),
      undefined,
      "synced",
    ),
  );

  render(
    <QueryClientProvider client={new QueryClient()}>
      <PanelScreen doomerboardPort={native} hasNativeRuntime stateDelivery={stateDelivery} />
    </QueryClientProvider>,
  );

  await currentReadStarted;
  try {
    fireEvent.pointerEnter(screen.getByRole("tab", { name: "Friends" }));
    await waitFor(() =>
      expect(native.read).toHaveBeenCalledWith(
        "TG-7K4P9D",
        { audience: "mine", scope: "combined", windowDays: 1 },
        expect.any(AbortSignal),
      ),
    );
    fireEvent.focus(screen.getByRole("tab", { name: "Friends" }));
    const intendedReads = vi
      .mocked(native.read)
      .mock.calls.filter(
        ([, selection]) =>
          selection.audience === "mine" &&
          selection.scope === "combined" &&
          selection.windowDays === 1,
      );
    expect(intendedReads).toHaveLength(1);
  } finally {
    finishCurrentRead();
  }
});

test("switching to a pending Doomerboard shows a skeleton until its scores arrive", async () => {
  let announcePendingSelection!: () => void;
  let finishPendingSelection!: () => void;
  const pendingSelectionStarted = new Promise<void>((resolve) => {
    announcePendingSelection = resolve;
  });
  const pendingSelectionFinished = new Promise<void>((resolve) => {
    finishPendingSelection = resolve;
  });
  const native = doomerboardPort();
  const read = native.read;
  let announced = false;
  native.read = vi.fn(async (profileKey, selection) => {
    if (
      selection.audience === "mine" &&
      selection.scope === "combined" &&
      selection.windowDays === 1
    ) {
      if (!announced) {
        announced = true;
        announcePendingSelection();
      }
      await pendingSelectionFinished;
    }
    return read(profileKey, selection);
  });
  const stateDelivery = createSanitizedDesktopStateDelivery(
    createBrowserSanitizedDesktopStateAdapter(
      "current",
      () => new Date("2026-08-31T10:00:00.000Z"),
      undefined,
      "synced",
    ),
  );

  render(
    <QueryClientProvider client={new QueryClient()}>
      <PanelScreen doomerboardPort={native} hasNativeRuntime stateDelivery={stateDelivery} />
    </QueryClientProvider>,
  );

  await screen.findByText("global-combined-1-v1");
  await pendingSelectionStarted;
  fireEvent.mouseDown(screen.getByRole("tab", { name: "Friends" }), {
    button: 0,
    ctrlKey: false,
  });

  expect(screen.getByRole("status", { name: "Loading Doomerboard" })).toBeTruthy();
  expect(screen.queryByText("Your Leaderboard is lonely")).toBeNull();
  expect(screen.queryByText("Leaderboard unavailable")).toBeNull();

  finishPendingSelection();
  expect(await screen.findByText("mine-combined-1-v1")).toBeTruthy();
});

test("returning to a pending selection reuses its native read", async () => {
  let announcePendingSelection!: () => void;
  let finishPendingSelection!: () => void;
  const pendingSelectionStarted = new Promise<void>((resolve) => {
    announcePendingSelection = resolve;
  });
  const pendingSelectionFinished = new Promise<void>((resolve) => {
    finishPendingSelection = resolve;
  });
  const native = doomerboardPort();
  const read = native.read;
  let announced = false;
  native.read = vi.fn(async (profileKey, selection) => {
    if (
      selection.audience === "mine" &&
      selection.scope === "combined" &&
      selection.windowDays === 1
    ) {
      if (!announced) {
        announced = true;
        announcePendingSelection();
      }
      await pendingSelectionFinished;
    }
    return read(profileKey, selection);
  });
  const stateDelivery = createSanitizedDesktopStateDelivery(
    createBrowserSanitizedDesktopStateAdapter(
      "current",
      () => new Date("2026-08-31T10:00:00.000Z"),
      undefined,
      "synced",
    ),
  );

  render(
    <QueryClientProvider client={new QueryClient()}>
      <PanelScreen doomerboardPort={native} hasNativeRuntime stateDelivery={stateDelivery} />
    </QueryClientProvider>,
  );

  await screen.findByText("global-combined-1-v1");
  await pendingSelectionStarted;
  fireEvent.mouseDown(screen.getByRole("tab", { name: "Friends" }), {
    button: 0,
    ctrlKey: false,
  });
  fireEvent.mouseDown(screen.getByRole("tab", { name: "Global" }), {
    button: 0,
    ctrlKey: false,
  });
  fireEvent.mouseDown(screen.getByRole("tab", { name: "Friends" }), {
    button: 0,
    ctrlKey: false,
  });

  finishPendingSelection();
  expect(await screen.findByText("mine-combined-1-v1")).toBeTruthy();
  const pendingReads = vi
    .mocked(native.read)
    .mock.calls.filter(
      ([, selection]) =>
        selection.audience === "mine" &&
        selection.scope === "combined" &&
        selection.windowDays === 1,
    );
  expect(pendingReads).toHaveLength(1);
});

test("a native revision refreshes only the active Doomerboard", async () => {
  const native = doomerboardPort();
  const stateDelivery = createSanitizedDesktopStateDelivery(
    createBrowserSanitizedDesktopStateAdapter(
      "current",
      () => new Date("2026-08-31T10:00:00.000Z"),
      undefined,
      "synced",
    ),
  );

  render(
    <QueryClientProvider client={new QueryClient()}>
      <PanelScreen doomerboardPort={native} hasNativeRuntime stateDelivery={stateDelivery} />
    </QueryClientProvider>,
  );
  await screen.findByText("global-combined-1-v1");
  await waitFor(() => expect(native.read).toHaveBeenCalledTimes(18));

  native.setScoreVersion(2);
  native.changed();

  expect(await screen.findByText("global-combined-1-v2")).toBeTruthy();
  await waitFor(() => expect(native.read).toHaveBeenCalledTimes(19));

  fireEvent.mouseDown(screen.getByRole("tab", { name: "Friends" }), {
    button: 0,
    ctrlKey: false,
  });

  expect(await screen.findByText("mine-combined-1-v2")).toBeTruthy();
  await waitFor(() => expect(native.read).toHaveBeenCalledTimes(20));
});

test("a late prefetch cannot replace a newer Doomerboard revision", async () => {
  let announceOldPrefetch!: () => void;
  let finishOldPrefetch!: () => void;
  const oldPrefetchStarted = new Promise<void>((resolve) => {
    announceOldPrefetch = resolve;
  });
  const oldPrefetchFinished = new Promise<void>((resolve) => {
    finishOldPrefetch = resolve;
  });
  const native = doomerboardPort();
  const read = native.read;
  let oldPrefetchPending = true;
  native.read = vi.fn(async (profileKey, selection) => {
    const outcome = await read(profileKey, selection);
    if (
      oldPrefetchPending &&
      selection.audience === "mine" &&
      selection.scope === "combined" &&
      selection.windowDays === 1
    ) {
      oldPrefetchPending = false;
      announceOldPrefetch();
      await oldPrefetchFinished;
    }
    return outcome;
  });
  const stateDelivery = createSanitizedDesktopStateDelivery(
    createBrowserSanitizedDesktopStateAdapter(
      "current",
      () => new Date("2026-08-31T10:00:00.000Z"),
      undefined,
      "synced",
    ),
  );

  render(
    <QueryClientProvider client={new QueryClient()}>
      <PanelScreen doomerboardPort={native} hasNativeRuntime stateDelivery={stateDelivery} />
    </QueryClientProvider>,
  );

  await screen.findByText("global-combined-1-v1");
  await oldPrefetchStarted;
  native.setScoreVersion(2);
  native.changed();
  expect(await screen.findByText("global-combined-1-v2")).toBeTruthy();

  finishOldPrefetch();
  fireEvent.mouseDown(screen.getByRole("tab", { name: "Friends" }), {
    button: 0,
    ctrlKey: false,
  });

  expect(await screen.findByText("mine-combined-1-v2")).toBeTruthy();
  expect(screen.queryByText("mine-combined-1-v1")).toBeNull();
});

test("a revision before prefetch starts still warms the new revision", async () => {
  let announceFirstRead!: () => void;
  let finishFirstRead!: () => void;
  const firstReadStarted = new Promise<void>((resolve) => {
    announceFirstRead = resolve;
  });
  const firstReadFinished = new Promise<void>((resolve) => {
    finishFirstRead = resolve;
  });
  const native = doomerboardPort();
  const read = native.read;
  let firstReadPending = true;
  native.read = vi.fn(async (profileKey, selection) => {
    if (firstReadPending) {
      firstReadPending = false;
      announceFirstRead();
      await firstReadFinished;
    }
    return read(profileKey, selection);
  });
  const stateDelivery = createSanitizedDesktopStateDelivery(
    createBrowserSanitizedDesktopStateAdapter(
      "current",
      () => new Date("2026-08-31T10:00:00.000Z"),
      undefined,
      "synced",
    ),
  );

  render(
    <QueryClientProvider client={new QueryClient()}>
      <PanelScreen doomerboardPort={native} hasNativeRuntime stateDelivery={stateDelivery} />
    </QueryClientProvider>,
  );

  await firstReadStarted;
  native.setScoreVersion(2);
  native.changed();
  finishFirstRead();

  expect(await screen.findByText("global-combined-1-v2")).toBeTruthy();
  await waitFor(() => expect(native.read).toHaveBeenCalledTimes(19));
});

test("StrictMode effect replay still prefetches every selection", async () => {
  let announceFirstRead!: () => void;
  let finishFirstRead!: () => void;
  const firstReadStarted = new Promise<void>((resolve) => {
    announceFirstRead = resolve;
  });
  const firstReadFinished = new Promise<void>((resolve) => {
    finishFirstRead = resolve;
  });
  const native = doomerboardPort();
  const read = native.read;
  let firstReadPending = true;
  native.read = vi.fn(async (profileKey, selection) => {
    if (firstReadPending) {
      firstReadPending = false;
      announceFirstRead();
      await firstReadFinished;
    }
    return read(profileKey, selection);
  });
  const stateDelivery = createSanitizedDesktopStateDelivery(
    createBrowserSanitizedDesktopStateAdapter(
      "current",
      () => new Date("2026-08-31T10:00:00.000Z"),
      undefined,
      "synced",
    ),
  );

  render(
    <StrictMode>
      <QueryClientProvider client={new QueryClient()}>
        <PanelScreen doomerboardPort={native} hasNativeRuntime stateDelivery={stateDelivery} />
      </QueryClientProvider>
    </StrictMode>,
  );

  await firstReadStarted;
  finishFirstRead();
  await screen.findByText("global-combined-1-v1");
  await waitFor(() => expect(native.read).toHaveBeenCalledTimes(18));
  fireEvent.mouseDown(screen.getByRole("tab", { name: "Friends" }), {
    button: 0,
    ctrlKey: false,
  });
  expect(await screen.findByText("mine-combined-1-v1")).toBeTruthy();
  expect(native.read).toHaveBeenCalledTimes(18);
});

test("a Profile change discards reads from the previous prefetch", async () => {
  const browser = createBrowserSanitizedDesktopStateAdapter(
    "current",
    () => new Date("2026-08-31T10:00:00.000Z"),
    undefined,
    "synced",
  );
  const initial = await browser.readSnapshot();
  if (!initial.ok) throw new Error("Missing browser snapshot");
  const firstSnapshot = initial.value as SanitizedDesktopState;
  if (firstSnapshot.profile.status !== "ready") throw new Error("Missing ready Profile");
  const secondProfileKey = "TG-765432";
  const secondSnapshot: SanitizedDesktopState = {
    ...firstSnapshot,
    profile: {
      ...firstSnapshot.profile,
      displayName: "Second Profile",
      touchGrassId: secondProfileKey,
    },
    revision: "3",
  };
  const returnedSnapshot: SanitizedDesktopState = { ...firstSnapshot, revision: "4" };
  const state = mutableStateDelivery(firstSnapshot);
  let activeProfile = firstSnapshot.profile.touchGrassId;
  let announceOldPrefetch!: () => void;
  let finishOldPrefetch!: () => void;
  let announceOldPrefetchResult!: () => void;
  const oldPrefetchStarted = new Promise<void>((resolve) => {
    announceOldPrefetch = resolve;
  });
  const oldPrefetchFinished = new Promise<void>((resolve) => {
    finishOldPrefetch = resolve;
  });
  const oldPrefetchResult = new Promise<void>((resolve) => {
    announceOldPrefetchResult = resolve;
  });
  const native = doomerboardPort();
  let oldPrefetchPending = true;
  native.read = vi.fn(async (_profileKey, selection) => {
    const isOldPrefetch =
      oldPrefetchPending &&
      selection.audience === "mine" &&
      selection.scope === "combined" &&
      selection.windowDays === 1;
    if (isOldPrefetch) {
      oldPrefetchPending = false;
      announceOldPrefetch();
      await oldPrefetchFinished;
    }
    const outcome = {
      ok: true as const,
      value: {
        contractVersion: 1,
        rows: [
          {
            displayName: `${activeProfile}-${selection.audience}-${selection.scope}-${selection.windowDays}`,
            rank: 1,
            tokenScore: 4_200_000,
            touchGrassId: activeProfile,
          },
        ],
        status: "ready" as const,
      },
    };
    if (isOldPrefetch) announceOldPrefetchResult();
    return outcome;
  });

  render(
    <QueryClientProvider client={new QueryClient()}>
      <PanelScreen doomerboardPort={native} hasNativeRuntime stateDelivery={state.delivery} />
    </QueryClientProvider>,
  );

  await screen.findByText(`${activeProfile}-global-combined-1`);
  await oldPrefetchStarted;
  activeProfile = secondProfileKey;
  state.publish(secondSnapshot);
  await screen.findByText(`${secondProfileKey}-global-combined-1`);

  finishOldPrefetch();
  await oldPrefetchResult;
  activeProfile = firstSnapshot.profile.touchGrassId;
  state.publish(returnedSnapshot);
  await screen.findByText(`${activeProfile}-global-combined-1`);
  fireEvent.mouseDown(screen.getByRole("tab", { name: "Friends" }), {
    button: 0,
    ctrlKey: false,
  });

  expect(await screen.findByText(`${activeProfile}-mine-combined-1`)).toBeTruthy();
  expect(screen.queryByText(`${secondProfileKey}-mine-combined-1`)).toBeNull();
});

test("Add Tokenmaxxer discards a pending Mine result before selecting it", async () => {
  let announceOldMineRead!: () => void;
  let finishOldMineRead!: () => void;
  const oldMineReadStarted = new Promise<void>((resolve) => {
    announceOldMineRead = resolve;
  });
  const oldMineReadFinished = new Promise<void>((resolve) => {
    finishOldMineRead = resolve;
  });
  const native = doomerboardPort();
  let scoreVersion = 1;
  let oldMineReadPending = true;
  native.add = vi.fn(async () => {
    scoreVersion = 2;
    return {
      ok: true as const,
      value: { contractVersion: 1, status: "added" },
    };
  });
  native.read = vi.fn(async (_profileKey, selection) => {
    const oldMineRead =
      oldMineReadPending &&
      selection.audience === "mine" &&
      selection.scope === "combined" &&
      selection.windowDays === 1;
    const readVersion = scoreVersion;
    if (oldMineRead) {
      oldMineReadPending = false;
      announceOldMineRead();
      await oldMineReadFinished;
    }
    return {
      ok: true as const,
      value: {
        contractVersion: 1,
        rows: [
          {
            displayName: `mutation-result-v${readVersion}`,
            rank: 1,
            tokenScore: 4_200_000,
            touchGrassId: "TG-7K4P9D",
          },
        ],
        status: "ready" as const,
      },
    };
  });
  const stateDelivery = createSanitizedDesktopStateDelivery(
    createBrowserSanitizedDesktopStateAdapter(
      "current",
      () => new Date("2026-08-31T10:00:00.000Z"),
      undefined,
      "synced",
    ),
  );

  render(
    <QueryClientProvider client={new QueryClient()}>
      <PanelScreen doomerboardPort={native} hasNativeRuntime stateDelivery={stateDelivery} />
    </QueryClientProvider>,
  );

  await screen.findByText("mutation-result-v1");
  await oldMineReadStarted;
  fireEvent.pointerDown(screen.getByRole("button", { name: "Open panel menu" }), {
    button: 0,
    ctrlKey: false,
  });
  fireEvent.click(await screen.findByRole("menuitem", { name: "Add a friend…" }));
  fireEvent.change(screen.getByLabelText("TouchGrass ID"), {
    target: { value: "TG-234567" },
  });
  const submit = screen.getByRole("button", { name: "Add friend" }).closest("form");
  if (submit === null) throw new Error("Missing Add Tokenmaxxer form");
  fireEvent.submit(submit);

  await waitFor(() => expect(native.add).toHaveBeenCalledOnce());
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  finishOldMineRead();

  expect(await screen.findByText("mutation-result-v2")).toBeTruthy();
  expect(screen.queryByText("mutation-result-v1")).toBeNull();
});

test("Add Tokenmaxxer refreshes Mine when Mine is already selected", async () => {
  const native = doomerboardPort();
  native.add = vi.fn(async () => {
    native.setScoreVersion(2);
    return {
      ok: true as const,
      value: { contractVersion: 1, status: "added" },
    };
  });
  const stateDelivery = createSanitizedDesktopStateDelivery(
    createBrowserSanitizedDesktopStateAdapter(
      "current",
      () => new Date("2026-08-31T10:00:00.000Z"),
      undefined,
      "synced",
    ),
  );

  render(
    <QueryClientProvider client={new QueryClient()}>
      <PanelScreen doomerboardPort={native} hasNativeRuntime stateDelivery={stateDelivery} />
    </QueryClientProvider>,
  );

  await screen.findByText("global-combined-1-v1");
  fireEvent.mouseDown(screen.getByRole("tab", { name: "Friends" }), {
    button: 0,
    ctrlKey: false,
  });
  await screen.findByText("mine-combined-1-v1");
  fireEvent.pointerDown(screen.getByRole("button", { name: "Open panel menu" }), {
    button: 0,
    ctrlKey: false,
  });
  fireEvent.click(await screen.findByRole("menuitem", { name: "Add a friend…" }));
  fireEvent.change(screen.getByLabelText("TouchGrass ID"), {
    target: { value: "TG-234567" },
  });
  const submit = screen.getByRole("button", { name: "Add friend" }).closest("form");
  if (submit === null) throw new Error("Missing Add Tokenmaxxer form");
  fireEvent.submit(submit);

  expect(await screen.findByText("mine-combined-1-v2")).toBeTruthy();
  expect(screen.queryByText("mine-combined-1-v1")).toBeNull();
});

test("Add Tokenmaxxer refreshes the completion Ranking Day after UTC midnight", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  vi.setSystemTime(new Date("2026-08-31T23:59:59.000Z"));
  const native = doomerboardPort();
  native.add = vi.fn(async () => {
    vi.setSystemTime(new Date("2026-09-01T00:00:01.000Z"));
    native.setScoreVersion(2);
    return {
      ok: true as const,
      value: { contractVersion: 1, status: "added" },
    };
  });
  const stateDelivery = createSanitizedDesktopStateDelivery(
    createBrowserSanitizedDesktopStateAdapter(
      "current",
      () => new Date("2026-08-31T23:59:59.000Z"),
      undefined,
      "synced",
    ),
  );

  render(
    <QueryClientProvider client={new QueryClient()}>
      <PanelScreen doomerboardPort={native} hasNativeRuntime stateDelivery={stateDelivery} />
    </QueryClientProvider>,
  );

  await screen.findByText("global-combined-1-v1");
  fireEvent.mouseDown(screen.getByRole("tab", { name: "Friends" }), {
    button: 0,
    ctrlKey: false,
  });
  await screen.findByText("mine-combined-1-v1");
  fireEvent.pointerDown(screen.getByRole("button", { name: "Open panel menu" }), {
    button: 0,
    ctrlKey: false,
  });
  fireEvent.click(await screen.findByRole("menuitem", { name: "Add a friend…" }));
  fireEvent.change(screen.getByLabelText("TouchGrass ID"), {
    target: { value: "TG-234567" },
  });
  const submit = screen.getByRole("button", { name: "Add friend" }).closest("form");
  if (submit === null) throw new Error("Missing Add Tokenmaxxer form");
  fireEvent.submit(submit);

  expect(await screen.findByText("mine-combined-1-v2")).toBeTruthy();
  expect(screen.queryByText("mine-combined-1-v1")).toBeNull();
});

test("Add Tokenmaxxer ignores a delayed completion after the Profile changes", async () => {
  const browser = createBrowserSanitizedDesktopStateAdapter(
    "current",
    () => new Date("2026-08-31T10:00:00.000Z"),
    undefined,
    "synced",
  );
  const initial = await browser.readSnapshot();
  if (!initial.ok) throw new Error("Missing browser snapshot");
  const firstSnapshot = initial.value as SanitizedDesktopState;
  if (firstSnapshot.profile.status !== "ready") throw new Error("Missing ready Profile");
  const firstProfileKey = firstSnapshot.profile.touchGrassId;
  const secondProfileKey = "TG-765432";
  const secondSnapshot: SanitizedDesktopState = {
    ...firstSnapshot,
    profile: {
      ...firstSnapshot.profile,
      displayName: "Second Profile",
      touchGrassId: secondProfileKey,
    },
    revision: "3",
  };
  const state = mutableStateDelivery(firstSnapshot);
  let releaseAdd!: () => void;
  const addReleased = new Promise<void>((resolve) => {
    releaseAdd = resolve;
  });
  let announceHandlerTurn!: () => void;
  const handlerHadTurn = new Promise<void>((resolve) => {
    announceHandlerTurn = resolve;
  });
  const native = doomerboardPort();
  native.add = vi.fn(async () => {
    await addReleased;
    setTimeout(announceHandlerTurn, 0);
    return {
      ok: true as const,
      value: { contractVersion: 1, status: "added" },
    };
  });
  const client = new QueryClient();

  render(
    <QueryClientProvider client={client}>
      <PanelScreen doomerboardPort={native} hasNativeRuntime stateDelivery={state.delivery} />
    </QueryClientProvider>,
  );

  await screen.findByText("global-combined-1-v1");
  fireEvent.pointerDown(screen.getByRole("button", { name: "Open panel menu" }), {
    button: 0,
    ctrlKey: false,
  });
  fireEvent.click(await screen.findByRole("menuitem", { name: "Add a friend…" }));
  fireEvent.change(screen.getByLabelText("TouchGrass ID"), {
    target: { value: "TG-234567" },
  });
  const submit = screen.getByRole("button", { name: "Add friend" }).closest("form");
  if (submit === null) throw new Error("Missing Add Tokenmaxxer form");
  fireEvent.submit(submit);
  await waitFor(() => expect(native.add).toHaveBeenCalledOnce());
  expect(native.add).toHaveBeenCalledWith(firstProfileKey, "TG-234567");

  state.publish(secondSnapshot);
  await screen.findByText("global-combined-1-v1");
  await waitFor(() =>
    expect(client.getQueryCache().findAll({ queryKey: ["doomerboard", firstProfileKey] })).toEqual(
      [],
    ),
  );

  releaseAdd();
  await handlerHadTurn;

  expect(client.getQueryCache().findAll({ queryKey: ["doomerboard", firstProfileKey] })).toEqual(
    [],
  );
  expect(screen.getByRole("tab", { name: "Global" }).getAttribute("data-state")).toBe("active");
});

test("Add Tokenmaxxer ignores a Profile change while Mine cancellation is pending", async () => {
  const browser = createBrowserSanitizedDesktopStateAdapter(
    "current",
    () => new Date("2026-08-31T10:00:00.000Z"),
    undefined,
    "synced",
  );
  const initial = await browser.readSnapshot();
  if (!initial.ok) throw new Error("Missing browser snapshot");
  const firstSnapshot = initial.value as SanitizedDesktopState;
  if (firstSnapshot.profile.status !== "ready") throw new Error("Missing ready Profile");
  const firstProfileKey = firstSnapshot.profile.touchGrassId;
  const secondSnapshot: SanitizedDesktopState = {
    ...firstSnapshot,
    profile: {
      ...firstSnapshot.profile,
      displayName: "Second Profile",
      touchGrassId: "TG-765432",
    },
    revision: "3",
  };
  const state = mutableStateDelivery(firstSnapshot);
  const native = doomerboardPort();
  const client = new QueryClient();

  render(
    <QueryClientProvider client={client}>
      <PanelScreen doomerboardPort={native} hasNativeRuntime stateDelivery={state.delivery} />
    </QueryClientProvider>,
  );

  await screen.findByText("global-combined-1-v1");
  await waitFor(() => expect(native.read).toHaveBeenCalledTimes(18));

  let announceCancellation!: () => void;
  const cancellationStarted = new Promise<void>((resolve) => {
    announceCancellation = resolve;
  });
  let releaseCancellation!: () => void;
  const cancellationReleased = new Promise<void>((resolve) => {
    releaseCancellation = resolve;
  });
  let announceHandlerTurn!: () => void;
  const handlerHadTurn = new Promise<void>((resolve) => {
    announceHandlerTurn = resolve;
  });
  const cancelQueries = client.cancelQueries.bind(client);
  let delayNextCancellation = true;
  vi.spyOn(client, "cancelQueries").mockImplementation(async (...args) => {
    const result = await cancelQueries(...args);
    if (delayNextCancellation) {
      delayNextCancellation = false;
      announceCancellation();
      await cancellationReleased;
      setTimeout(announceHandlerTurn, 0);
    }
    return result;
  });

  fireEvent.pointerDown(screen.getByRole("button", { name: "Open panel menu" }), {
    button: 0,
    ctrlKey: false,
  });
  fireEvent.click(await screen.findByRole("menuitem", { name: "Add a friend…" }));
  fireEvent.change(screen.getByLabelText("TouchGrass ID"), {
    target: { value: "TG-234567" },
  });
  const submit = screen.getByRole("button", { name: "Add friend" }).closest("form");
  if (submit === null) throw new Error("Missing Add Tokenmaxxer form");
  fireEvent.submit(submit);
  await cancellationStarted;

  state.publish(secondSnapshot);
  await screen.findByRole("button", { name: "Copy TouchGrass ID TG-765432" });
  releaseCancellation();
  await handlerHadTurn;

  expect(client.getQueryCache().findAll({ queryKey: ["doomerboard", firstProfileKey] })).toEqual(
    [],
  );
  expect(screen.getByRole("tab", { name: "Global" }).getAttribute("data-state")).toBe("active");
});

const selfRow = { displayName: "You", touchGrassId: "TG-7K4P9D", rank: 1 };

async function renderSyncingPanel(native: DoomerboardPort) {
  const browser = createBrowserSanitizedDesktopStateAdapter(
    "current",
    () => new Date(),
    undefined,
    "pending",
  );
  const initial = await browser.readSnapshot();
  if (!initial.ok) throw new Error("Missing browser snapshot");
  const snapshot = initial.value as SanitizedDesktopState;
  const state = mutableStateDelivery(snapshot);
  render(
    <QueryClientProvider client={new QueryClient()}>
      <PanelScreen doomerboardPort={native} hasNativeRuntime stateDelivery={state.delivery} />
    </QueryClientProvider>,
  );
  return { snapshot, state };
}

test.each(["server", "local"] as const)(
  "a delayed refresh keeps the %s price and its original format until recovery",
  async (source) => {
    const native = doomerboardPort();
    let price: number | null = source === "server" ? 663.65 : null;
    let tokenScore = 1_200_000_000;
    let delay: Promise<void> | undefined;
    native.read = vi.fn(async () => {
      await delay;
      return {
        ok: true as const,
        value: {
          contractVersion: 1,
          status: "ready",
          rows: [{ ...selfRow, tokenScore, apiEquivalentCostUsd: price }],
        },
      };
    });
    const { snapshot, state } = await renderSyncingPanel(native);
    const today = snapshot.combinedUsage.today;
    if (today.availability === "unavailable") throw new Error("Missing usage");
    const total = { ...today, observedTokens: tokenScore, apiEquivalentCostUsd: 663.65 };
    await act(async () =>
      state.publish({
        ...snapshot,
        combinedUsage: { ...snapshot.combinedUsage, today: total },
      }),
    );
    const card = within(await screen.findByRole("article"));
    expect(await card.findByText("≈ $663.65")).toBeTruthy();
    await waitFor(() => expect(native.read).toHaveBeenCalledTimes(18));
    let finish!: () => void;
    delay = new Promise<void>((resolve) => {
      finish = resolve;
    });
    tokenScore = 1_900_000_000;
    price = null;
    const refresh = vi.spyOn(state.delivery, "requestRefresh").mockImplementation(async () => {
      native.changed();
    });
    fireEvent.pointerDown(screen.getByRole("button", { name: "Open panel menu" }), {
      button: 0,
      ctrlKey: false,
    });
    fireEvent.click(await screen.findByRole("menuitem", { name: "Refresh now" }));
    await waitFor(() => expect(refresh).toHaveBeenCalledOnce());
    await waitFor(() => expect(native.read).toHaveBeenCalledTimes(19));
    expect(card.getByText("1.2B")).toBeTruthy();
    expect(card.getByText("≈ $663.65")).toBeTruthy();
    finish();
    expect(await card.findByText("1.9B")).toBeTruthy();
    expect(card.getByText("≈ $663.65")).toBeTruthy();
    expect(card.getByLabelText("Estimated API-equivalent cost ≈ $663.65")).toBeTruthy();
    tokenScore = 1_200_000_000;
    await act(async () => native.changed());
    expect(await card.findByText("1.2B")).toBeTruthy();
    expect(card.getByText("≈ $663.65")).toBeTruthy();
    price = 664.25;
    await act(async () => native.changed());
    expect(await card.findByText("≈ $664.25")).toBeTruthy();
    expect(card.queryByText("≈ $663.65")).toBeNull();
  },
);

test("partial public prices cannot displace a complete price before a new full price arrives", async () => {
  const native = doomerboardPort();
  let apiEquivalentCostUsd: number | null = 663.65;
  let apiEquivalentCostCoveragePercent: number | null = null;
  let tokenScore = 1_200_000_000;
  native.read = vi.fn(async () => ({
    ok: true as const,
    value: {
      contractVersion: 1,
      status: "ready",
      rows: [{ ...selfRow, tokenScore, apiEquivalentCostUsd, apiEquivalentCostCoveragePercent }],
    },
  }));
  const { snapshot, state } = await renderSyncingPanel(native);
  expect(await screen.findByText("≈ $663.65")).toBeTruthy();
  await waitFor(() => expect(native.read).toHaveBeenCalledTimes(18));
  apiEquivalentCostUsd = 90.47;
  apiEquivalentCostCoveragePercent = 14.25;
  tokenScore = 1_900_000_000;
  await act(async () => native.changed());
  const card = within(screen.getByRole("article"));
  expect(await card.findByText("1.9B")).toBeTruthy();
  expect(card.getByText("≈ $663.65")).toBeTruthy();
  await act(async () => native.changed());
  await waitFor(() => expect(native.read).toHaveBeenCalledTimes(20));
  expect(card.getByText("≈ $663.65")).toBeTruthy();
  const settled = { ...snapshot, sync: { ...snapshot.sync, status: "synced" as const } };
  await act(async () => state.publish(settled));
  expect(card.getByText("≈ $663.65")).toBeTruthy();
  expect(card.queryByText(/90\.47|14%/)).toBeNull();
  tokenScore = 14_800_000;
  await act(async () => native.changed());
  expect(await card.findByText("≈ $44.86")).toBeTruthy();
  apiEquivalentCostCoveragePercent = 100;
  apiEquivalentCostUsd = 45;
  await act(async () => native.changed());
  expect(await card.findByText("≈ $45.00")).toBeTruthy();
});

test("matching local and public daily prices replace a cached estimate even with unpriced days", async () => {
  const native = doomerboardPort();
  let row: DoomerboardRowV1 = {
    ...selfRow,
    tokenScore: 200,
    apiEquivalentCostUsd: 52,
    apiEquivalentCostCoveragePercent: 100,
  };
  native.read = vi.fn(async () => ({
    ok: true as const,
    value: { contractVersion: 1, status: "ready", rows: [row] },
  }));
  const { snapshot, state } = await renderSyncingPanel(native);
  const today = snapshot.combinedUsage.today;
  if (today.availability === "unavailable") throw new Error("Missing usage");
  const card = within(await screen.findByRole("article"));
  expect(await card.findByText("≈ $52.00")).toBeTruthy();
  await waitFor(() => expect(native.read).toHaveBeenCalledTimes(18));
  row = {
    ...row,
    tokenScore: 400,
    apiEquivalentCostUsd: 75.14,
    apiEquivalentCostCoveragePercent: 80,
  };
  const total = {
    ...today,
    observedTokens: 400,
    apiEquivalentCostUsd: 75.14,
    apiEquivalentCostQuality: "modeled" as const,
    apiEquivalentCostCoveragePercent: 80,
  };
  await act(async () =>
    state.publish({ ...snapshot, combinedUsage: { ...snapshot.combinedUsage, today: total } }),
  );
  await act(async () => native.changed());
  expect(await card.findByText("≈ $75.14")).toBeTruthy();

  // A later read can lose its price before either score changes.
  row = {
    ...row,
    displayName: "Updated",
    apiEquivalentCostUsd: null,
    apiEquivalentCostCoveragePercent: null,
  };
  await act(async () => native.changed());
  expect(await card.findByText("Updated")).toBeTruthy();
  expect(card.getByText("≈ $75.14")).toBeTruthy();
  await act(async () =>
    state.publish({
      ...snapshot,
      combinedUsage: {
        ...snapshot.combinedUsage,
        today: { ...total, observedTokens: 500, apiEquivalentCostUsd: 82 },
      },
    }),
  );
  expect(card.getByText("≈ $75.14")).toBeTruthy();
  row = {
    ...row,
    tokenScore: 500,
    apiEquivalentCostUsd: 82,
    apiEquivalentCostCoveragePercent: 100,
  };
  await act(async () => native.changed());
  expect(await card.findByText("≈ $82.00")).toBeTruthy();
});

test("a partial estimate keeps the same format and never borrows another person's price", async () => {
  const native = doomerboardPort();
  let price: number | null = 8.26;
  let profileTokens = 14_800_000;
  native.readComputers = vi.fn(async () => {
    if (previewComputerUsage.status !== "ready") throw new Error("Missing preview usage");
    return {
      ok: true as const,
      value: {
        ...previewComputerUsage,
        total: previewComputerUsage.total.map((row) =>
          row.scope === "combined" && row.windowDays === 1
            ? {
                ...row,
                observedTokens: profileTokens,
                apiEquivalentCostUsd: price,
                apiEquivalentCostCoveragePercent: price == null ? null : 14.25,
              }
            : row,
        ),
      },
    };
  });
  native.read = vi.fn(async () => ({
    ok: true as const,
    value: {
      contractVersion: 1,
      status: "ready",
      rows: [
        {
          ...selfRow,
          tokenScore: 14_800_000,
          apiEquivalentCostUsd: price,
          apiEquivalentCostCoveragePercent: price == null ? null : 14.25,
        },
        {
          ...selfRow,
          rank: 2,
          touchGrassId: "TG-234567",
          tokenScore: 14_800_000,
          apiEquivalentCostUsd: price,
          apiEquivalentCostCoveragePercent: price == null ? null : 99.96,
        },
      ],
    },
  }));
  await renderSyncingPanel(native);
  expect(await screen.findByText("≈ $44.86")).toBeTruthy();
  expect(await screen.findByText("≈ $44.86 API equivalent · 2 computers")).toBeTruthy();
  expect(screen.getByText("≈ $8.26")).toBeTruthy();
  await waitFor(() => expect(native.read).toHaveBeenCalledTimes(18));
  price = null;
  await act(async () => native.changed());
  await waitFor(() => expect(native.read).toHaveBeenCalledTimes(19));
  expect(screen.getByText("≈ $8.26")).toBeTruthy();
  expect(screen.getByText("≈ $44.86 API equivalent · 2 computers")).toBeTruthy();

  // A new Profile score must not borrow the old score's price.
  profileTokens = 17_760_000;
  price = 8.26;
  await act(async () => native.changed());
  expect(await screen.findByText("≈ $8.26 API equivalent · 2 computers")).toBeTruthy();
  expect(screen.getByText("≈ $44.86")).toBeTruthy();
});

test("only the current profile can use an exact local price while sync is pending", async () => {
  const native = doomerboardPort();
  const row = { ...selfRow, tokenScore: 14_800_000 };
  native.read = vi.fn(async () => ({
    ok: true as const,
    value: {
      contractVersion: 1,
      status: "ready",
      rows: [row, { ...row, rank: 2, touchGrassId: "TG-234567" }],
    },
  }));
  const { snapshot, state } = await renderSyncingPanel(native);
  expect(await screen.findByText("≈ $44.86")).toBeTruthy();
  await waitFor(() => expect(native.read).toHaveBeenCalledTimes(18));
  let finish!: () => void;
  const pending = new Promise<void>((resolve) => {
    finish = resolve;
  });
  vi.mocked(native.read).mockImplementationOnce(async () => {
    await pending;
    return {
      ok: true,
      value: {
        contractVersion: 1,
        status: "ready",
        rows: [{ ...row, apiEquivalentCostUsd: 45 }],
      },
    };
  });
  await act(async () => native.changed());
  await waitFor(() => expect(native.read).toHaveBeenCalledTimes(19));
  const today = snapshot.combinedUsage.today;
  if (today.availability === "unavailable") throw new Error("Missing usage");
  const mismatch = { ...today, observedTokens: row.tokenScore - 1, apiEquivalentCostUsd: 99.99 };
  await act(async () =>
    state.publish({ ...snapshot, combinedUsage: { ...snapshot.combinedUsage, today: mismatch } }),
  );
  expect(screen.getByText("≈ $44.86")).toBeTruthy();
  expect(screen.queryByText("≈ $99.99")).toBeNull();
  await act(async () => state.publish(snapshot));
  expect(screen.getByText("≈ $44.86")).toBeTruthy();
  await act(async () =>
    state.publish({
      ...snapshot,
      generatedAt: "2000-01-01T00:00:00.000Z",
      usageHistory: null,
      combinedUsage: {
        ...snapshot.combinedUsage,
        today: { ...today, apiEquivalentCostUsd: 99.99 },
      },
    }),
  );
  expect(screen.getByText("≈ $44.86")).toBeTruthy();
  expect(screen.queryByText("≈ $99.99")).toBeNull();
  await act(async () => state.publish(snapshot));
  expect(screen.getByText("≈ $44.86")).toBeTruthy();
  finish();
  expect(await screen.findByText("≈ $45.00")).toBeTruthy();
  expect(screen.queryByText("≈ $44.86")).toBeNull();
});

async function selectLeaderboard(option: "provider" | "period", value: string) {
  fireEvent.pointerDown(screen.getByRole("button", { name: `Select Leaderboard ${option}` }), {
    button: 0,
    ctrlKey: false,
    pointerType: "mouse",
  });
  fireEvent.click(await screen.findByRole("menuitemradio", { name: value }));
}

test("the local estimate follows the leaderboard provider and period independently of the chart", async () => {
  const native = doomerboardPort();
  native.read = vi.fn(async (_profileKey, selection) => {
    const score =
      selection.scope === "claude"
        ? selection.windowDays === 7
          ? 8_000_000
          : 2_000_000
        : 14_800_000;
    return {
      ok: true as const,
      value: {
        contractVersion: 1,
        status: "ready",
        rows: [{ ...selfRow, tokenScore: score }],
      },
    };
  });
  await renderSyncingPanel(native);
  expect(await screen.findByText("≈ $44.86")).toBeTruthy();
  await selectLeaderboard("provider", "Claude");
  expect(await screen.findByText("≈ $6.25")).toBeTruthy();
  await selectLeaderboard("period", "7 days");
  expect(await screen.findByText("≈ $24.50")).toBeTruthy();
  await selectLeaderboard("provider", "Codex");
  expect(within(screen.getByRole("article")).queryByText(/≈/)).toBeNull();
});

test("receipt periods use the matching global scores without changing the board", async () => {
  const draw = vi
    .spyOn(receipt, "renderReceipt")
    .mockResolvedValue(new File(["preview"], "receipt.png"));
  const native = doomerboardPort();
  native.read = vi.fn(async (_key, selection) => ({
    ok: true as const,
    value: {
      contractVersion: 1,
      status: "ready",
      rows: [
        {
          displayName: "Ada",
          touchGrassId: "TG-7K4P9D",
          rank: selection.audience === "global" ? selection.windowDays : 2,
          tokenScore: selection.windowDays * 1_000_000,
        },
      ],
    },
  }));
  const stateDelivery = createSanitizedDesktopStateDelivery(
    createBrowserSanitizedDesktopStateAdapter("current", () => new Date(), undefined, "synced"),
  );
  render(
    <QueryClientProvider client={new QueryClient()}>
      <PanelScreen doomerboardPort={native} hasNativeRuntime stateDelivery={stateDelivery} />
    </QueryClientProvider>,
  );
  try {
    fireEvent.click(await screen.findByRole("button", { name: "Share my burn rate" }));
    const dialogContainer = document.querySelector('[data-slot="panel-dialogs"]');
    expect(screen.getByRole("dialog").parentElement).toBe(dialogContainer);
    expect(document.querySelector('[data-slot="dialog-overlay"]')?.parentElement).toBe(
      dialogContainer,
    );
    for (const days of [7, 30]) {
      fireEvent.mouseDown(screen.getByRole("tab", { name: days + " days" }), {
        button: 0,
        ctrlKey: false,
      });
      await screen.findByText(
        `${days}M tokens in ${days} days, average burn rate 1M tokens per day, #${days} global`,
        { exact: false },
      );
    }
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(screen.getByRole("button", { name: "Select Leaderboard period" }).textContent).toBe(
      "Today",
    );
  } finally {
    draw.mockRestore();
  }
});

function setOnline(online: boolean) {
  return act(async () => {
    onlineManager.setOnline(online);
    await vi.advanceTimersByTimeAsync(1);
  });
}

function breakdown() {
  return screen.queryByRole("list", { name: "Usage by computer" });
}

async function renderComputerUsagePanel(native: DoomerboardPort) {
  const now = "2026-08-31T10:00:00.000Z";
  vi.useFakeTimers();
  vi.setSystemTime(new Date(now));
  const stateDelivery = createSanitizedDesktopStateDelivery(
    createBrowserSanitizedDesktopStateAdapter("current", () => new Date(now), undefined, "synced"),
  );
  render(
    <QueryClientProvider client={new QueryClient()}>
      <PanelScreen doomerboardPort={native} hasNativeRuntime stateDelivery={stateDelivery} />
    </QueryClientProvider>,
  );
  await act(() => vi.advanceTimersByTimeAsync(1));
}

function panelFocus(native: DoomerboardPort) {
  let focus!: (focused: boolean) => void;
  native.subscribeFocus = async (receive) => {
    focus = receive;
    return { ok: true, value: () => undefined };
  };
  return (focused: boolean) => act(() => focus(focused));
}

test("hidden revisions refresh scores and computer usage once when the panel reopens", async () => {
  const native = doomerboardPort();
  const focus = panelFocus(native);
  await renderComputerUsagePanel(native);
  expect(screen.getByText("global-combined-1-v1")).toBeTruthy();
  vi.mocked(native.read).mockClear();
  vi.mocked(native.readComputers).mockClear();

  focus(false);
  native.setScoreVersion(2);
  for (let notice = 0; notice < 12; notice += 1) {
    await act(async () => {
      native.changed();
      await vi.advanceTimersByTimeAsync(10);
    });
  }
  expect(native.read).not.toHaveBeenCalled();
  expect(native.readComputers).not.toHaveBeenCalled();

  focus(true);
  expect(screen.getByText("global-combined-1-v1")).toBeTruthy();
  await act(() => vi.advanceTimersByTimeAsync(10));
  expect(screen.getByText("global-combined-1-v2")).toBeTruthy();
  expect(native.read).toHaveBeenCalledOnce();
  expect(native.readComputers).toHaveBeenCalledOnce();
});

test.each(["received", "suspended"])(
  "a hidden UTC rollover with the timer %s reads only the new Ranking Day on focus",
  async (timer) => {
    const native = doomerboardPort();
    const focus = panelFocus(native);
    await renderComputerUsagePanel(native);
    vi.mocked(native.read).mockClear();
    vi.mocked(native.readComputers).mockClear();
    focus(false);
    native.setScoreVersion(2);
    vi.setSystemTime(new Date("2026-09-01T00:00:00.000Z"));
    if (timer === "received") {
      await act(async () => {
        native.changed();
        await vi.advanceTimersByTimeAsync(10);
      });
    }
    expect(native.read).not.toHaveBeenCalled();
    expect(native.readComputers).not.toHaveBeenCalled();
    focus(true);
    expect(screen.queryByText("global-combined-1-v1")).toBeNull();
    await act(() => vi.advanceTimersByTimeAsync(10));
    expect(screen.getByText("global-combined-1-v2")).toBeTruthy();
    expect(native.readComputers).toHaveBeenCalledOnce();
  },
);

function delayNextBoardRead(native: DoomerboardPort) {
  const read = vi.mocked(native.read).getMockImplementation()!;
  vi.mocked(native.read).mockImplementationOnce(async (profileKey, selection) => {
    const outcome = await read(profileKey, selection);
    await new Promise<void>((resolve) => setTimeout(resolve, 1_000));
    return outcome;
  });
}

test("the first score read can finish while hidden without starting other selections", async () => {
  const native = doomerboardPort();
  const focus = panelFocus(native);
  delayNextBoardRead(native);
  await renderComputerUsagePanel(native);
  focus(false);
  await act(() => vi.advanceTimersByTimeAsync(1_010));
  expect(native.read).toHaveBeenCalledOnce();
  focus(true);
  expect(screen.getByText("global-combined-1-v1")).toBeTruthy();
  await act(() => vi.advanceTimersByTimeAsync(10));
  expect(native.read).toHaveBeenCalledTimes(18);
});

test("prefetch pauses between reads while hidden and reuses finished selections on focus", async () => {
  const native = doomerboardPort();
  const focus = panelFocus(native);
  const read = native.read;
  native.read = vi.fn(async (profileKey, selection) => {
    if (selection.audience !== "global" || selection.windowDays !== 1) {
      await new Promise<void>((resolve) => setTimeout(resolve, 10));
    }
    return read(profileKey, selection);
  });
  await renderComputerUsagePanel(native);
  expect(native.read).toHaveBeenCalledTimes(4);
  focus(false);
  await act(() => vi.advanceTimersByTimeAsync(100));
  expect(native.read).toHaveBeenCalledTimes(4);
  focus(true);
  await act(() => vi.advanceTimersByTimeAsync(100));
  expect(native.read).toHaveBeenCalledTimes(18);
});

test("reopening during an older read still includes the hidden revision", async () => {
  const native = doomerboardPort();
  const focus = panelFocus(native);
  delayNextBoardRead(native);
  await renderComputerUsagePanel(native);
  focus(false);
  native.setScoreVersion(2);
  native.changed();
  focus(true);
  await act(() => vi.advanceTimersByTimeAsync(1_010));
  expect(screen.getByText("global-combined-1-v2")).toBeTruthy();
});

test("the five-minute refresh resumes after a score read finishes while hidden", async () => {
  const native = doomerboardPort();
  const focus = panelFocus(native);
  await renderComputerUsagePanel(native);
  delayNextBoardRead(native);
  native.setScoreVersion(2);
  await act(async () => {
    native.changed();
    await vi.advanceTimersByTimeAsync(10);
  });
  focus(false);
  await act(() => vi.advanceTimersByTimeAsync(1_000));
  focus(true);
  expect(screen.getByText("global-combined-1-v2")).toBeTruthy();
  native.setScoreVersion(3);
  await act(() => vi.advanceTimersByTimeAsync(5 * 60_000 + 10));
  expect(screen.getByText("global-combined-1-v3")).toBeTruthy();
});

test("the panel shows local records offline until a new computer read completes", async () => {
  const native = doomerboardPort();
  native.readComputers = vi.fn(async () => ({ ok: true as const, value: previewComputerUsage }));
  await renderComputerUsagePanel(native);
  expect(breakdown()).toBeTruthy();

  try {
    await setOnline(false);
    expect(breakdown()).toBeNull();
    expect(screen.getByLabelText("14,800,000 tokens")).toBeTruthy();
    await act(async () => {
      native.changed();
      await vi.advanceTimersByTimeAsync(1);
    });
    expect(native.readComputers).toHaveBeenCalledOnce();
    expect(breakdown()).toBeNull();
    vi.mocked(native.readComputers).mockImplementationOnce(async () => {
      await new Promise((resolve) => setTimeout(resolve, 100));
      return { ok: true, value: previewComputerUsage };
    });
    await setOnline(true);
    expect(native.readComputers).toHaveBeenCalledTimes(2);
    expect(breakdown()).toBeNull();
    await act(() => vi.advanceTimersByTimeAsync(100));
    expect(breakdown()).toBeTruthy();
    expect(screen.getByLabelText("17,760,000 tokens")).toBeTruthy();
  } finally {
    await setOnline(true);
  }
});

test("the panel refreshes usage by computer and returns to local records when it fails", async () => {
  const native = doomerboardPort();
  let total = previewComputerUsage;
  native.readComputers = vi.fn(async () => ({ ok: true as const, value: total }));
  await renderComputerUsagePanel(native);
  const notify = () =>
    act(async () => {
      native.changed();
      await vi.advanceTimersByTimeAsync(1);
    });
  expect(screen.getByLabelText("17,760,000 tokens")).toBeTruthy();
  expect(breakdown()).toBeTruthy();

  if (total.status !== "ready") throw new Error("Missing preview usage");
  total = {
    ...total,
    total: total.total.map((row) => ({ ...row, observedTokens: row.observedTokens + 1_000_000 })),
  };
  await notify();
  expect(native.readComputers).toHaveBeenCalledTimes(2);
  expect(native.readComputers).toHaveBeenLastCalledWith("TG-7K4P9D");
  expect(screen.getByLabelText("18,760,000 tokens")).toBeTruthy();

  vi.mocked(native.readComputers).mockRejectedValueOnce(new Error("Native read failed"));
  await notify();
  expect(breakdown()).toBeNull();
  await notify();
  expect(breakdown()).toBeTruthy();

  for (const outcome of [
    { ok: false as const, fault: { code: "doomerboard-unavailable" as const } },
    { ok: true as const, value: { ...total, deviceId: "unexpected" } },
  ]) {
    vi.mocked(native.readComputers).mockResolvedValueOnce(outcome);
    await notify();
    expect(screen.getByLabelText("14,800,000 tokens")).toBeTruthy();
    expect(breakdown()).toBeNull();
    await notify();
    expect(breakdown()).toBeTruthy();
  }
});
