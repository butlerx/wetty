import { expect } from 'chai';
import 'mocha';
import * as sinon from 'sinon';

import { createWorkspace, type Workspace } from './workspace';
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
  let reconnect: sinon.SinonSpy;
  let retry: sinon.SinonSpy;
  let workspace: Workspace;

  const tree = (): Tree => workspace.tree.value;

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
    reconnect = sinon.spy();
    retry = sinon.spy();
    workspace = createWorkspace(api, { reconnect, retry });
  });

  afterEach(() => {
    workspace.dispose();
    clock.restore();
  });

  it('opens the session Rex has active', async () => {
    await start();
    expect(tree().selected).to.equal('two');
    expect(workspace.view.value?.session_id).to.equal('two');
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
    const shown = workspace.view.value;
    api.view.resolves(session('two', 4));
    await poll();
    expect(workspace.view.value).to.equal(shown);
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
    expect(workspace.view.value?.session_id).to.equal('two');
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
    expect(workspace.message.value?.text).to.equal('Closed “w1”');
    expect(workspace.focusRequest.value).to.deep.equal({ blockId: 'w2-b' });
  });

  it('undoes a close', async () => {
    await start();
    workspace.act({ type: 'close_window', window_id: 'w1' });
    await flush();
    workspace.message.value?.undo?.();
    await flush();
    expect(api.undo.callCount).to.equal(1);
    expect(workspace.view.value?.revision).to.equal(3);
  });

  it('puts the last view back when a change fails', async () => {
    await start();
    const shown = workspace.view.value;
    api.act.rejects(new Error('No'));
    workspace.act({ type: 'new_window' });
    await flush();
    expect(workspace.message.value?.text).to.equal('No');
    expect(workspace.view.value).to.deep.equal(shown);
    expect(workspace.view.value).not.to.equal(shown);
  });

  it('says once that the server is back', async () => {
    await start();
    api.list.onCall(api.list.callCount).rejects(new Error('Gone'));
    await poll();
    expect(workspace.message.value?.text).to.equal('Gone');
    await poll();
    await poll();
    expect(reconnect.callCount).to.equal(1);
  });

  it('says a session could not be created only once that is so', async () => {
    api.list.resolves({ sessions: [] });
    let refuse: (error: Error) => void = () => undefined;
    api.create.returns(
      new Promise((_resolve, reject) => {
        refuse = reject;
      }),
    );
    await start();
    expect([tree().creating, workspace.createFailed.value]).to.deep.equal([true, false]);
    refuse(new Error('No'));
    await flush();
    expect([tree().creating, workspace.createFailed.value]).to.deep.equal([false, true]);
  });

  it('forgets an error after a while', async () => {
    await start();
    api.act.rejects(new Error('No'));
    workspace.act({ type: 'new_window' });
    await flush();
    clock.tick(10_000);
    expect(workspace.message.value).to.equal(undefined);
  });

  it('is silent once disposed', async () => {
    await start();
    const asked = api.list.callCount;
    workspace.dispose();
    await poll();
    expect(api.list.callCount).to.equal(asked);
  });
});
