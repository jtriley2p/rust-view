import { type CSSProperties, type ReactNode, memo, useState } from 'react'
import { Input } from './flint'
import { flip } from './items'
import type { Crate, File } from './report'

/** A shape's class letters and their names, as the key lists them. Their colours are in app.css. */
const CLASSES = [
  ['k', 'Keyword'],
  ['t', 'Type'],
  ['i', 'Identifier'],
  ['l', 'Literal'],
  ['p', 'Delimiter'],
  ['a', 'Attribute'],
  ['d', 'Doc comment'],
  ['c', 'Comment'],
] as const
/** Widths in px a column can take; it is twice as tall. The last is the size of code as read. */
const SCALES = [1, 2, 3, 4, 6, 8]
/** Lines drawn as one block, which the browser skips while it is out of view. */
const CHUNK = 64

/** A file's shape: a block for each run of one class, set in from the last by the blank columns between them. */
const Shape = memo(function Shape({ shape }: { shape: string[] }) {
  const chunks = Array.from({ length: Math.ceil(shape.length / CHUNK) }, (_, i) => shape.slice(i * CHUNK, (i + 1) * CHUNK))
  return chunks.map((lines, i) => (
    <div key={i} className="lines" style={{ '--rows': lines.length } as CSSProperties}>
      {lines.map((line, j) => {
        let end = 0
        return (
          <div key={j} className="line">
            {[...line.matchAll(/(\S)\1*/g)].map(run => {
              const style = { '--n': run[0].length, '--g': run.index - end } as CSSProperties
              end = run.index + run[0].length
              return <i key={run.index} className={`q-${run[1]}`} style={style} />
            })}
          </div>
        )
      })}
    </div>
  ))
})

const count = (n: number) => `${n} ${n === 1 ? 'line' : 'lines'}`

/** A directory of the file tree; a crate at its top. Its id is its path from the crate's name. */
type Dir = { id: string; label: string; dirs: Dir[]; files: { file: File; label: string }[] }

/** A file's path from its crate's directory, in parts. */
const parts = (crate: Crate, file: File) =>
  (file.path.startsWith(`${crate.path}/`) ? file.path.slice(crate.path.length + 1) : file.path).split('/')

/** Each crate's files whose path has `wanted` in it, as a tree: a directory's own directories, then its files. */
const tree = (crates: Crate[], wanted: string): Dir[] => {
  const sorted = (dir: Dir): Dir => {
    dir.dirs.sort((a, b) => a.label.localeCompare(b.label)).forEach(sorted)
    dir.files.sort((a, b) => a.label.localeCompare(b.label))
    return dir
  }
  return crates
    .map(crate => {
      const top: Dir = { id: crate.name, label: crate.name, dirs: [], files: [] }
      for (const file of crate.files) {
        if (!file.path.toLowerCase().includes(wanted)) continue
        const names = parts(crate, file)
        const label = names.pop() ?? ''
        let dir = top
        for (const name of names) {
          const id = `${dir.id}/${name}`
          let next = dir.dirs.find(d => d.id === id)
          if (!next) dir.dirs.push(next = { id, label: name, dirs: [], files: [] })
          dir = next
        }
        dir.files.push({ file, label })
      }
      return sorted(top)
    })
    .filter(top => top.dirs.length + top.files.length > 0)
}

/** The ids of the directories around `file`, its crate first. */
const around = (crate: Crate, file: File): string[] => {
  const names = [crate.name, ...parts(crate, file).slice(0, -1)]
  return names.map((_, i) => names.slice(0, i + 1).join('/'))
}

/** The file to open first: the top crate's entry point, a library's before a binary's. */
const entry = (crates: Crate[]): { crate: Crate; file: File } | undefined => {
  const crate = crates.find(c => c.files.length > 0)
  if (!crate) return undefined
  const roots = crate.files.filter(f => f.path === f.root)
  const at = (path: string) => roots.find(f => parts(crate, f).join('/') === path)
  const file = at('src/lib.rs') ?? at('src/main.rs') ?? roots[0] ?? crate.files[0]
  return file && { crate, file }
}

