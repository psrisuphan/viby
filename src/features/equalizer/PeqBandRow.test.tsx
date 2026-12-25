// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import PeqBandRow from "./PeqBandRow";

afterEach(cleanup);

function renderRow(enabled: boolean) {
  const onChange = vi.fn();
  render(
    <PeqBandRow
      band={{ enabled, filterType: 0, freq: 100, gain: 0, q: 1 }}
      index={2}
      disabled={false}
      canRemove
      onChange={onChange}
      onRemove={vi.fn()}
    />,
  );
  const checkbox = screen.getByRole("checkbox", {
    name: "Parametric EQ band 3 on",
  }) as HTMLInputElement;
  return { checkbox, onChange };
}

describe("PeqBandRow on/off checkbox", () => {
  it("is ticked and described as on while the band is enabled", () => {
    const { checkbox, onChange } = renderRow(true);
    expect(checkbox.checked).toBe(true);
    expect(checkbox.title).toContain("Band is on");
    fireEvent.click(checkbox);
    expect(onChange).toHaveBeenCalledWith({ enabled: false });
  });

  it("is cleared and described as bypassed while the band is disabled", () => {
    const { checkbox } = renderRow(false);
    expect(checkbox.checked).toBe(false);
    expect(checkbox.title).toContain("Band is bypassed");
  });
});
