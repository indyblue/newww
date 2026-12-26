// Several pages in one window: `WebContentsView` and `View`, and the older `BrowserView`.
'use strict';

const EventEmitter = require('events');

/** A rectangle in a window that can have others inside. */
class View extends EventEmitter {
  #bounds = { x: 0, y: 0, width: 0, height: 0 };
  #visible = true;
  #color;
  #radius = 0;
  _parent = null;
  /** The window, for the outermost view. */
  _window = null;
  children = [];

  addChildView(view, index = this.children.length) {
    if (view === this || view._contains(this)) throw new Error('A view cannot be inside of itself');
    view._parent?.removeChildView(view);
    this.children.splice(index, 0, view);
    view._parent = this;
    this._changed();
  }
  removeChildView(view) {
    const i = this.children.indexOf(view);
    if (i < 0) return;
    this.children.splice(i, 1);
    view._parent = null;
    this._changed();
  }
  setBounds(bounds) {
    const old = this.#bounds;
    this.#bounds = { ...old, ...bounds };
    if (Object.keys(old).every((k) => old[k] === this.#bounds[k])) return;
    this._changed();
    this.emit('bounds-changed');
  }
  getBounds() {
    return { ...this.#bounds };
  }
  setBackgroundColor(color) {
    this.#color = color;
    this._changed();
  }
  setVisible(on) {
    this.#visible = !!on;
    this._changed();
  }
  getVisible() {
    return this.#visible;
  }
  setBorderRadius(radius) {
    this.#radius = Math.max(0, +radius || 0);
    this._changed();
  }

  _contains(view) {
    return this.children.some((v) => v === view || v._contains(view));
  }
  _changed() {
    let top = this;
    while (top._parent) top = top._parent;
    top._window?._arrange();
  }
  /** This view and what is inside, from the bottom up, in coordinates of the window. */
  _flat(left = 0, top = 0) {
    if (!this.#visible) return [];
    const { x, y, width, height } = this.#bounds;
    const own = { id: this._id ?? 0, x: left + x, y: top + y, width, height, color: this.#color, radius: this.#radius };
    return [...(own.id || own.color ? [own] : []), ...this.children.flatMap((v) => v._flat(left + x, top + y))];
  }
}

class WebContentsView extends View {
  #host;
  constructor({ webContents, webPreferences } = {}) {
    super();
    const { BrowserWindow } = require('newww');
    // A window that the user never sees; the page is drawn into another one.
    this.#host = webContents ? webContents._host() : new BrowserWindow({ webPreferences, _internal: true, view: true, width: 0, height: 0 });
    this.webContents = this.#host.webContents;
    this.#host._view = this;
    this.#host.once('closed', () => this._parent?.removeChildView(this));
  }
  get _id() {
    return this.#host.isDestroyed() ? 0 : this.#host.id;
  }
}

/** All of a window. Its own page is below the views. */
class ContentView extends View {
  constructor(window) {
    super();
    this._window = window;
  }
}

class BrowserView {
  _view;
  #auto = {};
  constructor(options) {
    this._view = new WebContentsView(options);
    this.webContents = this._view.webContents;
  }
  setBounds(bounds) {
    this._view.setBounds(bounds);
  }
  getBounds() {
    return this._view.getBounds();
  }
  setBackgroundColor(color) {
    this._view.setBackgroundColor(color);
  }
  setAutoResize(options) {
    this.#auto = options;
  }
  /** The window grew by this much. */
  _grow(dx, dy) {
    const b = this.getBounds();
    if (this.#auto.width) b.width += dx;
    if (this.#auto.height) b.height += dy;
    this.setBounds(b);
  }
}

module.exports = { View, WebContentsView, ContentView, BrowserView };
