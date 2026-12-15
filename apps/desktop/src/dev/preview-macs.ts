import type { MacResult } from "@touchgrass/contracts";
import type { MacPairing } from "@/components/dialogs/recovery-dialog";
import type { MacOperation } from "@/native-state/settings-delivery";

export const previewProfileId = "TG-7K4P9D";

type PreviewMac = Extract<MacResult, { kind: "list" }>["macs"][number];

export function createPreviewMacs(now = Date.now) {
  const started = now();
  let macs: PreviewMac[] = [
    {
      deviceId: "previewA42K8F",
      current: true,
      linked: false,
      createdAt: started - 20 * 86400000,
      lastSyncedAt: started - 60000,
      incomplete: false,
    },
    {
      deviceId: "previewJ73M2R",
      current: false,
      linked: true,
      createdAt: started - 5 * 86400000,
      lastSyncedAt: started - 3 * 3600000,
      incomplete: true,
    },
  ];
  let issued = 0;
  let active: { code: string; expires: number } | null = null;
  function issueCode() {
    // These are disposable sample values. Keep them in this preview only.
    const suffix = (++issued).toString(10).replaceAll("0", "A").replaceAll("1", "B");
    const code = ("DemoMac2DemoMac2DemoMac" + suffix).slice(-24);
    active = { code, expires: now() + 300_000 };
    return code;
  }
  async function manage(operation: MacOperation): Promise<MacResult> {
    switch (operation.kind) {
      case "list":
        return { kind: "list", macs };
      case "pair":
        return { kind: "pair", pairingCode: issueCode() };
      case "revoke":
        if (!macs.some((mac) => !mac.current && mac.deviceId === operation.deviceId))
          return { kind: "unavailable" };
        macs = macs.filter((mac) => mac.deviceId !== operation.deviceId);
        return { kind: "revoke" };
    }
  }
  function connect({ touchGrassId, pairingCode }: MacPairing) {
    if (
      !active ||
      active.expires <= now() ||
      pairingCode !== active.code ||
      touchGrassId.replace(/^#/, "") !== previewProfileId ||
      macs.length >= 33
    )
      return false;
    active = null;
    macs = [
      ...macs,
      {
        deviceId: "previewN" + String(issued).padStart(5, "0"),
        createdAt: now(),
        current: false,
        linked: true,
        lastSyncedAt: now(),
        incomplete: false,
      },
    ];
    return true;
  }
  return { manage, connect, issueCode };
}
