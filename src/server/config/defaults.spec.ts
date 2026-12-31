import 'mocha';
import { expect } from 'chai';
import { numberOr, portOr, positiveIntOr } from './defaults';

describe('positiveIntOr should never yield an unusable heartbeat', () => {
  it('should parse a numeric string', () => {
    expect(positiveIntOr('25000', 3000)).to.equal(25000);
  });

  it('should pass a number through', () => {
    expect(positiveIntOr(25000, 3000)).to.equal(25000);
  });

  it('should fall back when undefined', () => {
    expect(positiveIntOr(undefined, 3000)).to.equal(3000);
  });

  it('should fall back on an empty string', () => {
    expect(positiveIntOr('', 3000)).to.equal(3000);
  });

  it('should fall back on a non numeric string', () => {
    expect(positiveIntOr('abc', 3000)).to.equal(3000);
  });

  it('should fall back on NaN', () => {
    expect(positiveIntOr(NaN, 3000)).to.equal(3000);
  });

  it('should fall back on zero', () => {
    expect(positiveIntOr(0, 3000)).to.equal(3000);
  });

  it('should fall back on a negative value', () => {
    expect(positiveIntOr(-1, 3000)).to.equal(3000);
  });

  it('should fall back on infinity', () => {
    expect(positiveIntOr(Infinity, 3000)).to.equal(3000);
  });
});

describe('numberOr should leave an invalid setting for the server to refuse', () => {
  it('falls back only when the variable is missing or blank', () => {
    for (const value of [undefined, '', ' ']) expect(numberOr(value, 3600)).to.equal(3600);
  });

  it('keeps every other value as written', () => {
    for (const [value, expected] of [
      ['120', 120],
      ['0', 0],
      ['-1', -1],
      ['1.5', 1.5],
    ] as const) {
      expect(numberOr(value, 3600)).to.equal(expected);
    }
    for (const value of ['abc', '10s']) expect(numberOr(value, 3600)).to.be.NaN;
  });
});

describe('portOr should leave an invalid port for the server to refuse', () => {
  it('falls back only when the variable is missing', () => {
    expect(portOr(undefined, 3000)).to.equal(3000);
    for (const value of ['', ' ']) expect(portOr(value, 3000)).to.be.NaN;
  });

  it('reads the whole value, not just the number it starts with', () => {
    for (const [value, expected] of [
      ['8080', 8080],
      ['0', 0],
      ['3000.5', 3000.5],
      ['1e4', 10000],
    ] as const) {
      expect(portOr(value, 3000)).to.equal(expected);
    }
    expect(portOr('3000abc', 3000)).to.be.NaN;
  });
});
