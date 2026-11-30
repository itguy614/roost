import { invoke } from '@tauri-apps/api/core'
import { computed, ref, shallowRef } from 'vue'
import type { GroupAction, GroupOutcome } from './groupTypes'
import type { PortableOutcome, PortableReview } from './portableConfig'

export interface Slot {
  id: string
  profile_id: string
  slot?: number
  generation?: number
  desired_state?: 'running' | 'stopped'
  state: 'stopped' | 'starting' | 'running' | 'stopping' | 'backoff' | 'failed'
  recovery_blocked: boolean
}

export type WorkerPhase = 'stopped' | 'dormant' | 'active' | 'replacing' | 'recovering' | 'recovery_failed'

export interface WorkerSettings {
  name: string
  connection: string
  queues: string[]
  sleep_seconds: number
  tries: number
  timeout_seconds: number
  graceful_stop_seconds: number
  crash_restart: 'never' | 'on_failure' | 'always'
  code_restart: 'never' | 'on_change'
  notifications: boolean
  enabled: boolean
}

export interface WorkerProfile extends WorkerSettings {
  id: string
  revision: number
  desired_instances: number
}

interface Connections {
  default: string | null
  connections: { name: string; driver: string | null }[]
  observed_at: number
}

export interface ProjectDetail {
  watch_enabled: boolean
  connections: Connections | null
  revision: number
  provider: 'herd' | 'system'
  php_override?: string | null
  autostart: boolean
  config_owner: 'local' | 'file'
  profiles: WorkerProfile[] | null
  worker_phase: WorkerPhase | null
  workers: Slot[] | null
  scheduler: { configured: boolean; revision?: number | null; enabled: boolean; desired_state: 'running' | 'stopped'; process: Slot | null } | null
  watch: { state: string; pending: boolean; shared?: { group_id: string; path: string; state: string }[] } | null
  capabilities: string[]
}

export interface PhpConfiguration { provider: 'herd' | 'system'; php_override: string | null }

type WorkerLaunch = { kind: 'start_workers' | 'restart_workers'; id: string; ticket: string; allow_horizon: boolean }
type Launch = WorkerLaunch | { kind: 'start_scheduler' | 'restart_scheduler'; id: string; ticket: string }
export type ProjectAction = Launch
  | { kind: 'add'; path: string }
  | { kind: 'remove'; id: string; revision: number }
  | { kind: 'apply_portable'; id: string; review: PortableReview }
  | { kind: 'detach_portable'; id: string; configuration_hash: string }
  | { kind: 'edit_project'; id: string; revision: number; name: string | null; php: PhpConfiguration | null }
  | { kind: 'stop_workers' | 'stop_scheduler' | 'configure_scheduler'; id: string }
  | { kind: 'watch'; id: string; revision: number; enabled: boolean }
  | { kind: 'set_autostart'; id: string; revision: number; enabled: boolean }
  | { kind: 'create_profile'; id: string; name: string; connection: string; queues: string[]; instances: number }
  | { kind: 'update_profile'; id: string; profile_id: string; revision: number; settings: WorkerSettings }
  | { kind: 'edit_profile'; id: string; profile_id: string; revision: number; settings: WorkerSettings; restart: boolean }
  | { kind: 'restart_worker'; id: string; instance_id: string; generation: number }
  | { kind: 'restart_profile'; id: string; profile_id: string; revision: number }
  | { kind: 'scale_profile'; id: string; profile_id: string; revision: number; instances: number }

export interface ProjectTarget { id: string; name: string; path: string }
interface Decision {
  action: ProjectAction | GroupAction
  label: string
  target: string
  returnFocus?: HTMLElement
  memberNames?: Record<string, string>
}
interface Request extends Decision { key: string }
type Receipt =
  | { project_id: string; operation_id: string; portable_outcome?: PortableOutcome }
  | { group_id: string; operation_id: string; outcomes: GroupOutcome[] }
type ActionError =
  | { kind: 'uncertain' }
  | { kind: 'rejected'; reason: string }
  | { kind: 'group_preparation'; reason: string; outcomes: { id: string; reason: string }[] }
  | { kind: 'connection'; fault: string }

function operationKey() {
  // getRandomValues is also available on WebViews whose local asset scheme
  // does not expose the secure-context-only randomUUID method.
  const bytes = crypto.getRandomValues(new Uint8Array(16))
  bytes[6] = (bytes[6] & 15) | 64
  bytes[8] = (bytes[8] & 63) | 128
  const hex = Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('')
  return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20)].join('-')
}

