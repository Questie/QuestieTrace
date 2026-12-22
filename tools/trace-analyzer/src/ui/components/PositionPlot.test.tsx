import { afterEach, describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import { PositionPlot } from "./PositionPlot";
import type { SessionRecord } from "../../core/types";

function session(functions: SessionRecord["functions"]): SessionRecord {
  return { schemaVersion: 23, startedAt: 0, startedAtPrecise: 0, events: [], functions, functionsDelta: {} };
}

describe("PositionPlot", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("should show the player's interpolated position on a thinned straight run", () => {
    const thinned = session({
      "C_Map.GetBestMapForUnit": { player: [{ t: 0, tp: 0, v: 1429 }] },
      "C_Map.GetPlayerMapPosition": {
        player: [
          { t: 0, tp: 0, v: { x: 0.4, y: 0.5 } },
          { t: 2, tp: 2, v: { x: 0.41, y: 0.495 } },
        ],
      },
      IsPlayerMoving: [{ t: 0, tp: 0, v: true }],
    });

    // jsdom has no canvas; the plot draws nothing without a 2D context
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
    render(<PositionPlot session={thinned} currentTime={1} />);

    expect(screen.getByText(/Current: \(0\.4050, 0\.4975\)/)).toBeInTheDocument();
  });
});
