/** Files a terminal has sent, until the visitor has had time to save them. */
import { signal } from '@preact/signals';

export interface Download {
  id: number;
  name: string;
  url: string;
}

export const downloads = signal<readonly Download[]>([]);

let lastId = 0;

export function offerDownload(name: string, url: string): void {
  lastId += 1;
  downloads.value = [...downloads.value, { id: lastId, name, url }];
}

export function dismissDownload(id: number): void {
  downloads.value = downloads.value.filter((download) => download.id !== id);
}
