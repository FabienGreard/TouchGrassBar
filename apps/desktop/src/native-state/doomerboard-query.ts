import {
  ADD_TOKENMAXXER_CONTRACT_VERSION,
  addTokenmaxxerOutcomeSchema,
  computerUsageViewSchema,
  doomerboardViewSchema,
  type AddTokenmaxxerOutcome,
  type ComputerUsageView,
  type DoomerboardView,
  type DoomerboardRowV1,
} from "@touchgrass/contracts";
import { focusManager, queryOptions, type QueryClient } from "@tanstack/react-query";

const doomerboardStaleTimeMs = 5 * 60 * 1_000;
const doomerboardRankingDayCacheTimeMs = 24 * 60 * 60 * 1_000;
const doomerboardNativeReadLimit = 3;
const defaultDoomerboardQuery: DoomerboardQuery = {
  audience: "global",
  scope: "combined",
  windowDays: 1,
};
const doomerboardAudiences = ["global", "mine"] as const;
const doomerboardScopes = ["combined", "codex", "claude"] as const;
const doomerboardWindows = [1, 7, 30] as const;
const allDoomerboardSelections: readonly DoomerboardQuery[] = doomerboardAudiences.flatMap(
  (audience) =>
    doomerboardScopes.flatMap((scope) =>
      doomerboardWindows.map((windowDays) => ({ audience, scope, windowDays })),
    ),
);

type DoomerboardPortOutcome<Value> =
  | { ok: true; value: Value }
  | { fault: { code: "doomerboard-unavailable" }; ok: false };

type DoomerboardPrice = { usd: number; coverage: number };

function doomerboardPrice(
  source: Pick<DoomerboardRowV1, "apiEquivalentCostUsd" | "apiEquivalentCostCoveragePercent">,
): DoomerboardPrice | undefined {
  if (source.apiEquivalentCostUsd == null) return undefined;
  return {
    usd: source.apiEquivalentCostUsd,
    coverage: source.apiEquivalentCostCoveragePercent ?? 100,
  };
}

// Keep earlier estimates separate from the current public scores. The cache
// key includes the profile, UTC day, audience, provider and period.
type CachedDoomerboard = DoomerboardView & {
  previousPrices?: Readonly<Record<string, DoomerboardPrice>>;
};

type DoomerboardQuery = {
  audience: "global" | "mine";
  scope: "claude" | "codex" | "combined";
  windowDays: 1 | 7 | 30;
};

type DoomerboardPort = {
  add: (profileKey: string, touchGrassId: string) => Promise<DoomerboardPortOutcome<unknown>>;
  remove: (profileKey: string, touchGrassId: string) => Promise<DoomerboardPortOutcome<unknown>>;
  read: (
    profileKey: string,
    query: DoomerboardQuery,
    signal?: AbortSignal | undefined,
  ) => Promise<DoomerboardPortOutcome<unknown>>;
  readComputers: (profileKey: string) => Promise<DoomerboardPortOutcome<unknown>>;
  subscribe: (receive: () => void) => Promise<DoomerboardPortOutcome<() => void>>;
  subscribeFocus: (
    receive: (focused: boolean) => void,
  ) => Promise<DoomerboardPortOutcome<() => void>>;
};

type DoomerboardQueryPort = Pick<DoomerboardPort, "read">;
type DoomerboardMutationPort = Pick<DoomerboardPort, "add">;
type DoomerboardReadOutcome = Awaited<ReturnType<DoomerboardQueryPort["read"]>>;
type PendingDoomerboardRead = {
  controller: AbortController;
  profileKey: string;
  query: DoomerboardQuery;
  rankingDay: string;
  reject: (reason?: unknown) => void;
  resolve: (outcome: DoomerboardReadOutcome) => void;
};
type DoomerboardReadTarget = {
  audience?: DoomerboardQuery["audience"] | undefined;
  profileKey: string;
  queries?: readonly DoomerboardQuery[] | undefined;
  rankingDay?: string | undefined;
};
type DoomerboardReadScheduler = {
  cancel: (target: DoomerboardReadTarget) => void;
  schedule: (
    query: DoomerboardQuery,
    profileKey: string,
    rankingDay: string,
  ) => Promise<DoomerboardReadOutcome>;
};

type CreateDoomerboardQueryOptionsInput = {
  native: DoomerboardQueryPort;
  profileKey: string;
  rankingDay?: string | undefined;
  selection: DoomerboardQuery;
};

