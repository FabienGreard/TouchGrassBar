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

  return (
    <>
      <DialogTitle className="sr-only">Share your burn rate</DialogTitle>
      {initial.readReceiptScore && (
        <SegmentedControl
          aria-label="Receipt period"
          className="mb-2.5 w-full *:w-full"
          value={String(days)}
          onValueChange={(value) => setDays(value === "7" ? 7 : value === "30" ? 30 : 1)}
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
      <ReceiptPreview key={days} initial={initial} days={days} />
    </>
  );
}

function ReceiptPreview({
  initial,
  days,
}: {
  initial: ShareReceiptProps;
  days: UsageReceipt["windowDays"];
}) {
  const [labels, setLabels] = useState<ReturnType<typeof receiptLabels> | null>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const [file, setFile] = useState<File | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("Preparing image…");
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), 1600);
    return () => window.clearTimeout(timer);
  }, [copied]);

  useEffect(() => {
    const element = canvas.current;
    if (!element) return;
    let canceled = false;
    async function prepare(target: HTMLCanvasElement) {
      const score = days === initial.windowDays ? initial : await initial.readReceiptScore?.(days);
      if (canceled) return;
      if (!score) {
        setMessage("No global rank for this period.");
        return;
      }
      const next = receiptLabels({ ...initial, ...score, windowDays: days });
      const image = await renderReceipt(target, next);
      if (canceled) return;
      setLabels(next);
      setFile(image);
      setMessage("");
    }
    void prepare(element).catch(() => {
      if (!canceled) setMessage("Could not load this receipt. Try another period.");
    });
    return () => {
      canceled = true;
    };
  }, [initial, days]);

  const canShare =
    file && typeof navigator.share === "function" && navigator.canShare?.({ files: [file] });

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
      <DialogDescription aria-live="polite" className="sr-only">
        {labels &&
          `${labels.displayName}, average burn rate ${labels.rate} ${labels.unit}, ${labels.total}, ${labels.rank}.`}
      </DialogDescription>
      <div className="relative">
        <canvas
          aria-hidden="true"
          width={1080}
          height={1080}
          className="mx-auto block aspect-square max-h-[calc(100cqh-136px)] max-w-full rounded-[10px] bg-pearl-surface"
          ref={canvas}
        />
        <p
          className={
            file
              ? "absolute inset-x-2 bottom-2 rounded-lg bg-pearl-ink px-3 py-2 text-center text-[11px] text-white empty:hidden"
              : "absolute inset-0 grid place-items-center px-6 text-center text-[11px] text-pearl-muted"
          }
          role="status"
        >
          {message}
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
          variant={canShare ? "secondary" : "primary"}
        >
          {copied ? (
            <>
              <CheckIcon aria-hidden="true" className="size-3.5" /> Copied
            </>
          ) : (
            "Copy image"
          )}
        </Button>
        {canShare && (
          <Button
            aria-disabled={busy}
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
