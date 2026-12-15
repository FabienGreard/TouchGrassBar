import type { TrustedMac } from "@touchgrass/contracts";
import { Button } from "@touchgrass/ui";
import { useEffect, useState } from "react";

import type { ProfileAccess } from "@/components/screens/settings/connected-macs";
import type { SettingsSection } from "@/components/screens/settings/settings-section";

const sampleId = "TG-7K4P9D";

// Use short, deliberately invalid demo values. Never store or submit typed credentials.
export function useMacPreview() {
  const [section, setSection] = useState<SettingsSection>("profile");
  const [newMac, setNewMac] = useState(false);
  const [machines, setMachines] = useState<Omit<TrustedMac, "current" | "hasCurrentKey">[]>(() => {
    const now = Date.now();
    return [
      {
        generation: 1,
        activatedAt: now - 7 * 86400000,
        lastSyncedAt: now - 60000,
        incomplete: false,
      },
      {
        generation: 2,
        activatedAt: now - 2 * 86400000,
        lastSyncedAt: now - 3600000,
        incomplete: true,
      },
    ];
  });
  const [current, setCurrent] = useState(1);
  const [next, setNext] = useState(3);
  const [keyOwner, setKeyOwner] = useState(1);
  const [version, setVersion] = useState(1);
  const [revealed, setRevealed] = useState(false);
  const [code, setCode] = useState<{ value: string; expires: number } | null>(null);
  const [hidden, setHidden] = useState(false);
  const key = "demo-" + version;
  const hasKey = current === keyOwner;

  useEffect(() => {
    if (!code) return;
    const timer = window.setTimeout(() => setCode(null), code.expires - Date.now());
    return () => window.clearTimeout(timer);
  }, [code]);

  function rotateKey(owner: number) {
    setRevealed(false);
    setCode(null);
    setKeyOwner(owner);
    setVersion((v) => v + 1);
  }

  function activate(recover: boolean) {
    const added = {
      generation: next,
      activatedAt: Date.now(),
      lastSyncedAt: null,
      incomplete: true,
    };
    setMachines(recover ? [added] : [...machines, added]);
    setCurrent(next);
    setNext(next + 1);
    setCode(null);
    setNewMac(false);
    setSection("profile");
    if (recover) rotateKey(next);
    return true;
  }

  const access: ProfileAccess = {
    macs: machines.map((mac) =>
      Object.assign({}, mac, {
        current: mac.generation === current,
        hasCurrentKey: mac.generation === current && hasKey,
      }),
    ),
    pairingCode: hidden ? null : (code?.value ?? null),
    createPairingCode: async () => {
      setCode({ value: "pair-" + String(Date.now()).slice(-5), expires: Date.now() + 300000 });
      setHidden(false);
      return true;
    },
    hideCode: () => setHidden(true),
    refreshMacs: () =>
      setMachines(
        machines.map((mac) =>
          mac.generation === current
            ? Object.assign({}, mac, { lastSyncedAt: Date.now(), incomplete: false })
            : mac,
        ),
      ),
    forgetMac: async (generation) => {
      if (generation === current) return false;
      setMachines(machines.filter((mac) => mac.generation !== generation));
      rotateKey(current);
      return true;
    },
    replaceRecoveryKey: async () => {
      rotateKey(current);
      return true;
    },
  };
  return {
    newMac,
    settings: {
      section,
      onSectionChange: (nextSection: SettingsSection) => {
        setSection(nextSection);
        setRevealed(false);
      },
      recoveryKey: revealed && hasKey ? key : null,
      onHideRecoveryKey: () => setRevealed(false),
      onRevealRecoveryKey: () => setRevealed(true),
    },
    profile: { access, touchGrassId: sampleId, recoveryKeySuffix: hasKey ? key.slice(-3) : null },
    onConnect: ({ touchGrassId, pairingCode }: { touchGrassId: string; pairingCode: string }) =>
      touchGrassId === sampleId &&
      code !== null &&
      code.expires > Date.now() &&
      pairingCode === code.value &&
      activate(false),
    onRecover: ({ touchGrassId, recoveryKey }: { touchGrassId: string; recoveryKey: string }) =>
      (!touchGrassId || touchGrassId === sampleId) && recoveryKey === key && activate(true),
    toolbar: (
      <div className="mb-3 flex flex-wrap items-center justify-between gap-3 text-sheet-ink">
        <div className="grid gap-1">
          <strong className="text-[13px]">Local preview · Sample data only</strong>
          <div className="text-[12px] text-sheet-muted select-text" aria-live="polite">
            ID <code>{sampleId}</code> · Test key <code>{key}</code>
            {newMac && code ? (
              <>
                {" "}
                · Pairing code <code>{code.value}</code>
              </>
            ) : null}
          </div>
        </div>
        <div className="flex items-center gap-2">
          <Button
            type="button"
            variant="secondary"
            onClick={() => {
              setNewMac(!newMac);
              setRevealed(false);
              setSection("profile");
            }}
          >
            {newMac ? "Back to Settings" : "New Mac"}
          </Button>
          <Button type="button" variant="ghost" onClick={() => window.location.reload()}>
            Reset demo
          </Button>
        </div>
      </div>
    ),
  };
}
