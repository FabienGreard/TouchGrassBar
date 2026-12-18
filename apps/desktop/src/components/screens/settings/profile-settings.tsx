import { Button, Input, ProfileCard } from "@touchgrass/ui";
import type { ProfileProvisioningStatus } from "@touchgrass/contracts";
import { useEffect, useRef } from "react";

import { useCopyText } from "@/components/use-copy-text";
import { RecoveryInstructions } from "@/components/recovery-instructions";

import { ProfileAccessSettings, type ProfileAccess } from "./connected-macs";
import { ProfileEditor, ProfileIdentity } from "./profile-editor";
import { focusAndSelectRecoveryInput, maskRecoveryKeySuffix } from "./recovery-key-input";

const profileCardClass = "border-sheet-row-border bg-sheet-row py-3.5 shadow-none";

type SettingsProfile = {
  access?: ProfileAccess;
  displayName: string;
  recoveryKeySuffix: string | null;
  touchGrassId: string;
};

function ProfileSettings({
  onDisplayNameChange,
  onHideRecoveryKey,
  onRevealRecoveryKey,
  onStartRecovery,
  pendingDisplayName,
  profile = null,
  profileProvisioning = "not-authorized",
  recoveryFailed = false,
  recoveryKey = null,
  revealingRecoveryKey = false,
}: {
  onDisplayNameChange?: ((displayName: string) => boolean | Promise<boolean> | void) | undefined;
  onHideRecoveryKey?: (() => void) | undefined;
  onRevealRecoveryKey?: (() => void) | undefined;
  onStartRecovery?: (() => void) | undefined;
  pendingDisplayName?: string | null | undefined;
  profile?: SettingsProfile | null | undefined;
  profileProvisioning?: ProfileProvisioningStatus | undefined;
  recoveryFailed?: boolean | undefined;
  recoveryKey?: string | null | undefined;
  revealingRecoveryKey?: boolean | undefined;
}) {
  const pendingName = pendingDisplayName?.trim() || "Your Profile";
  const recoveryInput = useRef<HTMLTextAreaElement>(null);
  const recoveryKeyVisible = recoveryKey !== null;
  const outdated = profile?.access?.macs?.some((mac) => mac.current && !mac.hasCurrentKey);
  const { copyStatus, copyText } = useCopyText(recoveryKey ?? "");
  const recoveryKeyUnavailable =
    revealingRecoveryKey ||
    (recoveryKeyVisible ? onHideRecoveryKey === undefined : onRevealRecoveryKey === undefined);

  useEffect(() => {
    if (recoveryKey !== null) focusAndSelectRecoveryInput(recoveryInput.current);
  }, [recoveryKey]);

  function toggleRecoveryKey() {
    if (recoveryKeyVisible) {
      onHideRecoveryKey?.();
      return;
    }
    onRevealRecoveryKey?.();
  }

  return (
    <div className="grid gap-6" data-slot="profile-settings">
      {profile === null ? (
        profileProvisioning === "profile-pending" ? (
          <ProfileCard className={profileCardClass} data-profile-state="profile-pending">
            <div className="flex items-center gap-3">
              <ProfileIdentity displayName={pendingName}>
                <small className="mt-0.5 block text-[12px] leading-[18px] text-sheet-muted">
                  TouchGrass ID · Profile Pending
                </small>
              </ProfileIdentity>
            </div>
            <p className="mt-3 mb-0 border-t border-sheet-row-border pt-3 text-[12px] leading-[18px] text-sheet-muted">
              Assigned automatically when Profile services are available. Local provider utility
              remains available.
            </p>
          </ProfileCard>
        ) : (
          <ProfileCard className={profileCardClass} data-profile-state="unavailable">
            <strong className="block text-[13px] font-semibold">Profile unavailable</strong>
            <small className="mt-1 block text-[12px] leading-[18px] text-sheet-muted">
              Reopen Settings to check this Profile.
            </small>
          </ProfileCard>
        )
      ) : (
        <ProfileEditor
          className={profileCardClass}
          displayName={profile.displayName}
          key={profile.touchGrassId}
          onDisplayNameChange={onDisplayNameChange}
          touchGrassId={profile.touchGrassId}
        />
      )}
      <ProfileAccessSettings key={profile?.touchGrassId} profile={profile}>
        <RecoveryInstructions className="text-[12px] leading-[18px]" />
        <div className="grid gap-3 rounded-[12px] border border-sheet-row-border bg-sheet-row px-4 py-3.5">
          {outdated ? (
            <p className="m-0 text-[12px] leading-[18px]" role="note">
              The key on this computer is missing or out of date. Get the current key from another
              trusted computer or select Replace key.
            </p>
          ) : profile === null || profile.recoveryKeySuffix === null ? (
            <div data-profile-recovery-key-state="unavailable">
              <strong className="block text-[13px] font-semibold">Recovery Key unavailable</strong>
              <small className="mt-0.5 block text-[12px] leading-[18px] text-sheet-muted">
                {profile === null
                  ? "Available when this Profile is ready."
                  : "Secure storage is not available."}
              </small>
            </div>
          ) : (
            <div>
              <strong className="block text-[13px] font-semibold">Recovery Key</strong>
              <small className="mt-0.5 block text-[12px] leading-[18px] text-sheet-muted">
                Stored in the secure storage of this computer.
                {profile.access && !profile.access.macs
                  ? " The key may have changed on another computer."
                  : ""}
              </small>
              {recoveryKeyVisible ? (
                <div
                  className="mt-3 rounded-[12px] border border-input bg-white shadow-control transition-[border-color,box-shadow] focus-within:border-pearl-focus focus-within:ring-3 focus-within:ring-pearl-focus/25 contrast-more:border-pearl-ink"
                  data-slot="revealed-recovery-key"
                >
                  <textarea
                    aria-label="Recovery Key"
                    autoComplete="off"
                    autoFocus
                    className="block min-h-14 w-full resize-none overflow-hidden border-0 bg-transparent px-4 pt-3 pb-1 font-mono text-[11px] leading-5 tracking-[0.04em] break-all whitespace-pre-wrap text-sheet-ink outline-none"
                    disabled={recoveryKeyUnavailable}
                    onFocus={(event) => event.currentTarget.select()}
                    readOnly
                    ref={recoveryInput}
                    rows={2}
                    spellCheck={false}
                    value={recoveryKey}
                    wrap="soft"
                  />
                  <div className="flex min-h-7 items-center justify-end gap-1.5 px-2 pb-2">
                    <span
                      aria-live="polite"
                      className="text-[11px] text-sheet-muted"
                      data-copy-feedback={copyStatus}
                    >
                      {copyStatus === "copied"
                        ? "Copied"
                        : copyStatus === "unavailable"
                          ? "Copy unavailable"
                          : ""}
                    </span>
                    <Button
                      aria-label="Copy Recovery Key"
                      data-copy-status={copyStatus}
                      disabled={recoveryKeyUnavailable}
                      onClick={() => void copyText()}
                      size="settings"
                      type="button"
                      variant="ghost"
                    >
                      Copy
                    </Button>
                    <Button
                      aria-expanded
                      aria-label="Hide Recovery Key"
                      disabled={recoveryKeyUnavailable}
                      onClick={toggleRecoveryKey}
                      size="settings"
                      type="button"
                      variant="ghost"
                    >
                      Hide
                    </Button>
                  </div>
                </div>
              ) : (
                <div className="relative mt-3" data-slot="masked-recovery-key">
                  <Input
                    aria-label="Recovery Key"
                    autoComplete="off"
                    className="h-10 pr-24 font-mono text-[12px] tracking-[0.06em]"
                    disabled={recoveryKeyUnavailable}
                    onFocus={(event) => event.currentTarget.select()}
                    readOnly
                    spellCheck={false}
                    type="text"
                    value={maskRecoveryKeySuffix(profile.recoveryKeySuffix)}
                  />
                  <Button
                    aria-expanded={false}
                    aria-label="View Recovery Key"
                    className="absolute top-1/2 right-2 -translate-y-1/2"
                    disabled={recoveryKeyUnavailable}
                    onClick={toggleRecoveryKey}
                    size="settings"
                    type="button"
                    variant="ghost"
                  >
                    {revealingRecoveryKey ? "Opening…" : "View"}
                  </Button>
                </div>
              )}
            </div>
          )}
          <div className="flex items-center justify-between gap-4 border-t border-sheet-line pt-3">
            <span>
              <strong className="block text-[13px] font-semibold">Recover a Profile</strong>
              <small className="mt-0.5 block text-[12px] leading-[18px] text-sheet-muted">
                Use a saved key. If you forgot the ID, try the key alone.
              </small>
            </span>
            <Button
              size="settings"
              disabled={onStartRecovery === undefined}
              onClick={onStartRecovery}
              type="button"
            >
              Enter Recovery Key…
            </Button>
          </div>
          {recoveryFailed ? (
            <small aria-live="polite" className="block text-[12px] leading-[18px] text-sheet-muted">
              Profile recovery failed. Try again.
            </small>
          ) : null}
        </div>
      </ProfileAccessSettings>
    </div>
  );
}

export { ProfileSettings };
export type { SettingsProfile };
