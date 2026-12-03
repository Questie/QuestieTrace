// Where the player is at any time, from `C_Map.GetPlayerMapPosition["player"]`.
//
// From schema 23 the addon thins that stream to the ends of straight, constant-speed
// runs (specs/SCHEMA_SPEC.md, "Thinned position"), so the last sample at or before a
// time can lie seconds behind the player. `IsPlayerMoving` tells a straight run from
// standing still.

import type { FunctionStreamEntry } from "./types.js";

export interface MapPoint {
  x: number;
  y: number;
}

function asPoint(v: unknown): MapPoint | null {
  if (!v || typeof v !== "object") return null;
  const { x, y } = v as { x?: unknown; y?: unknown };
  return typeof x === "number" && typeof y === "number" ? { x, y } : null;
}

/** Index of the last entry at or before `t`, or -1. */
function indexAt(stream: FunctionStreamEntry[], t: number): number {
  let lo = 0;
  let hi = stream.length - 1;
  let result = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >>> 1;
    if (stream[mid].t <= t) {
      result = mid;
      lo = mid + 1;
    } else {
      hi = mid - 1;
    }
  }
  return result;
}

/**
 * The player's position at time `t`.
 *
 * The player moves linearly in time from the last sample at or before `t` to the
 * next one when both are positions on the same map and the player was moving from
 * `t` until the next sample, starting when the player began moving if that was after
 * the earlier sample. Otherwise the player is at the earlier sample, as `valueAt`
 * answers.
 *
 * @param positions `C_Map.GetPlayerMapPosition["player"]`
 * @param mapKeyAt Which map the coordinates at a time belong to; never interpolated across a change.
 * @param moving `IsPlayerMoving`. Traces before schema 23 have none; their samples are
 *   dense, so every gap is interpolated.
 */
export function playerPositionAt(
  positions: FunctionStreamEntry[],
  t: number,
  mapKeyAt: (t: number) => string | null,
  moving: FunctionStreamEntry[] | undefined,
): MapPoint | null {
  const index = indexAt(positions, t);
  if (index < 0) return null;
  const before = positions[index];
  const after = positions[index + 1];
  const from = asPoint(before.v);
  const to = after ? asPoint(after.v) : null;
  if (!from || !to || mapKeyAt(before.t) !== mapKeyAt(after.t)) return from;

  let start = before.t;
  if (moving) {
    const stateIndex = indexAt(moving, t);
    const state = moving[stateIndex];
    if (state?.v !== true) return from;
    // A stop before the next sample records the position, so with none in between the
    // player stopped where the earlier sample is: against a wall, or before a teleport.
    const stop = moving[stateIndex + 1];
    if (stop && stop.t < after.t) return from;
    start = Math.max(start, state.t);
  }
  // after.t > t >= start, so the share is in [0, 1)
  const share = (t - start) / (after.t - start);
  return { x: from.x + (to.x - from.x) * share, y: from.y + (to.y - from.y) * share };
}
