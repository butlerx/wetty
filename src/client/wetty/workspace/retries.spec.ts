import { expect } from 'chai';
import 'mocha';

import { createRetries, MAX_RETRIES, STABLE_MS } from './retries';

describe('Connecting a pane again', () => {
  let time: number;
  const retries = (): ReturnType<typeof createRetries> => createRetries(() => time);
  /** How many polls pass until it is due, or undefined within 100. */
  const polls = (subject: ReturnType<typeof createRetries>): number | undefined => {
    for (let count = 1; count <= 100; count += 1) if (subject.due()) return count;
    return undefined;
  };

  beforeEach(() => {
    time = 0;
  });

  it('retries a dropped connection at the next poll, once', () => {
    const subject = retries();
    expect(subject.due()).to.equal(false);
    subject.started();
    subject.connected();
    subject.ended(true);
    expect(subject.due()).to.equal(true);
    expect(subject.due()).to.equal(false);
  });

  it('leaves a connection that ended for good alone', () => {
    const subject = retries();
    subject.ended(false);
    expect(polls(subject)).to.equal(undefined);
  });

  it('waits longer each time, and then leaves it to the user', () => {
    const subject = retries();
    const waits = Array.from({ length: MAX_RETRIES + 1 }, () => {
      subject.started();
      subject.connected();
      subject.ended(true);
      return polls(subject);
    });
    expect(waits).to.deep.equal([1, 2, 4, 8, 16, undefined]);
    subject.reset();
    subject.started();
    subject.ended(true);
    expect(polls(subject)).to.equal(1);
  });

  it('starts counting again after a connection that lasted', () => {
    const subject = retries();
    subject.ended(true);
    expect(polls(subject)).to.equal(1);
    subject.started();
    subject.connected();
    time += STABLE_MS;
    subject.ended(true);
    expect(polls(subject)).to.equal(1);
  });

  it('is not due while a connection the user asked for is being made', () => {
    const subject = retries();
    subject.ended(true);
    subject.started();
    expect(polls(subject)).to.equal(undefined);
  });
});
