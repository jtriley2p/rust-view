// Types and loading for the CLI's report (crates/core/spec/report.schema.json).

export const VERSION = 1

/** Every count at zero: the shape reports are checked against and the seed for sums. */
export const ZERO = {
  files: 0,
  lines: { code: 0, test: 0, doc: 0, comment: 0, blank: 0 },
  tests: { count: 0, ignored: 0 },
  items: {
    struct: 0, enum: 0, union: 0, trait: 0, impl: 0, fn: 0, method: 0,
    const: 0, static: 0, type: 0, mod: 0, macro: 0,
  },
  functional: { closures: 0, combinators: 0, higher_order_fns: 0 },
  suppressions: { todo: 0, unimplemented: 0, unreachable: 0, allow: 0 },
  error_handling: { unwrap: 0, expect: 0, panic: 0, propagate: 0 },
}

export type Totals = typeof ZERO
export const KINDS = ['struct', 'enum', 'union', 'trait', 'fn', 'const', 'static', 'type', 'macro'] as const
export type Kind = (typeof KINDS)[number]
/** A named item; `module` extends the file's by any inline modules around it. */
export type Definition = { name: string; kind: Kind; module: string; public: boolean }
/** Names the file takes from another module of its target. `*` is a glob. */
export type Import = { module: string; file: string; names: string[] }
/** A name in a module; `file` is null outside the crate. */
export type Place = { module: string; file: string | null; name: string }
/** A `pub use` name. The first hop of `trace` is where it is taken from; `end` is how the last one ends. */
export type Reexport = { name: string; trace: Place[]; end: 'definition' | 'external' | 'unresolved' }
export const MODES = ['move', 'read', 'mut'] as const
export type Mode = (typeof MODES)[number]
/** A type a flow takes or gives, and how: by value, by `&`, or by `&mut`. */
export type Port = { type: Place; by: Mode; error: boolean; channel: boolean }
/**
 * A fn, a conversion impl, or a field holding a channel end, and the types whose values pass through it.
 * A `mut` input is changed in place, so values pass into it too.
 */
export type Flow = { name: string; module: string; kind: 'fn' | 'convert' | 'field'; inputs: Port[]; outputs: Port[] }
export type File = Omit<Totals, 'files'> & {
  path: string
  module: string
  /** Root file of the file's target; module paths are unique within a target only. */
  root: string
  definitions: Definition[]
  imports: Import[]
  reexports: Reexport[]
  flows: Flow[]
}
export type Dependency = {
  name: string
  req: string | null
  kind: 'normal' | 'dev' | 'build'
  source: 'registry' | 'path' | 'git'
}
/**
 * A node of a crate's resolved dependency graph, with what its manifest says of it. `dependencies` name other
 * packages of the same crate, and `features` maps every declared feature to whether the graph enables it.
 */
export type Package = {
  name: string
  version: string
  source: Dependency['source']
  description: string | null
  license: string | null
  authors: string[]
  keywords: string[]
  categories: string[]
  /** The URLs are as a third party wrote them; link only an http(s) one. */
  repository: string | null
  homepage: string | null
  documentation: string | null
  features: Record<string, boolean>
  dependencies: { name: string; version: string; kind: Dependency['kind'] }[]
}
export type Crate = {
  name: string
  version: string
  path: string
  totals: Totals
  dependencies: Dependency[]
  packages: Package[]
  files: File[]
}

export type LoadError =
  | { kind: 'read'; file: string }
  | { kind: 'parse'; file: string }
  | { kind: 'version'; file: string; found: unknown }
  | { kind: 'shape'; file: string; at: string }

export const describe = (e: LoadError): string => {
  switch (e.kind) {
    case 'read': return `${e.file} could not be read. Run rust-view on the project again.`
    case 'parse': return `${e.file} is not JSON. Drop a report written by the rust-view CLI.`
    case 'version': return `${e.file} is schema version ${String(e.found)}. Regenerate it with a CLI that writes version ${VERSION}.`
    case 'shape': return `${e.file} does not match the report schema at ${e.at}. Regenerate it with the current CLI.`
  }
}

type Json = Record<string, unknown>
const isObject = (v: unknown): v is Json => typeof v === 'object' && v !== null && !Array.isArray(v)

/** The first path where `v` lacks a count that `shape` has, if any. A count is a whole number, zero or more. */
const mismatch = (v: unknown, shape: object, at: string): string | null => {
  if (!isObject(v)) return at
  for (const [key, want] of Object.entries(shape)) {
    const here = `${at}.${key}`
    const bad = typeof want === 'number'
      ? (Number.isInteger(v[key]) && (v[key] as number) >= 0 ? null : here)
      : mismatch(v[key], want, here)
    if (bad) return bad
  }
  return null
}

const { files: _, ...FILE_ZERO } = ZERO

// The values of the enums the types above spell out.
const ENDS: Reexport['end'][] = ['definition', 'external', 'unresolved']
const FLOWS: Flow['kind'][] = ['fn', 'convert', 'field']
const USES: Dependency['kind'][] = ['normal', 'dev', 'build']
const SOURCES: Dependency['source'][] = ['registry', 'path', 'git']

