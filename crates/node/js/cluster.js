'use strict';
// Every process is a primary one; there are no cluster workers.
const process = require('process');
const EventEmitter = require('events');
const { codedError } = require('internal/errors');
module.exports = Object.assign(new EventEmitter(), {
  isPrimary: true, isMaster: true, isWorker: false, workers: {}, settings: {}, SCHED_NONE: 1, SCHED_RR: 2, schedulingPolicy: 2, setupPrimary() {}, setupMaster() {}, disconnect(cb) { if (cb) process.nextTick(cb); },
  fork() { throw codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', 'cluster is not supported'); },
});
