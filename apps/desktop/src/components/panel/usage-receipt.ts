import grassGlyph from "@touchgrass/ui/assets/brand/grass-glyph-white.webp?url";

import type { DoomerboardQuery } from "@/native-state/doomerboard-query";

type UsageReceipt = Pick<DoomerboardQuery, "scope" | "windowDays"> & {
  displayName: string;
  touchGrassId: string;
  rank: number;
  scoreTime: number | undefined;
  tokens: number;
};

type ReadReceiptScore = (
  windowDays: UsageReceipt["windowDays"],
) => Promise<Pick<UsageReceipt, "rank" | "tokens" | "scoreTime"> | null>;

const compact = new Intl.NumberFormat("en-US", { notation: "compact", maximumFractionDigits: 2 });

function receiptLabels({
  displayName,
  touchGrassId,
  rank,
  scope,
  windowDays,
  scoreTime,
  tokens,
}: UsageReceipt) {
  const time = new Date(scoreTime ?? Date.now());
  const today = windowDays === 1;
  const midnight = new Date(time).setUTCHours(0, 0, 0, 0);
  const hours = (time.getTime() - midnight) / 3_600_000;
  const rate = tokens / (today ? hours : windowDays);
  const average = !Number.isFinite(rate) ? "—" : rate < 0.01 ? "<0.01" : compact.format(rate);
  const provider = { combined: "", claude: "Claude ", codex: "Codex " }[scope];
  const period = today ? "today" : `in ${windowDays} days`;
  return {
    displayName,
    touchGrassId: `#${touchGrassId.replace(/^#/, "")}`,
    rank: `#${rank.toLocaleString("en-US")} global`,
    total: compact.format(tokens),
    totalLabel: `${provider}tokens ${period}`,
    rate: `${average} tokens per ${today ? "hour" : "day"}`,
  };
}

const ink = "#16171c";
const sans = '"Helvetica Neue", Arial, sans-serif';

function drawPaper(ctx: CanvasRenderingContext2D) {
  const sky = ctx.createLinearGradient(0, 0, 750, 1080);
  sky.addColorStop(0, "#f7f7fc");
  sky.addColorStop(0.55, "#d8ffbc");
  sky.addColorStop(1, "#8bea4b");
  ctx.fillStyle = sky;
  ctx.fillRect(0, 0, 1080, 1080);

  // The edges of overlapping grass blades frame the slip.
  const grass = ctx.createLinearGradient(120, 0, 0, 1080);
  grass.addColorStop(0, "#c8ff87");
  grass.addColorStop(1, "#51bf2d");
  ctx.fillStyle = grass;
  ctx.beginPath();
  ctx.moveTo(0, 244);
  ctx.quadraticCurveTo(172, 460, 425, 1080);
  ctx.lineTo(0, 1080);
  ctx.fill();
  ctx.beginPath();
  ctx.moveTo(1080, 145);
  ctx.quadraticCurveTo(826, 518, 685, 1080);
  ctx.lineTo(1080, 1080);
  ctx.fill();
  ctx.fillStyle = "#367e302e";
  ctx.beginPath();
  ctx.moveTo(0, 660);
  ctx.quadraticCurveTo(340, 859, 476, 1080);
  ctx.lineTo(0, 1080);
  ctx.fill();

  ctx.translate(540, 540);
  ctx.rotate(-0.035);
  ctx.translate(-540, -540);
  ctx.beginPath();
  ctx.moveTo(111, 124);
  for (let x = 111; x < 969; x += 26) {
    ctx.lineTo(x + 13, 135);
    ctx.lineTo(x + 26, 124);
  }
  ctx.lineTo(969, 956);
  for (let x = 969; x > 111; x -= 26) {
    ctx.lineTo(x - 13, 945);
    ctx.lineTo(x - 26, 956);
  }
  ctx.closePath();
  ctx.save();
  ctx.shadowColor = "#1d451e45";
  ctx.shadowOffsetY = 24;
  ctx.shadowBlur = 44;
  const paper = ctx.createLinearGradient(200, 125, 890, 956);
  paper.addColorStop(0, "#fffefe");
  paper.addColorStop(1, "#f7f7fc");
  ctx.fillStyle = paper;
  ctx.fill();
  ctx.restore();
}

