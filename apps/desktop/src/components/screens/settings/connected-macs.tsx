import {
  Button,
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogTitle,
} from "@touchgrass/ui";
import { useRef, useState } from "react";

import type { TrustedMac } from "@touchgrass/contracts";

import { PairingCode } from "./pairing-code";

type ProfileAccess = {
  pairingCode: string | null;
  createPairingCode: () => Promise<boolean>;
  hideCode: () => void;
  macs: readonly TrustedMac[] | null | undefined;
  forgetMac: (generation: number) => Promise<boolean>;
  refreshMacs: () => void;
  replaceRecoveryKey: () => Promise<boolean>;
};

function ConnectedMacs({ access }: { access: ProfileAccess }) {
  const [pairing, setPairing] = useState<"idle" | "creating" | "failed">("idle");
  const [target, setTarget] = useState<TrustedMac | "replace" | null>(null);
  const [status, setStatus] = useState<"idle" | "saving" | "failed" | "saved">("idle");
  const opener = useRef<HTMLButtonElement>(null);
  const pairingButton = useRef<HTMLButtonElement>(null);
  const statusText = useRef<HTMLParagraphElement>(null);
  const saving = status === "saving";
  const replacing = target === "replace";

  async function createPairingCode() {
    if (pairing === "creating") return;
    setPairing("creating");
    const created = await access.createPairingCode();
    setPairing(created ? "idle" : "failed");
  }

  function confirm(button: HTMLButtonElement, action: TrustedMac | "replace") {
    opener.current = button;
    setStatus("idle");
    setTarget(action);
  }

  async function submit() {
    if (target === null || saving) return;
    setStatus("saving");
    try {
      const saved = replacing
        ? await access.replaceRecoveryKey()
        : await access.forgetMac(target.generation);
      if (saved) {
        setTarget(null);
        setStatus("saved");
      } else setStatus("failed");
    } catch {
      setStatus("failed");
    }
  }

  return (
    <section className="grid gap-2 border-t border-sheet-line pt-4">
      <div className="flex items-center justify-between gap-2">
        <h2 className="m-0 text-[14px]">Connected Macs</h2>
        <div className="flex items-center gap-2">
          <Button size="quiet" type="button" variant="ghost" onClick={access.refreshMacs}>
            Refresh list
          </Button>
          <Button
            ref={pairingButton}
            onClick={() => void createPairingCode()}
            aria-disabled={pairing === "creating"}
            aria-expanded={Boolean(access.pairingCode)}
            type="button"
          >
            {pairing === "creating"
              ? "Creating code…"
              : access.pairingCode
                ? "New code"
                : "Add a Mac"}
          </Button>
        </div>
      </div>
      {access.pairingCode ? (
        <PairingCode
          code={access.pairingCode}
          onExpire={access.hideCode}
          onHide={() => {
            access.hideCode();
            pairingButton.current?.focus();
          }}
        />
      ) : null}
      {pairing === "failed" ? (
        <p className="m-0 text-[10px]" role="alert">
          Could not create a pairing code. Check your connection and try again.
        </p>
      ) : null}
      {access.macs ? (
        <ul className="m-0 grid list-none divide-y divide-sheet-line rounded-[12px] border border-sheet-line bg-sheet-row px-3">
          {access.macs.map((mac) => (
            <li className="flex items-center justify-between gap-2 py-2" key={mac.generation}>
              <span>
                <strong className="block text-[11px]">
                  Mac {mac.generation}
                  {mac.current ? " (This Mac)" : ""}
                </strong>
                <small className="block text-[9px] text-sheet-muted">
                  Connected {new Date(mac.activatedAt).toLocaleString()}
                </small>
                <small className="block text-[9px] text-sheet-muted">
                  {mac.incomplete ? "Incomplete · " : ""}
                  {mac.lastSyncedAt == null
                    ? "No usage uploaded"
                    : `Last upload ${new Date(mac.lastSyncedAt).toLocaleString()}`}
                </small>
              </span>
              {!mac.current ? (
                <Button
                  aria-label={`Forget Mac ${mac.generation}`}
                  onClick={(event) => confirm(event.currentTarget, mac)}
                  type="button"
                  variant="secondary"
                >
                  Forget Mac…
                </Button>
              ) : null}
            </li>
          ))}
        </ul>
      ) : (
        <p className="m-0 text-[10px] text-sheet-muted">
          {access.macs === null
            ? "Cannot check connected Macs. Check your connection and refresh the list."
            : "Checking connected Macs…"}
        </p>
      )}
      <div className="flex items-center justify-between gap-6 py-1">
        <span className="text-[10px] leading-4 text-sheet-muted">
          If you lost the Recovery Key, replace it on this Mac.
        </span>
        <Button
          onClick={(event) => confirm(event.currentTarget, "replace")}
          type="button"
          variant="secondary"
        >
          Replace key…
        </Button>
      </div>
      <p className="m-0 text-[10px]" ref={statusText} role="status" tabIndex={-1}>
        {status === "saved" ? "Save the new Recovery Key. Select View in Recovery." : ""}
      </p>
      <Dialog
        open={target !== null}
        onOpenChange={(open) => {
          if (!open && !saving) setTarget(null);
        }}
      >
        <DialogContent
          onCloseAutoFocus={(event) => {
            event.preventDefault();
            if (opener.current?.isConnected) opener.current.focus();
            else statusText.current?.focus();
          }}
          onEscapeKeyDown={(event) => {
            if (saving) event.preventDefault();
          }}
        >
          <DialogTitle className="m-0 text-[14px] font-bold">
            {target && !replacing ? `Forget Mac ${target.generation}?` : "Replace Recovery Key?"}
          </DialogTitle>
          <DialogDescription className="my-3 text-[11px] leading-4 text-pearl-muted contrast-more:text-pearl-ink">
            {replacing
              ? "All Macs stay connected. The old key will stop working."
              : `Mac ${target?.generation} will lose access to the Profile and cannot send pending uploads. Usage can be partial. Other Macs stay connected.`}{" "}
            Save the new Recovery Key on this Mac.
          </DialogDescription>
          {status === "failed" ? (
            <p className="text-[10px]" role="alert">
              Could not confirm the change. Check your connection and refresh the list.
            </p>
          ) : null}
          <div className="flex justify-end gap-2">
            <DialogClose asChild>
              <Button disabled={saving} type="button" variant="ghost">
                Cancel
              </Button>
            </DialogClose>
            <Button disabled={saving} onClick={() => void submit()} type="button">
              {saving ? "Saving…" : replacing ? "Replace key" : "Forget Mac"}
            </Button>
          </div>
        </DialogContent>
      </Dialog>
    </section>
  );
}

export { ConnectedMacs };
export type { ProfileAccess };
