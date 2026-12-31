import { render } from 'preact';
import { useState } from 'preact/hooks';

import { panel } from '../state/page';
import { groups, keyOf, settingsTarget, toDraft, toOptions, type Draft, type Field } from '../state/settings';
import { loadOptions } from '../wetty/term/load';
import type { JSX } from 'preact';

interface FieldProps {
  field: Field;
  value: string | boolean;
  change: (value: string | boolean) => void;
}

function Control({ field, value, change }: FieldProps): JSX.Element {
  if (field.type === 'boolean') {
    return (
      <input
        type="checkbox"
        aria-label={field.name}
        checked={value === true}
        onInput={(event) => {
          change(event.currentTarget.checked);
        }}
      />
    );
  }
  if (field.type === 'enum') {
    return (
      <select
        aria-label={field.name}
        value={String(value)}
        onInput={(event) => {
          change(event.currentTarget.value);
        }}
      >
        {field.enum?.map((choice) => (
          <option key={choice} value={choice}>
            {choice}
          </option>
        ))}
      </select>
    );
  }
  return (
    <input
      // eslint-disable-next-line @typescript-eslint/no-unnecessary-type-assertion -- Preact's types want its three types told apart
      type={field.type as 'text'}
      aria-label={field.name}
      min={field.min}
      max={field.max}
      step={field.float === true ? '0.001' : undefined}
      value={String(value)}
      onInput={(event) => {
        change(event.currentTarget.value);
      }}
    />
  );
}

/** Every setting. Each change is used at once, and kept for later visits. */
function Settings(): JSX.Element {
  const [draft, setDraft] = useState<Draft>(() => toDraft(loadOptions()));
  const [refused, setRefused] = useState(false);

  function change(key: string, value: string | boolean): void {
    const next = { ...draft, [key]: value };
    setDraft(next);
    const options = toOptions(next);
    if (options !== undefined && settingsTarget.value !== undefined) setRefused(!settingsTarget.value.apply(options));
  }

  return (
    <div class={refused ? 'settings refused' : 'settings'}>
      <h1>Settings</h1>
      {groups.map(({ title, fields }) => (
        <section key={title}>
          <h2>{title}</h2>
          {fields.map((field) => (
            <div key={keyOf(field)} class={`setting ${field.type}`}>
              <p>
                <b>{field.name}</b>
                <br />
                <span>{field.description}</span>
              </p>
              <Control
                field={field}
                value={draft[keyOf(field)]}
                change={(value) => {
                  change(keyOf(field), value);
                }}
              />
            </div>
          ))}
        </section>
      ))}
    </div>
  );
}

/** Where the settings open, in place of whatever else the sidebar has. */
function SettingsPanel(): JSX.Element {
  const open = panel.value === 'settings';
  return (
    <div id="options" class={open ? 'opened' : undefined}>
      {open && <Settings />}
    </div>
  );
}

/** Puts the settings in the page's sidebar, above WeTTY's own controls. */
export function mountSettings(aside: HTMLElement): () => void {
  const mount = document.createElement('div');
  mount.className = 'sidebar-mount';
  aside.prepend(mount);
  render(<SettingsPanel />, mount);
  return () => {
    render(null, mount);
    mount.remove();
  };
}
