// @vitest-environment jsdom
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  addHeadphoneMeasurement: vi.fn(),
  clearCachedDatabase: vi.fn(),
  downloadDatabase: vi.fn(),
  fetchManifest: vi.fn(),
  isDatabaseDownloaded: vi.fn(),
  loadDeviceCurvePoints: vi.fn(),
}));

vi.mock("../../infrastructure/ipc/tauri", () => ({
  addHeadphoneMeasurement: mocks.addHeadphoneMeasurement,
}));
vi.mock("./onlineDb", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./onlineDb")>();
  return {
    ...actual,
    clearCachedDatabase: mocks.clearCachedDatabase,
    downloadDatabase: mocks.downloadDatabase,
    fetchManifest: mocks.fetchManifest,
    isDatabaseDownloaded: mocks.isDatabaseDownloaded,
    loadDeviceCurvePoints: mocks.loadDeviceCurvePoints,
  };
});
vi.mock("../../shared/components/AccessibleDialog", () => ({
  default: ({
    ariaLabel,
    children,
  }: {
    ariaLabel: string;
    children: React.ReactNode;
  }) => (
    <div role="dialog" aria-label={ariaLabel}>
      {children}
    </div>
  ),
}));
vi.mock("../../shared/components/CustomScrollbar", () => ({
  default: () => null,
}));

import { useToastStore } from "../../shared/state/toastStore";
import OnlineDbModal from "./OnlineDbModal";

beforeEach(() => {
  vi.clearAllMocks();
  mocks.isDatabaseDownloaded.mockResolvedValue(false);
  useToastStore.setState({
    toasts: [],
    currentAnnouncement: null,
    pendingAnnouncements: [],
  });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("OnlineDbModal", () => {
  it("reports download failures with the shared formatted error toast", async () => {
    const consoleError = vi
      .spyOn(console, "error")
      .mockImplementation(() => {});
    mocks.downloadDatabase.mockRejectedValue({
      kind: "Io",
      message: "Network unavailable",
    });
    render(
      <OnlineDbModal isOpen onClose={vi.fn()} onMeasurementAdded={vi.fn()} />,
    );

    fireEvent.click(screen.getByRole("button", { name: /Download Database/i }));

    await waitFor(() =>
      expect(useToastStore.getState().toasts).toEqual([
        expect.objectContaining({
          type: "error",
          duration: 0,
          message: "Failed to download database IO error: Network unavailable",
        }),
      ]),
    );
    expect(consoleError).toHaveBeenCalled();
  });

  it("aborts an in-flight download when the modal closes", async () => {
    let capturedSignal: AbortSignal | null | undefined;
    mocks.downloadDatabase.mockImplementation(
      (
        _onProgress: (percent: number) => void,
        options?: { signal?: AbortSignal },
      ) => {
        capturedSignal = options?.signal;
        return new Promise((_resolve, reject) => {
          capturedSignal?.addEventListener("abort", () => {
            const error = new Error("aborted");
            error.name = "AbortError";
            reject(error);
          });
        });
      },
    );
    const { rerender } = render(
      <OnlineDbModal isOpen onClose={vi.fn()} onMeasurementAdded={vi.fn()} />,
    );

    fireEvent.click(screen.getByRole("button", { name: /Download Database/i }));
    await waitFor(() => expect(capturedSignal).toBeTruthy());
    expect(capturedSignal?.aborted).toBe(false);

    rerender(
      <OnlineDbModal
        isOpen={false}
        onClose={vi.fn()}
        onMeasurementAdded={vi.fn()}
      />,
    );

    expect(capturedSignal?.aborted).toBe(true);
    await act(async () => {
      await Promise.resolve();
    });
    expect(useToastStore.getState().toasts).toHaveLength(0);
  });
});
it("pass2 failed manifest load cannot report a usable database", async () => {
  vi.spyOn(console, "error").mockImplementation(() => {});
  mocks.downloadDatabase.mockResolvedValue(20);
  mocks.fetchManifest.mockRejectedValue(new Error("manifest read failed"));
  render(
    <OnlineDbModal isOpen onClose={vi.fn()} onMeasurementAdded={vi.fn()} />,
  );
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: /Download Database/i }));
  });
  expect(useToastStore.getState().toasts.map((t) => t.type)).toEqual(["error"]);
});

