import { useMemo } from 'react';
import { useStore } from '../util/store.ts';
import { visibleBox } from './camera.ts';
import { useSession } from './session.ts';

/** Extra area drawn around the screen, as a share of it, so small pans don't re-render. */
const MARGIN = 0.5;
/** Steps the visible box snaps to, as a share of the screen. */
const STEP = 0.25;

/** The board box to draw, snapped so it only changes after a real move. */
export const useDrawnBox = () => {
  const s = useSession();
  const screen = useStore(s.screen);
  const key = useStore(s.camera, cam => {
    const box = visibleBox(cam, screen);
    const sx = box.width * STEP || 1;
    const sy = box.height * STEP || 1;
    return `${Math.floor(box.x / sx)}:${Math.floor(box.y / sy)}:${Math.round(Math.log2(cam.zoom) * 4)}`;
  });
  return useMemo(() => {
    const box = visibleBox(s.camera.get(), screen);
    return {
      x: box.x - box.width * MARGIN,
      y: box.y - box.height * MARGIN,
      width: box.width * (1 + 2 * MARGIN),
      height: box.height * (1 + 2 * MARGIN),
    };
    // `key` stands for the camera.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key, screen, s]);
};
