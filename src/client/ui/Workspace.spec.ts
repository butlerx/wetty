/* eslint-disable @typescript-eslint/no-non-null-assertion -- required nodes in the fixed server-view fixture */
import { signal, type Signal } from '@preact/signals';
import { expect } from 'chai';
import { JSDOM } from 'jsdom';
import 'mocha';
import * as sinon from 'sinon';

import { panel } from '../state/page';
import { VisitAuth } from '../wetty/auth';
import { createPaneRegistry, type PaneFactory, type WorkspacePane } from '../wetty/workspace/registry';
import { mountWorkspace } from './Workspace';
import type { RexLayout, SessionSummary, SessionView } from '../wetty/workspace/types';

const flush = async (): Promise<void> =>
  new Promise((resolve) => {
    setImmediate(resolve);
  });
const reply = (data: unknown): Response => new Response(JSON.stringify(data));

function body(init?: RequestInit): string {
  return typeof init?.body === 'string' ? init.body : '';
}

function fixture(): SessionView {
  return {
    session_id: 's /1',
    label: 'Work',
    revision: 1,
    active_window_id: 'w1',
    windows: ['w1', 'w2'].map((windowId, index) => ({
      window_id: windowId,
      label: `Window ${String(index + 1)}`,
      focused_block_id: `b${String(index + 1)}`,
      layers: [
        {
          kind: 'tiled',
          layout: { block_id: `b${String(index + 1)}` },
          blocks: [{ block_id: `b${String(index + 1)}`, creator_name: 'com.superlogical.terminal' }],
        },
      ],
    })),
  };
}

