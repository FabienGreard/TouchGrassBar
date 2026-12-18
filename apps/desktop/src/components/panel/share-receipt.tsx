import { useEffect, useRef, useState } from "react";
import {
  Button,
  CheckIcon,
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogTitle,
  DialogTrigger,
  SegmentedControl,
  SegmentedControlItem,
  ShareIcon,
} from "@touchgrass/ui";

import {
  receiptLabels,
  renderReceipt,
  type ReadReceiptScore,
  type UsageReceipt,
} from "./usage-receipt";

type ShareReceiptProps = UsageReceipt & { readReceiptScore?: ReadReceiptScore | undefined };

type Preview = {
  days: UsageReceipt["windowDays"];
  image?: { file: File; labels: ReturnType<typeof receiptLabels> };
  shareSupported?: boolean | undefined;
  error?: string;
};

async function prepareReceipt(
  target: HTMLCanvasElement,
  initial: ShareReceiptProps,
  days: Preview["days"],
  signal: AbortSignal,
) {
  const score = days === initial.windowDays ? initial : await initial.readReceiptScore?.(days);
  signal.throwIfAborted();
  if (!score) return null;
  const labels = receiptLabels({ ...initial, ...score, windowDays: days });
  const file = await renderReceipt(target, labels, signal);
  return { file, labels };
}

