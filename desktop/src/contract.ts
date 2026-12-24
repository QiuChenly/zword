// Desktop IPC v1. Addresses are hex strings, never JavaScript numbers.
// invoke<string[]>('type_packs') lists available identifiers from the local manifest.
// invoke<TypeHelp[]>('type_help', {name, arch, pack}) returns at most eight exact-name candidates.
// Omit pack to include all sources and built-ins. Supplying a pack disables fallback.
export type TypeHelp = { name: string; language: string; module: string; declaration: string; doc?: string; origin: string; size?: number; alignment?: number; arch?: string; pack_id?: string }
export type Slice = { id: string; name: string; size?: number }
export type Input = { id: string; name: string; path: string; size: number; slices: Slice[] }
export type Item = { id: string; name: string; address?: string; kind: string; detail?: string; parent?: string; size?: number; accessors?: Item[] }
export type Page = { items: Item[]; total: number; next?: number; status?: string; warnings?: string[] }
export type Overview = { name: string; arch: string; format: string; traceBackend?: string; binaryId: string; status: string; counts: Record<string, number>; warnings: string[]; entry?: string }
export type GraphPin = { entry: string; artifact: string; blocks: number; instructions: number; status: string }
export type Parameter = { name: string; register: string; role: string; type?: string | null; conflict: boolean; facts: { address?: string | null; detail: string }[] }
export type Content = { title: string; address?: string; text: string; language: string; status: string; warnings: string[]; related: Item[]; fields?: Item[]; source?: string; sourceBasis?: string | null; graph?: GraphPin | null; sites?: string[][]; parameters?: Parameter[] }
export type Section = 'functions'|'strings'|'classes'|'swift'|'objc'|'qt'|'imports'|'exports'|'segments'
export type View = 'decompile'|'assembly'|'references'|'callers'|'callees'|'ir'|'bytes'|'declaration'|'trace'
// For prepare/export, send a monotonically increasing taskId within this input.
// Cancel that action with the same id, slice and taskId, plus scope. Omitting both
// scope and taskId cancels every in-flight operation on the input, across slices.
export type Request = { id: string; slice?: string; operation: 'prepare'|'list'|'view'|'export'|'cancel'|'trace'|'debug'; scope?: 'prepare'|'export'; taskId?: number; section?: Section; view?: View; item?: Item; query?: string; offset?: number; limit?: number; method?: string; graph?: GraphPin }
// invoke<Input>('open_input', {path}) path is a dropped native file path or null for the native picker.
// invoke<Overview | Page | Content | string>('analyze', {request: Request})
// prepare -> Overview, list -> Page, view -> Content, export -> string (saved folder; native picker), cancel -> string.
// When slices is empty or a single slice, omit slice. item.id is an opaque reference returned by the host.
// Errors are rejected with a plain message. No browser shell, arbitrary command or filesystem API.
