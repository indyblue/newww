// Modules that apps name while they start, but that do nothing here. They say so: through a
// rejection, an `error` event or a warning, never by pretending.
'use strict';

const EventEmitter = require('events');

const unsupported = (what) => Object.assign(new Error(`${what} is not supported by newww`), { code: 'ERR_NOT_SUPPORTED' });
const reject = (what) => async () => {
  throw unsupported(what);
};

let reporting = null;
const parameters = {};
const crashReporter = {
  start(options = {}) {
    if (options.uploadToServer !== false && !options.submitURL) throw new Error('submitURL must be specified when uploadToServer is true');
    if (!reporting) process.emitWarning('crashReporter collects no reports in newww', 'NotSupportedWarning');
    reporting = options;
    Object.assign(parameters, options.extra);
  },
  getLastCrashReport: () => null,
  getUploadedReports: () => [],
  getUploadToServer: () => false,
  setUploadToServer() {},
  addExtraParameter(key, value) {
    parameters[key] = String(value);
  },
  removeExtraParameter(key) {
    delete parameters[key];
  },
  getParameters: () => ({ ...parameters }),
};

class AutoUpdater extends EventEmitter {
  #url = '';
  setFeedURL(options) {
    this.#url = typeof options === 'string' ? options : String(options.url);
  }
  getFeedURL() {
    return this.#url;
  }
  /** As Electron does on Linux: an `error` event, which is only a warning if nobody listens. */
  checkForUpdates() {
    const e = unsupported('autoUpdater');
    process.nextTick(() => (this.listenerCount('error') ? this.emit('error', e, e.message) : process.emitWarning(e.message, 'NotSupportedWarning')));
  }
  quitAndInstall() {
    throw new Error('No update available, cannot quit and install');
  }
}

/** Electron has more only on macOS and Windows, and apps ask for the platform first. */
const systemPreferences = Object.assign(new EventEmitter(), {
  /** Blue, as the desktops do not tell. */
  getAccentColor: () => '3584e4ff',
  getAnimationSettings: () => ({ shouldRenderRichAnimation: true, scrollAnimationsEnabledBySystem: true, prefersReducedMotion: false }),
});

const desktopCapturer = { getSources: reject('desktopCapturer') };
const netLog = { currentlyLogging: false, startLogging: reject('netLog'), stopLogging: reject('netLog') };
const contentTracing = {
  getCategories: async () => [],
  startRecording: reject('contentTracing'),
  stopRecording: reject('contentTracing'),
  getTraceBufferUsage: async () => ({ value: 0, percentage: 0 }),
};

module.exports = { crashReporter, autoUpdater: new AutoUpdater(), systemPreferences, desktopCapturer, netLog, contentTracing };