const rejected: Record<string, string> = {
  conflict: 'The daemon rejected the request because it conflicts with current project configuration or process ownership.',
  validation: 'The daemon rejected the supplied settings.',
  not_found: 'The project is no longer registered.',
  worker_recovery_failed: 'Worker recovery failed. Restore the PHP runtime and explicitly start workers, or stop workers to save capacity for the next Start.',
  worker_slot_draining: 'A retired worker slot is still draining. Wait for cleanup, then submit the scale again.',
  worker_replacing: 'Workers are being replaced. Wait for the project restart to finish.',
  project_php_in_use: 'Stop workers and the scheduler in Overview and wait for cleanup before changing saved PHP.',
  portable_stale: 'The file or saved settings changed. Check the file status below, then open a new review before applying.',
  portable_custody: 'Stop workers and the scheduler in Overview, then wait for cleanup and review again.',
  project_settings_stale: 'Settings changed on the daemon. Review the current settings before saving.',
  project_settings_file_owned: 'A portable project file owns these settings.',
  expired_launch: 'The prepared PHP runtime is unavailable. Resolve it again before launching.',
  incompatible_arguments: 'This daemon does not support the request. Update the daemon before trying again.',
  group_compatibility: 'This daemon does not accept guarded group operations. Update the daemon before trying again.',
  group_limit: 'Desktop launch supports up to 32 projects per group.',
  group_preparation_timeout: 'PHP preparation timed out.',
  php_unavailable: 'PHP could not be resolved for this project.',
  php_resolution_timeout: 'The PHP provider timed out for this project.',
  php_output_limit: 'The PHP provider exceeded its output limit.',
  php_invalid_runtime: 'The project path or configured PHP executable is invalid.',
  nothing_prepared: 'No group member could be prepared for launch.',
  configuration_changed: 'Project configuration changed during preparation.',
  preparation_daemon_changed: 'The daemon instance changed during preparation.',
  preparation_disconnected: 'The daemon disconnected during preparation.',
  preparation_access_denied: 'Access was denied during preparation.',
  preparation_busy: 'The daemon is busy resolving PHP.',
  preparation_invalid_response: 'The daemon returned an invalid response during preparation.',
  preparation_unavailable: 'The daemon could not complete preparation.',
  no_enabled_services: 'No enabled workers or scheduler.',
  prepared: 'PHP prepared.',
  not_attempted: 'Preparation was not attempted.',
  horizon: 'Horizon requires explicit permission for this project.',
  unavailable: 'The daemon could not apply this request.',

}

function operationTitle(decision: Decision) { return `${decision.label} — ${decision.target}` }

