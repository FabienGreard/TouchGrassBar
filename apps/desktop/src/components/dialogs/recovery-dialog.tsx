import {
  Button,
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogTitle,
  Input,
} from "@touchgrass/ui";
import { useId, useRef, useState } from "react";

import {
  focusAndSelectRecoveryInput,
  RECOVERY_KEY_PLACEHOLDER,
} from "@/components/screens/settings/recovery-key-input";

import { normalizeTouchGrassId } from "./add-tokenmaxxer";

type ProfileRecoveryCredentials = {
  mode: "add" | "recover";
  recoveryKey: string;
  touchGrassId: string;
};

const accessOptions = {
  add: { label: "Add this Mac", detail: "Keep other Macs connected" },
  recover: { label: "Recover Profile", detail: "Sign out all other Macs" },
};

type RecoveryDialogProps = {
  currentId?: string | undefined;
  onOpenChange: (open: boolean) => void;
  onRecover: (credentials: ProfileRecoveryCredentials) => boolean | Promise<boolean>;
  open: boolean;
  portalContainer?: HTMLElement | null | undefined;
};

function RecoveryDialog({
  currentId,
  onOpenChange,
  onRecover,
  open,
  portalContainer = null,
}: RecoveryDialogProps) {
  const [touchGrassId, setTouchGrassId] = useState("");
  const [recoveryKey, setRecoveryKey] = useState("");
  const [mode, setMode] = useState<ProfileRecoveryCredentials["mode"]>("add");
  const [step, setStep] = useState<"enter" | "review" | "submitting" | "failed">("enter");
  const touchGrassIdInputId = useId();
  const recoveryKeyInputId = useId();
  const warningId = useId();
  const recoveryKeyInput = useRef<HTMLInputElement>(null);
  const opener = useRef<HTMLElement | null>(null);
  const submitting = step === "submitting";
  const reviewing = step === "review" || submitting;

  function close() {
    setTouchGrassId("");
    setRecoveryKey("");
    setStep("enter");
    setMode("add");
    onOpenChange(false);
  }

  async function submit() {
    if (submitting || !recoveryKey.trim()) return;
    if (!reviewing) {
      setStep("review");
      return;
    }
    setStep("submitting");
    try {
      const recovered = await onRecover({
        mode,
        recoveryKey: recoveryKey.trim(),
        touchGrassId: normalizeTouchGrassId(touchGrassId),
      });
      if (recovered) close();
      else setStep("failed");
    } catch {
      setStep("failed");
    }
  }

  return (
    <Dialog
      onOpenChange={(nextOpen) => {
        if (!nextOpen && !submitting) close();
      }}
      open={open}
    >
      <DialogContent
        className="max-h-[calc(100%_-_32px)] max-w-[380px] overflow-y-auto"
        container={portalContainer}
        onOpenAutoFocus={(event) => {
          event.preventDefault();
          opener.current =
            document.activeElement instanceof HTMLElement ? document.activeElement : null;
          focusAndSelectRecoveryInput(recoveryKeyInput.current);
        }}
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          opener.current?.focus();
        }}
        onEscapeKeyDown={(event) => {
          if (submitting) event.preventDefault();
        }}
        onPointerDownOutside={(event) => {
          if (submitting) event.preventDefault();
        }}
        position={portalContainer ? "container" : "viewport"}
      >
        <div className="relative px-8 text-center">
          <DialogTitle className="m-0 text-[14px] font-bold">
            Use your Profile on this Mac
          </DialogTitle>
          <DialogDescription className="mt-1 mb-0 text-[10px] leading-4 text-pearl-muted contrast-more:text-pearl-ink">
            {reviewing
              ? "Choose which Macs can sync this Profile."
              : "If you forgot your TouchGrass ID, leave it blank."}
          </DialogDescription>
          <span className="absolute -top-1 -right-1 text-[16px]">
            <DialogClose asChild>
              <Button
                aria-label="Close recovery dialog"
                disabled={submitting}
                size="icon"
                type="button"
                variant="ghost"
              >
                ×
              </Button>
            </DialogClose>
          </span>
        </div>

        <form
          className="mt-4 grid gap-3 text-[10px] leading-4"
          onSubmit={(event) => {
            event.preventDefault();
            void submit();
          }}
        >
          {reviewing ? (
            <>
              <fieldset disabled={submitting} className="m-0 grid gap-2 border-0 p-0">
                <legend className="sr-only">Profile access</legend>
                {(["add", "recover"] as const).map((option) => (
                  <label
                    key={option}
                    className="flex items-start gap-2 rounded-[10px] border border-sheet-line bg-white/52 px-3 py-2 has-checked:border-pearl-focus"
                  >
                    <input
                      aria-describedby={`${warningId}-${option}`}
                      aria-labelledby={`${warningId}-${option}-label`}
                      autoFocus={mode === option}
                      checked={mode === option}
                      className="accent-action mt-0.5"
                      name="access"
                      onChange={() => setMode(option)}
                      type="radio"
                    />
                    <strong id={`${warningId}-${option}-label`}>
                      {accessOptions[option].label}
                    </strong>
                    <span
                      className="ml-auto text-pearl-muted contrast-more:text-pearl-ink"
                      id={`${warningId}-${option}`}
                    >
                      {accessOptions[option].detail}
                    </span>
                  </label>
                ))}
              </fieldset>
              <div
                aria-live="polite"
                className="rounded-[10px] border border-[#d7bd83] bg-[#fff4d9] px-3 py-2 text-[#4f3912]"
                id={warningId}
              >
                {currentId && currentId !== normalizeTouchGrassId(touchGrassId) ? (
                  <p className="mt-0 mb-1 font-semibold">
                    Save the key for {currentId} before you switch Profiles on this Mac.
                  </p>
                ) : null}
                <p className="m-0">
                  {mode === "add"
                    ? "Other trusted Macs stay connected and can send pending uploads."
                    : "All other Macs will sign out. They cannot send pending uploads. Usage can be partial if some data never reached the server."}
                </p>
                <p className="mt-1 mb-0">
                  You keep synced usage and My Tokenmaxxers. Connect Claude and Codex accounts on
                  this Mac.
                </p>
                <p className="mt-1 mb-0 font-semibold">
                  This replaces your key. Save the new Recovery Key from Settings → Profile on this
                  Mac.
                </p>
              </div>
            </>
          ) : (
            <>
              <div>
                <label className="block font-semibold" htmlFor={recoveryKeyInputId}>
                  Recovery Key
                </label>
                <Input
                  aria-describedby={`${recoveryKeyInputId}-help`}
                  autoComplete="off"
                  autoFocus={recoveryKey.length > 0}
                  className="mt-1 font-mono tracking-[0.06em]"
                  id={recoveryKeyInputId}
                  onChange={(event) => {
                    setRecoveryKey(event.target.value);
                    setStep("enter");
                  }}
                  onFocus={(event) => event.currentTarget.select()}
                  placeholder={RECOVERY_KEY_PLACEHOLDER}
                  ref={recoveryKeyInput}
                  required
                  spellCheck={false}
                  type="password"
                  value={recoveryKey}
                />
                <p
                  className="mt-1 mb-0 text-pearl-muted contrast-more:text-pearl-ink"
                  id={`${recoveryKeyInputId}-help`}
                >
                  On a trusted Mac, open Settings → Profile to view or replace the key. Without a
                  trusted Mac or the current key, you cannot recover this Profile.
                </p>
              </div>
              <div>
                <label className="block font-semibold" htmlFor={touchGrassIdInputId}>
                  TouchGrass ID (optional)
                </label>
                <Input
                  aria-describedby={`${touchGrassIdInputId}-help`}
                  autoComplete="off"
                  className="mt-1 font-mono tracking-[0.06em] uppercase"
                  id={touchGrassIdInputId}
                  onChange={(event) => {
                    setTouchGrassId(event.target.value);
                    setStep("enter");
                  }}
                  onFocus={(event) => event.currentTarget.select()}
                  placeholder="TG-…"
                  spellCheck={false}
                  value={touchGrassId}
                />
                <p
                  className="mt-1 mb-0 text-pearl-muted contrast-more:text-pearl-ink"
                  id={`${touchGrassIdInputId}-help`}
                >
                  An older key may require the ID. Find it in Settings → Profile or ask someone who
                  added you to My Tokenmaxxers.
                </p>
              </div>
              {step === "failed" ? (
                <p className="m-0 font-semibold" role="alert">
                  Could not connect this Mac. Check the key and ID, then try again.
                </p>
              ) : null}
            </>
          )}

          <div className="flex justify-end gap-2">
            {reviewing ? (
              <Button
                className="mr-auto"
                disabled={submitting}
                onClick={() => setStep("enter")}
                type="button"
                variant="ghost"
              >
                Back
              </Button>
            ) : null}
            <DialogClose asChild>
              <Button disabled={submitting} type="button" variant="ghost">
                Cancel
              </Button>
            </DialogClose>
            <Button
              aria-describedby={reviewing ? warningId : undefined}
              disabled={submitting || !recoveryKey.trim()}
              type="submit"
            >
              {submitting ? "Connecting…" : reviewing ? accessOptions[mode].label : "Continue"}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export { RecoveryDialog };
export type { ProfileRecoveryCredentials, RecoveryDialogProps };
