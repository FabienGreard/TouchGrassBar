import {
  Brand,
  Button,
  NativeWindow,
  NativeWindowContent,
  NativeWindowNav,
  NativeWindowNavItem,
  NativeWindowSidebar,
  RefreshIcon,
} from "@touchgrass/ui";
import type { CodingProvider, ProfileProvisioningStatus, UpdateState } from "@touchgrass/contracts";
import { useState } from "react";

import type { SettingsProviderAccessPresentation } from "@/components/provider-access/presentation";

import { ProfileSettings, type SettingsProfile } from "./profile-settings";
import {
  resolveSettingsSectionHash,
  settingsSections,
  type SettingsSection,
} from "./settings-section";
import { SettingsToggleRow } from "./settings-toggle-row";
import { SettingsProviderCard, type ProviderAccountsAdapter } from "./provider-accounts";
import { UpdatesSettings } from "./updates-settings";

const sectionLabels: Record<SettingsSection, string> = {
  general: "General",
  providers: "Providers",
  profile: "Profile",
};

type SettingsScreenProps = {
  accountAdapter?: ProviderAccountsAdapter | undefined;
  autoUpdates?: boolean | null | undefined;
  busyProviders?: boolean | undefined;
  launchAtLogin?: boolean | null | undefined;
  launchAtLoginRequiresApproval?: boolean | undefined;
  launchAtLoginSaving?: boolean | undefined;
  onAutoUpdatesChange?: ((value: boolean) => void) | undefined;
  onCheckProviders?: (() => void) | undefined;
  onCheckForUpdates?: (() => void) | undefined;
  onInstallUpdate?: (() => void) | undefined;
  onLaunchAtLoginChange?: ((value: boolean) => void) | undefined;
  onOpenLoginItemsSettings?: (() => boolean | Promise<boolean> | void) | undefined;
  onOpenLatestDmg?: (() => void) | undefined;
  onOpenSource?: (() => void) | undefined;
  onProfileDisplayNameChange?:
    | ((displayName: string) => boolean | Promise<boolean> | void)
    | undefined;
  onProviderEnabledChange?: ((provider: CodingProvider, enabled: boolean) => void) | undefined;
  onShowUsedQuotaChange?: ((value: boolean) => void) | undefined;
  onHideRecoveryKey?: (() => void) | undefined;
  onRevealRecoveryKey?: (() => void) | undefined;
  onStartRecovery?: (() => void) | undefined;
  onRetryUpdate?: (() => void) | undefined;
  onSectionChange?: ((section: SettingsSection) => void) | undefined;
  pendingDisplayName?: string | null | undefined;
  profile?: SettingsProfile | null | undefined;
  profileProvisioning?: ProfileProvisioningStatus | undefined;
  recoveryFailed?: boolean | undefined;
  providers?: readonly SettingsProviderAccessPresentation[] | undefined;
  recoveryKey?: string | null | undefined;
  revealingRecoveryKey?: boolean | undefined;
  savingProviders?: readonly CodingProvider[] | undefined;
  section?: SettingsSection | undefined;
  showUsedQuota?: boolean | undefined;
  updateActionPending?: boolean | undefined;
  updateState?: UpdateState | null | undefined;
};

