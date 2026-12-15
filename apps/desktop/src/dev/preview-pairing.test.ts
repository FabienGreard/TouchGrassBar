import { expect, test } from "vitest";
import { macResultSchema } from "@touchgrass/contracts";
import { createPreviewPairing, previewProfileId } from "./preview-pairing";

test("the viewer accepts only the latest unexpired pairing code, once", () => {
  let now = 1_800_000_000_000;
  const preview = createPreviewPairing(() => now);
  const pair = () => ({ touchGrassId: previewProfileId, pairingCode: preview.issueCode() });
  const expired = pair();
  now += 300_000;
  expect(preview.connect(expired)).toBe(false);
  const previous = pair();
  const active = pair();
  macResultSchema.parse({ kind: "pair", pairingCode: active.pairingCode });
  expect(preview.connect(previous)).toBe(false);
  expect(preview.connect({ ...active, touchGrassId: "TG-222222" })).toBe(false);
  expect(preview.connect(active)).toBe(true);
  expect(preview.connect(active)).toBe(false);
});
