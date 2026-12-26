// @vitest-environment jsdom

import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import Dropdown from "./Dropdown";

const options = [
  { value: "a", label: "Alpha" },
  { value: "b", label: "Bravo" },
  { value: "c", label: "Charlie" },
];

afterEach(cleanup);

describe("Dropdown keyboard navigation", () => {
  it("wraps focus without changing selection and restores the trigger on Escape", async () => {
    const onChange = vi.fn();
    render(<Dropdown options={options} value="b" onChange={onChange} />);
    const trigger = screen.getByRole("button", { name: "Bravo" });

    trigger.focus();
    fireEvent.keyDown(trigger, { key: "ArrowDown" });
    expect(screen.getByRole("listbox")).toBeTruthy();
    const [first, selected, last] = screen.getAllByRole("option");
    await waitFor(() => expect(document.activeElement).toBe(selected));

    fireEvent.keyDown(selected, { key: "Home" });
    expect(document.activeElement).toBe(first);
    fireEvent.keyDown(first, { key: "ArrowUp" });
    expect(document.activeElement).toBe(last);
    fireEvent.keyDown(last, { key: "ArrowDown", shiftKey: true });
    expect(document.activeElement).toBe(first);
    fireEvent.keyDown(first, { key: "End" });
    expect(document.activeElement).toBe(last);
    expect(screen.getByRole("option", { selected: true })).toBe(selected);
    expect([first.tabIndex, selected.tabIndex, last.tabIndex]).toEqual([
      -1, 0, -1,
    ]);
    expect(onChange).not.toHaveBeenCalled();

    fireEvent.keyDown(last, { key: "Escape" });
    expect(screen.queryByRole("listbox")).toBeNull();
    expect(document.activeElement).toBe(trigger);
  });

  it("exposes listbox trigger attributes and closes on outside pointer down", () => {
    const onChange = vi.fn();
    render(<Dropdown options={options} value="b" onChange={onChange} />);
    const trigger = screen.getByRole("button", { name: "Bravo" });

    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    expect(trigger.getAttribute("aria-haspopup")).toBe("listbox");
    fireEvent.click(trigger);
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    expect(screen.getByRole("listbox")).toBeTruthy();

    fireEvent.pointerDown(document.body);
    expect(screen.queryByRole("listbox")).toBeNull();
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    expect(onChange).not.toHaveBeenCalled();
  });

  it("applies ariaLabel as the trigger's accessible name", () => {
    const onChange = vi.fn();
    render(
      <Dropdown
        options={options}
        value="b"
        onChange={onChange}
        ariaLabel="Filter type for band 2"
      />,
    );
    const trigger = screen.getByRole("button", {
      name: "Filter type for band 2",
    });
    expect(trigger.getAttribute("aria-label")).toBe("Filter type for band 2");
  });

  it("keeps the listbox closed while the trigger is disabled", () => {
    const onChange = vi.fn();
    render(
      <Dropdown options={options} value="b" onChange={onChange} disabled />,
    );
    const trigger = screen.getByRole<HTMLButtonElement>("button", {
      name: "Bravo",
    });

    expect(trigger.disabled).toBe(true);
    trigger.focus();
    expect(document.activeElement).not.toBe(trigger);
    fireEvent.click(trigger);
    expect(screen.queryByRole("listbox")).toBeNull();
    expect(onChange).not.toHaveBeenCalled();
  });
});

describe("Dropdown groups", () => {
  it("shows one heading per group and still moves between groups by keyboard", () => {
    render(
      <Dropdown
        options={[
          { value: "a", label: "Alpha", group: "First" },
          { value: "b", label: "Bravo", group: "First" },
          { value: "c", label: "Charlie", group: "Second" },
        ]}
        value="b"
        onChange={vi.fn()}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Bravo" }));
    expect(screen.getAllByText("First")).toHaveLength(1);
    expect(screen.getAllByText("Second")).toHaveLength(1);
    const [, second, third] = screen.getAllByRole("option");
    fireEvent.keyDown(second, { key: "ArrowDown" });
    expect(document.activeElement).toBe(third);
  });
});
