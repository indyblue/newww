import { h } from 'preact';

// 24px stroke icons, shared by the toolbar and folders.
const paths = {
  inbox: 'M3 14l4-10h10l4 10v6H3z M3 14h5l2 3h4l2-3h5',
  star: 'M12 3l2.9 5.9 6.6 1-4.8 4.6 1.1 6.5-5.8-3.1L6.2 21l1.1-6.5-4.8-4.6 6.6-1z',
  send: 'M3 3l18 9-18 9 3-9zM6 12h15',
  edit: 'M13 5H5a2 2 0 0 0-2 2v12a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-8M17 3l4 4-10 10-5 1 1-5z',
  archive: 'M3 4h18v5H3zM5 9v11h14V9m-9 4h4',
  trash: 'M3 6h18M9 6V3h6v3M5 6l1 15h12l1-15m-9 4v7m4-7v7',
  settings: 'M10 3h4l1 2 2 1 2-.2 2 3.4-1.5 2v2l1.5 2-2 3.4-2-.3-2 1-1 2h-4l-1-2-2-1-2 .3-2-3.4 1.5-2v-2L3 9l2-3.4 2 .4 2-1zM15 12a3 3 0 1 1-6 0 3 3 0 0 1 6 0',
  search: 'M17 10.5a6.5 6.5 0 1 1-13 0 6.5 6.5 0 0 1 13 0M15 15l6 6',
  refresh: 'M20 10a8 8 0 0 0-14-3l-2 3m0-6v6h6M4 14a8 8 0 0 0 14 3l2-3m0 6v-6h-6',
  activity: 'M2 12h5l3-9 4 18 3-9h5',
  stop: 'M4 4h16v16H4z',
  up: 'M6 15l6-6 6 6', down: 'M6 9l6 6 6-6', right: 'M9 6l6 6-6 6',
  x: 'M6 6l12 12M6 18L18 6',
  reply: 'M9 6l-6 6 6 6v-4h3q6 0 9 5-1-10-12-10z',
  mail: 'M3 5h18v14H3zM3 6l9 7 9-7',
  check: 'M4 13l5 5L20 6',
  folder: 'M3 6a2 2 0 0 1 2-2h5l2 3h7a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2zM3 10h18',
  draft: 'M5 3h14v18H5zM9 8h6m-6 4h6m-6 4h3',
  spam: 'M12 2c3 5-2 5 3 9l2-4c10 12-5 19-11 11-4-5 1-10 2-10l1 5c4-2-1-7 3-11z',
  plus: 'M5 12h14M12 5v14',
  download: 'M7 17H6a5 5 0 1 1 1-10 6 6 0 0 1 11 2 4 4 0 0 1 0 8h-1m-5-6v10m-4-4 4 4 4-4',
  filter: 'M4 7h4m4 0h8M4 17h9m4 0h3M8 4h4v6H8zM13 14h4v6h-4z',
  copy: 'M8 8h12v13H8zM4 16V3h12',
  outbox: 'M3 6h18v13H3zM3 7l9 7 9-7M16 16h6m-2-2 2 2-2 2',
};

export type Icon = keyof typeof paths;

export function icon(name: Icon, filled = false) {
  return h('svg', { width: 17, height: 17, viewBox: '0 0 24 24', 'aria-hidden': true,
    stroke: 'currentColor', 'stroke-width': 1.7, 'stroke-linejoin': 'round', 'stroke-linecap': 'round',
    fill: filled ? 'currentColor' : 'none' }, h('path', { d: paths[name] }));
}

export function tool(name: Icon, title: string, onClick: () => void, id?: string, disabled = false) {
  return h('button', { id, class: 'compact', title, 'aria-label': title, onClick, disabled }, icon(name));
}
