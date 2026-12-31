/** The Rex server's view of a session, and what the browser may ask of it. */

export type Direction = 'horizontal' | 'vertical';

export interface RexBlock {
  block_id: string;
  label?: string;
  creator_name?: string;
  flavor?: string;
}

export interface RexLayout {
  rect?: [number, number, number, number];
  block_id?: string;
  split?: {
    split_id?: string;
    direction: Direction;
    ratio: number;
    before?: RexLayout;
    after?: RexLayout;
  };
}

export interface RexLayer {
  layer_id?: string;
  kind: string;
  state?: string;
  layout?: RexLayout | null;
  blocks?: RexBlock[] | null;
}

export interface RexWindow {
  window_id: string;
  label?: string;
  focused_block_id?: string;
  zoomed_block_id?: string;
  tiled_zoomed_block_id?: string;
  layers?: RexLayer[] | null;
}

export interface SessionView {
  session_id: string;
  label?: string;
  revision: number;
  active_window_id?: string;
  windows?: RexWindow[] | null;
}

/** What a pane is called when nobody has named it. */
export interface PaneSummary {
  block_id: string;
  label?: string | null;
  /** The title its program gave it. */
  title?: string | null;
  program?: string | null;
  /** Where the program runs, with the home folder as `~`. */
  folder?: string | null;
}

/** A tab as the session list has it. */
export interface TabSummary {
  window_id: string;
  label?: string | null;
  active?: boolean;
  focused_block_id?: string | null;
  panes?: PaneSummary[];
}

export interface SessionSummary {
  session_id: string;
  label?: string;
  /** Whether its label is one Rex chose, not one somebody gave it. */
  unnamed?: boolean;
  /** Missing when the server couldn't read the session. */
  tabs?: TabSummary[] | null;
}

export interface SessionList {
  sessions: SessionSummary[];
  active_session_id?: string | null;
}

export type Action =
  | { type: 'new_window'; label?: string }
  | { type: 'set_label'; label: string }
  | { type: 'set_window_label'; window_id: string; label: string }
  | { type: 'close_window' | 'focus_window'; window_id: string }
  | { type: 'new_split'; block_id: string; direction: Direction }
  | { type: 'close_block' | 'focus_block'; block_id: string }
  | { type: 'zoom_block'; block_id: string; zoom: boolean }
  | { type: 'move_window'; window_id: string; before_window_id?: string }
  | {
      type: 'resize_pane';
      before_block_id: string;
      after_block_id: string;
      direction: Direction;
      ratio: number;
    };

/** `label`, unless it is missing or blank. */
export const labelOr = (label: string | null | undefined, fallback: string): string =>
  label?.trim() ? label : fallback;

/** The name Rex gives a tab that nobody has named, such as `Window 23e07ca1`. */
export const isGeneratedLabel = (label: string): boolean => /^Window [0-9a-f]{8}$/.test(label);
