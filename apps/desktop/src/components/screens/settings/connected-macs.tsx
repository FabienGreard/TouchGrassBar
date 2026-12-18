import {
  Button,
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogTitle,
} from "@touchgrass/ui";
import { useRef, useState, type ReactNode } from "react";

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

const PLATFORM_NAMES = { macos: "Mac", linux: "Linux", unknown: "Computer" } as const;

function computerName({ generation, platform }: TrustedMac) {
  return `${PLATFORM_NAMES[platform]} ${generation}`;
}

function formatMacTime(value: number) {
  return new Date(value).toLocaleString(undefined, {
    day: "numeric",
    month: "short",
    year: "numeric",
    hour: "numeric",
    minute: "2-digit",
  });
}

function ProfileAccessSettings({
  profile,
  children,
}: {
  profile: { access?: ProfileAccess; touchGrassId: string } | null;
  children: ReactNode;
}) {
  const access = profile?.access;
  const [target, setTarget] = useState<TrustedMac | "replace" | null>(null);
  const [status, setStatus] = useState<"idle" | "saving" | "failed" | "saved">("idle");
  const opener = useRef<HTMLButtonElement>(null);
  const statusText = useRef<HTMLParagraphElement>(null);
  const saving = status === "saving";
  const replacing = target === "replace";

  function confirm(button: HTMLButtonElement, action: TrustedMac | "replace") {
    opener.current = button;
    setStatus("idle");
    setTarget(action);
  }

  async function submit() {
    if (!access || target === null || saving) return;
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
    <>
      {profile && access ? (
        <section aria-label="Connected computers" className="grid gap-2.5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h2 className="m-0 text-[15px] font-semibold">Connected computers</h2>
            <div className="flex items-center gap-2">
              <Button size="settings" type="button" variant="ghost" onClick={access.refreshMacs}>
                Refresh list
              </Button>
              <PairingCode
                code={access.pairingCode}
                onCreate={access.createPairingCode}
                onHide={access.hideCode}
                touchGrassId={profile.touchGrassId}
              />
            </div>
          </div>
          {access.macs ? (
            <ul className="m-0 grid list-none divide-y divide-sheet-line rounded-[12px] border border-sheet-row-border bg-sheet-row px-4">
              {access.macs.map((mac) => (
                <li className="flex items-center justify-between gap-2 py-3.5" key={mac.generation}>
                  <span>
                    <strong className="mb-0.5 block text-[13px] font-medium">
                      {computerName(mac)}
                      {mac.current ? " (This computer)" : ""}
                    </strong>
                    <small className="block text-[12px] leading-[18px] text-sheet-muted tabular-nums">
                      Connected {formatMacTime(mac.activatedAt)}
                    </small>
                    <small className="block text-[12px] leading-[18px] text-sheet-muted tabular-nums">
                      {mac.incomplete ? "Incomplete · " : ""}
                      {mac.lastSyncedAt == null
                        ? "No usage uploaded"
                        : `Last upload ${formatMacTime(mac.lastSyncedAt)}`}
                    </small>
                  </span>
                  {!mac.current ? (
                    <Button
                      size="settings"
                      className="-mr-3"
                      aria-label={`Forget ${computerName(mac)}`}
                      onClick={(event) => confirm(event.currentTarget, mac)}
                      type="button"
                      variant="ghost"
                    >
                      Forget computer…
                    </Button>
                  ) : null}
                </li>
              ))}
            </ul>
          ) : (
            <p className="m-0 text-[12px] text-sheet-muted">
              {access.macs === null
                ? "Cannot check connected computers. Check your connection and refresh the list."
                : "Checking connected computers…"}
            </p>
          )}
        </section>
      ) : null}
      <section
        aria-label="Recovery"
        className="grid gap-2.5"
        data-profile-recovery-state="native-required"
      >
        <div className="flex items-center justify-between gap-2">
          <h2 className="m-0 text-[15px] font-semibold">Recovery</h2>
          {access ? (
            <Button
              className="-mr-3"
              onClick={(event) => confirm(event.currentTarget, "replace")}
              size="settings"
              type="button"
              variant="ghost"
            >
              Replace key…
            </Button>
          ) : null}
        </div>
        <p
          className="m-0 text-[12px] font-medium empty:sr-only"
          ref={statusText}
          role="status"
          tabIndex={-1}
        >
          {status === "saved" ? "Save the new Recovery Key. Select View in Recovery." : ""}
        </p>
        {children}
      </section>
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
          <DialogTitle className="m-0 text-[15px] font-semibold">
            {target && !replacing ? `Forget ${computerName(target)}?` : "Replace Recovery Key?"}
          </DialogTitle>
          <DialogDescription className="my-3 text-[12px] leading-[18px] text-pearl-muted contrast-more:text-pearl-ink">
            {target === null || replacing
              ? "All computers stay connected. The old key will stop working."
              : `${computerName(target)} will lose access to the Profile and cannot send pending uploads. Usage can be partial. Other computers stay connected.`}{" "}
            Save the new Recovery Key on this computer.
          </DialogDescription>
          {status === "failed" ? (
            <p className="text-[12px]" role="alert">
              Could not confirm the change. Check your connection and refresh the list.
            </p>
          ) : null}
          <div className="flex justify-end gap-2">
            <DialogClose asChild>
              <Button size="settings" disabled={saving} type="button" variant="ghost">
                Cancel
              </Button>
            </DialogClose>
            <Button size="settings" disabled={saving} onClick={() => void submit()} type="button">
              {saving ? "Saving…" : replacing ? "Replace key" : "Forget computer"}
            </Button>
          </div>
        </DialogContent>
      </Dialog>
    </>
  );
}

export { ProfileAccessSettings };
export type { ProfileAccess };