function ReceiptDialog(props: ShareReceiptProps) {
  // A background refresh must not change the image while the user reviews it.
  const [initial] = useState(props);
  const [preview, setPreview] = useState<Preview>({ days: initial.windowDays });
  const canvas = useRef<HTMLCanvasElement>(null);
  const [feedback, setFeedback] = useState<"idle" | "busy" | "copied" | { error: string }>("idle");
  const { days, image, shareSupported } = preview;
  const file = image?.file;
  const labels = image?.labels;
  const busy = feedback === "busy";
  const copied = feedback === "copied";
  const message = typeof feedback === "object" ? feedback.error : preview.error;
  const pending = !file && !message;
  const showShare =
    shareSupported ??
    (typeof navigator.share === "function" && typeof navigator.canShare === "function");

  function changePeriod(value: string) {
    const next = value === "7" ? 7 : value === "30" ? 30 : 1;
    if (next === days || busy) return;
    setPreview({ days: next, shareSupported });
    setFeedback("idle");
  }

  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setFeedback("idle"), 1600);
    return () => window.clearTimeout(timer);
  }, [copied]);

  useEffect(() => {
    const element = canvas.current;
    if (!element) return;
    const controller = new AbortController();
    const { signal } = controller;
    void prepareReceipt(element, initial, days, signal)
      .then((result) => {
        if (signal.aborted) return;
        if (!result) {
          setPreview((current) => ({ ...current, error: "No global rank for this period." }));
          return;
        }
        setPreview({
          days,
          image: result,
          shareSupported:
            typeof navigator.share === "function" &&
            navigator.canShare?.({ files: [result.file] }) === true,
        });
      })
      .catch(() => {
        if (!signal.aborted)
          setPreview((current) => ({
            ...current,
            error: "Could not load this receipt. Try another period.",
          }));
      });
    return () => controller.abort();
  }, [initial, days]);

  async function send(action: "copy" | "share") {
    if (!file || busy || (action === "copy" && copied)) return;
    setFeedback("busy");
    try {
      if (action === "share") {
        await navigator.share({ files: [file] });
        setFeedback("idle");
      } else {
        await navigator.clipboard.write([new ClipboardItem({ "image/png": file })]);
        setFeedback("copied");
      }
    } catch (error) {
      if (action === "share" && error instanceof DOMException && error.name === "AbortError") {
        setFeedback("idle");
        return;
      }
      setFeedback({
        error:
          action === "copy"
            ? "Could not copy the image. Try again."
            : "Could not share the image. Try Copy image.",
      });
    }
  }

  return (
    <>
      <DialogTitle className="sr-only">Share your burn rate</DialogTitle>
      {initial.readReceiptScore && (
        <SegmentedControl
          aria-label="Receipt period"
          className="mb-2.5 w-full *:w-full"
          value={String(days)}
          onValueChange={changePeriod}
        >
          {[1, 7, 30].map((period) => (
            <SegmentedControlItem
              className="min-w-0 flex-1 text-[11px]"
              key={period}
              value={String(period)}
            >
              {period === 1 ? "Today" : `${period} days`}
            </SegmentedControlItem>
          ))}
        </SegmentedControl>
      )}
      <DialogDescription aria-live="polite" className="sr-only">
        {labels &&
          `${labels.displayName}, ${labels.touchGrassId}, ${labels.total} ${labels.totalLabel}, average burn rate ${labels.rate}, ${labels.rank}.`}
      </DialogDescription>
      <div className="relative" aria-busy={pending}>
        <canvas
          aria-hidden="true"
          width={1080}
          height={1080}
          className="mx-auto block aspect-square max-h-[calc(100cqh-136px)] max-w-full rounded-[10px] bg-pearl-surface"
          ref={canvas}
        />
        <div
          aria-hidden="true"
          className="pointer-events-none absolute inset-0 grid place-items-center rounded-[10px] bg-white/90 text-[11px] text-pearl-muted opacity-0 transition-opacity duration-100 aria-busy:opacity-100 aria-busy:delay-150"
          aria-busy={pending}
        >
          Preparing image…
        </div>
        <p
          className={
            pending
              ? "sr-only"
              : file
                ? "absolute inset-x-2 bottom-2 rounded-lg bg-pearl-ink px-3 py-2 text-center text-[11px] text-white empty:hidden"
                : "absolute inset-0 grid place-items-center rounded-[10px] bg-white px-6 text-center text-[11px] text-pearl-muted"
          }
          role="status"
        >
          {pending ? "Preparing image…" : message}
        </p>
      </div>
      <div className="mt-3 flex items-center justify-end gap-2">
        <DialogClose asChild>
          <Button className="mr-auto" size="settings" type="button" variant="ghost">
            Close
          </Button>
        </DialogClose>
        <Button
          aria-disabled={!file || busy || copied}
          aria-live="polite"
          className="w-[92px] transition-colors"
          disabled={!file}
          onClick={() => void send("copy")}
          size="settings"
          type="button"
          variant={showShare ? "secondary" : "primary"}
        >
          {copied ? (
            <>
              <CheckIcon aria-hidden="true" className="size-3.5" /> Copied
            </>
          ) : (
            "Copy image"
          )}
        </Button>
        {showShare && (
          <Button
            aria-hidden={shareSupported === undefined}
            className={shareSupported === undefined ? "invisible" : undefined}
            aria-disabled={busy || !file}
            disabled={!file}
            onClick={() => void send("share")}
            size="settings"
            type="button"
          >
            <ShareIcon aria-hidden="true" className="size-3.5" /> Share
          </Button>
        )}
      </div>
    </>
  );
}

function ShareReceipt({
  portalContainer,
  ...props
}: ShareReceiptProps & { portalContainer?: HTMLElement | null | undefined }) {
  return (
    <Dialog>
      <DialogTrigger asChild>
        <Button
          aria-label="Share my burn rate"
          className="h-7 px-2.5 text-[10px]"
          type="button"
          variant="secondary"
        >
          <ShareIcon aria-hidden="true" className="size-3.5" /> Share
        </Button>
      </DialogTrigger>
      <DialogContent
        className="max-h-[calc(100cqh-12px)] overflow-y-auto p-2.5"
        container={portalContainer}
        position={portalContainer ? "container" : "viewport"}
      >
        <ReceiptDialog {...props} />
      </DialogContent>
    </Dialog>
  );
}

export { ShareReceipt };