const strings = (v: Json, ...keys: string[]) => keys.every(k => typeof v[k] === 'string')
/** As `strings`, for keys that may hold null. */
const nullable = (v: Json, ...keys: string[]) => keys.every(k => v[k] === null || typeof v[k] === 'string')
const texts = (v: unknown) => Array.isArray(v) && v.every(x => typeof x === 'string')
const among = (v: unknown, values: readonly unknown[]) => values.includes(v)
const each = (v: unknown, ok: (x: Json) => boolean) => Array.isArray(v) && v.every(x => isObject(x) && ok(x))
const place = (v: unknown) => isObject(v) && strings(v, 'module', 'name') && nullable(v, 'file')
const port = (v: Json) => place(v.type) && among(v.by, MODES) && typeof v.error === 'boolean' && typeof v.channel === 'boolean'
const named = (f: unknown): f is Json =>
  isObject(f)
  && strings(f, 'path', 'module', 'root')
  && each(f.definitions, d => strings(d, 'name', 'module') && among(d.kind, KINDS) && typeof d.public === 'boolean')
  && each(f.imports, i => strings(i, 'module', 'file') && texts(i.names))
  && each(f.reexports, r => strings(r, 'name') && among(r.end, ENDS) && each(r.trace, place))
  && each(f.flows, x => strings(x, 'name', 'module') && among(x.kind, FLOWS) && each(x.inputs, port) && each(x.outputs, port))

const versioned = (v: unknown) => isObject(v) && typeof v.name === 'string' && typeof v.version === 'string'
const declared = (d: unknown) =>
  isObject(d) && strings(d, 'name') && nullable(d, 'req') && among(d.kind, USES) && among(d.source, SOURCES)
const packaged = (p: unknown) =>
  isObject(p) && versioned(p) && each(p.dependencies, d => versioned(d) && among(d.kind, USES))
  && among(p.source, SOURCES) && nullable(p, 'description', 'license', 'repository', 'homepage', 'documentation')
  && [p.authors, p.keywords, p.categories].every(texts)
  && isObject(p.features) && Object.values(p.features).every(on => typeof on === 'boolean')

/** The crates of one parsed report, or the first place it departs from the schema. */
const crates = (file: string, report: unknown): Crate[] | LoadError => {
  if (!isObject(report)) return { kind: 'shape', file, at: 'the top level' }
  if (report.version !== VERSION) return { kind: 'version', file, found: report.version }
  if (!Array.isArray(report.crates)) return { kind: 'shape', file, at: 'crates' }
  for (const [i, c] of report.crates.entries()) {
    const at = `crates[${i}]`
    if (!isObject(c) || !versioned(c) || typeof c.path !== 'string') return { kind: 'shape', file, at }
    if (!Array.isArray(c.files) || !Array.isArray(c.dependencies) || !Array.isArray(c.packages)) return { kind: 'shape', file, at }
    const bad = mismatch(c.totals, ZERO, `${at}.totals`)
      ?? c.files
        .map((f, j) => {
          const here = `${at}.files[${j}]`
          return named(f) ? mismatch(f, FILE_ZERO, here) : here
        })
        .find(Boolean)
      ?? c.packages
        .map((p, j) => (packaged(p) ? null : `${at}.packages[${j}]`))
        .find(Boolean)
      ?? c.dependencies
        .map((d, j) => (declared(d) ? null : `${at}.dependencies[${j}]`))
        .find(Boolean)
    if (bad) return { kind: 'shape', file, at: bad }
  }
  return report.crates as Crate[]
}

/** Reports in `text`: one JSON document, or one per line as the CLI prints to stdout. */
const documents = (text: string): unknown[] | null => {
  try {
    return [JSON.parse(text)]
  } catch {
    try {
      return text.split('\n').filter(line => line.trim()).map(line => JSON.parse(line))
    } catch {
      return null
    }
  }
}

export type Loaded = { crates: Crate[]; errors: LoadError[] }

/** Merges parsed reports; `docs` is `null` for a source that could not be read. A crate listed twice keeps its last report. */
export const merge = (sources: { name: string; docs: unknown[] | null }[]): Loaded => {
  const byName = new Map<string, Crate>()
  const errors: LoadError[] = []
  for (const { name, docs } of sources) {
    if (!docs) errors.push({ kind: 'read', file: name })
    for (const doc of docs ?? []) {
      const found = crates(name, doc)
      if (Array.isArray(found)) found.forEach(c => byName.set(c.name, c))
      else errors.push(found)
    }
  }
  return { crates: [...byName.values()], errors }
}

/** Merges every report in the given files' text. */
export const load = (inputs: { name: string; text: string | null }[]): Loaded => {
  const errors: LoadError[] = []
  const sources = inputs.map(({ name, text }) => {
    const docs = text === null ? null : documents(text)
    if (text !== null && !docs?.length) errors.push({ kind: 'parse', file: name })
    return { name, docs: text === null ? null : docs ?? [] }
  })
  const merged = merge(sources)
  return { crates: merged.crates, errors: [...errors, ...merged.errors] }
}

const add = <T>(a: T, b: T): T =>
  typeof a === 'number'
    ? ((a + (b as number)) as T)
    : (Object.fromEntries(Object.entries(a as object).map(([k, v]) => [k, add(v, (b as Json)[k])])) as T)

export const sum = (totals: Totals[]): Totals => totals.reduce(add, ZERO)
