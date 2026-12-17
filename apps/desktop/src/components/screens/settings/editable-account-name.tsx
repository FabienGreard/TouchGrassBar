import { Button, Input } from "@touchgrass/ui";
import { useState } from "react";

import { validAccountName } from "./provider-account-name";

type Props = {
  label: string;
  disabled: boolean;
  onSave: (name: string) => void;
};

export function EditableAccountName({ label, onSave, disabled }: Props) {
  const [editing, setEditing] = useState(false);

  if (!editing) {
    return (
      <Button
        aria-label={`Rename ${label}`}
        title={`Rename ${label}`}
        type="button"
        size="quiet"
        variant="ghost"
        disabled={disabled}
        className="-mx-1 h-6 min-w-0 shrink cursor-text justify-start px-1 text-[13px] font-medium text-inherit disabled:opacity-100"
        onClick={() => setEditing(true)}
      >
        <span className="truncate">{label}</span>
      </Button>
    );
  }

  return (
    <Input
      aria-label="Account name"
      autoFocus
      autoComplete="off"
      className="-mx-1 h-6 w-52 min-w-0 rounded px-1 text-[13px] font-medium text-sheet-ink"
      maxLength={32}
      defaultValue={label}
      onFocus={(event) => event.currentTarget.select()}
      onBlur={(event) => {
        setEditing(false);
        const value = event.currentTarget.value;
        if (validAccountName(value) && value.trim() !== label) onSave(value.trim());
      }}
      onKeyDown={(event) => {
        if (event.nativeEvent.isComposing || (event.key !== "Escape" && event.key !== "Enter"))
          return;
        event.preventDefault();
        event.stopPropagation();
        if (event.key === "Escape") event.currentTarget.value = label;
        event.currentTarget.blur();
      }}
    />
  );
}
