const React = require('react');
const ReactDOM = require('react-dom');
const roots = new Map();
const lib = {
  ...React,
  name: 'React',
  h: React.createElement,
  onText: 'onChange',
  strictInputs: true,
  portalEventsBubble: true,
  createPortal: ReactDOM.createPortal,
  render(v, root) {
    if (!roots.has(root)) roots.set(root, require('react-dom/client').createRoot(root));
    roots.get(root).render(v);
  },
  unmount(root) {
    roots.get(root).unmount();
    roots.delete(root);
  },
};
