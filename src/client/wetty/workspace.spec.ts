/* eslint-disable @typescript-eslint/no-non-null-assertion -- required nodes in the fixed server-view fixture */
import { expect } from 'chai';
import { JSDOM } from 'jsdom';
import 'mocha';
import * as sinon from 'sinon';

import { VisitAuth } from './auth';
import { createPaneRegistry, mountWorkspace, type SessionView, type WorkspacePane } from './workspace';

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
  let auth: VisitAuth;
  let workspace: ReturnType<typeof mountWorkspace> | undefined;
  let current: SessionView;
  let requests: { path: string; init?: RequestInit }[];
  let creations: Map<string, number>;
  let disposals: Map<string, number>;
  let activations: Map<string, boolean>;
  let fits: Map<string, number>;
  let reconnects: Map<string, number>;
  let workspaceError: Response | undefined;
  let clock: sinon.SinonFakeTimers;

  beforeEach(async () => {
    dom = new JSDOM('<main id="app"></main>', { url: 'https://wetty.test/wetty' });
    global.window = dom.window as unknown as Window & typeof globalThis;
    global.document = dom.window.document;
    root = document.getElementById('app')!;
    current = fixture();
    requests = [];
    creations = new Map();
    disposals = new Map();
    activations = new Map();
    fits = new Map();
    reconnects = new Map();
    workspaceError = undefined;
    const fetcher: typeof fetch = (input, init) => {
      if (typeof input !== 'string') throw new Error('Expected relative URL');
      requests.push({ path: input, init });
      if (input.endsWith('/auth/login')) {
        return Promise.resolve(reply({ token: 'visit', username: 'alice', expires_in: 3600 }));
      }
      if (input === '/wetty/workspace') {
        return Promise.resolve(reply({ sessions: [{ session_id: current.session_id, label: current.label }] }));
      }
      if (init?.method === 'POST') {
        if (workspaceError !== undefined) return Promise.resolve(workspaceError.clone());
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
    workspace = mountWorkspace(root, auth, (container, sessionId, blockId) => {
      expect(sessionId).to.equal('s /1');
      creations.set(blockId, (creations.get(blockId) ?? 0) + 1);
      const output = document.createElement('pre');
      output.textContent = `output for ${blockId}`;
      container.append(output);
      return {
        element: container,
        activate(active): void {
          activations.set(blockId, active);
        },
        fit(): void {
          fits.set(blockId, (fits.get(blockId) ?? 0) + 1);
        },
        reconnect(): void {
          reconnects.set(blockId, (reconnects.get(blockId) ?? 0) + 1);
        },
        dispose(): void {
          disposals.set(blockId, (disposals.get(blockId) ?? 0) + 1);
        },
      };
    });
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

  async function refresh(): Promise<void> {
    const control = Array.from(root.querySelectorAll('button')).find((node) => node.textContent === 'Refresh')!;
    control.click();
    await flush();
  }

  it('authorizes every view request, encodes session ids and renders accessible hidden tabs', () => {
    expect(requests.some(({ path }) => path === '/wetty/workspace/s%20%2F1')).to.equal(true);
    for (const request of requests.filter(({ path }) => path.includes('/workspace'))) {
      expect(new Headers(request.init?.headers).get('Authorization')).to.equal('Bearer visit');
      expect(request.init?.cache).to.equal('no-store');
      expect(request.path).not.to.contain('visit');
    }
    const tabs = root.querySelectorAll<HTMLButtonElement>('[role="tab"]');
    expect(tabs).to.have.length(2);
    expect(tabs[0].getAttribute('aria-selected')).to.equal('true');
    expect(tabs[0].tabIndex).to.equal(0);
    expect(tabs[1].tabIndex).to.equal(-1);
    expect(root.querySelectorAll<HTMLElement>('[role="tabpanel"]')[1].hidden).to.equal(true);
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
    const create = Array.from(root.querySelectorAll('button')).find((node) => node.textContent === 'New tab');
    create?.click();
    await flush();
    expect(root.querySelector('[role="status"]')?.textContent).to.equal(detail);
    expect(root.querySelector('script')).to.equal(null);
    expect(root.querySelector('[data-block-id="b1"]')).to.equal(first);
    expect(creations.get('b1')).to.equal(1);
  });

  it('refresh requests reattachment even when the layout revision is unchanged', async () => {
    const first = root.querySelector('[data-block-id="b1"]');
    await refresh();
    expect(reconnects.get('b1')).to.equal(1);
    expect(creations.get('b1')).to.equal(1);
    expect(root.querySelector('[data-block-id="b1"]')).to.equal(first);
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
    expect(root.querySelector<HTMLElement>('[data-direction="horizontal"] > .workspace-pane')?.style.flexGrow).to.equal(
      '0.6',
    );
    root.querySelectorAll<HTMLButtonElement>('[role="tab"]')[1].click();
    await flush();
    expect(activations.get('b1')).to.equal(false);
    expect(activations.get('b2')).to.equal(true);
    expect(creations.get('b2')).to.equal(1);
    expect(root.querySelectorAll<HTMLElement>('[role="tabpanel"]')[0].hidden).to.equal(true);
    expect(fits.get('b2')).to.be.greaterThan(0);
  });

  it('sends snake_case focus/resize actions without ownership fields and supports arrow-key tabs', async () => {
    const tab = root.querySelector<HTMLButtonElement>('[role="tab"]')!;
    tab.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
    await flush();
    const focus = requests.filter(({ init }) => init?.method === 'POST').slice(-1)[0];
    expect(JSON.parse(body(focus.init))).to.deep.equal({ type: 'focus_window', window_id: 'w2' });
    current.revision += 1;
    current.windows![1].layers![0].layout = {
      split: { direction: 'vertical', ratio: 0.5, before: { block_id: 'b2' }, after: { block_id: 'b4' } },
    };
    current.windows![1].layers![0].blocks!.push({ block_id: 'b4', creator_name: 'com.superlogical.terminal' });
    await refresh();
    const ratio = root.querySelector<HTMLInputElement>('input[type="range"]')!;
    ratio.value = '65';
    ratio.dispatchEvent(new dom.window.Event('change'));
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
    const posts = requests.filter(({ init }) => init?.method === 'POST' && body(init) !== '{}');
    const sent = posts.map(({ init }) => body(init)).filter((text) => text.includes('b1'));
    expect(sent.map((text) => JSON.parse(text) as unknown)).to.deep.equal([
      { type: 'new_split', block_id: 'b1', direction: 'horizontal' },
    ]);
  });

  it('keeps keyboard focus on a split slider through resizes and layout changes', async () => {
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
    const slider = root.querySelector<HTMLInputElement>('input[type="range"]')!;
    slider.focus();
    slider.value = '55';
    slider.dispatchEvent(new dom.window.Event('change'));
    await flush();
    expect(document.activeElement).to.equal(slider);

    // Another client splits the window around it.
    current = structuredClone(current);
    current.revision += 1;
    current.windows![0].layers![0].layout = {
      split: { split_id: 'sp2', direction: 'vertical', ratio: 0.5, before: { block_id: 'b4' }, after: inner },
    };
    clock.tick(2000);
    await flush();
    expect(root.querySelectorAll('input[type="range"]')).to.have.length(2);
    expect(document.activeElement).to.equal(slider);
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
    expect(root.textContent).to.contain('Unsupported floating layer');
    workspace!.dispose();
    workspace!.dispose();
    expect(disposals.get('b1')).to.equal(1);
    expect(disposals.get('b2')).to.equal(1);
    expect(requests.some(({ init }) => init?.method === 'DELETE' || body(init).includes('close_block'))).to.equal(
      false,
    );
    expect(root.children).to.have.length(0);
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
  });

  it('isolates stable keyed pane activation and disposal', () => {
    const created: WorkspacePane[] = [];
    const registry = createPaneRegistry((container) => {
      const pane = { element: container, activate: sinon.spy(), fit: sinon.spy(), dispose: sinon.spy() };
      created.push(pane);
      return pane;
    });
    const a = registry.get('a', 'session', document.createElement('div'));
    const b = registry.get('b', 'session', document.createElement('div'));
    expect(registry.get('a', 'session', document.createElement('div'))).to.equal(a);
    expect(a.element).not.to.equal(b.element);
    registry.activate('a');
    registry.retain(new Set(['a']));
    registry.dispose();
    registry.dispose();
    expect(created).to.have.length(2);
    expect((b.dispose as sinon.SinonSpy).calledOnce).to.equal(true);
    expect((a.dispose as sinon.SinonSpy).calledOnce).to.equal(true);
  });
});
