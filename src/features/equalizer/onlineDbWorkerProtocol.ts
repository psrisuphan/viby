export interface OnlineDbParseRequest {
  id: number;
  curvesText: string;
  manifestText: string;
}

export interface OnlineDbWorkerError {
  name: string;
  message: string;
}

export type OnlineDbWorkerResponse =
  | { id: number; ok: true; count: number }
  | { id: number; ok: false; error: OnlineDbWorkerError };
