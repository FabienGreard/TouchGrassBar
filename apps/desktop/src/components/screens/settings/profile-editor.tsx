import { Button, ProfileCard } from "@touchgrass/ui";
import { useState, type ReactNode } from "react";

import { DisplayNameInput } from "@/components/display-name-input";
import { useCopyText } from "@/components/use-copy-text";

type ProfileEditorProps = {
  className?: string;
  displayName: string;
  onDisplayNameChange?: ((displayName: string) => boolean | Promise<boolean> | void) | undefined;
  touchGrassId: string;
};

function ProfileIdentity({ displayName, children }: { displayName: string; children: ReactNode }) {
  const initialLetter = displayName.trim().slice(0, 1).toUpperCase() || "?";
  return (
    <>
      <span className="grid size-10 shrink-0 place-items-center rounded-full bg-action text-[13px] font-medium text-accent-foreground">
        {initialLetter}
      </span>
      <div className="min-w-0 flex-1">
        <strong className="block truncate text-[13px] font-medium">
          <span className="sr-only">Display name </span>
          {displayName}
        </strong>
        {children}
      </div>
    </>
  );
}

function ProfileEditor(props: ProfileEditorProps) {
  const [editing, setEditing] = useState(false);
  const [draftDisplayName, setDraftDisplayName] = useState(props.displayName);
  const [saveFailed, setSaveFailed] = useState(false);
  const [saving, setSaving] = useState(false);
  const { copyStatus, copyText } = useCopyText(props.touchGrassId);
  const visibleName = saving ? draftDisplayName.trim() : props.displayName;

  function beginEditing() {
    setDraftDisplayName(props.displayName);
    setSaveFailed(false);
    setEditing(true);
  }

  function cancelEditing() {
    setDraftDisplayName(props.displayName);
    setSaveFailed(false);
    setEditing(false);
  }

  async function saveDisplayName() {
    const displayName = draftDisplayName.trim();
    if (!displayName || displayName.length > 40 || props.onDisplayNameChange === undefined) {
      return;
    }
    if (displayName === props.displayName) {
      setEditing(false);
      return;
    }
    setSaveFailed(false);
    setSaving(true);
    setEditing(false);
    try {
      const saved = await props.onDisplayNameChange(displayName);
      if (saved === false) {
        setSaveFailed(true);
        setEditing(true);
        return;
      }
    } catch {
      setSaveFailed(true);
      setEditing(true);
    } finally {
      setSaving(false);
    }
  }

  if (editing) {
    return (
      <ProfileCard className={props.className} data-profile-state="editing">
        <form
          className="grid gap-3"
          onSubmit={(event) => {
            event.preventDefault();
            void saveDisplayName();
          }}
        >
          <label>
            <small className="mb-1.5 block text-[13px] font-semibold">Display name</small>
            <DisplayNameInput
              aria-label="Display name"
              className="text-[13px] font-medium"
              autoFocus
              disabled={saving}
              maxLength={40}
              onChange={(event) => setDraftDisplayName(event.target.value)}
              value={draftDisplayName}
            />
          </label>
          <small
            aria-live="polite"
            className="text-[12px] text-sheet-muted empty:sr-only"
            data-display-name-save-state={saveFailed ? "failed" : "idle"}
          >
            {saveFailed ? "Display Name could not be saved. Try again." : ""}
          </small>
          <div className="flex justify-end gap-1.5">
            <Button
              disabled={saving}
              onClick={cancelEditing}
              size="settings"
              type="button"
              variant="ghost"
            >
              Cancel
            </Button>
            <Button
              disabled={
                saving ||
                draftDisplayName.trim().length === 0 ||
                draftDisplayName.trim().length > 40
              }
              size="settings"
              type="submit"
            >
              {saving ? "Saving…" : "Save"}
            </Button>
          </div>
        </form>
      </ProfileCard>
    );
  }

  return (
    <ProfileCard className={props.className} data-profile-state={saving ? "saving" : "saved"}>
      <div className="flex items-center gap-3">
        <ProfileIdentity displayName={visibleName}>
          <div className="mt-0.5 flex flex-wrap items-center gap-x-1 text-[12px] text-sheet-muted">
            <span>TouchGrass ID</span>
            <Button
              aria-label={`Copy TouchGrass ID ${props.touchGrassId}`}
              className="h-[18px] max-w-full px-1 font-mono text-[12px] font-normal text-sheet-ink"
              data-copy-status={copyStatus}
              onClick={() => void copyText()}
              size="quiet"
              title={
                copyStatus === "copied"
                  ? "Copied"
                  : copyStatus === "unavailable"
                    ? "Copy unavailable"
                    : "Copy TouchGrass ID"
              }
              type="button"
              variant="ghost"
            >
              <span className="truncate">{props.touchGrassId}</span>
            </Button>
            <span
              aria-live="polite"
              className="text-[11px] text-sheet-ink"
              data-copy-feedback={copyStatus}
            >
              {copyStatus === "copied"
                ? "Copied"
                : copyStatus === "unavailable"
                  ? "Unavailable"
                  : ""}
            </span>
          </div>
        </ProfileIdentity>
        {props.onDisplayNameChange ? (
          <Button
            className="-mr-3"
            disabled={saving}
            onClick={beginEditing}
            size="settings"
            type="button"
            variant="ghost"
          >
            {saving ? "Saving…" : "Edit"}
          </Button>
        ) : null}
      </div>
    </ProfileCard>
  );
}

export { ProfileEditor, ProfileIdentity };
export type { ProfileEditorProps };
