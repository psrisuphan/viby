// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import CrashScreen from "./CrashScreen";
import ErrorBoundary from "./ErrorBoundary";

let broken = true;

function View() {
  if (broken) throw new Error("render failed");
  return <button type="button">view</button>;
}

const tree = (resetKey: string, child = <View />) => (
  <ErrorBoundary
    area="the test view"
    resetKey={resetKey}
    fallback={(retry) => (
      <CrashScreen title="Broken" description="Details" onRetry={retry} />
    )}
  >
    {child}
  </ErrorBoundary>
);

beforeEach(() => {
  broken = true;
  vi.spyOn(console, "error").mockImplementation(() => {});
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("ErrorBoundary", () => {
  it("shows the fallback and logs the error", () => {
    render(tree("a"));
    expect(screen.getByRole("alert").textContent).toContain("Broken");
    expect(console.error).toHaveBeenCalledWith(
      "Rendering failed in the test view:",
      expect.objectContaining({ message: "render failed" }),
      expect.any(String),
    );
  });

  it("recovers when the reset key changes, not on other updates", () => {
    const { rerender } = render(tree("a"));
    broken = false;
    rerender(tree("a"));
    expect(screen.getByRole("alert")).toBeTruthy();
    rerender(tree("b"));
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.getByRole("button", { name: "view" })).toBeTruthy();
  });

  it("stays on the fallback when the new view is broken too", () => {
    broken = false;
    const { rerender } = render(tree("a"));
    broken = true;
    rerender(tree("b"));
    rerender(tree("c"));
    expect(screen.getByRole("alert")).toBeTruthy();
  });

  it("does not remount healthy children when the reset key changes", () => {
    const { rerender, container } = render(tree("a", <input />));
    const input = container.querySelector("input");
    rerender(tree("b", <input />));
    expect(container.querySelector("input")).toBe(input);
  });

  it("retries on request", () => {
    render(tree("a"));
    broken = false;
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("CrashScreen", () => {
  it("offers only Reload for a whole window and keeps it movable", () => {
    const onReload = vi.fn();
    render(
      <CrashScreen title="T" description="D" fullWindow onReload={onReload} />,
    );
    expect(screen.getAllByRole("button")).toHaveLength(1);
    fireEvent.click(screen.getByRole("button", { name: "Reload" }));
    expect(onReload).toHaveBeenCalledTimes(1);
    expect(
      screen.getByRole("alert").hasAttribute("data-tauri-drag-region"),
    ).toBe(true);
  });
});
