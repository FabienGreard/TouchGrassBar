import {
  Button,
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogTitle,
  Input,
} from "@touchgrass/ui";
import { useEffect, useId, useRef, useState } from "react";

import {
  focusAndSelectRecoveryInput,
  RECOVERY_KEY_PLACEHOLDER,
} from "@/components/screens/settings/recovery-key-input";

import { normalizeTouchGrassId } from "./add-tokenmaxxer";

type ProfileRecoveryCredentials = {
  recoveryKey: string;
  touchGrassId: string;
};

type MacPairing = {
  pairingCode: string;
  touchGrassId: string;
};

type PairingResult = boolean | "wallet-unavailable";

type RecoveryDialogProps = {
  currentId?: string | undefined;
  onConnect?: ((credentials: MacPairing) => PairingResult | Promise<PairingResult>) | undefined;
  onOpenChange: (open: boolean) => void;
  onRecover: (credentials: ProfileRecoveryCredentials) => boolean | Promise<boolean>;
  open: boolean;
  portalContainer?: HTMLElement | null | undefined;
};

function RecoveryDialog({
  currentId,
  onConnect,
  onOpenChange,
  onRecover,
  open,
  portalContainer = null,
}: RecoveryDialogProps) {
  const [touchGrassId, setTouchGrassId] = useState("");
  const [credential, setCredential] = useState("");
  const [useRecovery, setUseRecovery] = useState(false);
  const [step, setStep] = useState<
    "enter" | "review" | "pairing" | "recovering" | "failed" | "wallet-unavailable"
  >("enter");
  const touchGrassIdInputId = useId();
  const credentialInputId = useId();
  const warningId = useId();
  const credentialInput = useRef<HTMLInputElement>(null);
  const opener = useRef<HTMLElement | null>(null);
  const failed = step === "failed" || step === "wallet-unavailable";
  const submitting = step === "pairing" || step === "recovering";
  const reviewing = step === "review" || step === "recovering";
  const pairing = step === "pairing" || (!reviewing && !useRecovery && Boolean(onConnect));
  const normalizedId = normalizeTouchGrassId(touchGrassId);
  const ready = Boolean(credential.trim()) && (!pairing || Boolean(normalizedId));

  useEffect(() => {
    if (failed) focusAndSelectRecoveryInput(credentialInput.current);
  }, [failed]);

  function close() {
    setTouchGrassId("");
    setCredential("");
    setStep("enter");
    setUseRecovery(false);
    onOpenChange(false);
  }

  async function submit() {
    if (submitting || !ready) return;
    if (!pairing && !reviewing) {
      setStep("review");
      return;
    }
    setStep(pairing ? "pairing" : "recovering");
    try {
      const recovered =
        pairing && onConnect
          ? await onConnect({ pairingCode: credential.trim(), touchGrassId: normalizedId })
          : await onRecover({ recoveryKey: credential.trim(), touchGrassId: normalizedId });
      if (recovered === true) close();
      else setStep(recovered === "wallet-unavailable" ? recovered : "failed");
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
          focusAndSelectRecoveryInput(credentialInput.current);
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
            {pairing ? "Add this computer" : "Recover your Profile"}
          </DialogTitle>
          <DialogDescription className="mt-1 mb-0 text-[10px] leading-4 text-pearl-muted contrast-more:text-pearl-ink">
            {pairing
              ? "Keep your other computers connected to this Profile."
              : reviewing
                ? "Check what will change before you confirm."
                : "If you forgot your TouchGrass ID, leave it blank."}
          </DialogDescription>
          <span className="absolute -top-1 -right-1 text-[16px]">
            <DialogClose asChild>
              <Button
                aria-label={pairing ? "Close pairing dialog" : "Close recovery dialog"}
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
            <div
              aria-live="polite"
              className="rounded-[10px] border border-[#d7bd83] bg-[#fff4d9] px-3 py-2 text-[#4f3912]"
              id={warningId}
            >
              {currentId && currentId !== normalizedId ? (
                <p className="mt-0 mb-1 font-semibold">
                  Save the key for {currentId} before you switch Profiles on this computer.
                </p>
              ) : null}
              <p className="m-0">
                All other computers will sign out. They cannot send pending uploads. Usage can be
                partial if some data never reached the server.
              </p>
              <p className="mt-1 mb-0">
                You keep synced usage and My Tokenmaxxers. Connect Claude and Codex accounts on this
                computer.
              </p>
              <p className="mt-1 mb-0 font-semibold">
                This replaces your key. Save the new Recovery Key from Settings → Profile on this
                computer.
              </p>
            </div>
          ) : (
            <>
              <div>
                <label className="block font-semibold" htmlFor={credentialInputId}>
                  {pairing ? "Pairing code" : "Recovery Key"}
                </label>
                <Input
                  aria-describedby={
                    failed ? `${credentialInputId}-error` : `${credentialInputId}-help`
                  }
                  autoComplete="off"
                  autoFocus={credential.length > 0}
                  disabled={submitting}
                  className="mt-1 font-mono tracking-[0.06em]"
                  id={credentialInputId}
                  onChange={(event) => {
                    setCredential(event.target.value);
                    setStep("enter");
                  }}
                  onFocus={(event) => event.currentTarget.select()}
                  placeholder={pairing ? "24 characters" : RECOVERY_KEY_PLACEHOLDER}
                  ref={credentialInput}
                  required
                  spellCheck={false}
                  type="password"
                  value={credential}
                />
                <p
                  className="mt-1 mb-0 text-pearl-muted contrast-more:text-pearl-ink"
                  id={`${credentialInputId}-help`}
                >
                  {pairing
                    ? "On a trusted computer, open Settings → Profile and select Add a computer. The code works once and expires in five minutes."
                    : "On a trusted computer, open Settings → Profile to view or replace the key. Without a trusted computer or the current key, you cannot recover this Profile."}
                </p>
              </div>
              <div>
                <label className="block font-semibold" htmlFor={touchGrassIdInputId}>
                  {pairing ? "TouchGrass ID" : "TouchGrass ID (optional)"}
                </label>
                <Input
                  aria-describedby={pairing ? undefined : `${touchGrassIdInputId}-help`}
                  disabled={submitting}
                  required={pairing}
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
                {!pairing ? (
                  <p
                    className="mt-1 mb-0 text-pearl-muted contrast-more:text-pearl-ink"
                    id={`${touchGrassIdInputId}-help`}
                  >
                    An older key may require the ID. Find it in Settings → Profile or ask someone
                    who added you to My Tokenmaxxers.
                  </p>
                ) : null}
              </div>
              {onConnect ? (
                <Button
                  className="justify-self-start"
                  disabled={submitting}
                  onClick={() => {
                    setCredential("");
                    setStep("enter");
                    setUseRecovery(!useRecovery);
                    focusAndSelectRecoveryInput(credentialInput.current);
                  }}
                  type="button"
                  size="link"
                  variant="link"
                >
                  {pairing ? "Use a Recovery Key" : "Use a pairing code"}
                </Button>
              ) : null}
              {failed ? (
                <p
                  className="m-0 font-semibold"
                  id={`${credentialInputId}-error`}
                  role={pairing ? "status" : "alert"}
                >
                  {step === "wallet-unavailable"
                    ? "Cannot access secure storage. Unlock your wallet and try again."
                    : pairing
                      ? "Could not add this computer. Check the ID and code. Pairing codes expire after five minutes."
                      : "Could not connect this computer. Check the key and ID, then try again."}
                </p>
              ) : null}
            </>
          )}

          <div className="flex justify-end gap-2">
            {reviewing ? (
              <Button
                autoFocus
                aria-describedby={warningId}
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
              disabled={submitting || !ready}
              type="submit"
            >
              {submitting
                ? "Connecting…"
                : pairing
                  ? "Add this computer"
                  : reviewing
                    ? "Recover Profile"
                    : "Continue"}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export { RecoveryDialog };
export type { MacPairing, ProfileRecoveryCredentials, RecoveryDialogProps };
