// @vitest-environment jsdom

import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import MultiSelectDropdown, {
  type MultiSelectOption,
} from "./MultiSelectDropdown";

vi.mock("./CustomScrollbar", () => ({
  default: () => null,
}));

const options: MultiSelectOption[] = [
  { value: "rock", label: "Rock" },
  { value: "jazz", label: "Jazz" },
  { value: "pop", label: "Pop" },
];

function Harness({ initial = ["jazz"] }: { initial?: string[] }) {
  const [values, setValues] = useState(initial);
  return (
    <>
      <MultiSelectDropdown
        label="Genre"
        title="Filter by genre"
        menuTitle="Filter by Genre"
        clearLabel="Clear all"
        options={options}
        values={values}
        onChange={setValues}
      />
      <output data-testid="values">{values.join(",")}</output>
    </>
  );
}

afterEach(cleanup);

describe("MultiSelectDropdown", () => {
  it("toggles several options without closing and clears them", () => {
    render(<Harness />);
    const trigger = screen.getByTitle("Filter by genre");

    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    expect(trigger.getAttribute("aria-haspopup")).toBe("listbox");

    fireEvent.click(trigger);
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    const listbox = screen.getByRole("listbox", { name: "Filter by Genre" });
    expect(listbox.getAttribute("aria-multiselectable")).toBe("true");
    expect(trigger.getAttribute("aria-controls")).toBe(listbox.id);

    const rock = screen.getByRole("option", { name: "Rock" });
    const jazz = screen.getByRole("option", { name: "Jazz" });
    expect(rock.getAttribute("aria-selected")).toBe("false");
    expect(jazz.getAttribute("aria-selected")).toBe("true");

    fireEvent.click(rock);
    expect(rock.getAttribute("aria-selected")).toBe("true");
    expect(jazz.getAttribute("aria-selected")).toBe("true");
    expect(screen.getByTestId("values").textContent).toBe("jazz,rock");
    expect(trigger.getAttribute("aria-expanded")).toBe("true");

    fireEvent.click(jazz);
    expect(jazz.getAttribute("aria-selected")).toBe("false");
    expect(screen.getByTestId("values").textContent).toBe("rock");

    fireEvent.click(screen.getByRole("button", { name: "Clear all" }));
    expect(screen.getByTestId("values").textContent).toBe("");
    expect(
      screen
        .getByRole("option", { name: "Rock" })
        .getAttribute("aria-selected"),
    ).toBe("false");
  });

  it("supports menu keyboard navigation, Escape focus restore, and outside clicks", async () => {
    render(<Harness initial={["jazz"]} />);
    const trigger = screen.getByTitle("Filter by genre");
    trigger.focus();

    fireEvent.keyDown(trigger, { key: "ArrowDown" });
    const jazz = screen.getByRole("option", { name: "Jazz" });
    const pop = screen.getByRole("option", { name: "Pop" });
    const rock = screen.getByRole("option", { name: "Rock" });
    await waitFor(() => expect(document.activeElement).toBe(jazz));

    fireEvent.keyDown(jazz, { key: "ArrowDown" });
    expect(document.activeElement).toBe(pop);
    fireEvent.keyDown(pop, { key: "ArrowDown" });
    expect(document.activeElement).toBe(rock);
    fireEvent.keyDown(rock, { key: "End" });
    expect(document.activeElement).toBe(pop);
    fireEvent.keyDown(pop, { key: "Home" });
    expect(document.activeElement).toBe(rock);
    expect([rock.tabIndex, jazz.tabIndex, pop.tabIndex]).toEqual([0, -1, -1]);

    fireEvent.keyDown(rock, { key: "Escape" });
    expect(screen.queryByRole("listbox")).toBeNull();
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    expect(document.activeElement).toBe(trigger);

    fireEvent.click(trigger);
    expect(screen.getByRole("listbox")).toBeTruthy();
    fireEvent.pointerDown(document.body);
    expect(screen.queryByRole("listbox")).toBeNull();
  });

  it("opens at the last option with ArrowUp", async () => {
    render(<Harness />);
    const trigger = screen.getByTitle("Filter by genre");
    fireEvent.keyDown(trigger, { key: "ArrowUp" });
    const pop = screen.getByRole("option", { name: "Pop" });
    await waitFor(() => expect(document.activeElement).toBe(pop));
  });
});
