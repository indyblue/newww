'use strict';
const process = require('process');
const notSupported = () => { throw require('internal/errors').codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', 'Not supported by this engine'); };
const memory = () => process.memoryUsage().rss;
module.exports = {
  getHeapStatistics: () => { const m = memory(); return { total_heap_size: m, total_heap_size_executable: 0, total_physical_size: m, total_available_size: 2 ** 32, used_heap_size: m, heap_size_limit: 2 ** 32, malloced_memory: 0, peak_malloced_memory: 0, does_zap_garbage: 0, number_of_native_contexts: 1, number_of_detached_contexts: 0, external_memory: 0 }; },
  getHeapCodeStatistics: () => ({ code_and_metadata_size: 0, bytecode_and_metadata_size: 0, external_script_source_size: 0, cpu_profiler_metadata_size: 0 }),
  GCProfiler: class GCProfiler { start() {} stop() { return { version: 1, startTime: 0, endTime: 0, statistics: [] }; } },
  stopCoverage() {}, takeCoverage() {}, setHeapSnapshotNearHeapLimit() {},
  getHeapSpaceStatistics: () => [], setFlagsFromString() {}, cachedDataVersionTag: () => 0, startupSnapshot: { isBuildingSnapshot: () => false },
  ...require('internal/serialize'),
  writeHeapSnapshot: notSupported, getHeapSnapshot: notSupported,
};
