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

test("the receipt includes only the current profile’s public ID, name, rank and usage", async () => {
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
  expect(draw).toHaveBeenCalledExactlyOnceWith(
    expect.any(HTMLCanvasElement),
    {
      ...profile,
      rank: "#2 global",
      total: "4.2M",
      totalLabel: "Claude tokens in 7 days",
      rate: "600K tokens per day",
    },
    expect.any(AbortSignal),
  );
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
  expect(screen.getByRole("dialog").textContent).toContain("Ada, #TG-7K4P9D,");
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
    ...profile,
    rank: 1,
    scope: "combined",
    scoreTime: Date.parse("2026-12-18T03:30:00Z"),
    tokens: 4_234_999,
    windowDays: 1,
  };
  const labels = receipt.receiptLabels(values);
  expect(labels.total).toBe("4.23M");
  expect(labels.totalLabel).toBe("tokens today");
  expect(labels.rate).toBe("1.21M tokens per hour");
  expect(receipt.receiptLabels({ ...values, scoreTime: Date.parse("2026-12-18") }).rate).toBe(
    "— tokens per hour",
  );
});

test("the receipt shows one usage total for the selected provider and period", () => {
  const labels = receipt.receiptLabels({
    displayName: "Ada",
    touchGrassId: "TG-7K4P9D",
    rank: 12,
    scope: "codex",
    scoreTime: Date.parse("2026-12-18T12:00:00Z"),
    tokens: 36_000_000,
    windowDays: 30,
  });
  expect(labels).toEqual({
    ...profile,
    rank: "#12 global",
    total: "36M",
    totalLabel: "Codex tokens in 30 days",
    rate: "1.2M tokens per day",
  });
});

test("switching periods keeps the canvas and buttons in place and blocks stale exports", async () => {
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
  const send = await screen.findByRole("button", { name: "Share" });
  const canvas = screen.getByRole("dialog").querySelector("canvas");

  selectPeriod("7 days");
  expect(screen.getByRole("dialog").querySelector("canvas")).toBe(canvas);
  expect(screen.getByRole("button", { name: "Share" })).toBe(send);
  expect(send.hasAttribute("disabled")).toBe(true);
  fireEvent.click(send);
  expect(share).not.toHaveBeenCalled();
  expect(screen.getByRole("button", { name: "Copy image" }).hasAttribute("disabled")).toBe(true);
  draw.mockResolvedValueOnce(monthly);
  selectPeriod("30 days");
  await screen.findByText(
    /Ada, #TG-7K4P9D, 90M tokens in 30 days, average burn rate 3M tokens per day, #6 global/,
  );
  finishWeek(null);
  await week;
  fireEvent.click(screen.getByRole("button", { name: "Share" }));
  await waitFor(() => expect(send.getAttribute("aria-disabled")).toBe("false"));
  expect(share).toHaveBeenCalledExactlyOnceWith({ files: [monthly] });
  selectPeriod("7 days");
  await screen.findByText("No global rank for this period.");
  expect(send.hasAttribute("disabled")).toBe(true);
  selectPeriod("Today");
  await screen.findByText(/4.2M tokens today, average burn rate .* tokens per hour, #103 global/);
});
