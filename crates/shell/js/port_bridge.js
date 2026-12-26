// Message ports between processes: each side keeps one end of a channel, and passes on what comes.
'use strict';

/**
 * `send(packet)` brings plain data to the other side, whose `receive` takes it. `deliver(data, ports)`
 * gets the messages that are not for a port. The two sides count from different numbers.
 */
function bridge(first, send, deliver) {
  const held = new Map();
  let next = first;
  const hold = (id, port) => {
    held.set(id, port);
    port.addEventListener('message', (e) => post(e.data, e.ports, id));
    port.addEventListener('close', () => held.delete(id) && send({ to: id, closed: true }));
    port.start();
  };
  function post(data, ports, to = 0) {
    const ids = ports.map((port) => {
      const id = next;
      next += 2;
      hold(id, port);
      return id;
    });
    send({ to, data, ports: ids });
  }
  function receive({ to, data, ports, closed }) {
    const port = held.get(to);
    if (closed) {
      held.delete(to);
      port?.close();
      return;
    }
    const made = ports.map((id) => {
      const { port1, port2 } = new MessageChannel();
      hold(id, port1);
      return port2;
    });
    if (to === 0) deliver(data, made);
    else port?.postMessage(data, made);
  }
  function end() {
    for (const port of held.values()) port.close();
    held.clear();
  }
  return { post, receive, end };
}

module.exports = { bridge };
