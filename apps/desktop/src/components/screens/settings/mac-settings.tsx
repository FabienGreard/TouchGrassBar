import { useQuery } from "@tanstack/react-query";
import type { MacResult } from "@touchgrass/contracts";
import { Button, Input } from "@touchgrass/ui";
import { useEffect, useState } from "react";

import { useCopyText } from "@/components/use-copy-text";
import type { MacOperation } from "@/native-state/settings-delivery";

export type MacSettingsProps = {
  hideCode: () => void;
  manage: (operation: MacOperation) => Promise<MacResult | null>;
  pairingCode: string | null;
  profileId: string;
};

function PairingCode({ code, hide }: { code: string; hide: () => void }) {
  const { copyStatus, copyText } = useCopyText(code);
  useEffect(() => {
    const timer = window.setTimeout(hide, 5 * 60_000);
    return () => window.clearTimeout(timer);
  }, [code, hide]);

  return (
    <div className="grid gap-2 rounded-[12px] border border-sheet-line p-3">
      <strong>Pairing code</strong>
      <p className="m-0 text-sheet-muted">
        On the new Mac, select “I have a Profile” during setup. Enter your TouchGrass ID and this
        code within five minutes. You can use the code once.
      </p>
      <div className="flex items-center gap-1">
        <Input
          aria-label="Pairing code"
          autoComplete="off"
          className="min-w-0 flex-1 font-mono text-[11px]"
          onFocus={(event) => event.currentTarget.select()}
          readOnly
          spellCheck={false}
          value={code}
        />
        <Button onClick={() => void copyText()} size="quiet" type="button" variant="ghost">
          {copyStatus === "copied"
            ? "Copied"
            : copyStatus === "unavailable"
              ? "Copy unavailable"
              : "Copy"}
        </Button>
        <Button onClick={hide} size="quiet" type="button" variant="ghost">
          Hide
        </Button>
      </div>
    </div>
  );
}

export function MacSettings({ hideCode, manage, pairingCode, profileId }: MacSettingsProps) {
  const [confirm, setConfirm] = useState<string | null>(null);
  const [pending, setPending] = useState(false);
  const [failed, setFailed] = useState(false);
  const devices = useQuery({
    gcTime: 0,
    queryKey: ["profile-macs", profileId],
    queryFn: async () => {
      const result = await manage({ kind: "list" });
      if (result?.kind !== "list") throw new Error("Mac list unavailable");
      return result.macs;
    },
    retry: false,
  });
  const busy = pending || devices.isFetching;
  async function change(operation: MacOperation) {
    setPending(true);
    setFailed(false);
    setConfirm(null);
    try {
      const result = await manage(operation);
      if (!result) setFailed(true);
      if (result?.kind === "revoke") await devices.refetch();
    } finally {
      setPending(false);
    }
  }

  return (
    <section className="mt-1 grid gap-3 border-t border-sheet-line pt-5 text-[10px] leading-4">
      <div className="flex items-center justify-between gap-2">
        <h2 className="m-0 text-[14px]">Macs</h2>
        <div className="flex gap-2">
          <Button
            disabled={busy}
            onClick={() => void devices.refetch()}
            type="button"
            size="quiet"
            variant="ghost"
          >
            Refresh
          </Button>
          <Button
            disabled={busy}
            onClick={() => void change({ kind: "pair" })}
            type="button"
            size="quiet"
            variant="secondary"
          >
            {pairingCode ? "New code" : "Add a Mac"}
          </Button>
        </div>
      </div>
      {pairingCode ? <PairingCode code={pairingCode} hide={hideCode} /> : null}
      {devices.data?.map((mac) => {
        const label = `Mac ${mac.deviceId.slice(-6).toUpperCase()}`;
        return (
          <div className="grid gap-1" key={mac.deviceId}>
            <div className="flex items-center justify-between gap-2">
              <span>
                <strong className="block text-[11px]">
                  {mac.current ? `This Mac · ${label}` : label}
                </strong>
                <span className="block text-sheet-muted">
                  Added {new Date(mac.createdAt).toLocaleString()}
                </span>
                <span className="block text-sheet-muted">
                  {mac.incomplete ? "Incomplete · " : ""}
                  {mac.lastSyncedAt == null
                    ? "No usage uploaded"
                    : `Last upload ${new Date(mac.lastSyncedAt).toLocaleString()}`}
                </span>
              </span>
              {!mac.current && confirm !== mac.deviceId ? (
                <Button
                  aria-label={`Remove ${label}`}
                  disabled={busy}
                  onClick={() => setConfirm(mac.deviceId)}
                  type="button"
                  size="quiet"
                  variant="ghost"
                >
                  Remove
                </Button>
              ) : null}
            </div>
            {confirm === mac.deviceId ? (
              <div className="rounded-[10px] border border-sheet-line p-3">
                <p className="m-0">
                  This stops sync on {label}. Uploaded usage stays in your Profile.
                  {!mac.linked
                    ? " Save your Recovery Key before removal. That key still works for recovery."
                    : ""}
                </p>
                <div className="mt-2 flex justify-end gap-2">
                  <Button
                    disabled={busy}
                    onClick={() => setConfirm(null)}
                    type="button"
                    size="quiet"
                    variant="ghost"
                  >
                    Cancel
                  </Button>
                  <Button
                    disabled={busy}
                    onClick={() => void change({ kind: "revoke", deviceId: mac.deviceId })}
                    type="button"
                    size="quiet"
                  >
                    Confirm removal
                  </Button>
                </div>
              </div>
            ) : null}
          </div>
        );
      })}
      {busy ? (
        <span role="status" className="text-sheet-muted">
          Updating Macs…
        </span>
      ) : null}
      {devices.isError || failed ? (
        <span role="alert">Could not update Macs. Check your connection and try again.</span>
      ) : null}
    </section>
  );
}
