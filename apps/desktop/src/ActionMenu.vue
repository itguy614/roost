<script setup lang="ts">
import { CuiButton, CuiDropdown, CuiDropdownMenu, CuiDropdownTrigger } from '@itguy614/clean-ui'

defineProps<{ label: string; disabled?: boolean }>()
</script>

<template>
  <CuiDropdown :disabled="disabled">
    <CuiDropdownTrigger>
      <CuiButton class="action-menu-trigger" type="button" variant="ghost" size="sm" :disabled="disabled"
        :aria-label="label" :title="label">⋯</CuiButton>
    </CuiDropdownTrigger>
    <CuiDropdownMenu>
      <slot />
    </CuiDropdownMenu>
  </CuiDropdown>
</template>
