import { describe, expect, it, vi } from "vitest";
import { enqueueTrackEqOperation } from "./trackEqOperations";

describe("track EQ operations", () => {
  it("orders a final restore after an unfinished preview", async () => {
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const calls: string[] = [];
    const preview = enqueueTrackEqOperation(async () => {
      calls.push("preview start");
      await gate;
      calls.push("preview end");
    });
    const restore = enqueueTrackEqOperation(async () => {
      calls.push("restore");
    });
    await Promise.resolve();
    expect(calls).toEqual(["preview start"]);
    release();
    await Promise.all([preview, restore]);
    expect(calls).toEqual(["preview start", "preview end", "restore"]);
  });

  it("continues after an operation fails", async () => {
    const failed = enqueueTrackEqOperation(async () => {
      throw new Error("failed");
    });
    const next = vi.fn(async () => "saved");
    const saved = enqueueTrackEqOperation(next);
    await expect(failed).rejects.toThrow("failed");
    await expect(saved).resolves.toBe("saved");
    expect(next).toHaveBeenCalledOnce();
  });
});
