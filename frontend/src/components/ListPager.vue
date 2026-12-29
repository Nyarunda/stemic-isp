<script setup lang="ts">
import { computed } from 'vue'

// Footer for list pages: "1–25 of 140", rows per page, previous and next.
const props = defineProps<{ total: number; page: number; pageSize: number; hasNext: boolean; loading?: boolean; sizes?: number[] }>()
const emit = defineEmits<{ prev: []; next: []; size: [number] }>()
const sizes = computed(() => props.sizes ?? [10, 25, 50, 100])
const from = computed(() => (props.total === 0 ? 0 : props.page * props.pageSize + 1))
const to = computed(() => Math.min(props.total, (props.page + 1) * props.pageSize))
function pickSize(event: Event) { emit('size', Number((event.target as HTMLSelectElement).value)) }
</script>

<template>
  <div class="pager" role="navigation" aria-label="Pages">
    <span class="range" role="status" aria-live="polite">{{ loading ? 'Loading…' : `${from.toLocaleString()}–${to.toLocaleString()} of ${total.toLocaleString()}` }}</span>
    <label class="size">Rows per page
      <select class="input input-sm" :value="pageSize" @change="pickSize">
        <option v-for="s in sizes" :key="s" :value="s">{{ s }}</option>
      </select>
    </label>
    <div class="steps">
      <button class="btn btn-outline btn-sm" type="button" :disabled="loading || page === 0" @click="emit('prev')">Previous</button>
      <button class="btn btn-outline btn-sm" type="button" :disabled="loading || !hasNext" @click="emit('next')">Next</button>
    </div>
  </div>
</template>

<style scoped>
.pager { display:flex; flex-wrap:wrap; gap:12px 20px; align-items:center; justify-content:space-between; padding:10px 14px; border-top:1px solid var(--border); font-size:13px; color:var(--muted-foreground); }
.size { display:flex; align-items:center; gap:8px; }
.size .input { width:auto; }
.steps { display:flex; gap:8px; }
</style>
