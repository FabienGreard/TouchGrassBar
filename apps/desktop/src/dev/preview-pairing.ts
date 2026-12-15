import type { MacPairing } from "@/components/dialogs/recovery-dialog";

export const previewProfileId = "TG-7K4P9D";

export function createPreviewPairing(now = Date.now) {
  let issued = 0;
  let active: { code: string; expires: number } | null = null;

  function issueCode() {
    // Match the native field length with disposable sample values.
    const suffix = (++issued).toString(10).replaceAll("0", "A").replaceAll("1", "B");
    const code = ("DemoMac2DemoMac2DemoMac" + suffix).slice(-24);
    active = { code, expires: now() + 300_000 };
    return code;
  }

  function clear() {
    active = null;
  }

  function connect({ touchGrassId, pairingCode }: MacPairing) {
    if (
      !active ||
      active.expires <= now() ||
      pairingCode !== active.code ||
      touchGrassId.replace(/^#/, "") !== previewProfileId
    )
      return false;
    clear();
    return true;
  }
  return { connect, issueCode, clear };
}
