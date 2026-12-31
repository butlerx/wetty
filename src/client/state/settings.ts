/** The terminal's settings: what there is to set, and how a form of them becomes options and back. */
import { signal } from '@preact/signals';

import { advanced, colors, defaults, general, OPACITY, SELECTION, type Field } from './settingsFields';
import type { Options } from '../wetty/term/options';

export type { Field } from './settingsFields';

export const groups = [
  { title: 'General', fields: general },
  { title: 'Colors', fields: colors },
  { title: 'Advanced', fields: advanced },
] as const;

/** Whatever the form shows, as typed. */
export type Draft = Readonly<Record<string, string | boolean>>;

/** The terminal that takes new settings: the one in use. */
export interface SettingsTarget {
  /** Uses and keeps the settings. False when the terminal refuses them. */
  apply(options: Options): boolean;
}

export const settingsTarget = signal<SettingsTarget | undefined>(undefined);

const fields: readonly Field[] = groups.flatMap((group) => group.fields);

export const keyOf = (field: Field): string => field.path.join('.');

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value);

const read = (value: unknown, path: readonly string[]): unknown =>
  path.reduce<unknown>((node, key) => (isRecord(node) ? node[key] : undefined), value);

function write(target: Record<string, unknown>, [key, ...rest]: readonly string[], value: unknown): void {
  if (rest.length === 0) {
    target[key] = value;
    return;
  }
  const child = isRecord(target[key]) ? target[key] : {};
  target[key] = child;
  write(child, rest, value);
}

function show(field: Field, value: unknown): string | boolean {
  if (field.type === 'boolean') return Boolean(value);
  // As a colour field writes it.
  if (field.type === 'color') return String(value).toLowerCase();
  if (field.nullable === true && value == null) return field.type === 'number' ? '-1' : '';
  if (field.json === true) return JSON.stringify(value);
  if (typeof value === 'string' || typeof value === 'number') return String(value);
  return field.enum?.[0] ?? '';
}

/** The form for `options`, with the defaults for what they leave out. */
export function toDraft(options: Options): Draft {
  const draft: Record<string, string | boolean> = {};
  for (const field of fields) {
    const value = read(options, field.path);
    draft[keyOf(field)] = show(field, field.nullable === true ? value : (value ?? read(defaults, field.path)));
  }
  // One colour in the options, with its opacity in the last two digits; two fields in the form.
  const selection = String(draft[SELECTION]);
  const opacity = parseInt(selection.substring(7), 16);
  draft[SELECTION] = selection.substring(0, 7);
  draft[OPACITY] = String(Number.isNaN(opacity) ? 1 : Math.round((opacity / 255) * 100) / 100);
  return draft;
}

function number(field: Field, text: string): number {
  const value = field.float === true ? parseFloat(text) : parseInt(text, 10);
  return Math.min(Math.max(Number.isNaN(value) ? 0 : value, field.min ?? -Infinity), field.max ?? Infinity);
}

export function isOptions(value: unknown): value is Options {
  if (!isRecord(value) || !isRecord(value.xterm)) return false;
  const { cols, fontSize, rows } = value.xterm;
  const isSize = (size: unknown): boolean => size === undefined || Number.isFinite(size);
  return (
    typeof value.wettyFitTerminal === 'boolean' &&
    Number.isFinite(value.wettyVoid) &&
    Number.isFinite(fontSize) &&
    isSize(cols) &&
    isSize(rows)
  );
}

/** The options a form stands for, or nothing while something in it can't be read. */
export function toOptions(draft: Draft): Options | undefined {
  const options: Record<string, unknown> = {};
  for (const field of fields) {
    const shown = draft[keyOf(field)];
    let value: unknown = shown;
    if (field.type === 'number') value = number(field, String(shown));
    if (field.json === true) {
      try {
        value = JSON.parse(String(shown));
      } catch {
        return undefined;
      }
    }
    // By what was typed: a blank number reads as zero.
    const blank = String(shown).trim() === '';
    const omitted = field.nullable === true && (blank || (typeof value === 'number' && value < 0));
    if (!omitted) write(options, field.path, value);
  }
  const opacity = Math.round(Math.min(Math.max(Number(draft[OPACITY]) || 0, 0), 1) * 255);
  write(options, SELECTION.split('.'), `${String(draft[SELECTION])}${opacity.toString(16).padStart(2, '0')}`);
  write(options, [OPACITY], 0);
  return isOptions(options) ? options : undefined;
}
