import { createRouter, createWebHistory } from 'vue-router'
import { can, canPlatform, loadSession, nextStep, session } from './session'
import { onSessionEnded } from './api'

const router = createRouter({
  history: createWebHistory(),
  routes: [
    { path: '/portal', component: () => import('./views/HostPageView.vue'), meta: { public: true } },
    { path: '/support', component: () => import('./views/HostPageView.vue'), meta: { public: true } },
    { path: '/support/:slug', component: () => import('./views/SupportPortalView.vue'), meta: { public: true } },
    { path: '/portal/:slug', component: () => import('./views/PortalView.vue'), meta: { public: true } },
    { path: '/invite', component: () => import('./views/InviteView.vue'), meta: { public: true } },
    { path: '/login', component: () => import('./views/LoginView.vue'), meta: { public: true } },
    { path: '/mfa', component: () => import('./views/MfaView.vue'), meta: { bare: true } },
    { path: '/password', component: () => import('./views/ChangePasswordView.vue'), meta: { bare: true } },
    { path: '/select-isp', component: () => import('./views/SelectIspView.vue'), meta: { bare: true } },
    {
      path: '/',
      component: () => import('./layouts/AppShell.vue'),
      children: [
        { path: '', redirect: '/dashboard' },
        { path: 'dashboard', component: () => import('./views/DashboardView.vue') },
        { path: 'tickets', component: () => import('./views/TicketsView.vue'), meta: { permission: 'tickets.read' } },
        { path: 'tickets/:id', component: () => import('./views/TicketDetailView.vue'), meta: { permission: 'tickets.read' } },
        { path: 'customers', component: () => import('./views/CustomersView.vue'), meta: { permission: 'customers.read' } },
        { path: 'leads', component: () => import('./views/LeadsView.vue'), meta: { permission: 'customers.read' } },
        { path: 'customers/import', component: () => import('./views/CustomersImportView.vue'), meta: { permission: 'customers.read' } },
        { path: 'customers/:id/billing', component: () => import('./views/CustomerBillingView.vue'), meta: { permission: 'customers.read' } },
        { path: 'reports/billing', component: () => import('./views/BillingReportView.vue'), meta: { permission: 'billing.read' } },
        { path: 'reports/renewals', component: () => import('./views/RenewalsView.vue'), meta: { permission: 'billing.read' } },
        { path: 'reports/usage', component: () => import('./views/UsageView.vue'), meta: { permission: 'billing.read' } },
        { path: 'billing/settings', component: () => import('./views/BillingSettingsView.vue'), meta: { permission: 'billing.read' } },
        { path: 'support-settings', component: () => import('./views/SupportSettingsView.vue'), meta: { permission: 'tickets.read' } },
        { path: 'portal-settings', component: () => import('./views/PortalSettingsView.vue'), meta: { permission: 'tenant.read' } },
        { path: 'readiness', component: () => import('./views/ReadinessView.vue'), meta: { permission: 'tenant.manage' } },
        { path: 'plans', component: () => import('./views/PlansView.vue'), meta: { permission: 'plans.read' } },
        { path: 'billing/promises', component: () => import('./views/PromisesView.vue'), meta: { permission: 'billing.read' } },
        { path: 'billing/compensations', component: () => import('./views/CompensationsView.vue'), meta: { permission: 'billing.read' } },
        { path: 'mpesa/settings', component: () => import('./views/MpesaSettingsView.vue'), meta: { permission: 'tenant.manage' } },
        { path: 'mpesa/blocked', component: () => import('./views/StkBlockedView.vue'), meta: { permission: 'billing.read' } },
        { path: 'mpesa', component: () => import('./views/MpesaReceiptsView.vue'), meta: { permission: 'billing.read' } },
        { path: 'sms', component: () => import('./views/SmsSettingsView.vue'), meta: { permission: 'tenant.read' } },
        { path: 'sms/campaigns', component: () => import('./views/SmsCampaignsView.vue'), meta: { permission: 'customers.read' } },
        { path: 'agents', component: () => import('./views/AgentsView.vue'), meta: { permission: 'vouchers.read' } },
        { path: 'online', component: () => import('./views/OnlineView.vue'), meta: { permission: 'customers.read' } },
        { path: 'network/incidents', component: () => import('./views/NetworkIncidentsView.vue'), meta: { permission: 'routers.read' } },
        { path: 'remote-access', component: () => import('./views/RemoteAccessView.vue'), meta: { permission: 'routers.read' } },
        { path: 'data-checks', component: () => import('./views/DataIntegrityView.vue'), meta: { permission: 'tenant.manage' } },
        { path: 'routers', component: () => import('./views/RoutersView.vue'), meta: { permission: 'routers.read' } },
        { path: 'routers/:id', component: () => import('./views/RouterDetailView.vue'), meta: { permission: 'routers.read' } },
        { path: 'users', component: () => import('./views/UsersView.vue'), meta: { permission: 'users.read' } },
        { path: 'inventory', component: () => import('./views/InventoryView.vue'), meta: { permission: 'inventory.read' } },
        { path: 'expenses', component: () => import('./views/ExpensesView.vue'), meta: { permission: 'journal.read' } },
        { path: 'journal', component: () => import('./views/JournalView.vue'), meta: { permission: 'journal.read' } },
        { path: 'audit', component: () => import('./views/AuditView.vue'), meta: { permission: 'audit.read' } },
        { path: 'secrets', component: () => import('./views/SecretsView.vue'), meta: { permission: 'secrets.manage' } },
        { path: 'profile', component: () => import('./views/ProfileView.vue') },
        { path: 'platform/overview', redirect: '/dashboard' },
        { path: 'platform/health', component: () => import('./views/PlatformHealthView.vue'), meta: { platform: 'platform.tenants.read' } },
        { path: 'platform/tenants', component: () => import('./views/PlatformTenantsView.vue'), meta: { platform: 'platform.tenants.read' } },
        { path: 'platform/tenants/:id', component: () => import('./views/PlatformTenantsView.vue'), meta: { platform: 'platform.tenants.read' } },
        { path: 'platform/team', component: () => import('./views/PlatformTeamView.vue'), meta: { platform: 'platform.tenants.read' } },
        { path: 'platform/staff', component: () => import('./views/PlatformStaffView.vue'), meta: { platform: 'platform.staff.manage' } },
      ],
    },
  ],
})

router.beforeEach(async (to) => {
  // The hotspot portal is for people on an ISP's WiFi: no sign-in, no session.
  if (to.path === '/portal' || to.path === '/support') return true
  if (to.path.startsWith('/portal/') || to.path.startsWith('/support/')) return true
  if (!session.loaded) await loadSession()
  if (session.unavailable) return true
  const me = session.me
  if (to.path === '/invite') return true
  if (to.meta.public) return me ? (nextStep(me) ?? '/dashboard') : true
  if (!me) return { path: '/login', query: { next: to.fullPath } }
  const step = nextStep(me)
  if (step && to.path !== step && !(step === '/select-isp' && to.path === '/mfa')) return step
  if (typeof to.meta.permission === 'string' && !can(to.meta.permission)) return '/dashboard'
  if (typeof to.meta.platform === 'string' && !canPlatform(to.meta.platform)) return '/dashboard'
  return true
})

// The session ended while a page was open: go to sign-in and come back to this page afterwards.
let leaving = false
onSessionEnded(() => {
  if (!session.me || leaving) return
  leaving = true
  session.me = null
  const next = router.currentRoute.value.fullPath
  void router.replace({ path: '/login', query: { next } }).finally(() => { leaving = false })
})

export default router
