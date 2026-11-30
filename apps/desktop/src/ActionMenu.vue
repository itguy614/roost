<script setup lang="ts">
import { CuiButton, CuiDropdown, CuiDropdownMenu, CuiDropdownTrigger } from '@itguy614/clean-ui'

defineProps<{ label: string; disabled?: boolean; showLabel?: boolean }>()
</script>

<template>
  <CuiDropdown :disabled="disabled">
    <CuiDropdownTrigger>
      <CuiButton class="action-menu-trigger" type="button" :variant="showLabel ? 'outline' : 'ghost'" size="sm" :disabled="disabled"
        :aria-label="label" :title="label">{{ showLabel ? label : '⋯' }}</CuiButton>
    </CuiDropdownTrigger>
    <CuiDropdownMenu>
      <slot />
    </CuiDropdownMenu>
  </CuiDropdown>
</template>
