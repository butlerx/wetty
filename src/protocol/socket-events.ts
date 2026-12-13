/** Terminal dimensions sent by the browser when xterm is resized. */
export interface TerminalDimensions {
  cols: number;
  rows: number;
}

/** Application events emitted by the browser and consumed by the server. */
export interface ClientToServerEvents {
  input(input: string, binary?: boolean): void;
  resize(dimensions: TerminalDimensions): void;
  commit(size: number): void;
}

/** Application events emitted by the server and consumed by the browser. */
export interface ServerToClientEvents {
  data(data: string): void;
  login(): void;
  logout(): void;
  error(error: string | null): void;
}