type PrefetchDoomerboardSelectionsInput = Omit<CreateDoomerboardQueryOptionsInput, "selection"> & {
  activeSelection: DoomerboardQuery;
  client: QueryClient;
  signal?: AbortSignal | undefined;
};

const doomerboardReadSchedulers = new WeakMap<DoomerboardQueryPort, DoomerboardReadScheduler>();

function canceledDoomerboardRead() {
  return new DOMException("Doomerboard read canceled", "AbortError");
}

function matchesDoomerboardRead(read: PendingDoomerboardRead, target: DoomerboardReadTarget) {
  return (
    read.profileKey === target.profileKey &&
    (target.rankingDay === undefined || read.rankingDay === target.rankingDay) &&
    (target.audience === undefined || read.query.audience === target.audience) &&
    (target.queries === undefined ||
      target.queries.some((query) => sameDoomerboardQuery(read.query, query)))
  );
}

function createDoomerboardReadScheduler(native: DoomerboardQueryPort): DoomerboardReadScheduler {
  const active = new Set<PendingDoomerboardRead>();
  const pending: PendingDoomerboardRead[] = [];
  const startPendingReads = () => {
    while (active.size < doomerboardNativeReadLimit) {
      const read = pending.shift();
      if (read === undefined) return;
      active.add(read);
      void Promise.resolve()
        .then(() => native.read(read.profileKey, read.query, read.controller.signal))
        .then(read.resolve, read.reject)
        .finally(() => {
          active.delete(read);
          startPendingReads();
        });
    }
  };
  return {
    cancel: (target) => {
      for (let index = pending.length - 1; index >= 0; index -= 1) {
        const read = pending[index];
        if (read === undefined || !matchesDoomerboardRead(read, target)) continue;
        pending.splice(index, 1);
        read.reject(canceledDoomerboardRead());
      }
      for (const read of active) {
        if (matchesDoomerboardRead(read, target)) {
          read.controller.abort();
          read.reject(canceledDoomerboardRead());
        }
      }
      startPendingReads();
    },
    schedule: (query, profileKey, rankingDay) =>
      new Promise((resolve, reject) => {
        pending.push({
          controller: new AbortController(),
          profileKey,
          query,
          rankingDay,
          reject,
          resolve,
        });
        startPendingReads();
      }),
  };
}

function scheduleDoomerboardRead(
  native: DoomerboardQueryPort,
  query: DoomerboardQuery,
  profileKey: string,
  rankingDay: string,
) {
  let scheduler = doomerboardReadSchedulers.get(native);
  if (scheduler === undefined) {
    scheduler = createDoomerboardReadScheduler(native);
    doomerboardReadSchedulers.set(native, scheduler);
  }
  return scheduler.schedule(query, profileKey, rankingDay);
}

function currentRankingDay(now = new Date()) {
  return now.toISOString().slice(0, 10);
}

function doomerboardQueryKey(profileKey: string, rankingDay: string, selection: DoomerboardQuery) {
  return [
    "doomerboard",
    profileKey,
    rankingDay,
    selection.audience,
    selection.scope,
    selection.windowDays,
  ] as const;
}

function doomerboardRankingDayKey(profileKey: string, rankingDay: string) {
  return ["doomerboard", profileKey, rankingDay] as const;
}

function computerUsageQueryKey(profileKey: string, rankingDay: string) {
  return [...doomerboardRankingDayKey(profileKey, rankingDay), "computers"] as const;
}

function cancelDoomerboardRankingDay(
  client: QueryClient,
  native: DoomerboardQueryPort,
  profileKey: string,
  rankingDay: string,
) {
  const cancellation = client.cancelQueries({
    queryKey: doomerboardRankingDayKey(profileKey, rankingDay),
  });
  doomerboardReadSchedulers.get(native)?.cancel({ profileKey, rankingDay });
  return cancellation;
}

function cancelDoomerboardAudience(
  client: QueryClient,
  native: DoomerboardQueryPort,
  profileKey: string,
  audience: DoomerboardQuery["audience"],
) {
  const filters = doomerboardProfileAudienceFilter(profileKey, audience);
  const cancellation = client.cancelQueries({
    ...filters,
  });
  doomerboardReadSchedulers.get(native)?.cancel({ audience, profileKey });
  return cancellation;
}

