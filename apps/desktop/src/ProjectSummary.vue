<script setup lang="ts">
import { discrepancy, type ProjectRow } from './dashboard'

defineProps<{ project: ProjectRow }>()
const services = ['workers', 'scheduler'] as const
</script>

<template>
  <dl>
    <div><dt>Worker intent</dt><dd>{{ project.desired_state === 'running' ? 'Running requested' : 'Stopped requested' }}</dd></div>
    <template v-if="project.observed.state === 'available'">
      <div v-for="service in services" :key="service">
        <dt><span class="capitalize">{{ service }}</span> running / desired</dt>
        <dd>
          {{ project.observed.summary[service].running }} / {{ project.observed.summary[service].desired }}
          <span v-if="discrepancy(project.observed.summary[service])" class="attention">
            {{ discrepancy(project.observed.summary[service]) }}
          </span>
        </dd>
      </div>
      <div v-if="project.desired_state === 'running' && project.observed.summary.workers.desired === 0">
        <dt>Worker capacity</dt><dd>No worker instances requested</dd>
      </div>
    </template>
    <div v-else><dt>Observed status</dt><dd class="capitalize">{{ project.observed.state }}</dd></div>
  </dl>
</template>
