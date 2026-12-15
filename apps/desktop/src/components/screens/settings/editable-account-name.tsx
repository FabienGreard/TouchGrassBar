import { Button, CheckIcon, CloseIcon, Input, PencilIcon } from "@touchgrass/ui";
import { useState } from "react";

import { validAccountName } from "./provider-account-name";

type Props = {
  label: string;
  name: string | null;
  disabled?: boolean;
  onSave: (name: string) => Promise<boolean>;
};

export function EditableAccountName({ label, name, onSave, disabled }: Props) {
  const [draft, setDraft] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [failed, setFailed] = useState(false);
  if (draft === null) {
    return (
      <Button
        aria-label={`Rename ${label}`}
        title={`Rename ${label}`}
        type="button"
        size="quiet"
        variant="ghost"
        disabled={disabled}
        className="group/name -mx-1 min-w-0 shrink justify-start gap-1 px-1 font-[inherit] text-[11px] text-inherit"
        onClick={() => {
          setFailed(false);
          setDraft(name ?? label);
        }}
      >
        <span className="truncate">{label}</span>
        <PencilIcon
          aria-hidden="true"
          className="size-2.5 opacity-50 group-hover/name:opacity-100"
          tone="muted"
        />
      </Button>
    );
  }

  const canSave = !saving && !disabled && validAccountName(draft);
  async function save() {
    if (!canSave || draft === null) return;
    setSaving(true);
    try {
      if (draft.trim() === (name ?? label) || (await onSave(draft.trim()))) setDraft(null);
      else setFailed(true);
    } catch {
      setFailed(true);
    } finally {
      setSaving(false);
    }
  }

  return (
    <span className="inline-flex min-w-0 items-center gap-0.5">
      <Input
        aria-label="Account name"
        autoFocus
        autoComplete="off"
        className="h-5 w-32 rounded px-1.5 text-[11px] text-sheet-ink"
        disabled={saving}
        maxLength={32}
        value={draft}
        onFocus={(event) => event.currentTarget.select()}
        onChange={(event) => {
          setDraft(event.currentTarget.value);
          setFailed(false);
        }}
        onKeyDown={(event) => {
          if (event.nativeEvent.isComposing || (event.key !== "Escape" && event.key !== "Enter"))
            return;
          event.preventDefault();
          event.stopPropagation();
          if (event.key === "Escape") setDraft(null);
          else void save();
        }}
      />
      <Button
        size="quiet"
        variant="ghost"
        className="size-5 p-0"
        type="button"
        aria-label="Save"
        title="Save"
        disabled={!canSave}
        onClick={() => void save()}
      >
        <CheckIcon aria-hidden="true" className="size-3.5" tone="primary" />
      </Button>
      <Button
        size="quiet"
        variant="ghost"
        className="size-5 p-0"
        type="button"
        aria-label="Cancel rename"
        title="Cancel rename"
        disabled={saving}
        onClick={() => setDraft(null)}
      >
        <CloseIcon aria-hidden="true" className="size-3" tone="muted" />
      </Button>
      {failed ? (
        <span role="alert" className="text-[10px]">
          Save failed
        </span>
      ) : null}
    </span>
  );
}