function cancelInactiveDoomerboardRankingDay(
  client: QueryClient,
  native: DoomerboardQueryPort,
  profileKey: string,
  rankingDay: string,
) {
  const filters = {
    queryKey: doomerboardRankingDayKey(profileKey, rankingDay),
    type: "inactive" as const,
  };
  const queries = client
    .getQueryCache()
    .findAll(filters)
    .flatMap<DoomerboardQuery>(({ queryKey }) => {
      const audience = queryKey[3];
      const scope = queryKey[4];
      const windowDays = queryKey[5];
      if (
        (audience !== "global" && audience !== "mine") ||
        (scope !== "combined" && scope !== "codex" && scope !== "claude") ||
        (windowDays !== 1 && windowDays !== 7 && windowDays !== 30)
      ) {
        return [];
      }
      return [{ audience, scope, windowDays }];
    });
  const cancellation = client.cancelQueries(filters);
  doomerboardReadSchedulers.get(native)?.cancel({ profileKey, queries, rankingDay });
  return cancellation;
}

function doomerboardProfileAudienceFilter(
  profileKey: string,
  audience: DoomerboardQuery["audience"],
) {
  return {
    predicate: (query: { queryKey: readonly unknown[] }) => query.queryKey[3] === audience,
    queryKey: ["doomerboard", profileKey] as const,
  };
}

function doomerboardAudienceKey(
  profileKey: string,
  rankingDay: string,
  audience: DoomerboardQuery["audience"],
) {
  return ["doomerboard", profileKey, rankingDay, audience] as const;
}

function sameDoomerboardQuery(left: DoomerboardQuery, right: DoomerboardQuery) {
  return (
    left.audience === right.audience &&
    left.scope === right.scope &&
    left.windowDays === right.windowDays
  );
}

function prioritizedDoomerboardSelections(activeSelection: DoomerboardQuery) {
  const nearestSelections: DoomerboardQuery[] = [
    {
      ...activeSelection,
      audience: activeSelection.audience === "global" ? "mine" : "global",
    },
    ...doomerboardWindows
      .filter((windowDays) => windowDays !== activeSelection.windowDays)
      .map((windowDays) => ({
        audience: activeSelection.audience,
        scope: activeSelection.scope,
        windowDays,
      })),
    ...doomerboardScopes
      .filter((scope) => scope !== activeSelection.scope)
      .map((scope) => ({
        audience: activeSelection.audience,
        scope,
        windowDays: activeSelection.windowDays,
      })),
  ];
  return [
    ...nearestSelections,
    ...allDoomerboardSelections.filter(
      (selection) =>
        !sameDoomerboardQuery(selection, activeSelection) &&
        !nearestSelections.some((nearest) => sameDoomerboardQuery(selection, nearest)),
    ),
  ];
}

function createDoomerboardQueryOptions({
  native,
  profileKey,
  rankingDay = currentRankingDay(),
  selection,
}: CreateDoomerboardQueryOptionsInput) {
  return queryOptions({
    gcTime: doomerboardRankingDayCacheTimeMs,
    queryFn: async ({ client, queryKey }): Promise<CachedDoomerboard> => {
      const outcome = await scheduleDoomerboardRead(native, selection, profileKey, rankingDay);
      if (!outcome.ok) throw new Error("Doomerboard unavailable");
      const parsed = doomerboardViewSchema.safeParse(outcome.value);
      if (!parsed.success || parsed.data.status !== "ready") {
        throw new Error("Doomerboard unavailable");
      }
      const previous = client.getQueryData<CachedDoomerboard>(queryKey);
      if (previous?.status !== "ready") return parsed.data;
      const incomplete = new Set<string>();
      for (const row of parsed.data.rows) {
        if (
          row.apiEquivalentCostUsd == null ||
          (row.apiEquivalentCostCoveragePercent ?? 100) < 100
        ) {
          incomplete.add(row.touchGrassId);
        }
      }
      if (!incomplete.size) return parsed.data;
      const previousPrices: Record<string, DoomerboardPrice> = {};
      for (const row of previous.rows) {
        if (!incomplete.has(row.touchGrassId)) continue;
        // A combined read can return one provider while the other is still syncing.
        const earlier = previous.previousPrices?.[row.touchGrassId];
        const price = earlier?.coverage === 100 ? earlier : (doomerboardPrice(row) ?? earlier);
        if (price != null) previousPrices[row.touchGrassId] = price;
      }
      return Object.keys(previousPrices).length ? { ...parsed.data, previousPrices } : parsed.data;
    },
    queryKey: doomerboardQueryKey(profileKey, rankingDay, selection),
    refetchInterval: doomerboardStaleTimeMs,
    refetchIntervalInBackground: false,
    retry: false,
    staleTime: doomerboardStaleTimeMs,
  });
}

