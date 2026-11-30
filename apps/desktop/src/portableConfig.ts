import type { PhpConfiguration, WorkerProfile, WorkerSettings } from './projectOperations'

export interface PortableReview {
  daemon_id: string
  revision: number
  source_hash: string
  configuration_hash: string
}

export type PortableOutcome = 'applied' | 'source_acknowledged' | 'unchanged' | 'detached'

export type Source =
  | { state: 'missing' }
  | { state: 'invalid'; reason: string; field: string | null }
  | { state: 'unattached' | 'changed' | 'unchanged'; hash: string }

type Provider = PhpConfiguration['provider']
type WatchRules = { include: string[]; exclude: string[] }
type Watch = WatchRules & { enabled: boolean }
type Scheduler = Pick<WorkerSettings, 'enabled' | 'crash_restart' | 'graceful_stop_seconds'>
export type FileWorker = Omit<WorkerSettings, 'notifications'> & { key: string; instances: number }

export interface PortableStatus {
  source: Source
  effective: {
    project: {
      id: string
      revision: number
      name: string
      provider: Provider
      config_owner: 'local' | 'file'
      php_override: string | null
      watch_enabled: boolean
      watch_rules: WatchRules
    }
    workers: WorkerProfile[]
    scheduler: (Scheduler & { revision: number }) | null
    attachment: {
      source_hash: string | null
      workers: { id: string; key: string | null; retired: boolean }[]
      scheduler_retired: boolean
    }
    configuration_hash: string
  }
}

export type Manifest = {
  name: string
  php: { provider: Provider }
  workers: FileWorker[]
  scheduler: Scheduler | null
  watch: Watch
}

export interface PortablePreview {
  source: Source
  effective: PortableStatus['effective'] | null
  manifest: Manifest | null
  workers: { effect: 'add' | 'adopt' | 'update' | 'retire' | 'restore' | 'keep'; id: string | null; key: string | null; name: string }[]
  review: PortableReview | null
  blockers: string[]
}

const providerLabel = (provider: Provider) => provider === 'herd' ? 'Laravel Herd' : 'System PHP'
const enabled = (value: boolean) => value ? 'Enabled' : 'Disabled'
const restart = { never: 'Never', on_failure: 'On failure', always: 'Always', on_change: 'On change' }
const listsMatch = (a: readonly string[], b: readonly string[]) =>
  a.length === b.length && a.every((value, index) => value === b[index])
const entries = (label: string, values: readonly string[], empty: string) => values.length
  ? values.map((value) => `${label} · ${JSON.stringify(value)}`)
  : [`${label} · ${empty}`]
const capacity = (instances: number) => `${instances} ${instances === 1 ? 'instance' : 'instances'}`
const retired = 'Retired · History kept'

const sourceError: Record<string, string> = {
  unsupported_version: 'This file uses an unsupported format version.',
  invalid_schema: 'Check the JSON syntax and fields.',
  source_too_large: 'The file exceeds the 32 KiB size limit.',
  source_not_regular: 'Use a regular file in the registered project root.',
  source_unreadable: 'Check the file permissions and use a regular file in the project root.',
  source_changed_during_read: 'The file changed while being read. Check again.',
  root_unavailable: 'Check that the registered project root is available.',
  invalid_project_root: 'Check that the project root still contains artisan.',
  invalid_watch_rules: 'Check the watch globs and use paths relative to the project.',
  invalid_or_duplicate_key: 'Use a unique, valid key for each worker.',
  duplicate_profile_name: 'Use distinct worker display names.',
  too_many_profiles: 'Declare at most 32 worker profiles.',
  project_capacity: 'Reduce enabled worker instances and scheduler capacity to 32 or fewer.',
  unsafe_symbolic_identifier: 'Use symbolic Laravel connection and queue names.',
  profile_limit: 'Check the worker instance count and graceful stop timeout.',
}

export function invalidSourceMessage(source: Source) {
  if (source.state !== 'invalid') return ''
  return [sourceError[source.reason] ?? 'Check the file against the v1 configuration format.', source.field].filter(Boolean).join(' · ')
}

const blockers: Record<string, string> = {
  workers_running_intent: 'Stop workers in Overview, wait for cleanup, then review again.',
  scheduler_running_intent: 'Stop the scheduler in Overview, wait for cleanup, then review again.',
  worker_cleanup_pending: 'Wait for worker cleanup to finish, then review again.',
  scheduler_cleanup_pending: 'Wait for scheduler cleanup to finish, then review again.',
  ambiguous_profile_adoption: 'Rename duplicate local profiles in Workers before attaching this file.',
  retained_profile_limit: 'Reuse existing portable keys or reduce the number of new profiles.',
  watch_capacity: 'The daemon has reached its watcher limit. Reduce active watchers before applying.',
  invalid_project_root: sourceError.invalid_project_root,
}

export function blockerMessage(reason: string) {
  return blockers[reason] ?? 'The daemon cannot apply this configuration right now. Review it again after checking daemon status.'
}

