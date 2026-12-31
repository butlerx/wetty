import { expect } from 'chai';
import 'mocha';
import * as sinon from 'sinon';

import { createWorkspace, type Workspace, type WorkspaceScreen } from './workspace';
import type { WorkspaceApi } from '../api/workspace';
import type { SessionView } from '../wetty/workspace/types';
import type { Tree } from './tree';

const flush = async (): Promise<void> =>
  new Promise((resolve) => {
    setImmediate(resolve);
  });

const session = (id: string, revision = 1, windows = ['w1', 'w2']): SessionView => ({
  session_id: id,
  label: id,
  revision,
  active_window_id: windows[0],
  windows: windows.map((window) => ({
    window_id: window,
    label: window,
    focused_block_id: `${window}-b`,
    layers: [{ kind: 'tiled', blocks: [{ block_id: `${window}-b` }] }],
  })),
});

// There is no window or document here: the state must not need them.
describe('workspace state', () => {
  let clock: sinon.SinonFakeTimers;
  let api: sinon.SinonStubbedInstance<WorkspaceApi>;
  let screen: sinon.SinonStubbedInstance<WorkspaceScreen>;
  let workspace: Workspace;

  const tree = (): Tree => screen.updateTree.lastCall.args[0];

  async function start(): Promise<void> {
    workspace.start();
    await flush();
  }

  async function poll(): Promise<void> {
    clock.tick(2000);
    await flush();
  }

  beforeEach(() => {
    clock = sinon.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    api = {
      list: sinon.stub<[], ReturnType<WorkspaceApi['list']>>().resolves({
        sessions: [{ session_id: 'one' }, { session_id: 'two' }],
        active_session_id: 'two',
      }),
      view: sinon.stub<[string], Promise<SessionView>>().callsFake(async (id) => Promise.resolve(session(id))),
      create: sinon.stub<[], Promise<SessionView>>().resolves(session('new')),
      act: sinon.stub<Parameters<WorkspaceApi['act']>, Promise<SessionView>>().resolves(session('two', 2)),
      remove: sinon.stub<[string], Promise<void>>().resolves(),
      undo: sinon.stub<[], Promise<SessionView>>().resolves(session('two', 3)),
    };
    screen = {
      updateTree: sinon.stub(),
      show: sinon.stub(),
      clear: sinon.stub(),
      notify: sinon.stub(),
      reconnected: sinon.stub(),
      focus: sinon.stub(),
    };
    workspace = createWorkspace(api, screen);
  });

  afterEach(() => {
    workspace.dispose();
    clock.restore();
  });

  it('opens the session Rex has active', async () => {
    await start();
    expect(tree().selected).to.equal('two');
    expect(screen.show.lastCall.args[0].session_id).to.equal('two');
  });

  it('starts a session when there is none', async () => {
    api.list.onFirstCall().resolves({ sessions: [] });
    api.list.resolves({ sessions: [{ session_id: 'new' }] });
    await start();
    expect(api.create.callCount).to.equal(1);
    expect(tree().selected).to.equal('new');
    expect(tree().creating).to.equal(false);
  });

  it('ignores a view older than the one on show', async () => {
    api.view.resolves(session('two', 5));
    await start();
    const shown = screen.show.callCount;
    api.view.resolves(session('two', 4));
    await poll();
    expect(screen.show.callCount).to.equal(shown);
  });

  it('ignores the answer for a session the visitor has left', async () => {
    await start();
    let answer: (view: SessionView) => void = () => undefined;
    api.view.withArgs('one').returns(
      new Promise((resolve) => {
        answer = resolve;
      }),
    );
    workspace.selectSession('one');
    workspace.selectSession('two');
    await flush();
    answer(session('one', 9));
    await flush();
    expect(screen.show.lastCall.args[0].session_id).to.equal('two');
  });

  it('asks for nothing while a split is held', async () => {
    await start();
    const asked = api.view.callCount;
    workspace.hold(true);
    await poll();
    expect(api.view.callCount).to.equal(asked);
    workspace.hold(false);
    await poll();
    expect(api.view.callCount).to.equal(asked + 1);
  });

  it('sends changes one at a time, and a second close of the same tab not at all', async () => {
    await start();
    let answer: (view: SessionView) => void = () => undefined;
    api.act.onFirstCall().returns(
      new Promise((resolve) => {
        answer = resolve;
      }),
    );
    workspace.act({ type: 'close_window', window_id: 'w1' });
    workspace.act({ type: 'close_window', window_id: 'w1' });
    await flush();
    expect(api.act.callCount).to.equal(1);
    answer(session('two', 2, ['w2']));
    await flush();
    expect(api.act.callCount).to.equal(1);
    expect(screen.notify.lastCall.args[0]).to.equal('Closed “w1”');
    expect(screen.focus.lastCall.args[0]).to.equal('w2-b');
  });

  it('undoes a close', async () => {
    await start();
    workspace.act({ type: 'close_window', window_id: 'w1' });
    await flush();
    screen.notify.lastCall.args[1]?.undo?.();
    await flush();
    expect(api.undo.callCount).to.equal(1);
    expect(screen.show.lastCall.args[0].revision).to.equal(3);
  });

  it('puts the last view back when a change fails', async () => {
    await start();
    const shown = screen.show.callCount;
    api.act.rejects(new Error('No'));
    workspace.act({ type: 'new_window' });
    await flush();
    expect(screen.notify.lastCall.args[0]).to.equal('No');
    expect(screen.show.callCount).to.equal(shown + 1);
  });

  it('says once that the server is back', async () => {
    await start();
    api.list.onCall(api.list.callCount).rejects(new Error('Gone'));
    await poll();
    expect(screen.notify.lastCall.args[0]).to.equal('Gone');
    await poll();
    await poll();
    expect(screen.reconnected.callCount).to.equal(1);
  });

  it('is silent once disposed', async () => {
    await start();
    const asked = api.list.callCount;
    workspace.dispose();
    await poll();
    expect(api.list.callCount).to.equal(asked);
  });
});
