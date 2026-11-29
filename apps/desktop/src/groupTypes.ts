import type { ProjectLink, ProjectRow } from './dashboard'

export interface GroupDirectory {
  entries: { id: string; name: string }[]
  capabilities: string[]
}

export interface GroupMember {
  project: ProjectLink
  workers: ProjectRow['desired_state']
  scheduler: ProjectRow['desired_state'] | null
  launchable?: { workers: boolean; scheduler: boolean } | null
  observed: ProjectRow['observed'] | null
}

export interface GroupPanel {
  group: {
    id: string
    name: string
    revision: number
    root_path: string | null
    shared_paths?: { path: string; projects: string[] }[]
  }
  members: GroupMember[]
  page: number
  pages: number
}

type Revision = { id: string; revision: number }
export type GroupOperation = 'start' | 'restart' | 'stop'
export type GroupAction =
  | { kind: 'group_create'; name: string }
  | (Revision & { kind: 'group_rename'; name: string })
  | (Revision & { kind: 'group_delete' })
  | (Revision & { kind: 'group_membership'; project_id: string; attach: boolean })
  | (Revision & { kind: 'group_lifecycle'; operation: GroupOperation; members: string[]; horizon: string[] })

export type GroupOutcome = { id: string } & (
  | { status: 'accepted'; workers: boolean; scheduler: boolean }
  | { status: 'unchanged' }
  | { status: 'failed'; reason: string }
)
