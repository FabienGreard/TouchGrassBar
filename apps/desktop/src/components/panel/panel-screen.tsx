import { usePanelWindowSize } from "@/components/panel/use-panel-window-size";
import { invoke } from "@tauri-apps/api/core";
import type {
  ComputerUsageView,
  ProfileUsageTotalV1,
  SanitizedDesktopState,
} from "@touchgrass/contracts";
import {
  focusManager,
  onlineManager,
  type QueryClient,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { useEffect, useRef, useState, useSyncExternalStore } from "react";

import {
  type AddTokenmaxxerFailure,
  createAddTokenmaxxerRequestGuard,
} from "@/components/dialogs/add-tokenmaxxer";
import { subscribeToPanelAddTokenmaxxer } from "@/components/panel/panel-add-tokenmaxxer";
import { createPanelKeyboardHandler } from "@/components/panel/panel-keyboard";
import type { ReadReceiptScore } from "./usage-receipt";
import { PanelView, type PanelViewProps } from "@/components/panel/panel-view";
import {
  addTokenmaxxer,
  cancelDoomerboardAudience,
  cancelDoomerboardRankingDay,
  computerUsageQueryKey,
  createComputerUsageQueryOptions,
  createDoomerboardQueryOptions,
  currentRankingDay,
  defaultDoomerboardQuery,
  doomerboardPrice,
  doomerboardProfileAudienceFilter,
  doomerboardRankingDayKey,
  prefetchDoomerboardSelections,
  removeTokenmaxxerAndRefresh,
  type CachedDoomerboard,
  type DoomerboardPort,
  type DoomerboardPortOutcome,
  type DoomerboardPrice,
  type DoomerboardQuery,
} from "@/native-state/doomerboard-query";
import type { SanitizedDesktopStateDelivery } from "@/native-state/sanitized-desktop-state-delivery";
import { createTauriDoomerboardAdapter } from "@/native-state/tauri-doomerboard-adapter";
import { providerAccounts } from "@/native-state/tauri-provider-accounts-adapter";
import { createTauriUpdateAdapter } from "@/native-state/tauri-update-adapter";
import { createUpdateDelivery } from "@/native-state/update-delivery";

type PanelPresentation = Partial<
  Pick<
    PanelViewProps,
    | "accountActions"
    | "computerUsage"
    | "onSettings"
    | "loadingProviderEnabled"
    | "nativeGlass"
    | "currentProfile"
    | "doomerboardLoading"
    | "onUpdate"
    | "onRemoveFriend"
    | "updateState"
  >
> & {
  doomerboardRows?: (selection: DoomerboardQuery) => PanelViewProps["doomerboardRows"];
};

type PanelScreenProps = {
  doomerboardPort?: DoomerboardPort | undefined;
  hasNativeRuntime: boolean;
  presentation?: PanelPresentation | undefined;
  stateDelivery: SanitizedDesktopStateDelivery;
};

type DoomerboardCacheState = {
  controller: AbortController;
  prefetchStatus: "waiting" | "running" | "complete" | "canceled";
  profileKey: string;
  rankingDay: string;
};

type UseDoomerboardCacheInput = {
  activeSelection: DoomerboardQuery;
  client: QueryClient;
  dataReady: boolean;
  hasNativeRuntime: boolean;
  native: DoomerboardPort;
  profileKey: string | null;
  rankingDay: string;
  setRankingDay: (rankingDay: string) => void;
};

const compactTokenScore = new Intl.NumberFormat("en-US", {
  maximumFractionDigits: 1,
  notation: "compact",
});
const apiEquivalentCost = new Intl.NumberFormat("en-US", {
  currency: "USD",
  maximumFractionDigits: 2,
  minimumFractionDigits: 2,
  style: "currency",
});

function matchingLocalPrice(
  snapshot: SanitizedDesktopState,
  selection: Pick<ProfileUsageTotalV1, "scope" | "windowDays">,
  rankingDay: string,
  tokenScore: number,
) {
  const snapshotDay = snapshot.usageHistory?.today ?? snapshot.generatedAt.slice(0, 10);
  if (snapshotDay !== rankingDay) return null;
  const usage =
    selection.scope === "combined"
      ? snapshot.combinedUsage
      : snapshot.providers.find(({ provider }) => provider === selection.scope)?.usage;
  const period =
    selection.windowDays === 1 ? "today" : selection.windowDays === 7 ? "sevenDays" : "thirtyDays";
  const total = usage?.[period];
  return total?.availability === "current" && total.observedTokens === tokenScore
    ? doomerboardPrice(total)
    : null;
}

// A combined read can still have a price for just one provider after the
// sync status clears. A complete estimate wins over a temporary fraction.
function leaderboardPrice(
  remote: DoomerboardPrice | undefined,
  last: DoomerboardPrice | undefined,
) {
  if (remote?.coverage === 100) return remote;
  if (last?.coverage === 100) return last;
  return remote ?? last;
}

function useDoomerboardRows({
  board,
  priceKey,
  profileKey,
  rankingDay,
  selection,
  snapshot,
}: {
  board: CachedDoomerboard | undefined;
  priceKey: string;
  profileKey: string | null;
  rankingDay: string;
  selection: DoomerboardQuery;
  snapshot: SanitizedDesktopState | null;
}) {
  const [lastLocal, setLastLocal] = useState<{ key: string; price: DoomerboardPrice } | null>(null);
  const ownRow =
    board?.status === "ready"
      ? board.rows.find((row) => row.touchGrassId === profileKey)
      : undefined;
  const remote = ownRow && doomerboardPrice(ownRow);
  const needsLocalPrice = ownRow !== undefined && remote?.coverage !== 100;
  const local =
    needsLocalPrice && snapshot
      ? matchingLocalPrice(snapshot, selection, rankingDay, ownRow.tokenScore)
      : null;
  const previousLocal = lastLocal?.key === priceKey ? lastLocal.price : undefined;
  const previousPublic = ownRow && board?.previousPrices?.[ownRow.touchGrassId];
  const previous = previousLocal ?? previousPublic;

  // A window can include days without price data. When both sources agree
  // on the score and amount, that price also replaces the old fallback.
  const agree = remote && local && Math.round(remote.usd * 1e6) === Math.round(local.usd * 1e6);
  const current = local?.coverage === 100 ? local : agree ? remote : undefined;
  const ownPrice = current ?? leaderboardPrice(remote, previous) ?? local;
  const remember = current ?? (!remote && previous?.coverage !== 100 ? local : undefined);
  if (!needsLocalPrice && lastLocal !== null) {
    setLastLocal(null);
  } else if (
    remember &&
    (remember.usd !== previousLocal?.usd || remember.coverage !== previousLocal.coverage)
  ) {
    setLastLocal({ key: priceKey, price: remember });
  }
  if (board?.status !== "ready") return {};
  const rows = board.rows.map((row) => {
    const presentedRow: NonNullable<PanelViewProps["doomerboardRows"]>[number] = {
      displayName: row.displayName,
      rank: row.rank,
      tokenScore: compactTokenScore.format(row.tokenScore),
      observedTokens: row.tokenScore,
      touchGrassId: `#${row.touchGrassId}`,
    };
    const isSelf = profileKey === row.touchGrassId;
    if (isSelf) presentedRow.note = "YOU";
    const price = isSelf
      ? ownPrice
      : leaderboardPrice(doomerboardPrice(row), board.previousPrices?.[row.touchGrassId]);
    if (price) presentedRow.apiEquivalentCost = `≈ ${apiEquivalentCost.format(price.usd)}`;
    return presentedRow;
  });
  return { rows, ownPrice, ownScore: ownRow?.tokenScore };
}

// Usage and the leaderboard have independent selectors. Only share the
// displayed price when both selectors and the Profile token count agree.
function withProfilePrices(
  view: ComputerUsageView | null | undefined,
  snapshot: SanitizedDesktopState | null,
  rankingDay: string,
  selection: DoomerboardQuery,
  board: ReturnType<typeof useDoomerboardRows>,
) {
  if (view?.status !== "ready") return view;
  const total = view.total.map((row) => {
    const remote = doomerboardPrice(row);
    if (remote?.coverage === 100) return row;
    const matchesBoard =
      row.scope === selection.scope &&
      row.windowDays === selection.windowDays &&
      row.observedTokens === board.ownScore;
    const local = snapshot && matchingLocalPrice(snapshot, row, rankingDay, row.observedTokens);
    const price =
      matchesBoard && board.ownPrice
        ? board.ownPrice
        : leaderboardPrice(remote, local ?? undefined);
    if (!price || price === remote) return row;
    return {
      ...row,
      apiEquivalentCostUsd: price.usd,
      apiEquivalentCostCoveragePercent: price.coverage,
    };
  });
  return { ...view, total };
}

function usePanelScores({
  native,
  hasNativeRuntime,
  profileKey,
  rankingDay,
  selection,
  snapshot,
}: {
  native: DoomerboardPort;
  hasNativeRuntime: boolean;
  profileKey: string | null;
  rankingDay: string;
  selection: DoomerboardQuery;
  snapshot: SanitizedDesktopState | null;
}) {
  const hasProfile = hasNativeRuntime && profileKey !== null;
  // Query keys can change at UTC midnight even while the panel is hidden.
  const focused = useSyncExternalStore(focusManager.subscribe, () => focusManager.isFocused());
  const enabled = hasProfile && focused;
  const source = { native, profileKey: profileKey ?? "profile-unavailable", rankingDay };
  const boardOptions = createDoomerboardQueryOptions({ ...source, selection });
  const doomerboardView = useQuery({ ...boardOptions, enabled });
  const computers = useQuery({ ...createComputerUsageQueryOptions(source), enabled });
  const board = useDoomerboardRows({
    board: doomerboardView.data,
    priceKey: JSON.stringify(boardOptions.queryKey),
    profileKey,
    rankingDay,
    selection,
    snapshot,
  });
  return {
    doomerboardView,
    nativeDoomerboardRows: board.rows,
    computerUsage: hasProfile
      ? withProfilePrices(computers.data, snapshot, rankingDay, selection, board)
      : null,
  };
}

function retainAsyncSubscription(start: () => Promise<DoomerboardPortOutcome<() => void>>) {
  let disposed = false;
  let stop: (() => void) | null = null;
  void start()
    .then((subscription) => {
      if (!subscription.ok) return;
      if (disposed) subscription.value();
      else stop = subscription.value;
    })
    .catch(() => undefined);
  return () => {
    disposed = true;
    stop?.();
  };
}

function deliveredProfileKey(stateDelivery: SanitizedDesktopStateDelivery) {
  const profile = stateDelivery.getSnapshot().snapshot?.profile;
  return profile?.status === "ready" ? profile.touchGrassId : null;
}

function useDoomerboardCache({
  activeSelection,
  client,
  dataReady,
  hasNativeRuntime,
  native,
  profileKey,
  rankingDay,
  setRankingDay,
}: UseDoomerboardCacheInput) {
  const cacheState = useRef<DoomerboardCacheState | null>(null);

  useEffect(() => {
    if (!hasNativeRuntime || profileKey === null) return;
    const queryKey = computerUsageQueryKey(profileKey, rankingDay);
    // A paused query keeps its last result. Clear only the private breakdown
    // so the panel shows local records until a new read succeeds.
    const resetIfOffline = (online: boolean) => {
      if (!online) void client.resetQueries({ queryKey, exact: true });
    };
    resetIfOffline(onlineManager.isOnline());
    return onlineManager.subscribe(resetIfOffline);
  }, [client, hasNativeRuntime, profileKey, rankingDay]);

  useEffect(() => {
    if (!hasNativeRuntime) return undefined;
    let disposed = false;
    let refreshRequested = false;
    let refreshing = false;
    const refreshScores = async () => {
      if (refreshing || profileKey === null) return;
      const queryKey = doomerboardRankingDayKey(profileKey, rankingDay);
      refreshing = true;
      try {
        while (refreshRequested) {
          if (disposed) return;
          refreshRequested = false;
          if (!focusManager.isFocused()) {
            // An older result could clear the invalidation before the panel opens.
            if (client.isFetching({ queryKey }) > 0) {
              void cancelDoomerboardRankingDay(client, native, profileKey, rankingDay);
            }
            await client.invalidateQueries({ queryKey, refetchType: "none" });
            continue;
          }
          const readWasPending = client.isFetching({ queryKey, type: "active" }) > 0;
          await client.invalidateQueries(
            { queryKey, refetchType: "active" },
            { cancelRefetch: false },
          );
          // A pending read can return scores from before the notice. Complete
          // that read first, then join all notices in one subsequent refresh.
          if (readWasPending && !disposed) refreshRequested = true;
        }
      } finally {
        refreshing = false;
      }
    };
    const stop = retainAsyncSubscription(() =>
      native.subscribe(() => {
        if (disposed) return;
        const currentCacheState = cacheState.current;
        if (
          currentCacheState?.profileKey === profileKey &&
          currentCacheState.rankingDay === rankingDay
        ) {
          if (currentCacheState.prefetchStatus === "running") {
            currentCacheState.prefetchStatus = "canceled";
            currentCacheState.controller.abort();
          }
        }
        const nextRankingDay = currentRankingDay();
        if (nextRankingDay !== rankingDay) {
          setRankingDay(nextRankingDay);
          return;
        }
        if (profileKey === null) return;
        refreshRequested = true;
        void refreshScores();
      }),
    );
    return () => {
      disposed = true;
      stop();
    };
  }, [client, hasNativeRuntime, native, profileKey, rankingDay, setRankingDay]);

  useEffect(() => {
    const previousCacheState = cacheState.current;
    const cacheChanged =
      previousCacheState !== null &&
      (!hasNativeRuntime ||
        profileKey === null ||
        previousCacheState.profileKey !== profileKey ||
        previousCacheState.rankingDay !== rankingDay);
    if (cacheChanged) {
      previousCacheState.controller.abort();
      void cancelDoomerboardRankingDay(
        client,
        native,
        previousCacheState.profileKey,
        previousCacheState.rankingDay,
      );
      client.removeQueries({
        queryKey: doomerboardRankingDayKey(
          previousCacheState.profileKey,
          previousCacheState.rankingDay,
        ),
      });
      cacheState.current = null;
    }
    if (!hasNativeRuntime || profileKey === null) return;
    if (cacheState.current === null) {
      cacheState.current = {
        controller: new AbortController(),
        prefetchStatus: "waiting",
        profileKey,
        rankingDay,
      };
    }
    if (!dataReady) return;
    const currentCacheState = cacheState.current;
    if (currentCacheState.prefetchStatus !== "waiting") return;
    currentCacheState.prefetchStatus = "running";
    void prefetchDoomerboardSelections({
      activeSelection,
      client,
      native,
      profileKey,
      rankingDay,
      signal: currentCacheState.controller.signal,
    }).then(() => {
      if (cacheState.current !== currentCacheState) return;
      currentCacheState.prefetchStatus = currentCacheState.controller.signal.aborted
        ? "canceled"
        : "complete";
    });
  }, [activeSelection, client, dataReady, hasNativeRuntime, native, profileKey, rankingDay]);

  useEffect(
    () => () => {
      cacheState.current?.controller.abort();
      cacheState.current = null;
    },
    [],
  );
}

function createReceiptScoreReader({
  client,
  native,
  profileKey,
  rankingDay,
  scope,
  previewRows,
}: {
  client: QueryClient;
  native: DoomerboardPort | null;
  profileKey: string | undefined;
  rankingDay: string;
  scope: DoomerboardQuery["scope"];
  previewRows: PanelPresentation["doomerboardRows"];
}): ReadReceiptScore {
  return async (windowDays) => {
    if (!profileKey) return null;
    const selection: DoomerboardQuery = { scope, audience: "global", windowDays };
    if (previewRows) {
      const row = previewRows(selection)?.find(
        (entry) => entry.touchGrassId.replace(/^#/, "") === profileKey,
      );
      return row?.observedTokens === undefined
        ? null
        : { rank: row.rank, tokens: row.observedTokens, scoreTime: undefined };
    }
    if (!native) return null;
    const options = createDoomerboardQueryOptions({ native, profileKey, rankingDay, selection });
    const board = await client.fetchQuery(options);
    if (board.status !== "ready") return null;
    const row = board.rows.find((entry) => entry.touchGrassId === profileKey);
    return row
      ? {
          rank: row.rank,
          tokens: row.tokenScore,
          scoreTime: client.getQueryState(options.queryKey)?.dataUpdatedAt,
        }
      : null;
  };
}

function PanelScreen({
  doomerboardPort,
  hasNativeRuntime,
  presentation = {},
  stateDelivery,
}: PanelScreenProps) {
  const queryClient = useQueryClient();
  const [addTokenmaxxerFailure, setAddTokenmaxxerFailure] = useState<AddTokenmaxxerFailure | null>(
    null,
  );
  const [addTokenmaxxerOpen, setAddTokenmaxxerOpen] = useState(false);
  const [addTokenmaxxerInFlight, setAddTokenmaxxerInFlight] = useState(false);
  const [addTokenmaxxerRequests] = useState(createAddTokenmaxxerRequestGuard);
  const [doomerboardSelection, setDoomerboardSelection] = useState(defaultDoomerboardQuery);
  const [doomerboard] = useState(() => doomerboardPort ?? createTauriDoomerboardAdapter());
  const [rankingDay, setRankingDay] = useState(currentRankingDay);
  const [updates] = useState(() => createUpdateDelivery(createTauriUpdateAdapter()));
  const deliveryView = useSyncExternalStore(
    stateDelivery.subscribe,
    stateDelivery.getSnapshot,
    stateDelivery.getSnapshot,
  );
  const updateView = useSyncExternalStore(
    updates.subscribe,
    updates.getSnapshot,
    updates.getSnapshot,
  );
  const profileKey =
    deliveryView.snapshot?.profile?.status === "ready"
      ? deliveryView.snapshot.profile.touchGrassId
      : null;
  useEffect(() => {
    let subscribedProfileKey = deliveredProfileKey(stateDelivery);
    return stateDelivery.subscribe(() => {
      const nextProfileKey = deliveredProfileKey(stateDelivery);
      if (nextProfileKey === subscribedProfileKey) return;
      subscribedProfileKey = nextProfileKey;
      addTokenmaxxerRequests.invalidate();
      setAddTokenmaxxerFailure(null);
      setAddTokenmaxxerOpen(false);
    });
  }, [addTokenmaxxerRequests, stateDelivery]);
  const { doomerboardView, nativeDoomerboardRows, computerUsage } = usePanelScores({
    native: doomerboard,
    hasNativeRuntime,
    profileKey,
    rankingDay,
    selection: doomerboardSelection,
    snapshot: deliveryView.snapshot,
  });
  useDoomerboardCache({
    activeSelection: doomerboardSelection,
    client: queryClient,
    dataReady: doomerboardView.isEnabled && doomerboardView.data !== undefined,
    hasNativeRuntime,
    native: doomerboard,
    profileKey,
    rankingDay,
    setRankingDay,
  });

  useEffect(() => {
    if (!hasNativeRuntime) return undefined;
    let disposed = false;
    let stop: () => void = () => undefined;
    void updates.activate().then((unsubscribe) => {
      if (disposed) unsubscribe();
      else stop = unsubscribe;
    });
    return () => {
      disposed = true;
      stop();
    };
  }, [hasNativeRuntime, updates]);

  useEffect(() => {
    if (!hasNativeRuntime) return undefined;
    let disposed = false;
    const stop = retainAsyncSubscription(() =>
      doomerboard.subscribeFocus((focused) => {
        if (disposed) return;
        // The UTC rollover timer can pause while the computer sleeps.
        if (focused) setRankingDay(currentRankingDay());
        focusManager.setFocused(focused);
      }),
    );
    return () => {
      disposed = true;
      stop();
      focusManager.setFocused(undefined);
    };
  }, [doomerboard, hasNativeRuntime]);

  useEffect(() => {
    if (!hasNativeRuntime) return undefined;

    let active = true;
    let stop: (() => void) | undefined;
    void subscribeToPanelAddTokenmaxxer(() => {
      if (active) {
        addTokenmaxxerRequests.invalidate();
        setAddTokenmaxxerOpen(true);
      }
    }).then((stopListening) => {
      if (active) stop = stopListening;
      else stopListening();
    });

    return () => {
      active = false;
      stop?.();
    };
  }, [addTokenmaxxerRequests, hasNativeRuntime]);

  useEffect(() => {
    const onKeyDown = createPanelKeyboardHandler({
      dispatch: (command) => void invoke(command),
      enabled: hasNativeRuntime,
    });
    window.addEventListener("keydown", onKeyDown);

    return () => {
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [hasNativeRuntime]);

  usePanelWindowSize(hasNativeRuntime);

  const nativeProfile =
    deliveryView.snapshot?.profile?.status === "ready"
      ? {
          displayName: deliveryView.snapshot.profile.displayName,
          touchGrassId: `#${deliveryView.snapshot.profile.touchGrassId}`,
        }
      : null;
  const currentProfile =
    presentation.currentProfile === undefined ? nativeProfile : presentation.currentProfile;
  const rows = presentation.doomerboardRows?.(doomerboardSelection) ?? nativeDoomerboardRows;
  const updateActionsAvailable = hasNativeRuntime || presentation.updateState !== undefined;
  const updateState = presentation.updateState ?? updateView.state;
  const runUpdateAction = (action: () => Promise<boolean>) => {
    if (hasNativeRuntime) void action();
  };

  return (
    <PanelView
      accountActions={hasNativeRuntime ? providerAccounts : presentation.accountActions}
      addTokenmaxxerFailure={addTokenmaxxerFailure}
      addTokenmaxxerOpen={addTokenmaxxerOpen}
      addTokenmaxxerSubmitting={addTokenmaxxerInFlight}
      computerUsage={hasNativeRuntime ? computerUsage : presentation.computerUsage}
      currentProfile={currentProfile}
      doomerboardLoading={
        presentation.doomerboardLoading ?? (doomerboardView.isLoading && !doomerboardView.isFetched)
      }
      doomerboardScoreTime={doomerboardView.dataUpdatedAt || undefined}
      doomerboardRows={doomerboardSelection.audience === "global" ? rows : undefined}
      doomerboardSelection={doomerboardSelection}
      loadingProviderEnabled={presentation.loadingProviderEnabled}
      error={deliveryView.phase === "degraded"}
      nativeGlass
      onAddTokenmaxxer={(touchGrassId) => {
        const submissionProfileKey = profileKey;
        const request = addTokenmaxxerRequests.begin();
        if (request === null) return;
        setAddTokenmaxxerFailure(null);
        setAddTokenmaxxerInFlight(true);
        void (async () => {
          const outcome =
            hasNativeRuntime && submissionProfileKey !== null
              ? await addTokenmaxxer(doomerboard, submissionProfileKey, touchGrassId)
              : ({ status: "unavailable" } as const);
          const finishRequest = () => {
            const current = addTokenmaxxerRequests.finish(request);
            setAddTokenmaxxerInFlight(addTokenmaxxerRequests.inFlight());
            return current && deliveredProfileKey(stateDelivery) === submissionProfileKey;
          };
          if (outcome.status === "added" || outcome.status === "already-added") {
            const nextRankingDay = currentRankingDay();
            const nextSelection = { ...doomerboardSelection, audience: "mine" as const };
            if (
              submissionProfileKey !== null &&
              deliveredProfileKey(stateDelivery) === submissionProfileKey
            ) {
              await cancelDoomerboardAudience(
                queryClient,
                doomerboard,
                submissionProfileKey,
                "mine",
              );
              await queryClient.invalidateQueries({
                ...doomerboardProfileAudienceFilter(submissionProfileKey, "mine"),
                refetchType: "none",
              });
            }
            if (!finishRequest()) return;
            if (submissionProfileKey !== null) {
              void queryClient.prefetchQuery(
                createDoomerboardQueryOptions({
                  native: doomerboard,
                  profileKey: submissionProfileKey,
                  rankingDay: nextRankingDay,
                  selection: nextSelection,
                }),
              );
            }
            setRankingDay(nextRankingDay);
            setDoomerboardSelection(nextSelection);
            setAddTokenmaxxerOpen(false);
            return;
          }
          if (!finishRequest()) return;
          setAddTokenmaxxerFailure(outcome.status);
        })();
      }}
      onAddTokenmaxxerInputChange={() => {
        addTokenmaxxerRequests.invalidate();
        setAddTokenmaxxerFailure(null);
      }}
      onAddTokenmaxxerOpenChange={(open) => {
        addTokenmaxxerRequests.invalidate();
        setAddTokenmaxxerFailure(null);
        setAddTokenmaxxerOpen(open);
      }}
      onDoomerboardSelectionChange={setDoomerboardSelection}
      onDoomerboardSelectionIntent={(selection) => {
        if (!hasNativeRuntime || profileKey === null) return;
        void queryClient.prefetchQuery(
          createDoomerboardQueryOptions({
            native: doomerboard,
            profileKey,
            rankingDay,
            selection,
          }),
        );
      }}
      readReceiptScore={createReceiptScoreReader({
        client: queryClient,
        native: hasNativeRuntime ? doomerboard : null,
        profileKey: currentProfile?.touchGrassId.replace(/^#/, ""),
        rankingDay,
        scope: doomerboardSelection.scope,
        previewRows: presentation.doomerboardRows,
      })}
      onRefresh={() => {
        void stateDelivery.requestRefresh();
      }}
      onRemoveFriend={
        hasNativeRuntime && profileKey !== null
          ? (id) => removeTokenmaxxerAndRefresh(queryClient, doomerboard, profileKey, id)
          : presentation.onRemoveFriend
      }
      onSettings={() => {
        if (hasNativeRuntime) void invoke("open_settings");
        else presentation.onSettings?.();
      }}
      onUpdate={
        updateActionsAvailable
          ? () => {
              if (!hasNativeRuntime) {
                presentation.onUpdate?.();
                return;
              }
              runUpdateAction(
                updateState?.update.status === "failed" ? updates.retry : updates.install,
              );
            }
          : undefined
      }
      refreshing={deliveryView.refreshing}
      state={deliveryView.snapshot}
      tokenmaxxerRows={doomerboardSelection.audience === "mine" ? rows : undefined}
      updateActionPending={updateView.pendingAction !== null}
      updateState={updateState}
    />
  );
}

export { PanelScreen };
export type { PanelPresentation, PanelScreenProps };
