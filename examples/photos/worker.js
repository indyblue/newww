// Counts how often each level of red, green and blue occurs in the pixels of a picture.
onmessage = ({ data: { id, pixels } }) => {
  const counts = [0, 1, 2].map(() => new Uint32Array(256));
  const [red, green, blue] = counts;
  for (let i = 0; i < pixels.length; i += 4) {
    red[pixels[i]]++;
    green[pixels[i + 1]]++;
    blue[pixels[i + 2]]++;
  }
  postMessage({ id, counts }, counts.map((c) => c.buffer));
};