describe('Rex workspace', () => {
  let dom: JSDOM;
  let root: HTMLElement;
  let sidebar: HTMLElement;
  let auth: VisitAuth;
  let workspace: ReturnType<typeof mountWorkspace> | undefined;
  let current: SessionView;
  let requests: { path: string; init?: RequestInit }[];
  let creations: Map<string, number>;
  let disposals: Map<string, number>;
  let activations: Map<string, boolean>;
  let fits: Map<string, number>;
  let reconnects: Map<string, number>;
  let retries: Map<string, number>;
  let focuses: string[];
  let problems: Map<string, Signal<string | undefined>>;
  let workspaceError: Response | undefined;
  let sessions: SessionSummary[] | undefined;
  let listError: boolean;
  let listDelay: Promise<void>;
  let clock: sinon.SinonFakeTimers;

  beforeEach(async () => {
    dom = new JSDOM('<aside id="sidebar"></aside><main id="app"></main>', {
      url: 'https://wetty.test/wetty',
    });
    global.window = dom.window as unknown as Window & typeof globalThis;
    global.document = dom.window.document;
    root = document.getElementById('app')!;
    sidebar = document.getElementById('sidebar')!;
    current = fixture();
    requests = [];
    creations = new Map();
    disposals = new Map();
    activations = new Map();
    fits = new Map();
    reconnects = new Map();
    retries = new Map();
    focuses = [];
    problems = new Map();
    workspaceError = undefined;
    sessions = undefined;
    listError = false;
    listDelay = Promise.resolve();
    const fetcher: typeof fetch = (input, init) => {
      if (typeof input !== 'string') throw new Error('Expected relative URL');
      requests.push({ path: input, init });
      if (input.endsWith('/auth/login')) {
        return Promise.resolve(reply({ token: 'visit', username: 'alice', expires_in: 3600 }));
      }
      if (input === '/wetty/workspace' && init?.method !== 'POST') {
        if (listError) return Promise.resolve(new Response('', { status: 503 }));
        const list = reply({ sessions: sessions ?? [{ session_id: current.session_id, label: current.label }] });
        return listDelay.then(() => list);
      }
      if (init?.method === 'DELETE') {
        sessions = [];
        return Promise.resolve(new Response(null, { status: 204 }));
      }
      if (init?.method === 'POST') {
        if (workspaceError !== undefined) return Promise.resolve(workspaceError.clone());
        sessions = undefined;
        if (input === '/wetty/workspace' || input === '/wetty/workspace/undo') return Promise.resolve(reply(current));
        const action = JSON.parse(body(init)) as {
          type: string;
          window_id?: string;
          block_id?: string;
          label?: string;
        };
        current = structuredClone(current);
        current.revision += 1;
        if (action.type === 'focus_window') current.active_window_id = action.window_id;
        if (action.type === 'set_label') current.label = action.label;
      }
      return Promise.resolve(reply(current));
    };
    auth = new VisitAuth('/wetty', fetcher, () => {
      workspace?.dispose();
    });
    clock = sinon.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    await auth.login();
    const create: PaneFactory = (container, sessionId, blockId) => {
      expect(sessionId).to.equal('s /1');
      creations.set(blockId, (creations.get(blockId) ?? 0) + 1);
      const output = document.createElement('pre');
      output.textContent = `output for ${blockId}`;
      container.append(output);
      const problem = signal<string | undefined>(undefined);
      problems.set(blockId, problem);
      return {
        problem,
        background: signal('#123456'),
        focus(): void {
          focuses.push(blockId);
        },
        activate(active): void {
          activations.set(blockId, active);
        },
        fit(): void {
          fits.set(blockId, (fits.get(blockId) ?? 0) + 1);
        },
        reconnect(): void {
          reconnects.set(blockId, (reconnects.get(blockId) ?? 0) + 1);
        },
        retry(): void {
          retries.set(blockId, (retries.get(blockId) ?? 0) + 1);
        },
        dispose(): void {
          disposals.set(blockId, (disposals.get(blockId) ?? 0) + 1);
        },
      };
    };
    workspace = mountWorkspace(root, auth, create, { sidebar });
    await flush();
  });

  afterEach(() => {
    workspace?.dispose();
    workspace = undefined;
    auth.clear();
    clock.restore();
    sinon.restore();
    dom.window.close();
    Reflect.deleteProperty(globalThis, 'window');
    Reflect.deleteProperty(globalThis, 'document');
  });

  const control = (label: string, within: ParentNode = document): HTMLButtonElement =>
    within.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`)!;
  const tabs = (): HTMLButtonElement[] =>
    Array.from(sidebar.querySelectorAll<HTMLButtonElement>('.tree-tab .tree-label'));
  const pane = (id: string): HTMLElement => root.querySelector<HTMLElement>(`[data-block-id="${id}"]`)!;
  const hidden = (): boolean[] =>
    Array.from(root.querySelectorAll<HTMLElement>('.workspace-pane'), (node) => node.hidden !== false);
  const posts = (): unknown[] =>
    requests
      .filter(({ path, init }) => init?.method === 'POST' && path.startsWith('/wetty/workspace/'))
      .map(({ init }) => (body(init) === '' ? 'undo' : (JSON.parse(body(init)) as unknown)));

  /** What a poll brings. */
  async function refresh(): Promise<void> {
    clock.tick(2000);
    await flush();
  }

  it('authorizes every view request, encodes session ids and renders accessible hidden tabs', () => {
    expect(requests.some(({ path }) => path === '/wetty/workspace/s%20%2F1')).to.equal(true);
    for (const request of requests.filter(({ path }) => path.includes('/workspace'))) {
      expect(new Headers(request.init?.headers).get('Authorization')).to.equal('Bearer visit');
      expect(request.init?.cache).to.equal('no-store');
      expect(request.path).not.to.contain('visit');
    }
    expect(tabs().map((tab) => tab.querySelector('.tree-name')?.textContent)).to.deep.equal(['Window 1', 'Window 2']);
    expect(tabs().map((tab) => tab.getAttribute('aria-current'))).to.deep.equal(['page', null]);
    expect(hidden()).to.deep.equal([false, true]);
    for (const button of document.querySelectorAll('.icon-button')) {
      expect(button.getAttribute('aria-label'))
        .to.be.a('string')
        .and.equal((button as HTMLElement).dataset.tip);
    }
    expect(activations.get('b1')).to.equal(true);
    expect(activations.get('b2')).to.equal(false);
    expect(fits.get('b2')).to.equal(undefined);
  });

  it('shows actionable workspace problem details as text without changing the current panes', async () => {
    const first = root.querySelector('[data-block-id="b1"]');
    const detail = 'A native client controls this pane. Release it and refresh. <script>not markup</script>';
    workspaceError = new Response(JSON.stringify({ status: 409, code: 'workspace-conflict', detail }), {
      status: 409,
      headers: { 'Content-Type': 'application/json' },
    });
    control('New tab').click();
    await flush();
    expect(root.querySelector('[role="status"]')?.textContent).to.equal(detail);
    expect(root.querySelector('script')).to.equal(null);
    expect(root.querySelector('[data-block-id="b1"]')).to.equal(first);
    expect(creations.get('b1')).to.equal(1);
  });

  it('reattaches panes once the server answers again, even at the same revision', async () => {
    const first = root.querySelector('[data-block-id="b1"]');
    listError = true;
    await refresh();
    expect(root.querySelector('[role="status"]')?.textContent).to.contain('Cannot load');
    expect(reconnects.get('b1')).to.equal(undefined);
    listError = false;
    await refresh();
    expect(root.querySelector('[role="status"]')?.textContent).to.equal('');
    expect(reconnects.get('b1')).to.equal(1);
    expect(creations.get('b1')).to.equal(1);
    expect(root.querySelector('[data-block-id="b1"]')).to.equal(first);
  });

  it('offers panes a retry after each poll that succeeds, and not after one that fails', async () => {
    const before = retries.get('b1') ?? 0;
    await refresh();
    expect(retries.get('b1')).to.equal(before + 1);
    listError = true;
    await refresh();
    expect(retries.get('b1')).to.equal(before + 1);
    expect(reconnects.get('b1')).to.equal(undefined);
  });

  it('keeps terminals and their DOM on unchanged polls and authoritative layout updates, fitting only the visible tab', async () => {
    const first = root.querySelector('[data-block-id="b1"]');
    const output = first?.querySelector('pre');
    clock.tick(2000);
    await flush();
    expect(creations.get('b1')).to.equal(1);
    expect(root.querySelector('[data-block-id="b1"]')).to.equal(first);
    current.revision += 1;
    current.windows![0].layers![0].layout = {
      split: {
        split_id: 'sp1',
        direction: 'horizontal',
        ratio: 0.6,
        before: { block_id: 'b1' },
        after: { block_id: 'b3' },
      },
    };
    current.windows![0].layers![0].blocks!.push({ block_id: 'b3', creator_name: 'com.superlogical.terminal' });
    await refresh();
    expect(root.querySelector('[data-block-id="b1"]')).to.equal(first);
    expect(first?.querySelector('pre')).to.equal(output);
    expect(creations.get('b1')).to.equal(1);
    expect(creations.get('b3')).to.equal(1);
    expect(pane('b1').style.width).to.equal('calc(60% - 4.8px)');
    // Closing its sibling gives the pane the whole tab again.
    current.revision += 1;
    current.windows![0].layers![0].layout = { block_id: 'b1' };
    current.windows![0].layers![0].blocks!.pop();
    await refresh();
    expect(root.querySelector('[data-block-id="b1"]')).to.equal(first);
    expect(pane('b1').style.width).to.equal('100%');
    tabs()[1].click();
    await flush();
    expect(activations.get('b1')).to.equal(false);
    expect(activations.get('b2')).to.equal(true);
    expect(creations.get('b2')).to.equal(1);
    expect(hidden()).to.deep.equal([true, false]);
    expect(fits.get('b2')).to.be.greaterThan(0);
  });

  it('sends snake_case focus/resize actions without ownership fields and moves through the tree with the arrow keys', async () => {
    tabs()[0].focus();
    tabs()[0].dispatchEvent(new dom.window.KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }));
    expect(document.activeElement).to.equal(tabs()[1]);
    tabs()[1].click();
    await flush();
    const focus = requests.filter(({ init }) => init?.method === 'POST').slice(-1)[0];
    expect(JSON.parse(body(focus.init))).to.deep.equal({ type: 'focus_window', window_id: 'w2' });
    current.revision += 1;
    current.windows![1].layers![0].layout = {
      split: { direction: 'vertical', ratio: 0.5, before: { block_id: 'b2' }, after: { block_id: 'b4' } },
    };
    current.windows![1].layers![0].blocks!.push({ block_id: 'b4', creator_name: 'com.superlogical.terminal' });
    await refresh();
    const divider = root.querySelector<HTMLElement>('[role="separator"]')!;
    for (let step = 0; step < 3; step += 1) {
      divider.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }));
    }
    await flush();
    expect(divider.getAttribute('aria-valuenow')).to.equal('65');
    clock.tick(250);
    await flush();
    const resize = requests.filter(({ init }) => init?.method === 'POST').slice(-1)[0];
    expect(JSON.parse(body(resize.init))).to.deep.equal({
      type: 'resize_pane',
      before_block_id: 'b2',
      after_block_id: 'b4',
      direction: 'vertical',
      ratio: 0.65,
    });
  });

  it('splits or closes an unfocused pane on the first click', async () => {
    current.revision += 1;
    current.windows![0].focused_block_id = 'elsewhere';
    await refresh();
    const split = root.querySelector<HTMLButtonElement>('[data-block-id="b1"] button')!;
    split.dispatchEvent(new dom.window.Event('pointerdown', { bubbles: true }));
    split.focus();
    split.click();
    await flush();
    expect(posts()).to.deep.equal([{ type: 'new_split', block_id: 'b1', direction: 'horizontal' }]);
  });

  it('keeps keyboard focus on the border of a split through resizes and layout changes', async () => {
    const inner = {
      split: {
        split_id: 'sp1',
        direction: 'horizontal' as const,
        ratio: 0.5,
        before: { block_id: 'b1' },
        after: { block_id: 'b3' },
      },
    };
    const layer = current.windows![0].layers![0];
    current.revision += 1;
    layer.layout = inner;
    layer.blocks!.push(
      { block_id: 'b3', creator_name: 'com.superlogical.terminal' },
      { block_id: 'b4', creator_name: 'com.superlogical.terminal' },
    );
    await refresh();
    const divider = root.querySelector<HTMLElement>('[role="separator"]')!;
    divider.focus();
    divider.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
    clock.tick(250);
    await flush();
    expect(document.activeElement).to.equal(divider);

    // Another client splits the window around it.
    current = structuredClone(current);
    current.revision += 1;
    current.windows![0].layers![0].layout = {
      split: { split_id: 'sp2', direction: 'vertical', ratio: 0.5, before: { block_id: 'b4' }, after: inner },
    };
    clock.tick(2000);
    await flush();
    expect(root.querySelectorAll('[role="separator"]')).to.have.length(2);
    expect(document.activeElement).to.equal(divider);
  });

  it('resizes two splits one straight after the other', async () => {
    const layer = current.windows![0].layers![0];
    current.revision += 1;
    layer.blocks = ['b1', 'b3', 'b4'].map((id) => ({ block_id: id, creator_name: 'com.superlogical.terminal' }));
    layer.layout = {
      split: {
        split_id: 'outer',
        direction: 'horizontal',
        ratio: 0.5,
        before: { block_id: 'b1' },
        after: {
          split: {
            split_id: 'inner',
            direction: 'vertical',
            ratio: 0.5,
            before: { block_id: 'b3' },
            after: { block_id: 'b4' },
          },
        },
      },
    };
    await refresh();
    const [outer, inner] = Array.from(root.querySelectorAll<HTMLElement>('[role="separator"]'));
    const values = (): (string | null)[] => [outer, inner].map((divider) => divider.getAttribute('aria-valuenow'));
    outer.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
    clock.tick(100);
    await flush();
    inner.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }));
    await flush();
    expect(values()).to.deep.equal(['55', '55']);
    // The answer to the first comes while the second is still in hand.
    clock.tick(150);
    await flush();
    expect(values()[1]).to.equal('55');
    clock.tick(100);
    await flush();
    expect(posts()).to.deep.equal([
      { type: 'resize_pane', before_block_id: 'b1', after_block_id: 'b3', direction: 'horizontal', ratio: 0.55 },
      { type: 'resize_pane', before_block_id: 'b3', after_block_id: 'b4', direction: 'vertical', ratio: 0.55 },
    ]);
  });

  it('keeps keyboard focus on the border of a split when the tabs change places', async () => {
    current.revision += 1;
    for (const [index, win] of current.windows!.entries()) {
      const [own, extra] = [`b${String(index + 1)}`, `x${String(index + 1)}`];
      win.layers![0].layout = {
        split: {
          split_id: `sp${String(index)}`,
          direction: 'horizontal',
          ratio: 0.5,
          before: { block_id: own },
          after: { block_id: extra },
        },
      };
      win.layers![0].blocks!.push({ block_id: extra, creator_name: 'com.superlogical.terminal' });
    }
    await refresh();
    // Whichever of the two Preact would move, each has the focus for both orders.
    const dividers = Array.from(root.querySelectorAll<HTMLElement>('[role="separator"]'));
    expect(dividers).to.have.length(2);
    for (const divider of dividers.flatMap((each) => [each, each])) {
      divider.hidden = false;
      divider.focus();
      current = structuredClone(current);
      current.revision += 1;
      current.windows!.reverse();
      // eslint-disable-next-line no-await-in-loop -- one after the other
      await refresh();
      expect(document.activeElement).to.equal(divider);
    }
  });

  it('disposes only removed panes, renders unsupported blocks/floating layers safely, and never closes remote panes on teardown', async () => {
    current.revision += 1;
    current.windows![0].layers = [
      {
        kind: 'tiled',
        layout: { block_id: 'other' },
        blocks: [{ block_id: 'other', creator_name: '<img src=x onerror=alert(1)>' }],
      },
      {
        kind: 'floating',
        layout: { block_id: 'float' },
        blocks: [{ block_id: 'float', creator_name: 'com.superlogical.terminal' }],
      },
    ];
    await refresh();
    expect(disposals.get('b1')).to.equal(1);
    expect(disposals.get('b2')).to.equal(undefined);
    expect(creations.has('other') || creations.has('float')).to.equal(false);
    expect(root.querySelector('img')).to.equal(null);
    expect(root.textContent).to.contain("can't show floating panes");
    workspace!.dispose();
    workspace!.dispose();
    expect(disposals.get('b1')).to.equal(1);
    expect(disposals.get('b2')).to.equal(1);
    expect(requests.some(({ init }) => init?.method === 'DELETE' || body(init).includes('close_block'))).to.equal(
      false,
    );
    expect(root.children).to.have.length(0);
    expect(sidebar.children).to.have.length(0);
  });

  it('resizes a split as its border is dragged, and tells the server once, on release', async () => {
    current.revision += 1;
    current.windows![0].layers![0].layout = {
      split: { direction: 'horizontal', ratio: 0.5, before: { block_id: 'b1' }, after: { block_id: 'b3' } },
    };
    current.windows![0].layers![0].blocks!.push({ block_id: 'b3', creator_name: 'com.superlogical.terminal' });
    await refresh();
    const divider = root.querySelector<HTMLElement>('[role="separator"]')!;
    const box = (width: number): DOMRect => ({ width, height: 100 }) as DOMRect;
    divider.setPointerCapture = () => undefined;
    divider.getBoundingClientRect = () => box(8);
    divider.parentElement!.getBoundingClientRect = () => box(1008);
    const pointer = (type: string, clientX: number): void => {
      divider.dispatchEvent(new dom.window.MouseEvent(type, { clientX, button: 0, bubbles: true }));
    };
    pointer('pointerdown', 500);
    pointer('pointermove', 600);
    pointer('pointermove', 700);
    await flush();
    expect(divider.getAttribute('aria-valuenow')).to.equal('70');
    expect(pane('b1').style.width).to.equal('calc(70% - 5.6px)');
    // A poll meanwhile doesn't take the border out of the visitor's hand.
    current = structuredClone(current);
    current.revision += 1;
    await refresh();
    expect(divider.getAttribute('aria-valuenow')).to.equal('70');
    expect(posts()).to.deep.equal([]);
    pointer('pointerup', 700);
    await flush();
    expect(posts()).to.deep.equal([
      { type: 'resize_pane', before_block_id: 'b1', after_block_id: 'b3', direction: 'horizontal', ratio: 0.7 },
    ]);
  });

  it('takes a border over from the arrow keys, and ignores them while it is dragged', async () => {
    const layer = current.windows![0].layers![0];
    current.revision += 1;
    layer.blocks!.push({ block_id: 'b3', creator_name: 'com.superlogical.terminal' });
    layer.layout = {
      split: {
        split_id: 'sp1',
        direction: 'horizontal',
        ratio: 0.5,
        before: { block_id: 'b1' },
        after: { block_id: 'b3' },
      },
    };
    await refresh();
    const divider = root.querySelector<HTMLElement>('[role="separator"]')!;
    divider.setPointerCapture = () => undefined;
    divider.parentElement!.getBoundingClientRect = () => ({ width: 1008, height: 100 }) as DOMRect;
    const press = (): void => {
      divider.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
    };
    const pointer = async (type: string, clientX: number): Promise<void> => {
      divider.dispatchEvent(new dom.window.MouseEvent(type, { clientX, button: 0, bubbles: true }));
      await flush();
    };
    press();
    await flush();
    await pointer('pointerdown', 500);
    press();
    clock.tick(300);
    await pointer('pointermove', 600);
    expect(posts()).to.deep.equal([]);
    await pointer('pointerup', 600);
    expect(posts()).to.deep.equal([
      { type: 'resize_pane', before_block_id: 'b1', after_block_id: 'b3', direction: 'horizontal', ratio: 0.65 },
    ]);
    expect(divider.className).to.equal('workspace-divider');
  });

  it('never moves a terminal in the document, whatever becomes of the layout', async () => {
    const terminal = 'com.superlogical.terminal';
    const moved: Node[] = [];
    const layer = current.windows![0].layers![0];
    current.revision += 1;
    layer.blocks = ['b1', 'b3', 'b4'].map((id) => ({ block_id: id, creator_name: terminal }));
    const three = (a: string, b: string, c: string): RexLayout => ({
      split: {
        split_id: `s-${a}`,
        direction: 'horizontal',
        ratio: 0.5,
        before: { block_id: a },
        after: { split: { direction: 'vertical', ratio: 0.5, before: { block_id: b }, after: { block_id: c } } },
      },
    });
    layer.layout = three('b1', 'b3', 'b4');
    await refresh();
    const nodes = ['b1', 'b2', 'b3', 'b4'].map(pane);
    const observer = new dom.window.MutationObserver((records) => {
      for (const record of records) moved.push(...Array.from(record.removedNodes));
    });
    observer.observe(root, { childList: true, subtree: true });
    const next = async (change: () => void): Promise<void> => {
      current = structuredClone(current);
      current.revision += 1;
      change();
      await refresh();
    };
    await next(() => {
      current.windows![0].layers![0].layout = three('b4', 'b1', 'b3');
    });
    await next(() => {
      current.windows!.reverse();
    });
    await next(() => {
      // Another client takes a pane to the other tab.
      const [second, first] = current.windows!;
      first.layers![0].layout = { block_id: 'b1' };
      second.layers![0].blocks!.push({ block_id: 'b3', creator_name: terminal });
      second.layers![0].layout = three('b2', 'b3', 'b4');
      second.layers![0].blocks!.push({ block_id: 'b4', creator_name: terminal });
    });
    observer.disconnect();
    expect(['b1', 'b2', 'b3', 'b4'].map(pane)).to.deep.equal(nodes);
    expect(moved.filter((node) => nodes.some((kept) => kept === node || kept.contains(node)))).to.deep.equal([]);
    expect(disposals.size).to.equal(0);
    expect(hidden()).to.deep.equal([false, true, true, true]);
  });

  it('gives the keyboard to the pane of a tab once that is on show', async () => {
    tabs()[1].click();
    await flush();
    expect(focuses).to.deep.equal(['b2']);
    expect(activations.get('b2')).to.equal(true);
  });

  it('puts a dragged split back when the server refuses it', async () => {
    current.revision += 1;
    current.windows![0].layers![0].layout = {
      split: { direction: 'horizontal', ratio: 0.5, before: { block_id: 'b1' }, after: { block_id: 'b3' } },
    };
    current.windows![0].layers![0].blocks!.push({ block_id: 'b3', creator_name: 'com.superlogical.terminal' });
    await refresh();
    const divider = root.querySelector<HTMLElement>('[role="separator"]')!;
    workspaceError = new Response('', { status: 503 });
    divider.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
    await flush();
    expect(divider.getAttribute('aria-valuenow')).to.equal('55');
    clock.tick(250);
    await flush();
    expect(divider.getAttribute('aria-valuenow')).to.equal('50');
  });

  it('goes on after a split is closed while it is held', async () => {
    current.revision += 1;
    const layer = current.windows![0].layers![0];
    layer.layout = {
      split: { direction: 'horizontal', ratio: 0.5, before: { block_id: 'b1' }, after: { block_id: 'b3' } },
    };
    layer.blocks!.push({ block_id: 'b3', creator_name: 'com.superlogical.terminal' });
    await refresh();
    const divider = root.querySelector<HTMLElement>('[role="separator"]')!;
    control('Close pane', pane('b3')).click();
    current.windows![0].layers![0] = {
      kind: 'tiled',
      layout: { block_id: 'b1' },
      blocks: [{ block_id: 'b1', creator_name: 'com.superlogical.terminal' }],
    };
    divider.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
    await flush();
    expect(root.querySelector('[role="separator"]')).to.equal(null);
    current = structuredClone(current);
    current.revision += 1;
    current.windows![0].label = 'After';
    await refresh();
    expect(tabs()[0].querySelector('.tree-name')?.textContent).to.equal('After');
  });

  it('zooms a pane over the rest, which keep their places', async () => {
    current.revision += 1;
    const [win] = current.windows!;
    win.layers![0].layout = {
      split: { direction: 'horizontal', ratio: 0.5, before: { block_id: 'b1' }, after: { block_id: 'b3' } },
    };
    win.layers![0].blocks!.push({ block_id: 'b3', creator_name: 'com.superlogical.terminal' });
    win.zoomed_block_id = 'b3';
    await refresh();
    expect(pane('b3').style.width).to.equal('100%');
    expect(pane('b1').style.width).to.equal('calc(50% - 4px)');
    expect(pane('b1').classList.contains('behind')).to.equal(true);
    control('Restore pane').click();
    await flush();
    expect(posts()).to.deep.equal([{ type: 'zoom_block', block_id: 'b3', zoom: false }]);
  });

  it('offers to connect a pane again where it was lost', async () => {
    problems.get('b1')!.value = 'Gone';
    await flush();
    expect(pane('b1').querySelector('.notice')).to.equal(null);
    clock.tick(500);
    await flush();
    expect(pane('b1').querySelector('.notice-message')?.textContent).to.equal('Gone');
    pane('b1').querySelector<HTMLElement>('.notice-action')!.click();
    expect(reconnects.get('b1')).to.equal(1);
    expect(pane('b1').style.getPropertyValue('--pane')).to.equal('#123456');
  });

  it('does not call a pane lost when its session is over, which brings a new one', async () => {
    const cards: Node[] = [];
    const observer = new dom.window.MutationObserver(() => {
      cards.push(...Array.from(root.querySelectorAll('.workspace-pane .notice')));
    });
    observer.observe(root, { childList: true, subtree: true });
    // The shell of the last session ends: its connection goes first.
    problems.get('b1')!.value = 'Session ended';
    sessions = [];
    await flush();
    current = { ...fixture(), revision: 9 };
    clock.tick(500);
    await flush();
    await flush();
    observer.disconnect();
    expect(requests.some(({ path, init }) => path === '/wetty/workspace' && init?.method === 'POST')).to.equal(true);
    expect(disposals.get('b1')).to.equal(1);
    expect(creations.get('b1')).to.equal(2);
    expect(cards).to.deep.equal([]);
  });

  it('waits for news from after a pane was lost, not for a poll that began before', async () => {
    let answer = (): void => undefined;
    listDelay = new Promise((resolve) => {
      answer = resolve;
    });
    clock.tick(2000);
    await flush();
    problems.get('b1')!.value = 'Session ended';
    sessions = [];
    current = { ...fixture(), revision: 9 };
    await flush();
    clock.tick(500);
    await flush();
    expect(root.querySelector('.workspace-pane .notice')).to.equal(null);
    listDelay = Promise.resolve();
    answer();
    await flush();
    await flush();
    expect(root.querySelector('.workspace-pane .notice')).to.equal(null);
    expect(creations.get('b1')).to.equal(2);
  });

  it('says that a pane is lost even if the server does not answer', async () => {
    problems.get('b1')!.value = 'Gone';
    listError = true;
    await flush();
    clock.tick(500);
    await flush();
    expect(pane('b1').querySelector('.notice-message')?.textContent).to.equal('Gone');
  });

  it('closes a pane without asking, and offers to undo it', async () => {
    control('Close pane', pane('b1')).click();
    await flush();
    expect(posts()).to.deep.equal([{ type: 'close_block', block_id: 'b1' }]);
    const undo = root.querySelector<HTMLButtonElement>('.toast-action')!;
    expect(undo.textContent).to.equal('Undo');
    undo.click();
    await flush();
    expect(posts().slice(-1)[0]).to.equal('undo');
    expect(root.querySelector<HTMLElement>('.toast')?.hidden).to.equal(true);
  });

  it('renames in place, and Escape leaves the name alone', async () => {
    const rename = async (text: string, key: string): Promise<void> => {
      control('Rename tab').click();
      await flush();
      const input = sidebar.querySelector<HTMLInputElement>('.tree-input')!;
      expect(document.activeElement).to.equal(input);
      input.value = text;
      input.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key, bubbles: true }));
      await flush();
      expect(sidebar.querySelector('.tree-input')).to.equal(null);
    };
    await rename('Other', 'Escape');
    expect(posts()).to.deep.equal([]);
    await rename('Logs', 'Enter');
    expect(posts()).to.deep.equal([{ type: 'set_window_label', window_id: 'w1', label: 'Logs' }]);
  });

  it('names tabs, panes and sessions for what runs in them, until somebody names them', async () => {
    const names = (): (string | null)[] =>
      Array.from(sidebar.querySelectorAll('.tree-name'), (name) => name.textContent).slice(1);
    const hints = (): (string | null)[] =>
      Array.from(sidebar.querySelectorAll('.tree-tab .tree-hint'), (hint) => hint.textContent);
    current.revision += 1;
    current.label = 'quiet-meadow';
    current.windows![0].label = 'Window 89abcdef';
    const listed = (program: string, folder: string): SessionSummary[] => [
      {
        session_id: current.session_id,
        label: 'quiet-meadow',
        unnamed: true,
        tabs: [
          { window_id: 'w1', focused_block_id: 'b1', panes: [{ block_id: 'b1', program, folder }] },
          { window_id: 'w2', focused_block_id: 'b2', panes: [{ block_id: 'b2', program: 'bash', folder: '~' }] },
        ],
      },
    ];
    sessions = listed('bash', '~');
    await refresh();
    expect(names()).to.deep.equal(['quiet-meadow', 'bash', 'Window 2']);
    expect(hints()).to.deep.equal(['~', 'bash']);
    // The layout hasn't changed, only what runs in it.
    sessions = listed('vim', '~/code/wetty');
    await refresh();
    expect(names()).to.deep.equal(['wetty', 'vim', 'Window 2']);
    expect(root.querySelector('[data-block-id="b1"] .workspace-pane-title')?.textContent).to.equal('vim');

    // Clearing a name somebody gave makes it automatic again.
    const second = tabs()[1].closest('.tree-row')!;
    control('Rename tab', second).click();
    await flush();
    const input = sidebar.querySelector<HTMLInputElement>('.tree-input')!;
    expect(input.value).to.equal('Window 2');
    input.value = '';
    input.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    await flush();
    expect(posts()).to.deep.equal([{ type: 'set_window_label', window_id: 'w2', label: '' }]);
  });

  it('still shows every tab, by name on hover, while the sidebar is collapsed', async () => {
    expect(tabs().map((tab) => tab.dataset.tip)).to.deep.equal([undefined, undefined]);
    control('Hide sidebar').click();
    await flush();
    expect(tabs().map((tab) => tab.dataset.tip)).to.deep.equal(['Work: Window 1 Terminal', 'Work: Window 2 Terminal']);
    control('Show sidebar').click();
    await flush();
    expect(tabs()[0].dataset.tip).to.equal(undefined);
  });

  it('keeps what is being typed when the tree is drawn again', async () => {
    control('Rename tab').click();
    await flush();
    const input = sidebar.querySelector<HTMLInputElement>('.tree-input')!;
    input.value = 'Half a na';
    current = structuredClone(current);
    current.revision += 1;
    current.windows![0].label = 'Renamed elsewhere';
    await refresh();
    expect(tabs()[0].querySelector('.tree-name')?.textContent).to.equal('Renamed elsewhere');
    expect(sidebar.querySelector('.tree-input')).to.equal(input);
    expect(input.value).to.equal('Half a na');
    expect(document.activeElement).to.equal(input);
    input.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    await flush();
    expect(document.activeElement).to.equal(tabs()[0]);
  });

  it('moves a tab with Alt and the arrow keys, which keeps the focus', async () => {
    const [first, second] = tabs();
    const nudge = async (tab: HTMLElement, key: string, before?: string): Promise<void> => {
      tab.focus();
      tab.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key, altKey: true, bubbles: true }));
      current = structuredClone(current);
      current.windows!.reverse();
      await flush();
      expect(posts().slice(-1)[0]).to.deep.equal({
        type: 'move_window',
        window_id: tab.dataset.windowId,
        ...(before === undefined ? {} : { before_window_id: before }),
      });
      expect(document.activeElement).to.equal(tab);
    };
    await nudge(first, 'ArrowDown');
    await nudge(first, 'ArrowUp', 'w2');
    await nudge(second, 'ArrowUp', 'w1');
    expect(tabs()).to.deep.equal([second, first]);
  });

  it('moves a tab where it is dropped, without opening it', async () => {
    const [first, second] = tabs();
    first.getBoundingClientRect = () => ({ top: 0, height: 20 }) as DOMRect;
    second.getBoundingClientRect = () => ({ top: 20, height: 20 }) as DOMRect;
    const pointer = async (type: string, clientY: number): Promise<void> => {
      second.dispatchEvent(new dom.window.MouseEvent(type, { clientY, button: 0, bubbles: true }));
      await flush();
    };
    await pointer('pointerdown', 30);
    await pointer('pointermove', 28);
    expect(sidebar.querySelector('.dragging')).to.equal(null);
    await pointer('pointermove', 5);
    expect(sidebar.querySelector('.dragging')).to.equal(second.closest('.tree-tab'));
    expect(sidebar.querySelector('.drop-before')).to.equal(first.closest('.tree-tab'));
    second.dispatchEvent(new dom.window.MouseEvent('pointerup', { bubbles: true }));
    second.click();
    await flush();
    expect(posts()).to.deep.equal([{ type: 'move_window', window_id: 'w2', before_window_id: 'w1' }]);
    expect(sidebar.querySelector('.dragging, .drop-before')).to.equal(null);
  });

  it('lets go of a dragged tab when its session goes', async () => {
    const [first] = tabs();
    const errors: unknown[] = [];
    dom.window.addEventListener('error', (event) => errors.push(event.error));
    const move = (clientY: number): void => {
      dom.window.dispatchEvent(new dom.window.MouseEvent('pointermove', { clientY }));
    };
    first.dispatchEvent(new dom.window.MouseEvent('pointerdown', { clientY: 5, button: 0, bubbles: true }));
    move(30);
    await flush();
    workspace!.dispose();
    move(40);
    dom.window.dispatchEvent(new dom.window.MouseEvent('pointerup'));
    expect(errors).to.deep.equal([]);
    expect(posts()).to.deep.equal([]);
  });

  it('folds a session, and unfolds it for a new tab', async () => {
    const list = sidebar.querySelector<HTMLElement>('.tree-tabs')!;
    control('Collapse session').click();
    await flush();
    expect(list.hidden).to.equal(true);
    expect(control('Expand session').getAttribute('aria-expanded')).to.equal('false');
    control('New tab').click();
    await flush();
    expect(list.hidden).to.equal(false);
  });

  it('counts as open while a collapsed sidebar shows the settings, which its button closes', async () => {
    control('Hide sidebar').click();
    await flush();
    panel.value = 'settings';
    await flush();
    control('Hide sidebar').click();
    await flush();
    expect(panel.value).to.equal(undefined);
    expect(sidebar.classList.contains('collapsed')).to.equal(true);
    expect(control('Show sidebar').getAttribute('aria-expanded')).to.equal('false');
  });

  it('has one New tab button', () => {
    expect(document.querySelectorAll('button[aria-label="New tab"]')).to.have.length(1);
  });

  it('starts a session when the last one is deleted', async () => {
    const created = (): number =>
      requests.filter(({ path, init }) => path === '/wetty/workspace' && init?.method === 'POST').length;
    expect(created()).to.equal(0);
    control('Delete session').click();
    await flush();
    await flush();
    expect(requests.filter(({ init }) => init?.method === 'DELETE')).to.have.length(1);
    expect(created()).to.equal(1);
    expect(tabs()).to.have.length(2);
  });

  it('asks for a session once when it cannot be created, then leaves it to the visitor', async () => {
    workspaceError = new Response('', { status: 503 });
    control('Delete session').click();
    await flush();
    await flush();
    await refresh();
    await refresh();
    const created = requests.filter(({ path, init }) => path === '/wetty/workspace' && init?.method === 'POST');
    expect(created).to.have.length(1);
    expect(root.querySelector('.notice')?.textContent).to.contain('No session');
    workspaceError = undefined;
    root.querySelector<HTMLButtonElement>('.notice-action')!.click();
    await flush();
    expect(tabs()).to.have.length(2);
  });

  it('stops polling and releases panes after authentication expiry', async () => {
    auth.expire();
    const count = requests.length;
    clock.tick(6000);
    await flush();
    expect(requests).to.have.length(count);
    expect(disposals.get('b1')).to.equal(1);
    expect(disposals.get('b2')).to.equal(1);
    expect(root.children).to.have.length(0);
    expect(sidebar.children).to.have.length(0);
  });

  it('isolates stable keyed pane activation and disposal', () => {
    const created: WorkspacePane[] = [];
    const registry = createPaneRegistry((container) => {
      expect(container.isConnected).to.equal(false);
      const made = {
        problem: signal(undefined),
        background: signal(undefined),
        activate: sinon.spy(),
        fit: sinon.spy(),
        focus: sinon.spy(),
        reconnect: sinon.spy(),
        retry: sinon.spy(),
        dispose: sinon.spy(),
      };
      created.push(made);
      return made;
    });
    const a = registry.get('a', 'session', document.createElement('div'));
    const b = registry.get('b', 'session', document.createElement('div'));
    expect(registry.get('a', 'session', document.createElement('div'))).to.equal(a);
    expect(a).not.to.equal(b);
    registry.activate('a');
    expect((a.activate as sinon.SinonSpy).lastCall.args).to.deep.equal([true]);
    expect((b.activate as sinon.SinonSpy).lastCall.args).to.deep.equal([false]);
    registry.remove('b');
    registry.remove('b');
    expect(created).to.have.length(2);
    expect((b.dispose as sinon.SinonSpy).calledOnce).to.equal(true);
    expect((a.dispose as sinon.SinonSpy).called).to.equal(false);
    expect(registry.find('b')).to.equal(undefined);
  });
});
