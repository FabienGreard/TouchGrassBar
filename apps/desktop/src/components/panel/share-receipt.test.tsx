// @vitest-environment happy-dom

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";

import { Doomerboard } from "./doomerboard";
import * as receipt from "./usage-receipt";

const profile = { displayName: "Ada", touchGrassId: "#TG-7K4P9D" };
const own = {
  ...profile,
  touchGrassId: "TG-7K4P9D",
  rank: 103,
  tokenScore: "4.2M",
  observedTokens: 4_200_000,
  apiEquivalentCost: "≈ $12",
};
const other = { ...own, touchGrassId: "#TG-234567", rank: 1, tokenScore: "10M" };
const png = new File(["preview"], "rank.png", { type: "image/png" });
const shareButton = () => screen.queryByRole("button", { name: "Share my burn rate" });

const selectPeriod = (name: string) =>
  fireEvent.mouseDown(screen.getByRole("tab", { name }), { button: 0, ctrlKey: false });

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

test("sharing requires the current Profile's rank on the selected board", () => {
  const view = render(<Doomerboard rows={[own]} />);
  expect(shareButton()).toBeNull();
  view.rerender(<Doomerboard currentProfile={profile} loading rows={[own]} />);
  expect(shareButton()).toBeNull();
  view.rerender(<Doomerboard currentProfile={profile} rows={[other]} tokenmaxxerRows={[own]} />);
  expect(shareButton()).toBeNull();
  view.rerender(
    <Doomerboard
      currentProfile={profile}
      rows={[own]}
      tokenmaxxerRows={[own]}
      selection={{ audience: "mine", scope: "combined", windowDays: 1 }}
    />,
  );
  expect(shareButton()).toBeNull();
  view.rerender(<Doomerboard currentProfile={profile} rows={[own]} />);
  expect(shareButton()).toBeTruthy();
});

test("the receipt uses the display name and global rank without sharing IDs or costs", async () => {
  const draw = vi.spyOn(receipt, "renderReceipt").mockResolvedValue(png);
  const share = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal("navigator", { share, canShare: () => true });
  const board = (rank: number) => (
    <Doomerboard
      currentProfile={profile}
      scoreTime={Date.parse("2026-12-18T12:00:00Z")}
      rows={[other, { ...own, rank }]}
      selection={{ audience: "global", scope: "claude", windowDays: 7 }}
      tokenmaxxerRows={[own]}
    />
  );
  const view = render(board(2));
  expect(draw).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "Share my burn rate" }));
  const send = await screen.findByRole("button", { name: "Share" });
  expect(draw).toHaveBeenCalledExactlyOnceWith(expect.any(HTMLCanvasElement), {
    displayName: "Ada",
    rank: "#2 global",
    total: "4.2M in 7 days",
    rate: "600K",
    unit: "Claude tokens per day",
  });
  view.rerender(board(3));
  expect(draw).toHaveBeenCalledTimes(1);
  expect(share).not.toHaveBeenCalled();
  fireEvent.click(send);
  await waitFor(() => expect(share).toHaveBeenCalledExactlyOnceWith({ files: [png] }));
});

test("Copy image works without file sharing and supports retry", async () => {
  vi.spyOn(receipt, "renderReceipt").mockResolvedValue(png);
  const write = vi
    .spyOn(navigator.clipboard, "write")
    .mockRejectedValueOnce(new Error())
    .mockResolvedValue(undefined);
  render(<Doomerboard currentProfile={profile} rows={[other, own]} />);
  fireEvent.click(screen.getByRole("button", { name: "Share my burn rate" }));
  const copy = await screen.findByRole("button", { name: "Copy image" });
  await waitFor(() => expect(copy.hasAttribute("disabled")).toBe(false));
  expect(screen.queryByRole("button", { name: "Share" })).toBeNull();
  expect(screen.getByRole("dialog").textContent).toContain("#103 global");
  fireEvent.click(copy);
  await screen.findByText(/Could not copy/);
  fireEvent.click(copy);
  expect(await screen.findByRole("button", { name: "Copied" })).toBe(copy);
  expect(screen.getByRole("status").textContent).toBe("");
  expect(await screen.findByRole("button", { name: "Copy image" }, { timeout: 3000 })).toBe(copy);
  expect(await write.mock.calls[1]?.[0][0]?.getType("image/png")).toBe(png);
});