async function renderReceipt(
  canvas: HTMLCanvasElement,
  labels: ReturnType<typeof receiptLabels>,
  signal: AbortSignal,
) {
  const mark = new Image();
  mark.src = grassGlyph;
  await mark.decode();
  signal.throwIfAborted();

  const ctx = canvas.getContext("2d");
  if (!ctx) throw new Error("Cannot draw the receipt.");
  canvas.width = canvas.height = 1080;
  drawPaper(ctx);

  ctx.font = "bold 36px Menlo, monospace";
  const badgeWidth = Math.min(382, ctx.measureText(labels.rank).width + 54);
  ctx.fillStyle = "#c8ff98";
  ctx.beginPath();
  ctx.roundRect(895 - badgeWidth, 207, badgeWidth, 74, 37);
  ctx.fill();
  ctx.fillStyle = ink;
  ctx.textAlign = "center";
  ctx.fillText(labels.rank, 895 - badgeWidth / 2, 256, badgeWidth - 54);
  ctx.textAlign = "left";
  ctx.font = `bold 62px ${sans}`;
  ctx.fillText(labels.displayName, 185, 244, 674 - badgeWidth);
  ctx.fillStyle = "#616575";
  ctx.font = "36px Menlo, monospace";
  ctx.fillText(labels.touchGrassId, 185, 296, 674 - badgeWidth);

  ctx.fillStyle = ink;
  ctx.textAlign = "center";
  ctx.font = `bold 230px ${sans}`;
  ctx.letterSpacing = "-8px";
  ctx.fillText(labels.total, 536, 551, 730);
  ctx.letterSpacing = "0px";
  ctx.font = `500 52px ${sans}`;
  ctx.fillText(labels.totalLabel, 540, 630, 730);
  ctx.fillStyle = "#616575";
  ctx.font = "37px Menlo, monospace";
  ctx.fillText(labels.rate, 540, 704);

  ctx.setLineDash([12, 12]);
  ctx.lineWidth = 3;
  ctx.strokeStyle = "#16171c38";
  ctx.beginPath();
  ctx.moveTo(183, 774);
  ctx.lineTo(897, 774);
  ctx.stroke();
  // Tint the white app mark without relying on canvas filters in WebKit.
  const glyph = document.createElement("canvas");
  glyph.width = glyph.height = 58;
  const mask = glyph.getContext("2d");
  if (mask) {
    mask.drawImage(mark, 0, 0, 58, 58);
    mask.globalCompositeOperation = "source-in";
    mask.fillStyle = ink;
    mask.fillRect(0, 0, 58, 58);
  }

  ctx.textAlign = "left";
  ctx.font = `500 36px ${sans}`;
  const prefix = "Approved by";
  const prefixWidth = ctx.measureText(prefix).width;
  ctx.font = `bold 36px ${sans}`;
  const domain = "touchgrassbar.com";
  const start = (1080 - 76 - prefixWidth - 12 - ctx.measureText(domain).width) / 2;
  const domainX = start + 76 + prefixWidth + 12;
  ctx.drawImage(glyph, start, 821);
  ctx.fillStyle = ink;
  ctx.fillText(domain, domainX, 863);
  ctx.fillStyle = "#8bea4b";
  ctx.fillRect(domainX + ctx.measureText("touchgrass").width, 870, ctx.measureText("bar").width, 6);
  ctx.font = `500 36px ${sans}`;
  ctx.fillStyle = "#616575";
  ctx.fillText(prefix, start + 76, 863);

  // Encode this fixed-size receipt now. Chromium can defer toBlob for several
  // seconds after a period change, leaving both export actions unavailable.
  const encoded = canvas.toDataURL("image/png").split(",")[1];
  if (!encoded) throw new Error("Cannot encode the receipt.");
  const binary = atob(encoded);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < bytes.length; i++) bytes[i] = binary.charCodeAt(i);
  return new File([bytes], "touchgrassbar-receipt.png", { type: "image/png" });
}

export { receiptLabels, renderReceipt };
export type { ReadReceiptScore, UsageReceipt };
