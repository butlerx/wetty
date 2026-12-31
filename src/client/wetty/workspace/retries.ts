/** How often a pane is connected again by itself before it's left to the user. */
export const MAX_RETRIES = 5;
/** A connection that lasted this long was a working one, so the count starts again. */
export const STABLE_MS = 30_000;

export interface Retries {
  /** A connection is being made. */
  started(): void;
  connected(): void;
  /** It ended; `dropped` when connecting again may help. */
  ended(dropped: boolean): void;
  /** Asked after each successful poll: whether to connect again now. */
  due(): boolean;
  /** The user asked for a connection, so the count starts again. */
  reset(): void;
}

/** Decides when a pane whose connection dropped is connected again, waiting longer each time. */
export function createRetries(now: () => number = Date.now): Retries {
  let tries = 0;
  let skip = 0;
  let waiting = false;
  let since: number | undefined;
  return {
    started(): void {
      waiting = false;
      since = undefined;
    },
    connected(): void {
      since = now();
    },
    ended(dropped): void {
      if (since !== undefined && now() - since >= STABLE_MS) tries = 0;
      since = undefined;
      waiting = dropped && tries < MAX_RETRIES;
      skip = 2 ** tries - 1;
    },
    due(): boolean {
      if (!waiting) return false;
      if (skip > 0) {
        skip -= 1;
        return false;
      }
      waiting = false;
      tries += 1;
      return true;
    },
    reset(): void {
      tries = 0;
    },
  };
}
