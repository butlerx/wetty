import { useLayoutEffect, useRef, useState } from 'preact/hooks';

import { IconButton } from './IconButton';
import { classes } from './classes';
import type { Name } from '../wetty/workspace/names';
import type { ButtonHTMLAttributes, ComponentChildren, JSX } from 'preact';

interface NameFieldProps {
  name: Name;
  /** What is being named, for screen readers. */
  what: string;
  /** Called once: with the new label if it changed, and whether the keyboard goes back to the row. */
  done: (label: string | undefined, refocus: boolean) => void;
}

/** A text field in place of a row's name, until Enter, Escape or a click elsewhere. */
function NameField({ name, what, done }: NameFieldProps): JSX.Element {
  const field = useRef<HTMLInputElement>(null);
  const finished = useRef(false);
  // As it was when the visitor began: the name may change while they type.
  const [shown] = useState(name);
  const before = shown.given === true ? shown.label : '';

  useLayoutEffect(() => {
    if (field.current === null) return;
    // Not `value` in the markup: drawing the tree again would undo what was typed.
    field.current.value = before;
    field.current.focus();
    field.current.select();
  }, [before]);

  const finish = (keep: boolean, refocus: boolean): void => {
    if (finished.current) return;
    finished.current = true;
    const label = field.current?.value.trim();
    done(keep && label !== before ? label : undefined, refocus);
  };

  return (
    <input
      ref={field}
      class="tree-input"
      placeholder={shown.given === true ? 'Automatic name' : shown.label}
      maxLength={128}
      aria-label={what}
      onKeyDown={(event) => {
        event.stopPropagation();
        if (event.key === 'Enter' && !event.isComposing) finish(true, true);
        if (event.key === 'Escape') finish(false, true);
      }}
      onBlur={() => {
        finish(true, false);
      }}
    />
  );
}

export interface TreeRowProps {
  what: 'tab' | 'session';
  name: Name;
  /** Collapsed to its icons, the sidebar has no room for the text field. */
  collapsed: boolean;
  class: Record<string, boolean>;
  /** More for the button with the name. */
  label?: ButtonHTMLAttributes & { 'data-window-id'?: string; 'data-tip'?: string };
  /** Shown before the button, and inside it before the name. */
  lead?: ComponentChildren;
  tile?: ComponentChildren;
  open: () => void;
  rename: (label: string) => void;
  /** The button that closes or deletes it. */
  children: ComponentChildren;
}

/** One line of the tree: a button with a name, and what can be done to it. */
export function TreeRow(props: TreeRowProps): JSX.Element {
  const { what, name, collapsed, label, lead, tile, open, rename, children } = props;
  const button = useRef<HTMLButtonElement>(null);
  const [editing, setEditing] = useState(false);
  const refocus = useRef(false);

  // Hidden while its name is edited, so it can take the focus only afterwards.
  useLayoutEffect(() => {
    if (editing || !refocus.current) return;
    refocus.current = false;
    button.current?.focus();
  }, [editing]);

  const edit = (): void => {
    if (!collapsed) setEditing(true);
  };

  return (
    <div class={classes({ 'tree-row': true, ...props.class, editing })}>
      {lead}
      <button
        {...label}
        ref={button}
        type="button"
        class="tree-label"
        onClick={open}
        onDblClick={edit}
        onKeyDown={(event) => {
          label?.onKeyDown?.(event);
          if (event.key !== 'F2') return;
          event.preventDefault();
          edit();
        }}
      >
        {tile}
        <span class="tree-name">{name.label}</span>
        <span class="tree-hint">{name.hint}</span>
      </button>
      {editing && (
        <NameField
          name={name}
          what={what === 'tab' ? 'Tab name' : 'Session name'}
          done={(next, focus) => {
            refocus.current = focus;
            setEditing(false);
            if (next !== undefined) rename(next);
          }}
        />
      )}
      <span class="tree-actions">
        <IconButton icon="rename" label={`Rename ${what}`} onClick={edit} />
        {children}
      </span>
    </div>
  );
}