export function Squint({ crates }: { crates: Crate[] }) {
  const [picked, setPicked] = useState<string | null>(null)
  /** The directories opened, once one has been opened or closed by hand. */
  const [opened, setOpened] = useState<ReadonlySet<string> | null>(null)
  const [query, setQuery] = useState('')
  const [scale, setScale] = useState(3)

  const found = crates.flatMap(crate => crate.files.filter(f => f.path === picked).map(file => ({ crate, file })))[0] ?? entry(crates)
  if (!found) return <p className="small muted">The loaded reports have no files.</p>
  const { file } = found

  const wanted = query.trim().toLowerCase()
  const roots = tree(crates, wanted)
  /** Until then, the tree is open down to the file on show. */
  const open = opened ?? new Set(around(found.crate, file))
  const width = SCALES[scale] ?? 4
  /** Shows `f`, and keeps the tree open down to it: a filter can list a file whose directory is closed. */
  const pick = (f: File) => {
    const crate = crates.find(c => c.files.includes(f))
    setPicked(f.path)
    if (opened && crate) setOpened(new Set([...opened, ...around(crate, f)]))
  }
  /** A directory of the tree: opened, it lists its directories, then its files. A filter opens every one it leaves. */
  const branch = (dir: Dir): ReactNode => {
    const on = wanted !== '' || open.has(dir.id)
    return (
      <li key={dir.id}>
        <button type="button" className="code" aria-expanded={on} onClick={() => wanted === '' && setOpened(flip(open, dir.id))}>
          <span className="mark">{on ? '−' : '+'}</span>
          <span>{dir.label}</span>
        </button>
        {on && (
          <ul>
            {dir.dirs.map(branch)}
            {dir.files.map(({ file: f, label }) => (
              <li key={f.path}>
                <button type="button" className="code leaf" aria-current={f === file || undefined} onClick={() => pick(f)}>
                  <span>{label}</span>
                  <span className="count">{f.shape.length}</span>
                </button>
              </li>
            ))}
          </ul>
        )}
      </li>
    )
  }

  return (
    <>
      <div className="stage">
        {/* keyed by file, so a new one opens at its top */}
        <div
          key={file.path}
          className="squint"
          role="img"
          aria-label={`Shape of ${file.path}, ${count(file.shape.length)}`}
          style={{ '--cw': `${width}px` } as CSSProperties}
        >
          {file.shape.length === 0 ? <p className="small muted">This file is empty.</p> : <Shape shape={file.shape} />}
        </div>
      </div>

      <aside className="panel" aria-label="Files and key">
        <section>
          <h2 className="label">Open file</h2>
          <div aria-live="polite">
            <div className="code name">{file.path}</div>
            <div className="small muted">{count(file.shape.length)}</div>
          </div>
          <label className="field">
            <span className="between">
              <span className="label">Scale</span>
              <span className="code">{Math.round(width / 0.08)}%</span>
            </span>
            <input
              className="range"
              type="range"
              min={0}
              max={SCALES.length - 1}
              value={scale}
              onChange={e => setScale(Number(e.target.value))}
            />
          </label>
          <ul className="plain swatches small">
            {CLASSES.map(([letter, name]) => (
              <li key={letter} className="keyed">
                <i className={`q-${letter}`} />
                {name}
              </li>
            ))}
          </ul>
        </section>

        <section>
          <h2 className="heading">Files</h2>
          <Input label="Filter" type="search" placeholder="Path" value={query} onChange={e => setQuery(e.target.value)} />
          {roots.length === 0 && <p className="small muted">No file's path has that in it.</p>}
          <ul className="outline">{roots.map(branch)}</ul>
        </section>
      </aside>
    </>
  )
}
