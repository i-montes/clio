import { Check, Copy, Share2 } from "lucide-react";
import { useMemo, useState } from "react";

import { useT } from "../i18n";
import { encode, svgPath } from "../lib/qr";
import { btn } from "./design";

/**
 * «Open on another device»: the page's tailnet address (`address`, from `/api/state`: never with a
 * code), to copy, to share and as a QR code for the phone's camera; without a tailnet, how else.
 */
export function Share({ address }: { address: string | null }) {
  const w = useT().web.panel.share;
  const [copied, setCopied] = useState(false);
  const qr = useMemo(() => (address ? encode(address) : null), [address]);
  if (!address) return <p className="py-3 text-[12.5px] text-muted-foreground">{w.none}</p>;
  const side = (qr?.modules.length ?? 0) + 8;
  const copy = () => {
    void navigator.clipboard?.writeText(address).then(() => setCopied(true));
  };
  const share = typeof navigator.share === "function" ? () => void navigator.share({ url: address }).catch(() => undefined) : null;
  return (
    <div className="flex flex-col items-center gap-3 py-3 text-center">
      <p className="text-[12.5px] text-muted-foreground">{w.body}</p>
      {qr && (
        <svg
          role="img"
          aria-label={w.qr}
          viewBox={`0 0 ${side} ${side}`}
          shapeRendering="crispEdges"
          className="size-48 rounded-md"
        >
          <rect width={side} height={side} fill="#fff" />
          <path d={svgPath(qr.modules)} fill="#000" />
        </svg>
      )}
      <code className="max-w-full break-all font-mono text-[13px]">{address}</code>
      <div className="flex gap-2">
        <button type="button" className={btn()} onClick={copy}>
          {copied ? <Check className="size-4" /> : <Copy className="size-4" />}
          {copied ? w.copied : w.copy}
        </button>
        {share && (
          <button type="button" className={btn()} onClick={share}>
            <Share2 className="size-4" />
            {w.send}
          </button>
        )}
      </div>
    </div>
  );
}
