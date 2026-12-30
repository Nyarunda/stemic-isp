import { computed, type ComputedRef } from 'vue'
import { useRoute, useRouter } from 'vue-router'

/**
 * Which tab of a page is open, kept in the address as `?tab=` so a refresh or a shared link returns to it.
 * The first tab is the default and leaves the address clean. `keys` may change (a tab hidden by permission);
 * an unknown or hidden tab falls back to the first.
 */
export function useTab(keys: () => string[]): { tab: ComputedRef<string>; setTab: (key: string) => void } {
  const route = useRoute()
  const router = useRouter()
  const tab = computed(() => {
    const list = keys()
    const wanted = typeof route.query.tab === 'string' ? route.query.tab : ''
    return list.includes(wanted) ? wanted : (list[0] ?? '')
  })
  function setTab(key: string) {
    const query = { ...route.query }
    if (key === keys()[0]) delete query.tab
    else query.tab = key
    void router.replace({ path: route.path, query })
  }
  return { tab, setTab }
}
