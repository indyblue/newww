let count = 0;
function bump(by) {
  count += by;
  document.getElementById('p').textContent = `count ${count}`;
  return count;
}
console.warn('page loaded');
