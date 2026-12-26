import { useEffect, useState } from 'react';
import { Chart } from './Chart';
import { bytes, percent, time } from './format';
import { Processes } from './Processes';
import type { Machine, Sample } from './types';

const HISTORY = 60;

/** Takes a sample every second; the newest is last. */
function useSamples(): Sample[] {
  const [samples, setSamples] = useState<Sample[]>([]);
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout>;
    let stopped = false;
    const next = async () => {
      const sample = await system.sample();
      if (stopped) return;
      // Only the newest list of processes is of interest.
      setSamples((old) => [...old.slice(1 - HISTORY).map((s) => ({ ...s, processes: [] })), sample]);
      timer = setTimeout(next, 1000);
    };
    next();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, []);
  return samples;
}
const average = (list: number[]) => list.reduce((a, b) => a + b, 0) / (list.length || 1);

export function App() {
  const samples = useSamples();
  const [machine, setMachine] = useState<Machine>();
  useEffect(() => void system.machine().then(setMachine), []);
  const now = samples.at(-1);
  if (!now || !machine) return <p className="loading">Measuring…</p>;

  return (
    <>
      <header>
        <h1>{machine.host}</h1>
        <p>
          {machine.system} · up {time(now.uptime)} · load {now.load.map((l) => l.toFixed(2)).join(' ')}
        </p>
      </header>
      <section className="cards">
        <article>
          <h2>
            Processor <b>{percent(average(now.cores))}</b>
          </h2>
          <Chart values={samples.map((s) => average(s.cores))} length={HISTORY} color="#5b9dff" />
          <div className="cores" title={machine.cpu}>
            {now.cores.map((load, i) => (
              <i key={i} style={{ '--load': load } as React.CSSProperties} />
            ))}
          </div>
        </article>
        <article>
          <h2>
            Memory <b>{percent(now.memory.used / now.memory.total)}</b>
          </h2>
          <Chart values={samples.map((s) => s.memory.used / s.memory.total)} length={HISTORY} color="#c58bff" />
          <p>
            {bytes(now.memory.used)} of {bytes(now.memory.total)}
          </p>
        </article>
      </section>
      <Processes list={now.processes} />
    </>
  );
}
