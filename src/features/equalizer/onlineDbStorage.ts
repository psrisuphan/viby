import {
  isFiniteNumberArray,
  isValidFrequencyAxis,
  type OnlineDatabasePayload,
} from "./onlineDbParser";

const DB_NAME = "glacier-eq-online";
const DB_VERSION = 1;
export const ONLINE_DB_STORE_NAME = "curves";

export function openDb(): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const request = indexedDB.open(DB_NAME, DB_VERSION);
    request.onerror = () => reject(request.error);
    request.onsuccess = () => resolve(request.result);
    request.onupgradeneeded = () => {
      const db = request.result;
      if (!db.objectStoreNames.contains(ONLINE_DB_STORE_NAME)) {
        db.createObjectStore(ONLINE_DB_STORE_NAME);
      }
    };
  });
}

export function idbRequest<T>(request: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
}

function createAbortError(): Error {
  const error = new Error("Operation aborted");
  error.name = "AbortError";
  return error;
}

export async function writeDatabasePayload(
  payload: OnlineDatabasePayload,
  signal?: AbortSignal,
): Promise<number> {
  if (signal?.aborted) throw createAbortError();
  if (
    !isFiniteNumberArray(payload.frequencies) ||
    !isValidFrequencyAxis(payload.frequencies) ||
    payload.curves.length === 0 ||
    payload.curves.some(
      ([, values]) =>
        !isFiniteNumberArray(values) ||
        values.length !== payload.frequencies.length,
    )
  ) {
    throw new Error("Invalid database format: no usable curves found");
  }
  const db = await openDb();
  if (signal?.aborted) throw createAbortError();

  return new Promise((resolve, reject) => {
    const transaction = db.transaction(ONLINE_DB_STORE_NAME, "readwrite");
    const store = transaction.objectStore(ONLINE_DB_STORE_NAME);
    let settled = false;

    const cleanup = () => {
      signal?.removeEventListener("abort", onAbort);
    };
    const resolveOnce = (count: number) => {
      if (settled) return;
      settled = true;
      cleanup();
      resolve(count);
    };
    const rejectOnce = (error: unknown) => {
      if (settled) return;
      settled = true;
      cleanup();
      reject(error);
    };
    const abortTransaction = () => {
      try {
        transaction.abort();
      } catch {
        rejectOnce(createAbortError());
      }
    };
    const onAbort = () => abortTransaction();

    transaction.oncomplete = () => resolveOnce(payload.curves.length);
    transaction.onerror = () =>
      rejectOnce(transaction.error ?? new Error("Failed to write database"));
    transaction.onabort = () =>
      rejectOnce(
        signal?.aborted
          ? createAbortError()
          : (transaction.error ?? new Error("Database write aborted")),
      );
    signal?.addEventListener("abort", onAbort, { once: true });

    if (signal?.aborted) {
      abortTransaction();
      return;
    }

    try {
      store.put(payload.frequencies, "meta:frequencies");
      store.put(payload.manifest, "meta:manifest");
      for (const [key, values] of payload.curves) {
        store.put(values, key);
      }
    } catch (error) {
      rejectOnce(error);
      abortTransaction();
    }
  });
}
