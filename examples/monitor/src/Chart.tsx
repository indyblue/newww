import { useId } from 'react';

const WIDTH = 300;
const HEIGHT = 80;

/** Line chart of values from 0 to 1, filled below. */
export function Chart({ values, length, color }: { values: number[]; length: number; color: string }) {
  const id = useId();
  const x = (i: number) => WIDTH - ((values.length - 1 - i) * WIDTH) / (length - 1);
  const y = (v: number) => HEIGHT - 2 - v * (HEIGHT - 4);
  const line = values.map((v, i) => `${i ? 'L' : 'M'}${x(i).toFixed(1)} ${y(v).toFixed(1)}`).join('');
  return (
    <svg className="chart" viewBox={`0 0 ${WIDTH} ${HEIGHT}`} preserveAspectRatio="none">
      <defs>
        <linearGradient id={id} x1="0" y1="0" x2="0" y2="1">
          <stop offset="0" stopColor={color} stopOpacity="0.45" />
          <stop offset="1" stopColor={color} stopOpacity="0.02" />
        </linearGradient>
      </defs>
      {[0.25, 0.5, 0.75].map((v) => (
        <path key={v} className="grid" d={`M0 ${y(v)}H${WIDTH}`} />
      ))}
      <path d={`${line}L${WIDTH} ${HEIGHT}L${x(0)} ${HEIGHT}Z`} fill={`url(#${id})`} />
      <path d={line} fill="none" stroke={color} strokeWidth="1.5" vectorEffect="non-scaling-stroke" />
    </svg>
  );
}
