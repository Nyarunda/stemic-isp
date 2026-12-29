<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { api } from '../api'

// On an ISP's own address, /portal and /support lead to that ISP's pages.
const route = useRoute()
const router = useRouter()
const missing = ref(false)

onMounted(async () => {
  try {
    const who = await api<{ surface: string; slug?: string }>('GET', '/host')
    if (who.surface === 'isp' && who.slug) {
      const page = route.path.startsWith('/support') ? 'support' : 'portal'
      await router.replace(`/${page}/${who.slug}`)
      return
    }
  } catch {
    // fall through to the message
  }
  missing.value = true
})
</script>

<template>
  <div class="page">
    <p v-if="missing" class="empty">This page is not available at this address.</p>
  </div>
</template>
