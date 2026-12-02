<script setup lang="ts">
import { computed } from 'vue'
import { plotSeries, type HistoryPoint } from './historySeries'
import { timeText, type Measurement } from './metricDisplay'

const props = defineProps<{
  points: HistoryPoint[]; from: number; to: number; measurement: Measurement; label: string
}>()
const plot = computed(() => plotSeries(props.points, { from: props.from, to: props.to }, props.measurement))
const unit = computed(() => props.measurement === 'cpu_percent' ? '%' : props.measurement === 'rss_bytes' ? ' MiB' : '')
</script>

<template>
  <svg class="history-plot" viewBox="0 0 620 173" role="img"
    :aria-label="`${label}. Breaks indicate missing observations. Open the data table for individual values.`">
    <line v-for="y in [16, 78, 140]" :key="y" class="axis" x1="52" x2="600" :y1="y" :y2="y" />
    <text v-for="(tick, index) in plot.ticks" :key="index" text-anchor="end" x="48" :y="20 + 62 * index">
      {{ Number(tick.toFixed(2)) }}{{ unit }}
    </text>
    <path class="series" :d="plot.path" />
    <circle v-for="marker in plot.markers" :key="marker.sequence" :class="marker.transition ? 'transition' : 'reading'"
      :cx="marker.x" :cy="marker.y" :r="marker.transition ? 3.1 : 1.7" />
    <text x="52" y="162">{{ timeText(from, to - from < 120) }} UTC</text>
    <text text-anchor="end" x="600" y="162">{{ timeText(to, to - from < 120) }} UTC</text>
  </svg>
</template>

<style scoped>
.history-plot { display: block; width: 100%; max-height: 14rem; }
.history-plot text { font: 12px var(--cui-font-sans); fill: var(--cui-text-secondary); }
.axis { stroke: var(--cui-border-strong); }
.series { stroke: var(--cui-primary); stroke-width: 1.6; fill: none; }
.reading { fill: var(--cui-primary); }
.transition { fill: var(--cui-warning); stroke: var(--cui-surface-base); stroke-width: 1; }
</style>