interface Row { key: string; setting: string; current: string[]; proposed: string[] }

function workerFields(worker: Omit<WorkerSettings, 'notifications'>, instances: number) {
  return {
    Name: worker.name,
    State: worker.enabled,
    Capacity: instances,
    Connection: worker.connection,
    Queues: worker.queues,
    Sleep: worker.sleep_seconds,
    Timeout: worker.timeout_seconds,
    Grace: worker.graceful_stop_seconds,
    Tries: worker.tries,
    'Crash restart': worker.crash_restart,
    'Code restart': worker.code_restart,
  }
}

type Fields = ReturnType<typeof workerFields>
type Field = keyof Fields

function fieldMatches(a: Fields[Field], b: Fields[Field]) {
  return Array.isArray(a) && Array.isArray(b) ? listsMatch(a, b) : a === b
}

function describeWorker(fields: Fields, keys: Field[]) {
  return keys.flatMap((field) => {
    switch (field) {
      case 'Queues': return entries('Queue', fields.Queues, 'Connection default')
      case 'State': return [enabled(fields.State)]
      case 'Capacity': return [`Capacity · ${capacity(fields.Capacity)}`]
      case 'Sleep': case 'Timeout': case 'Grace': return [`${field} · ${fields[field]}s`]
      case 'Crash restart': case 'Code restart': return [`${field} · ${restart[fields[field]]}`]
      default: return [`${field} · ${fields[field]}`]
    }
  })
}

const schedulerFields = (value: Scheduler) => [
  enabled(value.enabled), `Crash restart · ${restart[value.crash_restart]}`, `Grace · ${value.graceful_stop_seconds}s`,
]
const watchFields = (value: Watch) => [
  enabled(value.enabled),
  ...entries('Include', value.include, 'Default rules'),
  ...entries('Exclude', value.exclude, 'Default exclusions only'),
]

export function reviewRows(preview: PortablePreview): Row[] {
  const { effective, manifest } = preview
  if (!effective || !manifest) return []
  const { project, scheduler, attachment } = effective
  const rows: Row[] = []
  function add(setting: string, current: string[], proposed: string[]) {
    rows.push({ key: setting, setting, current, proposed })
  }
  if (project.name !== manifest.name) add('Display name', [project.name], [manifest.name])
  if (project.provider !== manifest.php.provider) {
    add('PHP provider', [providerLabel(project.provider)], [providerLabel(manifest.php.provider)])
  }
  const currentWorkers = new Map(effective.workers.map((worker) => [worker.id, worker]))
  const fileWorkers = new Map(manifest.workers.map((worker) => [worker.key, worker]))
  for (const change of preview.workers) {
    if (change.effect === 'keep') continue
    const before = change.id ? currentWorkers.get(change.id) : undefined
    const after = change.key ? fileWorkers.get(change.key) : undefined
    const current = before ? workerFields(before, before.desired_instances) : undefined
    const proposed = after ? workerFields(after, after.instances) : undefined
    const keys = Object.keys(proposed ?? {}) as Field[]
    const changed = current && proposed && change.effect === 'update'
      ? keys.filter((field) => !fieldMatches(current[field], proposed[field]))
      : keys
    const previous = change.effect === 'restore' ? [retired]
      : current ? change.effect === 'retire' ? [enabled(current.State), capacity(current.Capacity)] : describeWorker(current, changed)
        : ['Not configured']
    const next = change.effect === 'retire' ? [retired] : proposed ? describeWorker(proposed, changed) : []
    if (change.effect === 'adopt') next.unshift('Adopt existing profile · History kept')
    if (change.effect === 'restore') next.unshift('Restore profile · History kept')
    rows.push({ key: `worker-${change.id ?? change.key}`, setting: `Worker · ${change.name}`, current: previous, proposed: next })
  }
  const fileScheduler = manifest.scheduler
  const schedulerChanged = fileScheduler
    ? !scheduler || attachment.scheduler_retired || scheduler.enabled !== fileScheduler.enabled
      || scheduler.crash_restart !== fileScheduler.crash_restart
      || scheduler.graceful_stop_seconds !== fileScheduler.graceful_stop_seconds
    : !!scheduler && !attachment.scheduler_retired
  if (schedulerChanged) {
    add('Scheduler',
      scheduler ? attachment.scheduler_retired ? [retired] : schedulerFields(scheduler) : ['Not configured'],
      fileScheduler ? schedulerFields(fileScheduler) : [retired])
  }
  const savedWatch = { enabled: project.watch_enabled, ...project.watch_rules }
  const fileWatch = manifest.watch
  if (savedWatch.enabled !== fileWatch.enabled || !listsMatch(savedWatch.include, fileWatch.include)
    || !listsMatch(savedWatch.exclude, fileWatch.exclude)) {
    add('File watching', watchFields(savedWatch), watchFields(fileWatch))
  }
  return rows
}
