// WebSocket for pages that are debugged: tells the client about messages.
const { WebSocket: Plain } = native.require('internal/websocket');
const { bytesOf } = native.require('internal/blob');
const { Buffer } = native.require('buffer');

const frame = async data => {
  if (typeof data === 'string') return { opcode: 1, mask: false, payloadData: data };
  const bytes = bytesOf(data instanceof Blob ? data : new Blob([data]));
  return { opcode: 2, mask: false, payloadData: Buffer.from(bytes).toString('base64') };
};

class WebSocket extends Plain {
  #tell = () => {};
  constructor(...args) {
    super(...args);
    const id = native.requestId();
    if (!id) return;
    const tell = this.#tell = (method, params) => native.tell(method, JSON.stringify({ requestId: id, ...params }));
    tell('webSocketCreated', { url: this.url });
    tell('webSocketWillSendHandshakeRequest', { wallTime: Date.now() / 1000, request: { headers: {} } });
    this.addEventListener('open', () => tell('webSocketHandshakeResponseReceived', { response: { status: 101, statusText: 'Switching Protocols', headers: this.protocol ? { 'Sec-WebSocket-Protocol': this.protocol } : {} } }));
    this.addEventListener('message', async e => tell('webSocketFrameReceived', { response: await frame(e.data) }));
    this.addEventListener('error', e => tell('webSocketFrameError', { errorMessage: String(e.message) }));
    this.addEventListener('close', () => tell('webSocketClosed', {}));
  }
  send(data) {
    super.send(data);
    if (this.readyState === 1) frame(data).then(response => this.#tell('webSocketFrameSent', { response }));
  }
}
return { WebSocket };
