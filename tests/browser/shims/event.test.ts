import { describe, expect, it, vi } from "vitest";
import { emit, listen, once } from "./event";

describe("browser shim event emit/once", () => {
  it("delivers an emitted payload to listen handlers", async () => {
    const received: number[] = [];
    const unlisten = await listen<number>("shim-test-emit", (event) => {
      received.push(event.payload);
    });

    await emit("shim-test-emit", 42);

    expect(received).toEqual([42]);
    unlisten();
  });

  it("delivers undefined when emit has no payload", async () => {
    const handler = vi.fn();
    const unlisten = await listen<undefined>("shim-test-emit-empty", handler);

    await emit("shim-test-emit-empty");

    expect(handler).toHaveBeenCalledTimes(1);
    expect(handler).toHaveBeenCalledWith({ payload: undefined });
    unlisten();
  });

  it("fires a once handler only for the first emitted event", async () => {
    const handler = vi.fn();
    await once<number>("shim-test-once", handler);

    await emit("shim-test-once", 1);
    await emit("shim-test-once", 2);

    expect(handler).toHaveBeenCalledTimes(1);
    expect(handler).toHaveBeenCalledWith({ payload: 1 });
  });

  it("does not fire a once handler cancelled before any event", async () => {
    const handler = vi.fn();
    const unlisten = await once<number>("shim-test-once-cancel", handler);

    unlisten();
    await emit("shim-test-once-cancel", 1);

    expect(handler).not.toHaveBeenCalled();
  });

  it("fires a once handler for an event emitted before registration resolves", async () => {
    const handler = vi.fn();
    const pending = once<number>("shim-test-once-early", handler);

    await emit("shim-test-once-early", 1);
    await pending;
    await emit("shim-test-once-early", 2);

    expect(handler).toHaveBeenCalledTimes(1);
    expect(handler).toHaveBeenCalledWith({ payload: 1 });
  });
});
