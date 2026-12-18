import type { TrustedMac } from "@touchgrass/contracts";
import { useState } from "react";

import type { ProfileAccess } from "@/components/screens/settings/connected-macs";
import type { DesktopSurface } from "@/App";
import type { MacPairing, ProfileRecoveryCredentials } from "@/components/dialogs/recovery-dialog";
import { resolveSettingsSectionHash } from "@/components/screens/settings/settings-section";
import { createPreviewPairing, previewProfileId } from "./preview-pairing";

export function useMacPreview(
  initialSurface: DesktopSurface,
  startOnProfile: boolean,
  onNewMac: () => void,
) {
  const [section, setSection] = useState(() =>
    startOnProfile && !window.location.hash
      ? "profile"
      : resolveSettingsSectionHash(window.location.hash),
  );
  const [surface, setSurface] = useState<DesktopSurface | "second-mac">(initialSurface);
  const [pairing] = useState(() => createPreviewPairing());
  const [machines, setMachines] = useState<Omit<TrustedMac, "current" | "hasCurrentKey">[]>(() => {
    const now = Date.now();
    return [
      {
        generation: 1,
        platform: "macos",
        activatedAt: now - 7 * 86400000,
        lastSyncedAt: now - 60000,
        incomplete: false,
      },
      {
        generation: 2,
        platform: "linux",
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
  const [code, setCode] = useState<string | null>(null);
  const key = "demo-" + version;
  const hasKey = current === keyOwner;

  function showProfile() {
    setSection("profile");
    setSurface("settings");
    window.history.replaceState(null, "", "#settings-profile");
  }

  function rotateKey(owner: number) {
    setRevealed(false);
    setCode(null);
    pairing.clear();
    setKeyOwner(owner);
    setVersion((v) => v + 1);
  }

  function activate(action: "pair" | "recover") {
    if (surface !== "settings") onNewMac();
    const added = {
      generation: next,
      platform: "macos" as const,
      activatedAt: Date.now(),
      lastSyncedAt: null,
      incomplete: true,
    };
    setMachines(action === "recover" ? [added] : [...machines, added]);
    setCurrent(next);
    setNext(next + 1);
    setCode(null);
    showProfile();
    if (action === "recover") rotateKey(next);
    return true;
  }

  const access: ProfileAccess = {
    macs: machines.map((mac) =>
      Object.assign({}, mac, {
        current: mac.generation === current,
        hasCurrentKey: mac.generation === current && hasKey,
      }),
    ),
    pairingCode: code,
    createPairingCode: async () => {
      setRevealed(false);
      setCode(pairing.issueCode());
      return true;
    },
    hideCode: () => setCode(null),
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
    surface: surface === "second-mac" ? ("onboarding" as const) : surface,
    secondMac: surface === "second-mac",
    showPanel: () => setSurface("panel"),
    showSettings: () => setSurface("settings"),
    showProfile,
    openSecondMac: () => {
      setCode(null);
      setRevealed(false);
      setSurface("second-mac");
    },
    settings: {
      section,
      onSectionChange: (nextSection: typeof section) => {
        setSection(nextSection);
        setCode(null);
        setRevealed(false);
      },
      recoveryKey: revealed && hasKey ? key : null,
      onHideRecoveryKey: () => setRevealed(false),
      onRevealRecoveryKey: () => setRevealed(true),
    },
    profile: {
      access,
      touchGrassId: previewProfileId,
      recoveryKeySuffix: hasKey ? key.slice(-3) : null,
    },
    onConnect: (credentials: MacPairing) =>
      machines.length < 33 && pairing.connect(credentials) && activate("pair"),
    onRecover: ({ touchGrassId, recoveryKey }: ProfileRecoveryCredentials) =>
      (!touchGrassId || touchGrassId === previewProfileId) &&
      recoveryKey === key &&
      activate("recover"),
  };
}
