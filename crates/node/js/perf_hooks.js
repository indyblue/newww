'use strict';
const { performance } = globalThis;
const { PerformanceEntry, PerformanceMark, PerformanceMeasure, PerformanceObserver } = require('internal/performance');
module.exports = {
  performance, PerformanceEntry, PerformanceMark, PerformanceMeasure, PerformanceObserver, constants: {},
  monitorEventLoopDelay: () => ({ enable: () => true, disable: () => true, reset() {}, percentile: () => 0, min: 0, max: 0, mean: 0, stddev: 0, exceeds: 0, percentiles: new Map() }),
  createHistogram: () => ({ record() {}, reset() {}, percentile: () => 0, min: 0, max: 0, mean: 0, stddev: 0, exceeds: 0, percentiles: new Map() }),
};