// The key starts with the ranking day key, so a score notice also refreshes the
// usage of each computer. Without a valid answer, the panel shows local records.
function createComputerUsageQueryOptions({
  native,
  profileKey,
  rankingDay,
}: {
  native: Pick<DoomerboardPort, "readComputers">;
  profileKey: string;
  rankingDay: string;
}) {
  return queryOptions({
    gcTime: doomerboardRankingDayCacheTimeMs,
    queryFn: async (): Promise<ComputerUsageView | null> => {
      const outcome = await native.readComputers(profileKey).catch(() => null);
      if (!outcome?.ok) return null;
      const parsed = computerUsageViewSchema.safeParse(outcome.value);
      return parsed.success ? parsed.data : null;
    },
    queryKey: computerUsageQueryKey(profileKey, rankingDay),
    refetchInterval: doomerboardStaleTimeMs,
    refetchIntervalInBackground: false,
    retry: false,
    staleTime: doomerboardStaleTimeMs,
  });
}

async function addTokenmaxxer(
  native: DoomerboardMutationPort,
  profileKey: string,
  touchGrassId: string,
): Promise<AddTokenmaxxerOutcome> {
  const unavailable = {
    contractVersion: ADD_TOKENMAXXER_CONTRACT_VERSION,
    status: "unavailable" as const,
  };
  try {
    const outcome = await native.add(profileKey, touchGrassId);
    if (!outcome.ok) return unavailable;
    const parsed = addTokenmaxxerOutcomeSchema.safeParse(outcome.value);
    return parsed.success ? parsed.data : unavailable;
  } catch {
    return unavailable;
  }
}

async function removeTokenmaxxerAndRefresh(
  client: QueryClient,
  native: DoomerboardPort,
  profileKey: string,
  touchGrassId: string,
): Promise<boolean> {
  if (profileKey === touchGrassId) return false;
  try {
    const outcome = await native.remove(profileKey, touchGrassId);
    if (!outcome.ok || outcome.value !== true) return false;
    await cancelDoomerboardAudience(client, native, profileKey, "mine");
    await client.resetQueries(doomerboardProfileAudienceFilter(profileKey, "mine"));
    return true;
  } catch {
    return false;
  }
}

function waitForPanelFocus(signal?: AbortSignal) {
  return new Promise<void>((resolve) => {
    const unsubscribe = focusManager.subscribe((focused) => {
      if (focused) resume();
    });
    function resume() {
      unsubscribe();
      signal?.removeEventListener("abort", resume);
      resolve();
    }
    signal?.addEventListener("abort", resume, { once: true });
  });
}

async function prefetchDoomerboardSelections({
  activeSelection,
  client,
  native,
  profileKey,
  rankingDay = currentRankingDay(),
  signal,
}: PrefetchDoomerboardSelectionsInput) {
  if (signal?.aborted) return;
  const cancelPrefetch = () => {
    void cancelInactiveDoomerboardRankingDay(client, native, profileKey, rankingDay);
  };
  signal?.addEventListener("abort", cancelPrefetch, { once: true });
  const pending = prioritizedDoomerboardSelections(activeSelection);
  let nextIndex = 0;
  const prefetchNext = async (): Promise<void> => {
    if (signal?.aborted) return;
    // Let pending reads finish. Resume the queue only on the same UTC day.
    while (!focusManager.isFocused()) {
      await waitForPanelFocus(signal);
      if (signal?.aborted || rankingDay !== currentRankingDay()) return;
    }
    const selection = pending[nextIndex];
    nextIndex += 1;
    if (selection === undefined) return;
    await client.prefetchQuery(
      createDoomerboardQueryOptions({ native, profileKey, rankingDay, selection }),
    );
    if (signal?.aborted) return;
    await prefetchNext();
  };
  try {
    await Promise.all(Array.from({ length: Math.min(3, pending.length) }, prefetchNext));
  } finally {
    signal?.removeEventListener("abort", cancelPrefetch);
  }
}

export {
  addTokenmaxxer,
  allDoomerboardSelections,
  cancelDoomerboardAudience,
  cancelDoomerboardRankingDay,
  computerUsageQueryKey,
  createComputerUsageQueryOptions,
  createDoomerboardQueryOptions,
  currentRankingDay,
  defaultDoomerboardQuery,
  doomerboardAudienceKey,
  doomerboardPrice,
  doomerboardProfileAudienceFilter,
  doomerboardRankingDayKey,
  prefetchDoomerboardSelections,
  removeTokenmaxxerAndRefresh,
};
export type {
  CachedDoomerboard,
  DoomerboardPort,
  DoomerboardPortOutcome,
  DoomerboardPrice,
  DoomerboardQuery,
  DoomerboardQueryPort,
};
