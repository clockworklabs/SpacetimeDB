import { forwardRef, useEffect, useState, type ComponentProps } from 'react';

const DELAY_MS = 450;
const GAP = 8;
/** Room a tooltip needs above its control, or it shows below. */
const ROOM = 40;

type Tip = {
  text: string;
  key?: string;
  x: number;
  y: number;
  below: boolean;
};

/** A button labelled by its tooltip. `keys` is its shortcut, such as "Ctrl Z". */
export const TipButton = forwardRef<
  HTMLButtonElement,
  ComponentProps<'button'> & { tip: string; keys?: string }
>(({ tip, keys, className = 'icon-button', ...rest }, ref) => (
  <button
    ref={ref}
    className={className}
    aria-label={keys ? `${tip} (${keys.replace(/ /g, '+')})` : tip}
    data-tip={tip}
    data-key={keys}
    {...rest}
  />
));

/** Shows `data-tip` on hover after a pause, and at once on keyboard focus. */
export const Tooltip = () => {
  const [tip, setTip] = useState<Tip>();

  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const tipFor = (target: EventTarget | null) =>
      target instanceof Element
        ? target.closest<HTMLElement>('[data-tip]')
        : null;
    const show = (el: HTMLElement) => {
      const r = el.getBoundingClientRect();
      setTip({
        text: el.dataset.tip!,
        key: el.dataset.key,
        x: r.left + r.width / 2,
        y: r.top < ROOM ? r.bottom + GAP : r.top - GAP,
        below: r.top < ROOM,
      });
    };
    const hide = () => {
      clearTimeout(timer);
      setTip(undefined);
    };
    const over = (e: PointerEvent) => {
      const el = tipFor(e.target);
      clearTimeout(timer);
      if (!el || e.pointerType === 'touch') return setTip(undefined);
      timer = setTimeout(() => show(el), DELAY_MS);
    };
    const focus = (e: FocusEvent) => {
      const el = tipFor(e.target);
      if (el?.matches(':focus-visible')) show(el);
      else hide();
    };
    window.addEventListener('pointerover', over);
    window.addEventListener('pointerdown', hide);
    window.addEventListener('focusin', focus);
    window.addEventListener('focusout', hide);
    return () => {
      hide();
      window.removeEventListener('pointerover', over);
      window.removeEventListener('pointerdown', hide);
      window.removeEventListener('focusin', focus);
      window.removeEventListener('focusout', hide);
    };
  }, []);

  if (!tip) return null;
  return (
    <div
      className={tip.below ? 'tooltip below' : 'tooltip'}
      role="tooltip"
      style={{ left: tip.x, top: tip.y }}
    >
      {tip.text}
      {tip.key && <kbd>{tip.key}</kbd>}
    </div>
  );
};