test("canceling the share sheet leaves the preview open and does not copy anything", async () => {
  vi.spyOn(receipt, "renderReceipt").mockResolvedValue(png);
  const write = vi.fn();
  const share = vi.fn().mockRejectedValue(new DOMException("Canceled", "AbortError"));
  vi.stubGlobal("navigator", { share, canShare: () => true, clipboard: { write } });
  render(<Doomerboard currentProfile={profile} rows={[own]} />);
  fireEvent.click(screen.getByRole("button", { name: "Share my burn rate" }));
  const send = await screen.findByRole("button", { name: "Share" });
  fireEvent.click(send);
  await waitFor(() => expect(send.hasAttribute("disabled")).toBe(false));
  expect(share).toHaveBeenCalledOnce();
  expect(screen.getByRole("dialog").textContent).not.toContain("Could not share");
  expect(write).not.toHaveBeenCalled();
});

test("today's average uses the exact score and elapsed hours since midnight UTC", () => {
  const values: receipt.UsageReceipt = {
    displayName: "Ada",
    rank: 1,
    scope: "combined",
    scoreTime: Date.parse("2026-12-18T03:30:00Z"),
    tokens: 4_234_999,
    windowDays: 1,
  };
  const labels = receipt.receiptLabels(values);
  expect(labels.rate).toBe("1.21M");
  expect(labels.unit).toBe("tokens per hour");
  expect(receipt.receiptLabels({ ...values, scoreTime: Date.parse("2026-12-18") }).rate).toBe("—");
});

test("the receipt shows one usage total for the selected provider and period", () => {
  const labels = receipt.receiptLabels({
    displayName: "Ada",
    rank: 12,
    scope: "codex",
    scoreTime: Date.parse("2026-12-18T12:00:00Z"),
    tokens: 36_000_000,
    windowDays: 30,
  });
  expect(labels).toEqual({
    displayName: "Ada",
    rank: "#12 global",
    rate: "1.2M",
    unit: "Codex tokens per day",
    total: "36M in 30 days",
  });
});

test("switching periods clears the previous image and ignores late scores", async () => {
  const draw = vi.spyOn(receipt, "renderReceipt").mockResolvedValue(png);
  const monthly = new File(["month"], "month.png", { type: "image/png" });
  const share = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal("navigator", { share, canShare: () => true });
  let finishWeek!: (score: null) => void;
  const week = new Promise<null>((resolve) => {
    finishWeek = resolve;
  });
  const read: receipt.ReadReceiptScore = async (days) =>
    days === 7 ? week : { tokens: 90_000_000, rank: 6, scoreTime: undefined };
  render(<Doomerboard currentProfile={profile} rows={[own]} readReceiptScore={read} />);
  fireEvent.click(screen.getByRole("button", { name: "Share my burn rate" }));
  await screen.findByRole("button", { name: "Share" });

  selectPeriod("7 days");
  expect(screen.queryByRole("button", { name: "Share" })).toBeNull();
  expect(screen.getByRole("button", { name: "Copy image" }).hasAttribute("disabled")).toBe(true);
  draw.mockResolvedValueOnce(monthly);
  selectPeriod("30 days");
  await screen.findByText(/90M in 30 days, #6 global/);
  finishWeek(null);
  await week;
  fireEvent.click(screen.getByRole("button", { name: "Share" }));
  expect(share).toHaveBeenCalledExactlyOnceWith({ files: [monthly] });
  selectPeriod("7 days");
  await screen.findByText("No global rank for this period.");
  expect(screen.queryByRole("button", { name: "Share" })).toBeNull();
  selectPeriod("Today");
  await screen.findByText(/4.2M today, #103 global/);
});
