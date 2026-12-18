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

function ReceiptDialog(props: ShareReceiptProps) {
  // A background refresh must not change the image while the user reviews it.
  const [initial] = useState(props);
  const [days, setDays] = useState(initial.windowDays);

  const [labels, setLabels] = useState<ReturnType<typeof receiptLabels> | null>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const [file, setFile] = useState<File | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");
  const [copied, setCopied] = useState(false);
  const [shareSupported, setShareSupported] = useState<boolean | null>(null);
  const pending = !file && !message;
  const showShare =
    shareSupported ??
    (typeof navigator.share === "function" && typeof navigator.canShare === "function");

  function changePeriod(value: string) {
    const next = value === "7" ? 7 : value === "30" ? 30 : 1;
    if (next === days || busy) return;
    setDays(next);
    setFile(null);
    setLabels(null);
    setMessage("");
    setCopied(false);
  }

  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), 1600);
    return () => window.clearTimeout(timer);
  }, [copied]);

  useEffect(() => {
    const element = canvas.current;
    if (!element) return;
    const controller = new AbortController();
    const { signal } = controller;
    async function prepare(target: HTMLCanvasElement) {
      const score = days === initial.windowDays ? initial : await initial.readReceiptScore?.(days);
      if (signal.aborted) return;
      if (!score) {
        setMessage("No global rank for this period.");
        return;
      }
      const next = receiptLabels({ ...initial, ...score, windowDays: days });
      const image = await renderReceipt(target, next, signal);
      if (signal.aborted) return;
      setShareSupported(
        typeof navigator.share === "function" && navigator.canShare?.({ files: [image] }) === true,
      );
      setLabels(next);
      setFile(image);
      setMessage("");
    }
    void prepare(element).catch(() => {
      if (!signal.aborted) setMessage("Could not load this receipt. Try another period.");
    });
    return () => {
      controller.abort();
    };
  }, [initial, days]);

  async function send(action: "copy" | "share") {
    if (!file || busy || (action === "copy" && copied)) return;
    setBusy(true);
    setMessage("");
    try {
      if (action === "share") {
        await navigator.share({ files: [file] });
      } else {
        await navigator.clipboard.write([new ClipboardItem({ "image/png": file })]);
        setCopied(true);
      }
    } catch (error) {
      if (action === "copy") setMessage("Could not copy the image. Try again.");
      else if (!(error instanceof DOMException && error.name === "AbortError")) {
        setMessage("Could not share the image. Try Copy image.");
      }
    } finally {
      setBusy(false);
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
            aria-hidden={shareSupported === null}
            className={shareSupported === null ? "invisible" : undefined}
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
