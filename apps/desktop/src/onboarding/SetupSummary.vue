<script setup lang="ts">
import { CuiTable, CuiTableBody, CuiTableCell, CuiTableRow } from '@itguy614/clean-ui'
import type { Manifest } from '../portableConfig'
import { providerNames } from './setup'

defineProps<{ manifest: Manifest; path?: string; portable: boolean }>()
const restart = { never: 'Never', on_failure: 'On failure', always: 'Always', on_change: 'On change' }
</script>

<template>
  <CuiTable size="sm" aria-label="Settings to save">
    <CuiTableBody>
      <CuiTableRow><CuiTableCell header scope="row">Project</CuiTableCell>
        <CuiTableCell>{{ manifest.name }}<small v-if="path" class="setup-detail">{{ path }}</small></CuiTableCell>
      </CuiTableRow>
      <CuiTableRow><CuiTableCell header scope="row">PHP provider</CuiTableCell>
        <CuiTableCell>{{ providerNames[manifest.php.provider] }}</CuiTableCell>
      </CuiTableRow>
      <CuiTableRow><CuiTableCell header scope="row">Ownership</CuiTableCell>
        <CuiTableCell>{{ portable ? 'Portable file · .roost.json' : 'Local settings' }}</CuiTableCell>
      </CuiTableRow>
      <CuiTableRow v-for="worker in manifest.workers" :key="worker.key">
        <CuiTableCell header scope="row">{{ worker.name }}</CuiTableCell>
        <CuiTableCell>
          {{ worker.connection }} · {{ worker.instances }} {{ worker.instances === 1 ? 'instance' : 'instances' }}
          <small class="setup-detail">{{ worker.enabled ? 'Enabled' : 'Disabled' }} · {{ worker.queues.length ? 'Ordered queues' : 'Connection default' }}</small>
          <ol v-if="worker.queues.length" class="setup-queues" aria-label="Queue priority order">
            <li v-for="(queue, index) in worker.queues" :key="index">{{ queue }}</li>
          </ol>
          <details><summary>Worker settings</summary>
            <div>Sleep {{ worker.sleep_seconds }} s · {{ worker.tries }} {{ worker.tries === 1 ? 'try' : 'tries' }} · Timeout {{ worker.timeout_seconds }} s</div>
            <div>Graceful stop {{ worker.graceful_stop_seconds }} s</div>
            <div>Crash restart {{ restart[worker.crash_restart] }} · Code restart {{ restart[worker.code_restart] }}</div>
          </details>
        </CuiTableCell>
      </CuiTableRow>
      <CuiTableRow v-if="!manifest.workers.length"><CuiTableCell header scope="row">Queue workers</CuiTableCell><CuiTableCell>None configured</CuiTableCell></CuiTableRow>
      <CuiTableRow><CuiTableCell header scope="row">Scheduler</CuiTableCell>
        <CuiTableCell>
          {{ manifest.scheduler?.enabled ? 'Enabled' : 'Off' }}
          <small v-if="manifest.scheduler" class="setup-detail">
            Crash restart {{ restart[manifest.scheduler.crash_restart] }} · Graceful stop {{ manifest.scheduler.graceful_stop_seconds }} s
          </small>
        </CuiTableCell>
      </CuiTableRow>
      <CuiTableRow><CuiTableCell header scope="row">File watching</CuiTableCell>
        <CuiTableCell>{{ manifest.watch.enabled ? 'Enabled' : 'Off' }}
          <details v-if="manifest.watch.include.length || manifest.watch.exclude.length">
            <summary>Watch rules</summary>
            <div v-for="pattern in manifest.watch.include" :key="`include:${pattern}`">Include {{ pattern }}</div>
            <div v-for="pattern in manifest.watch.exclude" :key="`exclude:${pattern}`">Exclude {{ pattern }}</div>
          </details>
        </CuiTableCell>
      </CuiTableRow>
      <CuiTableRow><CuiTableCell header scope="row">Autostart</CuiTableCell><CuiTableCell>Off</CuiTableCell></CuiTableRow>
    </CuiTableBody>
  </CuiTable>
</template>

<style scoped>
th, td { vertical-align: top; }
th { width: 8.5rem; text-align: left; }
td, th { overflow-wrap: anywhere; }
details { margin-block-start: .25rem; }
summary { cursor: pointer; color: var(--cui-primary); }
.setup-detail { display: block; color: var(--cui-text-secondary); font-size: inherit; }
.setup-queues { margin: .25rem 0; padding-inline-start: 1.4rem; }
</style>
