'use strict';
module.exports = { createTracing: ({ categories }) => ({ enabled: false, categories: categories.join(','), enable() {}, disable() {} }), getEnabledCategories: () => undefined };
