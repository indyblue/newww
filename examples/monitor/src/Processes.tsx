import { memo, useDeferredValue, useMemo, useState } from 'react';
import { bytes } from './format';
import type { Process } from './types';

const COLUMNS: { key: keyof Process; label: string }[] = [
  { key: 'name', label: 'Name' },
  { key: 'user', label: 'User' },
  { key: 'pid', label: 'PID' },
  { key: 'cpu', label: 'CPU %' },
  { key: 'memory', label: 'Memory' },
];

export function Processes({ list }: { list: Process[] }) {
  const [sort, setSort] = useState<{ key: keyof Process; down: boolean }>({ key: 'cpu', down: true });
  const [query, setQuery] = useState('');
  const [selected, setSelected] = useState<number>();
  const search = useDeferredValue(query.toLowerCase());

  const rows = useMemo(() => {
    const order = (a: Process, b: Process) => {
      const [x, y] = [a[sort.key], b[sort.key]];
      return typeof x === 'string' ? x.localeCompare(y as string) : x - (y as number);
    };
    return list
      .filter((p) => p.name.toLowerCase().includes(search) || String(p.pid) === search)
      .sort((a, b) => (sort.down ? order(b, a) : order(a, b)) || a.pid - b.pid);
  }, [list, sort, search]);

  const target = list.find((p) => p.pid === selected);
  const end = async () => {
    if (!target || !confirm(`End ${target.name} (${target.pid})? Unsaved work may be lost.`)) return;
    await system.end(target.pid).catch((e: Error) => alert(e.message));
  };

  return (
    <section className="processes">
      <div className="bar">
        <h2>
          Processes <small>{rows.length}</small>
        </h2>
        <input type="search" placeholder="Filter" value={query} onChange={(e) => setQuery(e.target.value)} />
        <button disabled={!target} onClick={end}>
          End Process
        </button>
      </div>
      <div className="scroll">
        <table>
          <thead>
            <tr>
              {COLUMNS.map(({ key, label }) => (
                <th
                  key={key}
                  className={key}
                  aria-sort={sort.key !== key ? undefined : sort.down ? 'descending' : 'ascending'}
                  onClick={() => setSort({ key, down: sort.key === key ? !sort.down : key === 'cpu' || key === 'memory' })}
                >
                  {label}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {rows.map((p) => (
              <Row key={p.pid} {...p} selected={p.pid === selected} onSelect={setSelected} />
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}

const Row = memo(function Row({ pid, name, user, cpu, memory, selected, onSelect }: Process & { selected: boolean; onSelect(pid: number): void }) {
  return (
    <tr className={selected ? 'selected' : undefined} onClick={() => onSelect(pid)}>
      <td className="name">{name}</td>
      <td className="user">{user}</td>
      <td className="pid">{pid}</td>
      <td className="cpu">{cpu.toFixed(1)}</td>
      <td className="memory">{bytes(memory)}</td>
    </tr>
  );
});
