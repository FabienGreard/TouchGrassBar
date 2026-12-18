import {
  providerTracksTokens,
  type CodingProvider,
  type ProviderPresentation,
  type SanitizedDesktopState,
  type UpdateState,
} from "@touchgrass/contracts";
import { PanelShell } from "@touchgrass/ui";
import { useState } from "react";

import { AddTokenmaxxerDialog } from "@/components/dialogs/add-tokenmaxxer-dialog";
import type { AddTokenmaxxerFailure } from "@/components/dialogs/add-tokenmaxxer";
import {
  Doomerboard,
  type CurrentProfile,
  type DoomerboardRow,
} from "@/components/panel/doomerboard";
import { LoadingPanel } from "@/components/panel/loading-panel";
import { PanelHeader, type PanelUpdateAction } from "@/components/panel/panel-header";
import { ProviderCard, type PanelAccountActions } from "@/components/panel/provider-card";
import type { ReadReceiptScore } from "./usage-receipt";
import { UsageOverview } from "@/components/panel/usage-overview";
import { defaultDoomerboardQuery, type DoomerboardQuery } from "@/native-state/doomerboard-query";

// Kiro reports credits, not tokens: it keeps its quota card only.
function tracksTokens({ provider }: ProviderPresentation) {
  return providerTracksTokens(provider);
}

function updateActionPresentation(
  updateState: UpdateState | null,
  updateActionPending: boolean,
): PanelUpdateAction | null {
  const update = updateState?.update;
  if (!update) return null;

  if (updateActionPending) {
    if (update.status === "available") {
      return { busy: true, indicator: "spinner", label: "Starting update download" };
    }
    if (update.status === "failed") {
      return { busy: true, indicator: "spinner", label: "Retrying update" };
    }
  }

  switch (update.status) {
    case "available":
      return {
        busy: false,
        indicator: "download",
        label: updateState.onlineFeaturesPaused
          ? "Install required update and relaunch"
          : "Install update and relaunch",
      };
    case "checking":
      return { busy: true, indicator: "spinner", label: "Checking for updates" };
    case "downloading":
      return {
        busy: true,
        indicator: "progress",
        label:
          update.progressPercent === null || update.progressPercent === undefined
            ? "Downloading signed update"
            : `Downloading signed update, ${update.progressPercent} percent`,
        progressPercent: update.progressPercent,
      };
    case "failed":
      return {
        busy: false,
        indicator: "download",
        label: updateState.onlineFeaturesPaused ? "Retry required update" : "Retry update",
      };
    case "installing":
      return {
        busy: true,
        indicator: "finalizing",
        label: "Installing and relaunching",
      };
    case "idle":
    case "unavailable":
    case "upToDate":
      return null;
  }
}

type PanelViewProps = {
  accountActions?: PanelAccountActions | undefined;
  addTokenmaxxerFailure?: AddTokenmaxxerFailure | null | undefined;
  addTokenmaxxerOpen?: boolean | undefined;
  addTokenmaxxerSubmitting?: boolean | undefined;
  currentProfile?: CurrentProfile | null | undefined;
  doomerboardLoading?: boolean | undefined;
  doomerboardScoreTime?: number | undefined;
  doomerboardRows?: readonly DoomerboardRow[] | undefined;
  doomerboardSelection?: DoomerboardQuery | undefined;
  error: boolean;
  loadingProviderEnabled?: Readonly<Record<CodingProvider, boolean>> | undefined;
  nativeGlass?: boolean;
  onAddTokenmaxxer?: ((touchGrassId: string) => void) | undefined;
  onAddTokenmaxxerInputChange?: (() => void) | undefined;
  onAddTokenmaxxerOpenChange?: ((open: boolean) => void) | undefined;
  onDoomerboardSelectionChange?: ((selection: DoomerboardQuery) => void) | undefined;
  onDoomerboardSelectionIntent?: ((selection: DoomerboardQuery) => void) | undefined;
  onRefresh: () => void;
  onRemoveFriend?: ((touchGrassId: string) => Promise<boolean>) | undefined;
  onSettings: () => void;
  onUpdate?: (() => void) | undefined;
  readReceiptScore?: ReadReceiptScore | undefined;
  refreshing: boolean;
  state: SanitizedDesktopState | null;
  tokenmaxxerRows?: readonly DoomerboardRow[] | undefined;
  updateActionPending?: boolean | undefined;
  updateState?: UpdateState | null | undefined;
};

