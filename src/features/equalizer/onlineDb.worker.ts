import { parseDatabaseTexts } from "./onlineDbParser";
import { writeDatabasePayload } from "./onlineDbStorage";
import type {
  OnlineDbParseRequest,
  OnlineDbWorkerError,
  OnlineDbWorkerResponse,
} from "./onlineDbWorkerProtocol";

interface WorkerScope {
  onmessage: ((event: MessageEvent<OnlineDbParseRequest>) => void) | null;
  postMessage: (message: OnlineDbWorkerResponse) => void;
}

const scope = self as unknown as WorkerScope;

function serializeError(error: unknown): OnlineDbWorkerError {
  if (error instanceof Error) {
    return {
      name: error.name || "Error",
      message: error.message || String(error),
    };
  }
  return {
    name: "Error",
    message: typeof error === "string" ? error : String(error),
  };
}

async function handleRequest(request: OnlineDbParseRequest): Promise<void> {
  try {
    const payload = parseDatabaseTexts(
      request.curvesText,
      request.manifestText,
    );
    const count = await writeDatabasePayload(payload);
    scope.postMessage({ id: request.id, ok: true, count });
  } catch (error) {
    scope.postMessage({
      id: request.id,
      ok: false,
      error: serializeError(error),
    });
  }
}

scope.onmessage = (event) => {
  void handleRequest(event.data);
};