it("reports a usable database only after the manifest loads", async () => {
  mocks.downloadDatabase.mockResolvedValue(20);
  mocks.fetchManifest.mockResolvedValue([
    { id: "s::A", brand: "Brand", name: "A", price: null, source: "s" },
  ]);
  render(
    <OnlineDbModal isOpen onClose={vi.fn()} onMeasurementAdded={vi.fn()} />,
  );
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: /Download Database/i }));
  });
  expect(useToastStore.getState().toasts.map((t) => t.type)).toEqual([
    "success",
  ]);
  expect(
    screen.getByPlaceholderText("Search brand, model, or source..."),
  ).toBeTruthy();
});

it("retries the manifest on reopen without downloading again", async () => {
  vi.spyOn(console, "error").mockImplementation(() => {});
  mocks.downloadDatabase.mockResolvedValue(20);
  mocks.fetchManifest
    .mockRejectedValueOnce(new Error("manifest read failed"))
    .mockResolvedValue([
      { id: "s::A", brand: "Brand", name: "A", price: null, source: "s" },
    ]);
  const { rerender } = render(
    <OnlineDbModal isOpen onClose={vi.fn()} onMeasurementAdded={vi.fn()} />,
  );
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: /Download Database/i }));
  });
  expect(useToastStore.getState().toasts.map((t) => t.type)).toEqual(["error"]);
  expect(mocks.downloadDatabase).toHaveBeenCalledTimes(1);

  mocks.isDatabaseDownloaded.mockResolvedValue(true);
  rerender(
    <OnlineDbModal
      isOpen={false}
      onClose={vi.fn()}
      onMeasurementAdded={vi.fn()}
    />,
  );
  rerender(
    <OnlineDbModal isOpen onClose={vi.fn()} onMeasurementAdded={vi.fn()} />,
  );

  const searchInput = await screen.findByPlaceholderText(
    "Search brand, model, or source...",
  );
  await act(async () => {
    fireEvent.change(searchInput, { target: { value: "Brand" } });
  });
  expect(screen.getByText("Brand A")).toBeTruthy();
  expect(mocks.fetchManifest).toHaveBeenCalledTimes(2);
  expect(mocks.downloadDatabase).toHaveBeenCalledTimes(1);
});

async function openWithDevices(
  devices: { name: string; source: string }[],
  onMeasurementAdded = vi.fn(),
) {
  mocks.isDatabaseDownloaded.mockResolvedValue(true);
  mocks.fetchManifest.mockResolvedValue(
    devices.map(({ name, source }) => ({
      id: `${source}::Brand ${name}`,
      brand: "Brand",
      name,
      price: null,
      source,
    })),
  );
  render(
    <OnlineDbModal
      isOpen
      onClose={vi.fn()}
      onMeasurementAdded={onMeasurementAdded}
    />,
  );
  const input = await screen.findByPlaceholderText(
    "Search brand, model, or source...",
  );
  return (value: string) => fireEvent.change(input, { target: { value } });
}

it("searches by source, alone or with a model", async () => {
  const search = await openWithDevices([
    { name: "One", source: "crinacle" },
    { name: "One", source: "oratory" },
  ]);
  search("oratory");
  expect(screen.getAllByRole("button", { name: "Import" })).toHaveLength(1);
  search("brand crinacle");
  expect(screen.getByText("crinacle")).toBeTruthy();
  expect(screen.queryByText("oratory")).toBeNull();
});

it("says when more than 50 results match", async () => {
  const devices = Array.from({ length: 51 }, (_, i) => ({
    name: `Model ${i}`,
    source: i < 50 ? "first" : "second",
  }));
  const search = await openWithDevices(devices);
  search("model");
  expect(screen.getAllByRole("button", { name: "Import" })).toHaveLength(50);
  expect(screen.getByRole("status").textContent).toContain("50 of 51");
  search("first");
  expect(screen.queryByRole("status")).toBeNull();
});

it("hands the saved measurement back so it can be selected", async () => {
  const saved = { name: "Brand One _s_", points: [[1000, 0]] };
  mocks.loadDeviceCurvePoints.mockResolvedValue([[1000, 0]]);
  mocks.addHeadphoneMeasurement.mockResolvedValue(saved);
  const onAdded = vi.fn();
  const search = await openWithDevices([{ name: "One", source: "s" }], onAdded);
  search("one");
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "Import" }));
  });
  expect(onAdded).toHaveBeenCalledWith(saved);
});
