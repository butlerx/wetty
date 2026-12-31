/** The tree of sessions and tabs, worked out from what the server sent. */
import { paneName, sessionName, tabName, type Name } from '../wetty/workspace/names';
import {
  labelOr,
  type PaneSummary,
  type RexBlock,
  type RexWindow,
  type SessionSummary,
  type SessionView,
} from '../wetty/workspace/types';

export interface TreeTab extends Name {
  id: string;
  panes: number;
}

export interface TreeSession extends Name {
  id: string;
  activeTab?: string;
  tabs: TreeTab[];
}

export interface Tree {
  sessions: TreeSession[];
  selected?: string;
  /** Whether a session is being created. */
  creating: boolean;
}

/** What runs in each pane, by block ID. */
export type Summaries = ReadonlyMap<string, PaneSummary>;

export const blocksOf = (win: RexWindow): RexBlock[] => (win.layers ?? []).flatMap((layer) => layer.blocks ?? []);

const focusedOf = <T extends { block_id: string }>(blocks: T[], id: string | null | undefined): T | undefined =>
  blocks.find((block) => block.block_id === id) ?? (blocks.length > 0 ? blocks[0] : undefined);

export const nameOfPane = (block: RexBlock, summaries: Summaries): Name =>
  paneName(summaries.get(block.block_id), block.label);

export function nameOfTab(win: RexWindow, index: number, summaries: Summaries): Name {
  const block = focusedOf(blocksOf(win), win.focused_block_id);
  return tabName(win.label, block && nameOfPane(block, summaries), index);
}

/** A session as the tree shows it; `view` is the open session's, which is newer than the list. */
export function treeSession(session: SessionSummary, view: SessionView | undefined, summaries: Summaries): TreeSession {
  const id = session.session_id;
  const listedTabs = session.tabs ?? [];
  const folders = listedTabs.map((tab) => focusedOf(tab.panes ?? [], tab.focused_block_id)?.folder);
  if (view?.session_id === id) {
    const unnamed = session.unnamed === true && view.label === session.label;
    return {
      id,
      ...sessionName(labelOr(view.label, session.label ?? ''), unnamed, folders),
      activeTab: view.active_window_id,
      tabs: (view.windows ?? []).map((win, index) => ({
        id: win.window_id,
        panes: blocksOf(win).length,
        ...nameOfTab(win, index, summaries),
      })),
    };
  }
  return {
    id,
    ...sessionName(session.label, session.unnamed === true, folders),
    activeTab: listedTabs.find((tab) => tab.active)?.window_id,
    tabs: listedTabs.map((tab, index) => {
      const pane = focusedOf(tab.panes ?? [], tab.focused_block_id);
      return {
        id: tab.window_id,
        panes: tab.panes?.length ?? 1,
        ...tabName(tab.label, pane && paneName(pane, pane.label), index),
      };
    }),
  };
}