export function useProjectOperations(
  refresh: () => void,
  select: (id: string | null, removed?: string) => void,
  selectGroup: (id: string | null, removed?: string) => void = () => {},
) {
  const busy = ref(false)
  const portableStatusRefresh = shallowRef<{ projectId: string }>()
  const replay = shallowRef<Request>()
  const confirmation = shallowRef<Decision & { message: string }>()
  const confirmationOrigin = shallowRef<HTMLElement>()
  const notice = shallowRef<{ title: string; text: string; error: boolean; informational?: boolean; outcomes?: { name: string; text: string }[] }>()
  const locked = computed(() => busy.value || !!replay.value || !!confirmation.value)

  async function send(request: Request, intermediate = false) {
    busy.value = true
    const action = request.action
    notice.value = action.kind === 'group_lifecycle' && action.operation !== 'stop'
      ? { title: operationTitle(request), text: 'Preparing PHP for the reviewed group members…', error: false, informational: true }
      : undefined
    try {
      const command = action.kind.startsWith('group_') ? 'group_action' : 'project_action'
      const receipt = await invoke<Receipt>(command, { action, key: request.key })
      if (!intermediate) accepted(request, receipt)
      return true
    } catch (error) {
      const result = error as ActionError | null
      if (result?.kind === 'rejected') {
        if (result.reason === 'horizon' && 'allow_horizon' in action && !action.allow_horizon) {
          confirmationOrigin.value = request.returnFocus
          confirmation.value = {
            ...request,
            action: { ...action, allow_horizon: true },
            message: 'Horizon is listed in this project. Queue workers can compete with Horizon. Confirm only if you intend to run both.',
          }
        } else {
          const text = action.kind === 'add' && result.reason === 'validation'
            ? 'The daemon rejected this directory. Choose a Laravel directory that contains artisan.'
            : rejected[result.reason] ?? 'The daemon rejected this operation.'
          notice.value = {
            title: operationTitle(request),
            text: action.kind === 'detach_portable' && result.reason === 'portable_stale'
              ? 'Saved settings changed. Check the refreshed file status before choosing Detach again.'
              : text,
            error: true,
          }
          if (result.reason === 'portable_stale' && (action.kind === 'apply_portable' || action.kind === 'detach_portable')) {
            portableStatusRefresh.value = { projectId: action.id }
          }
        }
      } else if (result?.kind === 'group_preparation') {
        notice.value = {
          title: operationTitle(request),
          text: `${rejected[result.reason] ?? rejected.preparation_unavailable} No launch was submitted.`,
          outcomes: result.outcomes.map(({ id, reason }) => ({
            name: request.memberNames?.[id] ?? id, text: rejected[reason] ?? rejected.preparation_unavailable,
          })),
          error: true,
        }
      } else if (result?.kind === 'connection') {
        const preflightFaults: Record<string, string> = {
          access_denied: rejected.preparation_access_denied,
          incompatible: rejected.group_compatibility,
          unsupported: rejected.group_compatibility,
          timeout: 'The daemon timed out before submission.',
          disconnected: 'Could not connect to the daemon.',
          offline: 'The daemon is offline.',
          invalid_response: rejected.preparation_invalid_response,
          busy: rejected.preparation_busy,
        }
        const groupFault = action.kind.startsWith('group_') ? preflightFaults[result.fault] : undefined
        const text = groupFault
          ? `${groupFault} No action was submitted.`
          : 'The operation could not connect to a compatible daemon. Check the connection and try again.'
        notice.value = { title: operationTitle(request), text, error: true }
      } else {
        replay.value = request
        notice.value = { title: operationTitle(request), text: 'The daemon reply was lost or inconclusive. Check the original receipt, or return to current status to reconcile the result.', error: true }
      }
      return false
    } finally {
      if (!intermediate) busy.value = false
      refresh()
    }
  }

  function accepted(request: Request, receipt: Receipt) {
    replay.value = undefined
    if ('group_id' in receipt) {
      if (request.action.kind === 'group_create') selectGroup(receipt.group_id)
      if (request.action.kind === 'group_delete') selectGroup(null, request.action.id)
      notice.value = {
        title: operationTitle(request),
        text: request.action.kind === 'group_lifecycle' ? 'Request submitted. Check current group observations for completion.' : 'Group settings saved.',
        error: receipt.outcomes.some((outcome) => outcome.status === 'failed'),
        outcomes: receipt.outcomes.map((outcome) => ({
          name: request.memberNames?.[outcome.id] ?? outcome.id,
          text: outcome.status === 'accepted'
            ? `Accepted for ${[outcome.workers && 'workers', outcome.scheduler && 'scheduler'].filter(Boolean).join(' and ')}`
            : outcome.status === 'unchanged' ? 'Unchanged' : `Failed. ${rejected[outcome.reason] ?? rejected.unavailable}`,
        })),
      }
      return
    }
    if (request.action.kind === 'add') select(receipt.project_id)
    if (request.action.kind === 'remove') select(null, request.action.id)
    if (receipt.portable_outcome) portableStatusRefresh.value = { projectId: receipt.project_id }
    const portableText = receipt.portable_outcome && {
      applied: 'Portable settings applied.',
      source_acknowledged: 'File update acknowledged. Effective settings are unchanged.',
      unchanged: 'Portable settings were already current.',
      detached: 'File detached. Effective settings were kept as local settings.',
    }[receipt.portable_outcome]
    const text = portableText ?? (request.action.kind === 'scale_profile'
      ? 'Capacity saved. Check observed workers for launch or cleanup progress.'
      : request.action.kind === 'edit_profile' && request.action.restart
        ? 'Worker profile saved. Check observed workers for progress.'
        : request.action.kind === 'update_profile' || request.action.kind === 'edit_profile' ? 'Worker profile settings saved.'
        : request.action.kind === 'edit_project' ? 'Project settings saved.'
        : 'Accepted by the daemon. Check observed state to confirm completion.')
    notice.value = { title: operationTitle(request), text, error: false }
  }

  function reportUnavailable(label: string, target: string, text: string) {
    notice.value = { title: `${label} — ${target}`, text, error: true }
  }

  function reportSuccess(label: string, target: string, text: string) {
    notice.value = { title: `${label} — ${target}`, text, error: false }
  }

  async function add() {
    if (locked.value) return
    busy.value = true
    try {
      const path = await invoke<string | null>('choose_project_directory')
      if (path) await send({ action: { kind: 'add', path }, key: operationKey(), label: 'Register project', target: path })
    } catch {
      notice.value = { title: 'Register project', text: 'The project directory could not be selected.', error: true }
    } finally {
      busy.value = false
    }
  }

  async function discover(project: ProjectTarget, system: boolean) {
    if (locked.value) return
    busy.value = true
    try {
      return await invoke<{
        connections: Connections
        suggestions: { suggestions: { name: string }[] } | null
      }>('discover_project_queues', { id: project.id, provider: system ? 'system' : null })
    } catch {
      notice.value = { title: `Discover queues — ${project.path}`, text: 'Queue discovery could not read the project’s Laravel configuration. Check the PHP runtime and try again.', error: true }
    } finally {
      busy.value = false
      refresh()
    }
  }

  async function launch(kind: Launch['kind'], project: ProjectTarget, label: string, system: boolean, returnFocus?: HTMLElement, configureScheduler = false) {
    if (locked.value) return
    busy.value = true
    const { id, path } = project
    let configured = false
    try {
      if (kind === 'start_scheduler' && configureScheduler) {
        configured = await send({ action: { kind: 'configure_scheduler', id }, key: operationKey(),
          label: 'Configure scheduler', target: path }, true)
        if (!configured) return
      }
      const ticket = await invoke<string>('resolve_project_php', { id, provider: system ? 'system' : null })
      const action = { kind, id, ticket, allow_horizon: false } as const
      const payload: Launch = kind === 'start_workers' || kind === 'restart_workers'
        ? { ...action, kind }
        : { kind, id, ticket }
      await send({ action: payload, key: operationKey(), label, target: path, returnFocus })
    } catch {
      const text = 'PHP could not be resolved for this launch. Check the project provider or choose System PHP.'
      notice.value = { title: `${label} — ${path}`, text: configured ? `Scheduler settings were saved. ${text}` : text, error: true }
    } finally {
      busy.value = false
    }
  }

  function act(action: ProjectAction, label: string, project: ProjectTarget, message?: string, returnFocus?: HTMLElement) {
    if (locked.value) return
    const decision = { action, label, target: project.path, returnFocus }
    if (message) {
      confirmationOrigin.value = returnFocus
      confirmation.value = { ...decision, message }
    } else return send({ ...decision, key: operationKey() })
  }

  function group(
    action: GroupAction, label: string, target: string, message?: string,
    returnFocus?: HTMLElement, memberNames?: Record<string, string>,
  ) {
    if (locked.value) return
    const decision = { action, label, target, returnFocus, memberNames }
    if (message) {
      confirmationOrigin.value = returnFocus
      confirmation.value = { ...decision, message }
    } else void send({ ...decision, key: operationKey() })
  }

  function confirm() {
    const current = confirmation.value
    if (!current || busy.value) return
    confirmation.value = undefined
    void send({ ...current, key: operationKey() })
  }

  function cancel() {
    confirmation.value = undefined
  }

  async function reconcile(discard = false) {
    const current = replay.value
    if (!current || busy.value) return
    busy.value = true
    try {
      const command = current.action.kind.startsWith('group_') ? 'reconcile_group_action' : 'reconcile_project_action'
      const receipt = await invoke<Receipt | null>(command, { key: current.key, discard })
      if (receipt) accepted(current, receipt)
      else {
        replay.value = undefined
        notice.value = { title: operationTitle(current), text: discard
          ? 'Check the latest daemon status before deciding whether another action is needed.'
          : 'No committed receipt was found. Check the latest daemon status before deciding whether another action is needed.', error: true }
      }
    } catch {
      notice.value = { title: operationTitle(current), text: 'Receipt recovery is unavailable. Check again when connected, or return to current status.', error: true }
    } finally {
      busy.value = false
      refresh()
    }
  }

  return { busy, portableStatusRefresh, replay, confirmation, confirmationOrigin, notice, locked, reportUnavailable, reportSuccess, add, discover, launch, act, group, confirm, cancel, reconcile }
}
