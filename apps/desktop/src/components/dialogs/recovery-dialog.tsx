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

type ProfileRecoveryCredentials = {
  recoveryKey: string;
  touchGrassId: string;
};

type MacPairing = {
  pairingCode: string;
  touchGrassId: string;
};

type RecoveryDialogProps = {
  onConnect?: ((credentials: MacPairing) => boolean | Promise<boolean>) | undefined;
  onOpenChange: (open: boolean) => void;
  onRecover: (credentials: ProfileRecoveryCredentials) => boolean | Promise<boolean>;
  open: boolean;
  portalContainer?: HTMLElement | null | undefined;
};

function RecoveryDialog({
  onConnect,
  onOpenChange,
  onRecover,
  open,
  portalContainer = null,
}: RecoveryDialogProps) {
  const [useRecovery, setUseRecovery] = useState(false);
  const connect = useRecovery ? undefined : onConnect;
  const [touchGrassId, setTouchGrassId] = useState("");
  const [credential, setCredential] = useState("");
  const [recoveryFailed, setRecoveryFailed] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const touchGrassIdInputId = useId();
  const recoveryKeyInputId = useId();
  const recoveryKeyHelpId = `${recoveryKeyInputId}-help`;
  const touchGrassIdInput = useRef<HTMLInputElement>(null);

  function reset() {
    setUseRecovery(false);
    setTouchGrassId("");
    setCredential("");
    setRecoveryFailed(false);
    setSubmitting(false);
  }

  function closeAfterRecovery() {
    reset();
    onOpenChange(false);
  }

  function handleOpenChange(nextOpen: boolean) {
    if (!nextOpen && submitting) return;
    if (!nextOpen) reset();
    onOpenChange(nextOpen);
  }

  return (
    <Dialog onOpenChange={handleOpenChange} open={open}>
      <DialogContent
        container={portalContainer}
        onOpenAutoFocus={(event) => {
          event.preventDefault();
          focusAndSelectRecoveryInput(touchGrassIdInput.current);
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
            {connect ? "Add this Mac" : "Recover from another Mac"}
          </DialogTitle>
          <DialogDescription className="mt-1 mb-0 text-[10px] leading-4 text-pearl-muted contrast-more:text-pearl-ink">
            {connect
              ? "Keep your other Macs connected to this Profile."
              : "Enter the Profile details stored on your other Mac."}
          </DialogDescription>
          <span className="absolute -top-1 -right-1 text-[16px]">
            <DialogClose asChild>
              <Button
                aria-label={connect ? "Close pairing dialog" : "Close recovery dialog"}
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
          className="mt-4"
          onSubmit={(event) => {
            event.preventDefault();
            if (submitting) return;
            setRecoveryFailed(false);
            setSubmitting(true);
            void Promise.resolve(
              connect
                ? connect({ pairingCode: credential.trim(), touchGrassId: touchGrassId.trim() })
                : onRecover({ recoveryKey: credential.trim(), touchGrassId: touchGrassId.trim() }),
            )
              .then((recovered) => {
                if (recovered) closeAfterRecovery();
                else setRecoveryFailed(true);
              })
              .catch(() => setRecoveryFailed(true))
              .finally(() => setSubmitting(false));
          }}
        >
          <label className="block" htmlFor={touchGrassIdInputId}>
            <small className="block text-[9px] font-semibold text-pearl-muted contrast-more:text-pearl-ink">
              TouchGrass ID
            </small>
            <Input
              autoComplete="off"
              autoFocus
              className="mt-1.5 font-mono tracking-[0.06em] uppercase"
              disabled={submitting}
              id={touchGrassIdInputId}
              onChange={(event) => {
                setTouchGrassId(event.target.value.toUpperCase());
                setRecoveryFailed(false);
              }}
              onFocus={(event) => event.currentTarget.select()}
              placeholder="TG-…"
              ref={touchGrassIdInput}
              spellCheck={false}
              value={touchGrassId}
            />
          </label>

          <label className="mt-3 block" htmlFor={recoveryKeyInputId}>
            <small className="block text-[9px] font-semibold text-pearl-muted contrast-more:text-pearl-ink">
              {connect ? "Pairing code" : "Recovery Key"}
            </small>
            <Input
              aria-describedby={recoveryKeyHelpId}
              autoComplete="off"
              className="mt-1.5 font-mono tracking-[0.06em]"
              disabled={submitting}
              id={recoveryKeyInputId}
              onChange={(event) => {
                setCredential(event.target.value);
                setRecoveryFailed(false);
              }}
              onFocus={(event) => event.currentTarget.select()}
              placeholder={connect ? "24 characters" : RECOVERY_KEY_PLACEHOLDER}
              spellCheck={false}
              type="password"
              value={credential}
            />
            <small
              className="mt-1.5 block text-[8px] leading-4 text-pearl-muted contrast-more:text-pearl-ink"
              id={recoveryKeyHelpId}
            >
              {connect
                ? "On the other Mac, open Settings → Profile and select Add a Mac."
                : "Find both in TouchGrassBar → Settings → Profile on your other Mac."}
            </small>
          </label>

          {!connect ? (
            <div className="mt-3 rounded-[10px] border border-[#d7bd83] bg-[#fff4d9] px-3 py-2.5 text-left">
              <strong className="block text-[10px] text-[#4f3912]">One-use Recovery Key</strong>
              <small className="mt-1 block text-[8px] leading-3.5 text-[#6d5a32]">
                Recovery stops sync on all other Macs. This Mac gets a new Recovery Key.
              </small>
            </div>
          ) : null}
          {onConnect ? (
            <Button
              className="mt-3"
              disabled={submitting}
              onClick={() => {
                setCredential("");
                setRecoveryFailed(false);
                setUseRecovery(!useRecovery);
              }}
              type="button"
              size="link"
              variant="link"
            >
              {connect ? "Use a Recovery Key" : "Use a pairing code"}
            </Button>
          ) : null}

          {recoveryFailed ? (
            <div
              className="mt-4 rounded-[10px] border border-sheet-line bg-white/52 px-3 py-2.5"
              role="status"
            >
              <strong className="block text-[10px]">
                {connect ? "Could not add this Mac" : "Profile recovery unavailable"}
              </strong>
              <small className="mt-1 block text-[8px] leading-4 text-pearl-muted">
                {connect
                  ? "Check the ID and code. Pairing codes expire after five minutes."
                  : "Check the details and try again."}
              </small>
            </div>
          ) : null}

          <div className="mt-4 flex justify-end gap-2">
            <DialogClose asChild>
              <Button disabled={submitting} type="button" variant="ghost">
                Cancel
              </Button>
            </DialogClose>
            <Button disabled={submitting} type="submit">
              {connect
                ? submitting
                  ? "Adding…"
                  : "Add this Mac"
                : submitting
                  ? "Recovering…"
                  : "Recover on this Mac"}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export { RecoveryDialog };
export type { MacPairing, ProfileRecoveryCredentials, RecoveryDialogProps };
