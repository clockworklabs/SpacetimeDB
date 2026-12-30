export const DEFAULT_RATING = 1000;
export const MIN_RATING = 100;
export const MAX_RATING = 5000;
export const RANKED_MATCH_SIZE = 2;

const ELO_K = 32;
const RANKED_INITIAL_BAND = 100;
const RANKED_BAND_STEP = 50;
const RANKED_BAND_STEP_SECONDS = 10n;
const RANKED_MAX_BAND = 800;

type RankedTicket = {
  rating?: number | undefined;
  createdAt: { microsSinceUnixEpoch: bigint };
};

export function rankedBand(ticket: RankedTicket, now: bigint): number {
  const waitedSeconds =
    ticket.createdAt.microsSinceUnixEpoch >= now
      ? 0n
      : (now - ticket.createdAt.microsSinceUnixEpoch) / 1_000_000n;
  const extra =
    Number(waitedSeconds / RANKED_BAND_STEP_SECONDS) * RANKED_BAND_STEP;
  return Math.min(RANKED_MAX_BAND, RANKED_INITIAL_BAND + extra);
}

export function rankedSelection<T extends RankedTicket>(
  queued: T[],
  now: bigint
): T[] | undefined {
  const rating = (ticket: T) => ticket.rating ?? DEFAULT_RATING;
  // The index can return new tickets before older, committed tickets.
  queued.sort((a, b) =>
    Number(a.createdAt.microsSinceUnixEpoch - b.createdAt.microsSinceUnixEpoch)
  );
  const sorted = [...queued].sort((a, b) => rating(a) - rating(b));
  const position = new Map(sorted.map((ticket, i) => [ticket, i]));
  for (const anchor of queued) {
    const i = position.get(anchor)!;
    const left = sorted[i - 1];
    const right = sorted[i + 1];
    const lower = left ? rating(anchor) - rating(left) : Infinity;
    const higher = right ? rating(right) - rating(anchor) : Infinity;
    if (Math.min(lower, higher) > rankedBand(anchor, now)) continue;
    const pickLeft =
      lower < higher ||
      (lower === higher &&
        left.createdAt.microsSinceUnixEpoch <
          right.createdAt.microsSinceUnixEpoch);
    return [anchor, pickLeft ? left : right];
  }
  return undefined;
}

export function expectedScore(rating: number, opponentRating: number): number {
  return 1 / (1 + Math.pow(10, (opponentRating - rating) / 400));
}

export function updatedRating(
  rating: number,
  expected: number,
  score: number
): number {
  return Math.max(
    MIN_RATING,
    Math.min(MAX_RATING, Math.round(rating + ELO_K * (score - expected)))
  );
}
