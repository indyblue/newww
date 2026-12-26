const lib = {
  ...preact,
  ...preactHooks,
  name: 'Preact',
  onText: 'onInput',
  unmount: root => preact.render(null, root),
  // Portals live in preact/compat; this is their core.
  createPortal: (child, container) => preact.h(Portal, { child, container }),
};
function Portal({ child, container }) {
  preactHooks.useLayoutEffect(() => {
    preact.render(child, container);
    return () => preact.render(null, container);
  });
  return null;
}
