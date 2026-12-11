<script setup lang="ts">
import { computed } from 'vue'
import { useRouter } from 'vue-router'
import { can, canPlatform, loginLabel, logout, selectTenant, session } from '../session'

const router = useRouter()
const me = computed(() => session.me)
const initials = computed(() =>
  (me.value?.display_name ?? '?')
    .split(/\s+/)
    .map((part) => part[0] ?? '')
    .join('')
    .slice(0, 2)
    .toUpperCase(),
)

interface NavItem { to: string; label: string; show: boolean }
const groups = computed<{ label: string; items: NavItem[] }[]>(() => [
  {
    label: 'Overview',
    items: [{ to: '/', label: 'Dashboard', show: !!me.value?.active_tenant }],
  },
  {
    label: 'Business',
    items: [
      { to: '/customers', label: 'Customers', show: can('customers.read') },
      { to: '/tickets', label: 'Support tickets', show: can('tickets.read') },
      { to: '/plans', label: 'Plans and services', show: can('plans.read') },
      { to: '/agents', label: 'Agents and vouchers', show: can('vouchers.read') },
      { to: '/mpesa', label: 'M-Pesa receipts', show: can('billing.read') },
      { to: '/sms', label: 'SMS notices', show: can('tenant.read') },
      { to: '/portal-settings', label: 'Hotspot portal', show: can('tenant.read') },
      { to: '/reports/billing', label: 'Billing report', show: can('billing.read') },
      { to: '/billing/settings', label: 'Billing settings', show: can('billing.read') },
    ],
  },
  {
    label: 'Network',
    items: [{ to: '/routers', label: 'Router inventory', show: can('routers.read') }],
  },
  {
    label: 'Administration',
    items: [
      { to: '/users', label: 'Staff and roles', show: can('users.read') },
      { to: '/journal', label: 'Journal', show: can('journal.read') },
      { to: '/audit', label: 'Audit log', show: can('audit.read') },
      { to: '/secrets', label: 'Credentials', show: can('secrets.manage') },
    ],
  },
  {
    label: 'Platform',
    items: [
      { to: '/platform/tenants', label: 'ISP organisations', show: canPlatform('platform.tenants.read') },
      { to: '/platform/staff', label: 'Support team', show: canPlatform('platform.staff.manage') },
    ],
  },
  {
    label: 'Account',
    items: [{ to: '/profile', label: 'Profile and sign-in', show: true }],
  },
])

async function switchTenant(event: Event) {
  const id = (event.target as HTMLSelectElement).value
  if (id) {
    await selectTenant(id)
    await router.push('/')
  }
}

async function signOut() {
  await logout()
  await router.push('/login')
}
</script>

<template>
  <div class="shell">
    <aside class="sidebar">
      <div class="sidebar-header">
        <div class="brand"><span class="mark">S</span>Stemic ISP</div>
        <select
          v-if="me && me.memberships.length > 1"
          class="input input-sm"
          :value="me.active_tenant?.id ?? ''"
          aria-label="Active ISP"
          @change="switchTenant"
        >
          <option value="" disabled>Choose an ISP</option>
          <option v-for="m in me.memberships" :key="m.tenant_id" :value="m.tenant_id">{{ m.name }}</option>
        </select>
        <div v-else-if="me?.active_tenant" class="tenant-name">{{ me.active_tenant.name }}</div>
      </div>
      <nav class="sidebar-content">
        <template v-for="group in groups" :key="group.label">
          <div v-if="group.items.some((i) => i.show)" class="group">
            <div class="group-label">{{ group.label }}</div>
            <template v-for="item in group.items" :key="item.to">
              <RouterLink v-if="item.show" :to="item.to" class="menu-item" exact-active-class="active">
                {{ item.label }}
              </RouterLink>
            </template>
          </div>
        </template>
      </nav>
      <div class="sidebar-footer">
        <div class="user">
          <span class="avatar">{{ initials }}</span>
          <div class="user-text">
            <div class="cell-primary">{{ me?.display_name }}</div>
            <div class="cell-secondary">{{ me?.active_tenant?.role ?? (me?.platform_staff ? 'platform staff' : '') }}</div>
          </div>
        </div>
      </div>
    </aside>
    <div class="inset">
      <header class="header">
        <span class="muted">{{ loginLabel(me) }}</span>
        <span class="spacer" />
        <RouterLink class="btn btn-outline btn-sm" to="/invite">Accept invitation</RouterLink>
        <span v-if="me?.mfa_enabled" class="badge badge-success">Two-step on</span>
        <button class="btn btn-outline btn-sm" type="button" @click="signOut">Sign out</button>
      </header>
      <main class="content">
        <RouterView />
      </main>
    </div>
  </div>
</template>

<style scoped>
.shell { display: flex; min-height: 100vh; }
.sidebar {
  width: var(--sidebar-width); flex: none; background: var(--sidebar); color: var(--sidebar-foreground);
  border-right: 1px solid var(--sidebar-border); display: flex; flex-direction: column;
  position: sticky; top: 0; height: 100vh;
}
.sidebar-header { padding: 8px; display: flex; flex-direction: column; gap: 8px; }
.brand { display: flex; align-items: center; gap: 8px; height: 32px; padding: 0 8px; font-weight: 600; }
.mark {
  width: 24px; height: 24px; border-radius: var(--radius-sm); display: grid; place-items: center;
  background: var(--sidebar-primary); color: var(--sidebar-primary-foreground); font-size: 12px;
}
.tenant-name { padding: 0 8px; color: var(--muted-foreground); }
.sidebar-content { flex: 1; overflow-y: auto; padding: 0 8px; }
.group { padding: 8px 0; }
.group-label {
  height: 32px; display: flex; align-items: center; padding: 0 8px; font-size: 12px; line-height: 16px;
  font-weight: 500; color: color-mix(in srgb, var(--sidebar-foreground) 70%, transparent);
}
.menu-item {
  display: flex; align-items: center; height: 32px; padding: 0 8px; border-radius: var(--radius-md);
  text-decoration: none; transition: background 0.15s var(--ease);
}
.menu-item:hover { background: var(--sidebar-accent); }
.menu-item.active { background: var(--sidebar-accent); font-weight: 500; }
.sidebar-footer { padding: 8px; border-top: 1px solid var(--sidebar-border); }
.user { display: flex; align-items: center; gap: 8px; padding: 8px; }
.avatar {
  width: 32px; height: 32px; border-radius: var(--radius-lg); background: var(--muted);
  display: grid; place-items: center; font-weight: 500; font-size: 12px; flex: none;
}
.user-text { min-width: 0; }
.inset { flex: 1; min-width: 0; display: flex; flex-direction: column; }
.header {
  height: var(--header-height); display: flex; align-items: center; gap: 8px; padding: 0 16px;
  border-bottom: 1px solid var(--border); position: sticky; top: 0; z-index: 1;
  background: color-mix(in srgb, var(--background) 50%, transparent); backdrop-filter: blur(8px);
}
.spacer { flex: 1; }
.content { padding: 24px; max-width: 1200px; width: 100%; margin: 0 auto; }
@media (max-width: 800px) {
  .shell { flex-direction: column; }
  .sidebar { width: 100%; height: auto; position: static; }
  .content { padding: 16px; }
}
</style>