function PanelView({
  accountActions,
  addTokenmaxxerFailure = null,
  addTokenmaxxerOpen = false,
  addTokenmaxxerSubmitting = false,
  currentProfile,
  doomerboardLoading = false,
  doomerboardScoreTime,
  doomerboardRows,
  doomerboardSelection = defaultDoomerboardQuery,
  error,
  loadingProviderEnabled,
  nativeGlass = false,
  onAddTokenmaxxer = () => undefined,
  onAddTokenmaxxerInputChange = () => undefined,
  onAddTokenmaxxerOpenChange = () => undefined,
  onDoomerboardSelectionChange = () => undefined,
  onDoomerboardSelectionIntent = () => undefined,
  onRefresh,
  onRemoveFriend,
  onSettings,
  onUpdate = () => undefined,
  readReceiptScore,
  refreshing,
  state,
  tokenmaxxerRows,
  updateActionPending = false,
  updateState = null,
}: PanelViewProps) {
  const [dialogContainer, setDialogContainer] = useState<HTMLDivElement | null>(null);
  const visibleProviders: ProviderPresentation[] =
    state?.providers.filter((provider) => !provider.disabled) ?? [];
  const updateAction = updateActionPresentation(updateState, updateActionPending);

  return (
    <div className="relative w-fit max-w-full">
      <div data-slot="panel-viewport">
        <PanelShell data-glass={nativeGlass ? "true" : "false"} glass={nativeGlass}>
          <PanelHeader
            error={error}
            onAddTokenmaxxer={() => onAddTokenmaxxerOpenChange(true)}
            onRefresh={onRefresh}
            onSettings={onSettings}
            onUpdate={onUpdate}
            refreshing={refreshing}
            state={state}
            updateAction={updateAction}
          />

          {!state ? (
            <LoadingPanel loading={!error} providerEnabled={loadingProviderEnabled} />
          ) : (
            <>
              <div>
                {visibleProviders.map((provider) => (
                  <ProviderCard
                    key={provider.provider}
                    presentation={provider}
                    accountActions={accountActions}
                  />
                ))}
              </div>
              <UsageOverview
                history={state.usageHistory}
                providers={visibleProviders.filter(tracksTokens)}
                topModelUsage={state.topModelUsage}
                usage={state.combinedUsage}
              />
              <Doomerboard
                currentProfile={currentProfile}
                key="doomerboard"
                loading={doomerboardLoading}
                onAddTokenmaxxer={() => onAddTokenmaxxerOpenChange(true)}
                onRemoveFriend={onRemoveFriend}
                onSelectionChange={onDoomerboardSelectionChange}
                onSelectionIntent={onDoomerboardSelectionIntent}
                portalContainer={dialogContainer}
                providers={state.providers.filter(tracksTokens)}
                readReceiptScore={readReceiptScore}
                scoreTime={doomerboardScoreTime}
                rows={doomerboardRows}
                selection={doomerboardSelection}
                tokenmaxxerRows={tokenmaxxerRows}
              />
            </>
          )}
        </PanelShell>
      </div>
      {/* Keep dialogs centered over the visible panel when the content scrolls. */}
      <div
        className="[container-type:size] absolute inset-0 z-50 overflow-hidden rounded-panel empty:hidden"
        data-slot="panel-dialogs"
        ref={setDialogContainer}
      />
      <AddTokenmaxxerDialog
        failure={addTokenmaxxerFailure}
        key={addTokenmaxxerOpen ? "open" : "closed"}
        onAddTokenmaxxer={onAddTokenmaxxer}
        onInputChange={onAddTokenmaxxerInputChange}
        onOpenChange={onAddTokenmaxxerOpenChange}
        open={addTokenmaxxerOpen}
        portalContainer={dialogContainer}
        submitting={addTokenmaxxerSubmitting}
      />
    </div>
  );
}

export { PanelView };
export type { PanelViewProps };
