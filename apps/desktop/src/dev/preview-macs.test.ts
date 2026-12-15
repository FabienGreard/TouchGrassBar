import { expect, test } from "vitest";
import { macResultSchema } from "@touchgrass/contracts";
import { createPreviewMacs, previewProfileId } from "./preview-macs";

test("the preview accepts one current pairing code and keeps the original Mac", async () => {
  let now = 1_800_000_000_000;
  const preview = createPreviewMacs(() => now);
  const original = macResultSchema.parse(await preview.manage({ kind: "list" }));
  if (original.kind !== "list") throw new Error("Missing Macs");
  expect(original.macs).toHaveLength(2);
  const pair = async () => {
    const result = macResultSchema.parse(await preview.manage({ kind: "pair" }));
    if (result.kind !== "pair") throw new Error("Missing code");
    return { touchGrassId: previewProfileId, pairingCode: result.pairingCode };
  };
  const expired = await pair();
  now += 300_000;
  expect(preview.connect(expired)).toBe(false);
  const previous = await pair();
  const active = await pair();
  expect(preview.connect(previous)).toBe(false);
  expect(preview.connect({ ...active, touchGrassId: "TG-222222" })).toBe(false);
  expect(preview.connect(active)).toBe(true);
  expect(preview.connect(active)).toBe(false);
  const after = await preview.manage({ kind: "list" });
  if (after.kind !== "list") throw new Error("Missing Macs");
  expect(after.macs).toHaveLength(3);
  const added = after.macs[2]!;
  await preview.manage({ kind: "revoke", deviceId: added.deviceId });
  expect(await preview.manage({ kind: "list" })).toEqual(original);
});
