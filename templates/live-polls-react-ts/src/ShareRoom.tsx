import { useRef, useState } from 'react';
import { Check, Copy, QrCode, X } from 'lucide-react';
import { QRCodeSVG } from 'qrcode.react';

export function ShareRoom({
  code,
  primary,
}: {
  code: string;
  primary: boolean;
}) {
  const share = useRef<HTMLDialogElement>(null);
  const [copied, setCopied] = useState(false);
  const [copyError, setCopyError] = useState(false);

  async function copyLink() {
    try {
      await navigator.clipboard.writeText(location.href);
      setCopyError(false);
      setCopied(true);
    } catch {
      setCopied(false);
      setCopyError(true);
    }
  }

  return (
    <>
      <button
        className={
          primary ? 'button primary share-trigger' : 'button share-trigger'
        }
        aria-label="Share room"
        onClick={() => share.current?.showModal()}
      >
        <QrCode size={18} /> <span>Share room</span>
      </button>
      <dialog
        ref={share}
        className="dialog share"
        aria-labelledby="share-title"
        onClose={() => {
          setCopied(false);
          setCopyError(false);
        }}
      >
        <div className="dialog-header">
          <h2 id="share-title">Share room</h2>
          <button
            className="icon-button"
            aria-label="Close"
            onClick={() => share.current?.close()}
          >
            <X />
          </button>
        </div>
        <QRCodeSVG
          value={location.href}
          size={200}
          marginSize={4}
          title="Scan to join the room"
        />
        <p>
          {['localhost', '127.0.0.1', '[::1]'].includes(location.hostname)
            ? 'This link works on this computer. Try it in a private window.'
            : 'Scan to join or enter this room code'}
        </p>
        <strong className="code">{code}</strong>
        <div className="copy">
          <input
            aria-label="Room link"
            readOnly
            value={location.href}
            onFocus={e => e.target.select()}
          />
          <button className="button primary" onClick={copyLink}>
            {copied ? <Check size={17} /> : <Copy size={17} />}{' '}
            {copied ? 'Copied' : 'Copy link'}
          </button>
        </div>
        {copyError && <p role="alert">Select the link and copy it manually.</p>}
      </dialog>
    </>
  );
}