function SettingsScreen({
  accountAdapter,
  autoUpdates = null,
  busyProviders = false,
  launchAtLogin = null,
  launchAtLoginRequiresApproval = false,
  launchAtLoginSaving = false,
  onAutoUpdatesChange,
  onCheckProviders,
  onCheckForUpdates,
  onInstallUpdate,
  onLaunchAtLoginChange,
  onOpenLoginItemsSettings,
  onOpenLatestDmg,
  onOpenSource,
  onProfileDisplayNameChange,
  onProviderEnabledChange,
  onShowUsedQuotaChange,
  onHideRecoveryKey,
  onRevealRecoveryKey,
  onStartRecovery,
  onRetryUpdate,
  onSectionChange,
  pendingDisplayName = null,
  profile = null,
  profileProvisioning = "not-authorized",
  providers = [],
  recoveryFailed = false,
  recoveryKey = null,
  revealingRecoveryKey = false,
  savingProviders = [],
  section: controlledSection,
  showUsedQuota = false,
  updateActionPending = false,
  updateState = null,
}: SettingsScreenProps) {
  const [openingLoginSettings, setOpeningLoginSettings] = useState(false);
  const [loginSettingsFailed, setLoginSettingsFailed] = useState(false);
  const [localSection, setLocalSection] = useState<SettingsSection>(() =>
    typeof window === "undefined" ? "general" : resolveSettingsSectionHash(window.location.hash),
  );
  const section = controlledSection ?? localSection;
  const savingProviderSet = new Set(savingProviders);
  const selectSection = (nextSection: SettingsSection) => {
    if (controlledSection === undefined) setLocalSection(nextSection);
    onSectionChange?.(nextSection);
    if (typeof window !== "undefined") {
      window.history.replaceState(null, "", `#settings-${nextSection}`);
    }
  };

  return (
    <NativeWindow className="relative h-screen min-h-0 w-screen max-w-none min-w-0 min-[680px]:grid-cols-[196px_minmax(0,1fr)]">
      <NativeWindowSidebar className="h-full min-h-0 overflow-hidden px-4 py-7">
        <Brand className="px-2" />
        <NativeWindowNav aria-label="Settings sections" className="mt-8 text-[13px]">
          {settingsSections.map((item) => (
            <NativeWindowNavItem asChild key={item}>
              <button
                aria-current={section === item ? "page" : undefined}
                className="cursor-pointer border-0 bg-transparent text-left"
                onClick={() => selectSection(item)}
                type="button"
              >
                {sectionLabels[item]}
              </button>
            </NativeWindowNavItem>
          ))}
        </NativeWindowNav>
        <small className="mt-auto px-2 font-mono text-[11px] text-sheet-muted">
          Version {updateState?.currentVersion ?? "unavailable"}
        </small>
      </NativeWindowSidebar>

      <NativeWindowContent
        key={section}
        className="h-full min-h-0 overflow-y-auto px-6 py-7 min-[680px]:px-8"
      >
        <div className="mx-auto max-w-[720px]">
          <header className="mb-5">
            <h1 className="m-0 text-[26px] leading-8 font-semibold tracking-[-0.035em]">
              {sectionLabels[section]}
            </h1>
            {section === "providers" ? (
              <p className="mt-1 mb-0 text-[12px] leading-[18px] text-sheet-muted">
                Choose which providers count toward your usage and quota totals.
              </p>
            ) : null}
          </header>
          {section === "general" ? (
            <div className="grid gap-6">
              <section className="grid gap-2.5">
                <h2 className="m-0 text-[15px] font-semibold">Startup</h2>
                <div className="grid rounded-[12px] border border-sheet-row-border bg-sheet-row">
                  <SettingsToggleRow
                    checked={!launchAtLoginRequiresApproval && (launchAtLogin ?? false)}
                    className="border-0 bg-transparent"
                    description={
                      launchAtLoginRequiresApproval
                        ? "macOS approval required."
                        : launchAtLogin === null
                          ? "Login startup status unavailable."
                          : "Start quietly in the menu bar."
                    }
                    disabled={
                      launchAtLogin === null ||
                      launchAtLoginRequiresApproval ||
                      launchAtLoginSaving ||
                      onLaunchAtLoginChange === undefined
                    }
                    label="Open at login"
                    onCheckedChange={onLaunchAtLoginChange}
                  />
                  {launchAtLoginRequiresApproval && onOpenLoginItemsSettings ? (
                    <div className="grid px-4 pb-3">
                      <Button
                        aria-busy={openingLoginSettings || undefined}
                        className="justify-self-start"
                        size="settings"
                        disabled={openingLoginSettings}
                        onClick={async () => {
                          setOpeningLoginSettings(true);
                          setLoginSettingsFailed(false);
                          try {
                            setLoginSettingsFailed((await onOpenLoginItemsSettings()) === false);
                          } catch {
                            setLoginSettingsFailed(true);
                          } finally {
                            setOpeningLoginSettings(false);
                          }
                        }}
                        type="button"
                        variant="ghost"
                      >
                        <span aria-live="polite" className="inline-grid">
                          <span
                            aria-hidden={loginSettingsFailed ? true : undefined}
                            className={`${loginSettingsFailed ? "invisible " : ""}col-start-1 row-start-1 flex items-center justify-center`}
                          >
                            Open System Settings ↗
                          </span>
                          <span
                            aria-hidden={loginSettingsFailed ? undefined : true}
                            className={`${loginSettingsFailed ? "" : "invisible "}col-start-1 row-start-1 flex items-center justify-center gap-1`}
                          >
                            Could not open. Try again
                            <RefreshIcon aria-hidden="true" className="size-3" />
                          </span>
                        </span>
                      </Button>
                    </div>
                  ) : null}
                </div>
              </section>
              <section className="grid gap-2.5">
                <h2 className="m-0 text-[15px] font-semibold">Quota</h2>
                <SettingsToggleRow
                  checked={showUsedQuota}
                  description="Fill the bars with what you used, like Claude /usage."
                  disabled={onShowUsedQuotaChange === undefined}
                  label="Show used quota"
                  onCheckedChange={onShowUsedQuotaChange}
                />
              </section>
              <section className="grid gap-2.5">
                <h2 className="m-0 text-[15px] font-semibold">Updates</h2>
                <UpdatesSettings
                  actionPending={updateActionPending}
                  autoUpdates={autoUpdates}
                  onAutoUpdatesChange={onAutoUpdatesChange}
                  onCheckForUpdates={onCheckForUpdates}
                  onInstall={onInstallUpdate}
                  onOpenLatestDmg={onOpenLatestDmg}
                  onOpenSource={onOpenSource}
                  onRetry={onRetryUpdate}
                  state={updateState}
                />
              </section>
            </div>
          ) : null}
          {section === "providers" ? (
            <div className="grid gap-6">
              {providers.map((provider) => (
                <SettingsProviderCard
                  key={provider.provider}
                  accountAdapter={accountAdapter}
                  busy={busyProviders}
                  displayName={provider.displayName}
                  enabled={provider.enabled}
                  onCheck={onCheckProviders}
                  onEnabledChange={
                    onProviderEnabledChange === undefined
                      ? undefined
                      : (enabled) => onProviderEnabledChange(provider.provider, enabled)
                  }
                  provider={provider.provider}
                  savingEnabled={savingProviderSet.has(provider.provider)}
                  state={provider.state}
                />
              ))}
            </div>
          ) : null}
          {section === "profile" ? (
            <ProfileSettings
              onDisplayNameChange={onProfileDisplayNameChange}
              onHideRecoveryKey={onHideRecoveryKey}
              onRevealRecoveryKey={onRevealRecoveryKey}
              onStartRecovery={onStartRecovery}
              pendingDisplayName={pendingDisplayName}
              profile={profile}
              profileProvisioning={profileProvisioning}
              recoveryFailed={recoveryFailed}
              recoveryKey={recoveryKey}
              revealingRecoveryKey={revealingRecoveryKey}
            />
          ) : null}
        </div>
      </NativeWindowContent>
    </NativeWindow>
  );
}

export { SettingsScreen };
export type { SettingsScreenProps };
