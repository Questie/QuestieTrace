import { describe, expect, it } from "vitest";
import { playerPositionAt } from "./player-position";
import type { FunctionStreamEntry } from "./types";

function sample(t: number, v?: { x: number; y: number }): FunctionStreamEntry {
  return v ? { t, tp: t, v } : { t, tp: t };
}

const ELWYNN = () => "id:1429";

describe("playerPositionAt", () => {
  it("should move the player along a straight run while moving", () => {
    // A thinned run: only its ends are kept
    const positions = [sample(0, { x: 0.4, y: 0.5 }), sample(2, { x: 0.41, y: 0.495 })];
    const moving = [{ t: 0, tp: 0, v: true }];

    const midway = playerPositionAt(positions, 1, ELWYNN, moving);
    expect(midway?.x).toBeCloseTo(0.405, 9);
    expect(midway?.y).toBeCloseTo(0.4975, 9);
    expect(playerPositionAt(positions, 3, ELWYNN, moving)).toEqual({ x: 0.41, y: 0.495 });
    expect(playerPositionAt(positions, -1, ELWYNN, moving)).toBeNull();
  });

  it("should keep the player at the last sample while standing still, and start the run when moving starts", () => {
    // Stood at 0.4 from 0 to 9.8 s, then moved on, reaching 0.401 at 10 s
    const positions = [sample(0, { x: 0.4, y: 0.5 }), sample(10, { x: 0.401, y: 0.5 })];
    const moving = [
      { t: 0, tp: 0, v: false },
      { t: 9.8, tp: 9.8, v: true },
    ];

    expect(playerPositionAt(positions, 5, ELWYNN, moving)).toEqual({ x: 0.4, y: 0.5 });
    const departing = playerPositionAt(positions, 9.9, ELWYNN, moving);
    expect(departing?.x).toBeCloseTo(0.4005, 9);
    expect(departing?.y).toBeCloseTo(0.5, 9);
  });

  it("should keep the player at the last sample when they stop before the next one", () => {
    // Ran into a wall at 1 s and pressed on until 4 s, then a teleport on the same map at 10.2 s
    const positions = [
      sample(0, { x: 0.4, y: 0.5 }),
      sample(1, { x: 0.405, y: 0.5 }),
      sample(10.2, { x: 0.6, y: 0.5 }),
    ];
    const moving = [
      { t: 0, tp: 0, v: true },
      { t: 4, tp: 4, v: false },
    ];

    expect(playerPositionAt(positions, 3.9, ELWYNN, moving)).toEqual({ x: 0.405, y: 0.5 });
    expect(playerPositionAt(positions, 7, ELWYNN, moving)).toEqual({ x: 0.405, y: 0.5 });
    const running = playerPositionAt(positions, 0.5, ELWYNN, moving);
    expect(running?.x).toBeCloseTo(0.4025, 9);
  });

  it("should not interpolate across a map change", () => {
    const positions = [sample(0, { x: 0.4, y: 0.5 }), sample(2, { x: 0.1, y: 0.9 })];
    const moving = [{ t: 0, tp: 0, v: true }];
    const mapKeyAt = (t: number) => (t < 1 ? "id:1429" : "id:1453");

    expect(playerPositionAt(positions, 1.5, mapKeyAt, moving)).toEqual({ x: 0.4, y: 0.5 });
  });

  it("should not interpolate into or out of a gap without a position", () => {
    const positions = [sample(0, { x: 0.4, y: 0.5 }), sample(1), sample(2, { x: 0.41, y: 0.5 })];
    const moving = [{ t: 0, tp: 0, v: true }];

    expect(playerPositionAt(positions, 0.5, ELWYNN, moving)).toEqual({ x: 0.4, y: 0.5 });
    expect(playerPositionAt(positions, 1.5, ELWYNN, moving)).toBeNull();
  });

  it("should interpolate traces recorded before IsPlayerMoving", () => {
    const positions = [sample(0, { x: 0.4, y: 0.5 }), sample(0.2, { x: 0.401, y: 0.5 })];

    const between = playerPositionAt(positions, 0.1, ELWYNN, undefined);
    expect(between?.x).toBeCloseTo(0.4005, 9);
    expect(between?.y).toBeCloseTo(0.5, 9);
  });
});
